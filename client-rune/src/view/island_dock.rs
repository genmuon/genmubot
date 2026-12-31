//! Workbench bookmarks. The shelf owns navigation and metadata edits; HTML stays in ContentHost.
use super::{connector_widget, panels, popout, sidebar, *};
use crate::desktop::content::Request;
use crate::theme::{self, radius};
use genmubot_client_core::i18n::{t, t_server};
use rune::{AnimExt, Phase, Spring, TextEdit, Transition};
use std::{
    cell::{Cell, RefCell},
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
pub(crate) use windows::companions;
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
/// The primary refuses a longer order, and every other setting saved with it.
const ORDER_LIMIT: usize = 160;
/// Primaries up to 1.0.22 neither take a longer order nor open a workbench that has one.
const OLD_ORDER_LIMIT: usize = 26;
const RAIL: f32 = 40.0;
pub(super) const TOP_SCROLL: ScrollSpec = ScrollSpec {
    stick_bottom: false,
};

pub(super) fn clipped(s: impl rune::IntoTextStr, style: rune::TextStyle, color: Color) -> El {
    text(s).font(style).color(color).min_w(0.0).truncate()
}

pub(super) fn grow_text(s: impl rune::IntoTextStr, style: rune::TextStyle, color: Color) -> El {
    clipped(s, style, color).grow(1.0)
}

pub(super) fn flex_row(key: impl rune::IntoMemoKey, gap: f32) -> El {
    row().key(key).w_full().min_w(0.0).center_y().gap(gap)
}

pub(super) fn vflex() -> El {
    col().w_full().min_w(0.0).min_h(0.0)
}

pub(super) fn abs_el(key: impl rune::IntoMemoKey, [x, y, w, h]: [f32; 4]) -> El {
    el().key(key).absolute(x, y).size(w, h)
}

pub(super) fn reveal_seq(s: &State, on: bool, el: El, beats: &'static [rune::Beat]) -> El {
    if !on || s.motion.reduced_motion() {
        el
    } else {
        el.sequence(rune::Sequence::new(beats))
    }
}

pub(super) const OWNER_HEIGHT: f32 = 52.0;
const STEP: f32 = 32.0;
pub(crate) const TAB_DWELL: Duration = Duration::from_millis(135);
pub(crate) const PREVIEW_DWELL: Duration = Duration::from_millis(600);
const PASS_DWELL: Duration = Duration::from_millis(300);
const LABEL_PAD: f32 = 10.0;
pub(super) const MAX_LABEL: f32 = 216.0;
// The dock reserves a chat column. A scoped title can use its width without moving the rail.
const MAX_CAPTION: f32 = CHAT_WIDTH - RAIL;
const BOUNCE: f32 = MAX_CAPTION / 8.0;
const TAB_GLIDE: rune::Curve = rune::Curve::tween(0.17, rune::Easing::cubic(0.16, 0.8, 0.25, 1.0));
pub(crate) const TAB_OVERLAP: f32 = 18.0;
pub(crate) const TAB_REACH: f32 = MAX_CAPTION + BOUNCE;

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
    pub(crate) layouts: BTreeMap<String, Value>,
    pub(crate) collapsed: bool,
    flyout: Option<String>,
    edge_peek: Option<edge_peek::Peek>,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    strip_rect: Option<[f32; 4]>,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    displays_sig: Option<u64>,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    usage_wheel: f32,
    pub(crate) glance: glance::Glance,
    visits: HashMap<String, u32>,
    gave_way: Option<(Vec<String>, std::time::Instant)>,
    pub(crate) fresh: HashSet<String>,
    pub(crate) windows: BTreeMap<String, windows::WidgetWindow>,
    pub(crate) companions: companions::Desktop,
    restore_pending: bool,
    expand_pending: Option<String>,
    placement_due: Option<std::time::Instant>,
    calendar_due: Option<std::time::SystemTime>,
    pub panel: PanelBox,
    pub feedback: HashMap<String, Feedback>,
    space: Cell<Space>,
    popup: Option<Popup>,
    input: TextEdit,
    pending_prompt: Option<String>,
    server_error: bool,
    pulling: Option<resize::Pull>,
    carry: Option<gesture::Carry>,
    dropped: Option<String>,
    drag_rects: HashMap<String, [f32; 4]>,
    caches: RefCell<DockCaches>,
}

#[derive(Clone)]
pub(in crate::view) struct UsageSummary {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub(in crate::view) min_ring: Option<crate::desktop::edge::Ring>,
    pub(in crate::view) rows: Vec<(String, String, String)>,
}

#[derive(Clone)]
struct CachedMeeting {
    start: chrono::DateTime<chrono::Utc>,
    end: Option<chrono::DateTime<chrono::Utc>>,
    title: String,
}

#[derive(Default)]
struct DockCaches {
    rows: glance::RowCache,
    github: HashMap<String, (u64, String, GithubAttention)>,
    calendar: HashMap<String, (Option<u64>, Vec<CachedMeeting>)>,
    calendar_wakes: bool,
    measure: HashMap<(String, u32, u32, String), f32>,
    usage: Option<(u64, UsageSummary)>,
}

pub(super) fn cache_put<K: Eq + std::hash::Hash, V>(m: &mut HashMap<K, V>, cap: usize, k: K, v: V) {
    if m.len() >= cap {
        m.clear();
    }
    m.insert(k, v);
}

pub(in crate::view) fn cached_usage(
    s: &State,
    path: &str,
    rev: Option<u64>,
    computer: Option<&str>,
    lang: &'static str,
    build: impl FnOnce() -> UsageSummary,
) -> UsageSummary {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (path, rev, computer, &s.usage_edge_hidden, lang).hash(&mut h);
    let key = h.finish();
    if let Some((saved, summary)) = &s.island_dock.caches.borrow().usage
        && *saved == key
    {
        return summary.clone();
    }
    let summary = build();
    s.island_dock.caches.borrow_mut().usage = Some((key, summary.clone()));
    summary
}

pub(super) fn measure_width(s: &State, text: &str, style: rune::TextStyle) -> f32 {
    let key = (
        text.to_owned(),
        style.size.to_bits(),
        style.weight.to_bits(),
        // The interface language picks the font.
        s.language.clone(),
    );
    if let Some(&width) = s.island_dock.caches.borrow().measure.get(&key) {
        return width;
    }
    let width = rune::text::measure(text, &[], style, None).0;
    cache_put(
        &mut s.island_dock.caches.borrow_mut().measure,
        128,
        key,
        width,
    );
    width
}

impl DockState {
    pub(crate) fn restore_order(&mut self, order: &Value) {
        self.order = order
            .as_list()
            .iter()
            .filter_map(Value::as_str)
            .filter(|id| !id.is_empty() && id.len() <= 200)
            .map(str::to_owned)
            .collect();
        if !self.order.is_empty() && !self.order.iter().any(|id| id == COLLAB) {
            let next = self
                .order
                .iter()
                .position(|id| id == BOT)
                .map_or(0, |i| i + 1);
            self.order.insert(next, COLLAB.to_owned());
        }
        self.order.truncate(ORDER_LIMIT);
    }

    pub(crate) fn restore_layouts(&mut self, saved: &Value) {
        self.collapsed = false;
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
        self.edge_peek.is_some()
            || self.placement_due.is_some()
            || self.expand_pending.is_some()
            || self.companions.pending()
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
    connector: Option<&'static str>,
    pinned: bool,
}

pub(super) fn island<'a>(s: &'a State, id: &str) -> Option<&'a Value> {
    if id.is_empty() || matches!(id, BOT | COLLAB | SPACE | USAGE) {
        return None;
    }
    s.islands
        .iter()
        .find(|i| i["id"] == id)
        .or_else(|| s.replies.pin(id))
}

fn bookmark<'a>(s: &State, item: &'a Value) -> Option<Bookmark<'a>> {
    let id = item["id"].as_str()?;
    if id.is_empty()
        || matches!(id, BOT | COLLAB | SPACE | USAGE)
        || !connector_widget::visible(s, item)
    {
        return None;
    }
    let name = connector_widget::name(item)
        .filter(|n| !n.trim().is_empty())
        .or_else(|| dockable(item).then(|| tr("挂件")))?;
    Some(Bookmark {
        id,
        name,
        emoji: item["emoji"].as_str().unwrap_or(""),
        mail: item["kind"] == "mail",
        connector: connector_widget::kind(item),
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

fn items_unsorted(s: &State, exclude_pinned: bool) -> Vec<Bookmark<'_>> {
    let mut rows: Vec<_> = [BOT, COLLAB, SPACE]
        .into_iter()
        .chain(
            (!narrow(s) && visible_pane(s, USAGE) && !sidebar::on_bar(s, USAGE)).then_some(USAGE),
        )
        .filter(|id| !exclude_pinned || (!pinned_space(s, id) && !pinned_usage(s, id)))
        .filter_map(|id| pane_bookmark(s, id))
        .chain(
            s.islands
                .iter()
                .chain(&s.replies.pins)
                .filter_map(|i| bookmark(s, i)),
        )
        .collect();
    let mut mail = rows.iter_mut().filter(|r| r.mail);
    if let Some(one) = mail.next()
        && mail.next().is_none()
        && one.name.contains('@')
    {
        one.name = tr("邮件");
    }
    rows
}

fn sort_by_order(s: &State, rows: &mut [Bookmark<'_>]) {
    let rank: HashMap<&str, usize> = s
        .island_dock
        .order
        .iter()
        .enumerate()
        .map(|(i, id)| (id.as_str(), i))
        .collect();
    rows.sort_by_key(|item| {
        (
            !item.pinned,
            rank.get(item.id).copied().unwrap_or(usize::MAX),
        )
    });
}

#[cfg(test)]
fn items(s: &State) -> Vec<Bookmark<'_>> {
    let mut rows = items_unsorted(s, false);
    sort_by_order(s, &mut rows);
    rows
}

struct RailSnapshot<'a> {
    columns: Vec<Vec<&'a str>>,
    groups: Vec<Vec<Bookmark<'a>>>,
    group_by_id: HashMap<&'a str, (&'static str, usize)>,
}

impl<'a> RailSnapshot<'a> {
    fn build(s: &'a State) -> Self {
        let (columns, groups, stacks) = (
            columns(s),
            glance::sort_groups(s),
            &s.island_dock.glance.saved.stacks,
        );
        let mut group_by_id = HashMap::new();
        if !stacks.is_empty() {
            for (idx, g) in groups.iter().enumerate() {
                if g.len() > 1
                    && let Some(k) = glance::family(s, &g[0]).filter(|k| stacks.contains(*k))
                {
                    for b in g {
                        group_by_id.insert(b.id, (k, idx));
                    }
                }
            }
        }
        Self {
            columns,
            groups,
            group_by_id,
        }
    }

    fn is_open(&self, id: &str) -> bool {
        self.columns.iter().any(|c| c.contains(&id))
    }
    fn group(&self, id: &str) -> Option<&'static str> {
        self.group_by_id.get(id).map(|&(k, _)| k)
    }
    fn members(&self, id: &str) -> &[Bookmark<'a>] {
        self.group_by_id
            .get(id)
            .map_or(&[], |&(_, i)| self.groups[i].as_slice())
    }

    fn visible_leaders(&self, narrow: bool) -> Vec<&Bookmark<'a>> {
        let hide_bot = narrow || self.is_open(BOT);
        self.groups
            .iter()
            .filter_map(|g| g.first())
            .filter(|b| !hide_bot || b.id != BOT)
            .collect()
    }
}

pub(super) fn measure(s: &State, width: f32, height: f32, top: f32, narrow: bool) {
    let dock = &s.island_dock;
    let pv = dock.pulling.as_ref().map(|p| &p.preview);
    let mut panel = pv.and_then(|p| p.panel).unwrap_or(dock.panel);
    if super::quota::PHONE && !narrow {
        // Ignore a top gap saved by the desktop without overwriting its layout.
        panel.top = top;
    }
    let space = Space::measured(
        width,
        height,
        top,
        narrow,
        panel,
        pv.and_then(|p| p.second).or(dock.layout.second),
    );
    dock.space.set(space);
}

pub(super) fn rail_width(s: &State) -> f32 {
    s.island_dock.space.get().rail
}

pub(super) fn visible_pane(s: &State, id: &str) -> bool {
    matches!(id, BOT | COLLAB | SPACE)
        || (id == USAGE && !super::quota::PHONE)
        || island(s, id).is_some_and(|i| dockable(i) && connector_widget::visible(s, i))
}

fn columns(s: &State) -> Vec<Vec<&str>> {
    let space = s.island_dock.space.get();
    if (space.narrow && s.selected.is_some()) || (!space.narrow && s.island_dock.collapsed) {
        return Vec::new();
    }
    let mut cols = s.island_dock.layout.shown(
        space,
        |id| {
            s.island_dock.window(id).is_none()
                && !(space.narrow && id == USAGE)
                && visible_pane(s, id)
                && s.replies.preview.as_ref().is_none_or(|p| p["id"] != id)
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
    if cols.is_empty() && (space.narrow || !s.ready) && !detached(s, BOT) {
        cols.push(vec![BOT]);
    }
    if !space.narrow && s.stage.open.is_some() && !s.popouts.has_stage() {
        let right = space.panel.right
            + if cols.len() > 1 {
                PANEL_GAP + space.secondary
            } else {
                0.
            };
        if space.width - right - space.rail - PANEL_GAP - super::card_window::MARGIN
            < super::stage::DEFAULT_SIZE[0]
        {
            cols.clear();
        }
    }
    cols
}

pub fn narrow(s: &State) -> bool {
    s.island_dock.space.get().narrow
}

pub(super) fn on_bots_tab(s: &State) -> bool {
    columns(s)
        .into_iter()
        .flatten()
        .next()
        .is_none_or(|id| id == BOT)
}

pub fn window_width(s: &State) -> f32 {
    s.popouts
        .width
        .get()
        .unwrap_or_else(|| s.island_dock.space.get().width)
}

pub(super) fn width(s: &State) -> f32 {
    width_for(s.island_dock.space.get(), &columns(s))
}

fn width_for(space: Space, cols: &[Vec<&str>]) -> f32 {
    match cols.len() {
        0 => 0.0,
        1 => space.primary,
        _ => space.primary + PANEL_GAP + space.secondary,
    }
}

pub(super) fn geometry(s: &State) -> PanelBox {
    geometry_for(s.island_dock.space.get(), &columns(s))
}

fn geometry_for(space: Space, cols: &[Vec<&str>]) -> PanelBox {
    let mut b = space.panel;
    if cols.iter().map(Vec::len).sum::<usize>() > 1 {
        b.bottom = PANEL_FLOOR;
    }
    b
}

pub(super) fn grips(s: &State, k: &Kit) -> Vec<El> {
    let (cols, space) = (columns(s), s.island_dock.space.get());
    let typing = super::conversation::typing(s, super::quota::PHONE);
    resize::grips(
        s,
        k,
        space,
        geometry_for(space, &cols),
        &positioned(s, &cols),
    )
    .into_iter()
    .map(|g| g.preserve_focus_on_press(typing))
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

fn positioned<'a>(s: &State, cols: &[Vec<&'a str>]) -> Vec<Vec<Pane<'a>>> {
    let (dock, space) = (&s.island_dock, s.island_dock.space.get());
    let box_ = geometry_for(space, cols);
    let joined = cols.iter().map(Vec::len).sum::<usize>() > 1;
    let pv = dock.pulling.as_ref().map(|p| &p.preview.heights);
    cols.iter()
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
                joined.then(|| {
                    pv.and_then(|v| v.iter().find_map(|(k, h)| (k == id).then_some(*h)))
                        .or_else(|| dock.layout.heights.get(id).copied())
                })?
            });
            ids.iter()
                .zip(heights)
                .map(|(id, h)| {
                    let pane = Pane {
                        id,
                        box_: PanelBox {
                            left,
                            right,
                            top,
                            bottom: space.height - top - h,
                        },
                    };
                    top += h + PANEL_GAP;
                    pane
                })
                .collect()
        })
        .collect()
}

fn widget_pane(s: &State, k: &Kit, id: &str, size: [f32; 2]) -> El {
    match id {
        USAGE => panels::usage::widget(s, k, size),
        COLLAB => sidebar::rooms(s, k, narrow(s) && !detached(s, id), size[0]),
        SPACE => super::space::pane(s, k),
        _ if island(s, id).is_some_and(|i| i["kind"] == "mail") => {
            super::mail::widget(s, k, id, size)
        }
        _ => super::content::widget(s, k, id, size),
    }
}

pub(super) fn panels(s: &State, k: &Kit, narrow: bool, phone_size: [f32; 2]) -> Option<El> {
    let snap = RailSnapshot::build(s);
    if snap.columns.is_empty() {
        return None;
    }
    let space = s.island_dock.space.get();
    let sizes = (!narrow).then(|| positioned(s, &snap.columns));
    let mut dock = row().key("island-dock").gap(PANEL_GAP).h_full().min_h(0.0);
    for (index, column) in snap.columns.iter().enumerate() {
        let w = if narrow {
            phone_size[0]
        } else if index == 0 {
            space.primary
        } else {
            space.secondary
        };
        let mut lane = col()
            .key(format!("island-column-{index}"))
            .transition(Transition::none())
            .w(w)
            .h_full()
            .min_h(0.0)
            .gap(PANEL_GAP);
        if narrow {
            lane = lane.frame_motion(rune::Spring::NONE);
        }
        for (at, &id) in column.iter().enumerate() {
            let glass = 64 + (32 * index + at) as u32;
            let h = sizes.as_ref().map(|v| v[index][at].height(space));
            let pane = if id == BOT {
                super::sidebar(s, k, narrow, w)
            } else {
                let content = widget_pane(s, k, id, [w, h.unwrap_or(space.height)]);
                if glance::expanding(s, id) {
                    let face = theme::surface(col(), s, k, glass)
                        .w_full()
                        .h_full()
                        .min_h(0.0);
                    glance::flight(s, id, face, content, h.unwrap_or(phone_size[1]), false)
                } else {
                    theme::surface(content, s, k, glass)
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
            let cell = match h {
                Some(h) => cell.h(h).child(pane),
                None => cell.grow(1.0).child(pane.instant_entrances()).transition(
                    super::motion::page_enter(if id == BOT { -12.0 } else { 12.0 }, 0.0),
                ),
            };
            let cell = if glance::expanding(s, id) {
                cell.transition(Transition::none())
            } else {
                cell
            };
            lane = lane.child(gesture::lift(
                s,
                id,
                false,
                cell.children(return_origin(s, id, false, Some(&snap))),
            ));
        }
        dock = dock.child(lane);
    }
    Some(dock)
}

fn focus_left(s: &mut State, id: &str, tx: &mut rune::Tx) {
    if tx.text_focused()
        || tx.focus_within("composer-input")
        || columns(s).into_iter().flatten().any(|v| v == id)
    {
        return;
    }
    let chat = narrow(s) && s.selected.is_some();
    if !tx.focus_visible() || (chat && id == BOT) {
        tx.blur();
        return;
    }
    let bare = if chat {
        !glance::shown(s)
    } else if narrow(s) {
        on_bots_tab(s)
    } else {
        s.island_dock.collapsed || !visible_pane(s, id)
    };
    tx.focus(
        if bare {
            glance::way_in(s).to_owned()
        } else {
            glance::bookmark_key(s, id)
        },
        true,
    );
}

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
            (island(s, id)?["kind"] == "mail")
                .then(|| super::mail::html_request(s, id))
                .flatten()
                .map(|r| (id.into(), r))
        })
        .collect()
}

#[cfg(any(test, feature = "fixtures"))]
pub(crate) fn fixture_show(s: &mut State, id: &str) {
    show(s, id);
}

pub(super) fn show_space(s: &mut State) {
    show(s, SPACE);
    if narrow(s) {
        super::stage::close(s);
        s.deselect_bot();
    }
}

pub(super) fn detached(s: &State, id: &str) -> bool {
    s.island_dock.window(id).is_some() && windows::allowed(s, id)
}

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
    s.island_dock.window(id).map_or(main_visible, |w| {
        !w.is_closed() && w.is_minimized() != Some(true)
    })
}

pub(crate) fn usage_widget_shown(s: &State) -> bool {
    usage_present(s) && showing_body(s, USAGE, true)
}

pub(crate) fn usage_present(s: &State) -> bool {
    detached(s, USAGE)
        || ((s.fixture || crate::desktop::shown()) && columns(s).iter().any(|c| c.contains(&USAGE)))
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) fn release_usage_edge(s: &mut State, screen: (i32, i32), scale: f32, tx: &mut rune::Tx) {
    if !s.ready || !s.usage_edge || usage_present(s) {
        return;
    }
    let point = windows::desktop_point(screen, scale);
    if crate::desktop::shown()
        && windows::dock_requested(s, false, point, crate::desktop::main_placement)
    {
        s.usage_edge = false;
        if sidebar::on_bar(s, USAGE) {
            s.island_dock.layout.remove(USAGE);
        } else {
            show(s, USAGE);
        }
        sync(s);
        tx.animated();
    }
}

pub(in crate::view) fn set_usage_edge(s: &mut State, enabled: bool) {
    s.usage_edge = enabled;
    if enabled {
        windows::remove(s, USAGE);
        s.island_dock.layout.remove(USAGE);
        sync(s);
    }
}

pub(crate) fn is_shown(s: &State, id: &str) -> bool {
    detached(s, id) || columns(s).iter().any(|c| c.contains(&id))
}

pub(super) fn open_new_widget(s: &mut State) {
    close_popup(s);
    s.error = None;
    s.island_dock.input = TextEdit::new("");
    s.island_dock.input.focused = !narrow(s);
    s.island_dock.popup = Some(Popup::Add);
    if s.hooks.session().is_team_admin(s) {
        s.dispatch(Action::ReadPanel(panels::connections::TEAM.into()));
    }
}

pub(super) fn minimize(s: &mut State, id: &str) {
    windows::remove(s, id);
    if id == COLLAB {
        s.collaboration_filter = None;
    } else if id == SPACE {
        super::space::leave_selection(s);
    } else if island(s, id).is_some_and(|i| i["kind"] == "mail") {
        s.mail.activate(Some(id.to_owned()));
        s.mail.settings_page = false;
        s.mail.hide();
    }
    let space = s.island_dock.space.get();
    if !space.narrow {
        s.island_dock.layout.remove(id);
    } else if is_shown(s, id) {
        s.island_dock.layout.show(BOT, space);
    }
    s.island_dock.feedback.remove(id);
    s.island_dock.gave_way = None;
    glance::fold(s, id);
}

fn popup_open(s: &State) -> bool {
    popout::menu_open(s, MENU) || dialog_size(s).is_some()
}

pub(crate) fn covers_content(s: &State) -> bool {
    popup_open(s)
        || s.island_dock.pulling.is_some()
        || s.island_dock.carry.is_some()
        || super::content::pending_link(s).is_some()
        || s.context_menu.is_some()
        || super::context_menu::is_standard_open(s)
        || super::update::news_visible(s)
}

pub(super) use gesture::{answer_handle, ends_drag as ends_answer_drag};

fn drag_header(s: &State, header: El, id: &str) -> El {
    if detached(s, id) {
        return windows::drag_header(header, id);
    }
    let header = if !narrow(s) && windows::allowed(s, id) {
        let (target, session) = (id.to_owned(), s.backend_session);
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
    let mut k = k.clone();
    k.c.bg_accent = theme::accent_line(&k, k.c.bg_accent);
    gesture::indicator(s, &k)
}

fn dockable(item: &Value) -> bool {
    item["kind"] == "mail"
        || item["kind"] == "reply"
        || super::widget::is_widget(item)
        || connector_widget::kind(item).is_some()
}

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

fn chat_target(s: &State, point: [f32; 2], right: f32) -> Option<[f32; 4]> {
    let sp = s.island_dock.space.get();
    let rect = [
        right + PANEL_GAP,
        10.0,
        sp.width - right - PANEL_GAP - 10.0,
        sp.height - 20.0,
    ];
    (gesture::contains(rect, point) && !super::stage::covers(s, point)).then_some(rect)
}

pub fn over_chat(s: &State, point: [f32; 2]) -> bool {
    chat_target(s, point, s.island_dock.space.get().panel.left + width(s)).is_some()
}

pub(super) fn phone_drop_rect(s: &State) -> [f32; 4] {
    let sp = s.island_dock.space.get();
    [10.0, sp.height - 64.0, (sp.width - 20.0).max(0.0), 56.0]
}

pub(super) fn over_drop_target(s: &State, point: [f32; 2]) -> bool {
    if narrow(s) {
        gesture::contains(phone_drop_rect(s), point)
    } else {
        over_chat(s, point)
    }
}

pub(super) fn mail_at(s: &State, point: [f32; 2]) -> Option<&str> {
    if s.panel.is_some() || narrow(s) || covers_content(s) || super::stage::covers(s, point) {
        return None;
    }
    let sp = s.island_dock.space.get();
    positioned(s, &columns(s))
        .into_iter()
        .flatten()
        .find_map(|p| {
            let r = [p.box_.left, p.box_.top, p.box_.width(), p.height(sp)];
            (gesture::contains(r, point) && island(s, p.id).is_some_and(|i| i["kind"] == "mail"))
                .then_some(p.id)
        })
}

pub(crate) fn clip_content(s: &State, id: &str, rect: [f32; 4]) -> [f32; 4] {
    let lanes = positioned(s, &columns(s));
    let Some(p) = lanes.iter().flatten().find(|p| p.id == id) else {
        return [0.0; 4];
    };
    let z = theme::zoom(s);
    let (l, t) = (rect[0].max(p.box_.left * z), rect[1].max(p.box_.top * z));
    let r = (rect[0] + rect[2]).min(p.box_.right * z);
    let b = (rect[1] + rect[3]).min((s.island_dock.space.get().height - p.box_.bottom) * z);
    [l, t, (r - l).max(0.0), (b - t).max(0.0)]
}

fn free_hidden_slots(s: &mut State) {
    let (pins, dock) = (&s.replies.pins, &mut s.island_dock);
    dock.layout.retain(|id| {
        !dock.windows.contains_key(id)
            && (!id.starts_with("reply-") || pins.iter().any(|p| p["id"] == id))
    });
}

fn reveal(s: &mut State, id: &str) {
    let space = s.island_dock.space.get();
    if space.narrow {
        s.island_dock.layout.show(id, space);
        return;
    }
    s.island_dock.collapsed = false;
    let mut gone = shown_ids(s);
    let hidden = !is_shown(s, id);
    let dock = &mut s.island_dock;
    let present = dock.layout.columns.iter().flatten().any(|open| open == id);
    if space.beside == 0 {
        dock.glance.saved.front = Some(id.into());
    }
    let highest = dock.visits.values().copied().max().unwrap_or_default();
    let visits = dock.visits.entry(id.to_owned()).or_default();
    *visits = if hidden && (present || space.beside == 0) {
        highest
    } else {
        *visits
    }
    .saturating_add(1);
    if !present {
        free_hidden_slots(s);
    }
    s.island_dock.layout.show(id, space);
    if s.stage.open.is_some() && !s.popouts.has_stage() && columns(s).is_empty() {
        super::stage::close(s);
    }
    let shown = shown_ids(s);
    gone.retain(|open| !shown.contains(open));
    if !gone.is_empty() {
        s.island_dock.gave_way = Some((gone, std::time::Instant::now() + Duration::from_secs(2)));
    }
}

pub(crate) fn open_mail(s: &mut State, id: &str) {
    open_mail_at(s, id, None);
}

fn open_mail_at(s: &mut State, id: &str, saved: Option<(String, crate::mail_operations::Filter)>) {
    if !island(s, id).is_some_and(|i| i["kind"] == "mail") {
        return;
    }
    close_popup(s);
    if s.mail.current.as_deref() != Some(id) {
        s.mail.cancel_assistant();
    }
    s.mail.activate(Some(id.to_owned()));
    s.mail.settings_page = false;
    if let Some((folder, filter)) = saved {
        s.mail.open_filter(folder, filter);
    } else if !s.mail.busy_for(id) {
        s.mail.open(id.to_owned());
    }
    if focus_detached(s, id) {
        return;
    }
    reveal(s, id);
    if narrow(s) {
        s.deselect_bot();
    }
}

pub(super) fn show_bots(s: &mut State) {
    show(s, BOT)
}

pub(super) fn show_widgets(s: &mut State) {
    if !on_bots_tab(s) {
        return;
    }
    if !detached(s, COLLAB) && sidebar::collaboration_has_news(s) {
        show(s, COLLAB);
        if !on_bots_tab(s) {
            return;
        }
    }
    let mut rows = items_unsorted(s, false);
    sort_by_order(s, &mut rows);
    let ids: Vec<_> = rows
        .into_iter()
        .map(|i| i.id.to_owned())
        .filter(|id| !matches!(id.as_str(), BOT | COLLAB | SPACE | USAGE) && !detached(s, id))
        .collect();
    for id in ids {
        show(s, &id);
        if is_shown(s, &id) {
            return;
        }
    }
    show(s, COLLAB);
    if !s.bots.iter().any(sidebar::listed_room) {
        open_new_widget(s);
    }
}

fn focus_detached(s: &mut State, id: &str) -> bool {
    let Some(w) = s
        .island_dock
        .window(id)
        .filter(|w| !w.is_closed() && windows::allowed(s, id))
    else {
        return false;
    };
    if s.island_dock.windows[id].compact() {
        s.island_dock.expand_pending = Some(w.key().to_owned());
    } else {
        w.focus();
    }
    true
}

pub(crate) fn show(s: &mut State, id: &str) {
    if id == USAGE {
        if (narrow(s) || !visible_pane(s, id)) && !detached(s, id) {
            return s.open_usage();
        }
        if s.panel.as_deref() == Some("usage") {
            s.panel = None;
        }
        panels::usage::open_widget(s);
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
        return reveal(s, id);
    }
    let Some(item) = island(s, id).filter(|i| connector_widget::visible(s, i)) else {
        return;
    };
    if item["kind"] == "mail" {
        open_mail(s, id);
    } else if connector_widget::kind(item).is_some()
        || item["kind"] == "reply"
        || super::widget::is_widget(item)
    {
        let is_conn = connector_widget::kind(item).is_some();
        reveal(s, id);
        if narrow(s) && s.selected.is_some() {
            s.deselect_bot();
        }
        if is_conn {
            connector_widget::read(s);
        }
    }
}

pub(crate) fn sync(s: &mut State) {
    let narrow = narrow(s);
    if s.bots_loaded && !s.snapshot_preview && s.ready {
        for id in s.replies.retain_access(&s.bots) {
            if !narrow {
                s.island_dock.layout.remove(&id);
            }
        }
    }
    if let Some((id, _)) = &s.replies.failed
        && !s.replies.pins.iter().any(|p| p["id"] == id.as_str())
    {
        s.replies.failed = None;
    }
    windows::sync(s);
    let islands = || s.islands.iter().chain(&s.replies.pins);
    if !narrow {
        s.island_dock.layout.retain(|id| {
            matches!(id, BOT | COLLAB | SPACE | USAGE)
                || (id.starts_with("reply-") && !islands().any(|i| i["id"] == id))
                || islands().any(|i| i["id"] == id && dockable(i))
        });
    }
    let exists =
        |id: &str| matches!(id, BOT | COLLAB | SPACE | USAGE) || islands().any(|i| i["id"] == id);
    s.island_dock.visits.retain(|id, _| exists(id));
    s.island_dock.fresh.retain(|id| exists(id));
    s.island_dock.drag_rects.retain(|id, _| exists(id));
    if matches!(&s.island_dock.popup, Some(Popup::Bookmark { id, menu, .. }) if
        (!exists(id) && glance::link(s, id).is_none())
        || (*menu != Menu::Actions && glance::saved_name(s, id).is_none() && island(s, id).is_none_or(connector_widget::read_only)))
    {
        close_popup(s);
    }
    if let Some(kind) = s.connector_widgets.adding.clone()
        && let Some(id) = s
            .islands
            .iter()
            .find(|i| i["kind"] == kind.as_str())
            .and_then(|i| i["id"].as_str())
            .map(str::to_owned)
    {
        s.connector_widgets.adding = None;
        if covers_content(s) {
            s.island_dock.fresh.insert(id);
        } else {
            show(s, &id);
        }
    }
    connector_widget::read(s);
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
        for id in shown
            .into_iter()
            .filter(|id| {
                island(s, id).is_some_and(|i| i["kind"] == "mail")
                    && s.mail
                        .boxes
                        .get(id)
                        .is_none_or(|b| b.status.is_none() || b.needs_refresh)
                    && !s.mail.busy_for(id)
                    && s.mail.ui_for(id).is_none_or(|ui| ui.error.is_none())
            })
            .take(8usize.saturating_sub(s.mail.actions.len()))
            .collect::<Vec<_>>()
        {
            s.mail.ui_mut(&id).settings_page = false;
            s.mail.open_for(&id);
        }
    }
}

pub(crate) fn saved(before: &[Value], after: &[Value]) -> Vec<String> {
    after
        .iter()
        .filter(|i| {
            super::widget::is_widget(i)
                && !before
                    .iter()
                    .any(|o| o["id"] == i["id"] && o["version"] == i["version"])
        })
        .filter_map(|i| i["id"].as_str().map(str::to_owned))
        .collect()
}

pub(crate) fn open_saved(s: &mut State, id: &str) {
    let bot = island(s, id).and_then(|i| i["bot_id"].as_str());
    if bot.is_none() || bot != s.selected.as_deref() {
        return;
    }
    let sp = s.island_dock.space.get();
    let room = sp.beside > 0
        && (!s.chat_side
            || super::chat_side::fits_beside_chat(
                sp.width,
                sp.panel.right + PANEL_GAP + sp.secondary,
                super::chat_side::width(s),
            ));
    if room
        && !s.island_dock.collapsed
        && !popout::covers_main(s)
        && !covers_content(s)
        && !is_shown(s, id)
    {
        show(s, id);
    }
}

pub(crate) fn mark_saved(s: &mut State, saved: Vec<String>) {
    s.island_dock.fresh.extend(saved);
    forget_seen(s);
}

fn forget_seen(s: &mut State) -> bool {
    let mut fresh = std::mem::take(&mut s.island_dock.fresh);
    let n = fresh.len();
    fresh.retain(|id| !is_shown(s, id) || !showing_body(s, id, true));
    let changed = fresh.len() < n;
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
    s.island_dock.companions = Default::default();
    let d = &mut s.island_dock;
    (d.pulling, d.carry, d.flyout, d.collapsed) = (None, None, None, false);
    d.feedback.clear();
    d.layouts.clear();
    d.glance = Default::default();
    *d.caches.borrow_mut() = Default::default();
}

fn manage(s: &mut State, id: &str) {
    if island(s, id).is_some()
        || glance::link(s, id).is_some()
        || matches!(id, USAGE | COLLAB)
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

pub(crate) const MENU: &str = "island-menu";

pub(super) fn open_menu(s: &mut State, id: &str, at: Option<rune::PointerPress>) {
    manage(s, id);
    if s.island_dock.popup.is_some() {
        s.panel = Some(MENU.into());
        s.menu_at = at.map(|p| [p.x, p.y]);
    }
}

pub(super) fn header(key: &str) -> El {
    row()
        .key(key)
        .w_full()
        .min_h(36.)
        .center_y()
        .gap(2.)
        .pl(12.)
        .pr(4.)
        .pt(4.)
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
    detached(s, id) || island(s, id).is_some_and(|i| !connector_widget::read_only(i))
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
    let (desktop, size, has_menu) = (detached(s, id), key_size(s, id), has_header_menu(s, id));
    if desktop || !narrow(s) {
        let inset = crate::theme::glass_radius(s) - crate::theme::radius::MD;
        head = head.pr(inset).pt(inset);
    }
    if has_menu || (!narrow(s) && windows::allowed(s, id)) {
        let target = id.to_owned();
        head = head.on_secondary_press(move |s: &mut State, at, _| {
            open_header_menu(s, &target);
            s.menu_at = Some([at.x, at.y]);
        });
    }
    if has_menu || extra_chrome.is_some() {
        let p = s.panel.as_deref();
        let keep = narrow(s)
            || (p == Some(MENU) && menu_widget(s) == Some(id))
            || (matches!(
                p,
                Some(connector_widget::MENU | connector_widget::TEAM_MENU)
            ) && connector_widget::menu_widget(s) == Some(id))
            || (id == BOT && p == Some("bot-add"))
            || (id == SPACE && p == Some(super::space::ADD));
        let mut chrome = row()
            .key(format!("island-chrome-{id}"))
            .center_y()
            .gap(2.)
            .group_opacity(if keep { 1.0 } else { 0.0 }, 1.0)
            .group_focus_within(header_key)
            .children(extra_chrome);
        if has_menu {
            let (key, target) = (more_anchor(id), id.to_owned());
            s.motion.mark_mounted_anchor(&key);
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
        && matches!(&s.island_dock.popup, Some(Popup::Bookmark { id: o, menu: Menu::Actions, from_header: true, .. }) if o == id)
    {
        (s.panel, s.menu_at) = (None, None);
        return close_popup(s);
    }
    if island(s, id).is_some() || detached(s, id) {
        close_popup(s);
        s.error = None;
        s.island_dock.popup = Some(Popup::Bookmark {
            id: id.into(),
            session: s.backend_session,
            menu: Menu::Actions,
            from_header: true,
        });
        (s.panel, s.menu_at) = (Some(MENU.into()), None);
    }
}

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
    s.island_dock.window(id).map(rune::WindowHandle::key)
}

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

pub(super) fn close_and(f: impl Fn(&mut State) + 'static) -> impl Fn(&mut State) + 'static {
    move |s| {
        panels::close(s);
        close_popup(s);
        f(s);
    }
}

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
    let (from_header, desktop, stack) = (
        *from_header,
        *from_header && detached(s, id),
        glance::stack_menu(s, id),
    );
    let mut window = super::menu::Menu::new(256.);
    if desktop {
        if has_status(s, id) {
            let is_island = s
                .island_dock
                .windows
                .get(id)
                .is_some_and(windows::WidgetWindow::is_island);
            window = window.item_tx(
                "widget-island",
                tr(if is_island {
                    "展开窗口"
                } else {
                    "缩为灵动岛"
                }),
                windows::show_island,
            );
        }
        window = window.item_tx("widget-dock", tr("放回侧边栏"), windows::dock_current);
    } else if !narrow(s) && !detached(s, id) && windows::allowed(s, id) {
        let (target, session) = (id.clone(), s.backend_session);
        window = window.item_tx(
            "island-popout",
            tr("新窗口打开"),
            move |s: &mut State, tx| {
                if s.backend_session != session {
                    return;
                }
                let kb = tx.focus_visible();
                panels::close(s);
                windows::open(s, &target, tx);
                if kb {
                    tx.focus(glance::bookmark_key(s, &target), true);
                }
            },
        );
    } else if detached(s, id) {
        let target = id.clone();
        window = window.item(
            "widget-dock",
            tr("放回侧边栏"),
            close_and(move |s| windows::dock(s, &target)),
        );
    }
    let layouts = |list: super::menu::Menu| {
        if narrow(s) || from_header {
            return list;
        }
        let mut g = super::menu::Menu::new(256.).item(
            "island-layouts",
            tr("挂件布局"),
            close_and(open_layouts),
        );
        if !s.island_dock.collapsed {
            g = g.item(
                "island-collapse-all",
                tr("收起全部挂件"),
                close_and(|s| {
                    collapse(s);
                    sync(s);
                }),
            );
        }
        list.group(g)
    };
    if from_header && matches!(id.as_str(), BOT | COLLAB | SPACE | USAGE) {
        return None;
    }
    if matches!(id.as_str(), BOT | COLLAB) {
        return Some(layouts(
            glance::menu_reorder(s, id, super::menu::Menu::new(256.)).group(window),
        ));
    }
    if stack || matches!(id.as_str(), USAGE | SPACE) || glance::link(s, id).is_some() {
        let list = glance::menu(s, id, super::menu::Menu::new(256.));
        return Some(layouts(if stack { list } else { list.group(window) }));
    }
    let item = island(s, id)?;
    let (blocked, pinned, mail, reply, page) = (
        s.busy || !s.ready,
        item["pinned"] == true,
        item["kind"] == "mail",
        item["kind"] == "reply",
        item["kind"].is_null(),
    );
    let pick = |f: fn(&mut State, &str)| {
        let id = id.clone();
        move |s: &mut State| {
            (s.panel, s.menu_at) = (None, None);
            f(s, &id);
        }
    };
    let act = |m: super::menu::Menu, k, lbl, f: fn(&mut State, &str)| {
        m.item(k, tr(lbl), pick(f)).disabled(blocked)
    };
    let mut list = super::menu::Menu::new(368.);
    if from_header && let Some(kind) = connector_widget::kind(item) {
        list = list
            .item(
                format!("island-refresh-{id}"),
                tr("刷新"),
                close_and(move |s| connector_widget::manual_refresh(s, kind)),
            )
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
    if !from_header || (!desktop && narrow(s)) {
        list = glance::menu(s, id, list);
    }
    if connector_widget::read_only(item) {
        return Some(layouts(list.group(window)));
    }
    if from_header
        && let Some(kind) = connector_widget::kind(item)
        && connector_widget::app(kind) == "github"
    {
        list = list
            .item(
                format!("island-repositories-{id}"),
                tr("选择仓库"),
                close_and(move |s| connector_widget::open_menu(s, kind)),
            )
            .trailing(&icons::CHEVRON_RIGHT)
            .disabled(!s.ready);
    }
    if page {
        list = act(list, "island-ask", "让 Bot 修改", open_ask);
    }
    let settings = act(
        act(
            act(
                super::menu::Menu::new(368.),
                "island-rename",
                "重命名",
                |s, id| edit(s, id, Menu::Rename),
            ),
            "island-icon",
            "更换图标",
            |s, id| edit(s, id, Menu::Icon),
        ),
        "island-pin",
        if pinned { "取消置顶" } else { "置顶" },
        |s, id| {
            let p = island(s, id).is_some_and(|i| i["pinned"] == true);
            mutate(
                s,
                id,
                Menu::Actions,
                Action::EditIsland {
                    id: id.into(),
                    changes: serde_json::json!({"pinned": !p}),
                },
            );
            close_popup(s);
        },
    );
    list = layouts(list.group(settings).group(window));
    if mail && from_header {
        list = super::mail::header_menu(s, id, list);
    }
    list = list.sep();
    if page {
        list = act(list, "island-clear", "清空内容", |s, id| {
            edit(s, id, Menu::Clear)
        });
    }
    list = list.item(
        "island-delete",
        tr(if reply { "取消固定" } else { "删除" }),
        pick(|s, id| {
            if island(s, id).is_some_and(|i| i["kind"] == "mail") {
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
    Some(list.disabled(blocked || (mail && (s.mail.busy_for(id) || s.mail.session.is_none()))))
}

fn pinned_space(s: &State, id: &str) -> bool {
    id == SPACE && !narrow(s) && sidebar::on_bar(s, SPACE)
}
fn pinned_usage(s: &State, id: &str) -> bool {
    id == USAGE && !narrow(s) && sidebar::on_bar(s, USAGE)
}

fn sort_to(s: &State, id: &str, offset: isize) -> Option<(String, bool)> {
    let snap = RailSnapshot::build(s);
    let visible = snap.visible_leaders(narrow(s));
    let from = visible.iter().position(|i| i.id == id)?;
    let to = from.saturating_add_signed(offset).min(visible.len() - 1);
    (to != from && visible[from].pinned == visible[to].pinned)
        .then(|| (visible[to].id.to_owned(), to > from))
}

fn move_bookmark(s: &mut State, id: &str, offset: isize) {
    let Some((target, _)) = sort_to(s, id, offset) else {
        return;
    };
    let mut groups = glance::sort_groups(s);
    let (Some(from), Some(to)) = (
        groups.iter().position(|g| g[0].id == id),
        groups.iter().position(|g| g[0].id == target),
    ) else {
        return;
    };
    let moved = groups.remove(from);
    groups.insert(to, moved);
    let mut rows: Vec<_> = groups.into_iter().flatten().collect();
    rows.sort_by_key(|item| !item.pinned);
    let mut order: Vec<_> = rows.into_iter().map(|i| i.id.to_owned()).collect();
    if pinned_space(s, SPACE) && !order.iter().any(|id| id == SPACE) {
        order.push(SPACE.into());
    }
    let on_rail = order.len();
    for old in &s.island_dock.order {
        if !order.iter().any(|id| id == old) {
            order.push(old.clone());
        }
    }
    // What is not on the rail never makes the order longer than every primary takes.
    order.truncate(on_rail.clamp(OLD_ORDER_LIMIT, ORDER_LIMIT));
    s.island_dock.order = order;
}

pub(super) fn heading_mark(s: &State, k: &Kit, id: &str) -> Option<El> {
    (!detached(s, id))
        .then(|| pane_bookmark(s, id).map(|i| bookmark_mark(s, k, &i, 16.0).mr(4.0).a11y_hidden()))
        .flatten()
}

fn bookmark_mark(s: &State, k: &Kit, item: &Bookmark<'_>, size: f32) -> El {
    let glyph = |icon| {
        rune::icon(icon, size)
            .color(k.c.icon_base)
            .group_color(k.c.text_accent)
    };
    match item.id {
        id if id == SPACE
            || matches!(
                glance::link(s, id).map(|l| &l.target),
                Some(glance::Destination::Folder { .. })
            ) =>
        {
            glyph(&panels::icons::FOLDER)
        }
        USAGE => panels::usage::widget_mark(s, k, size),
        _ if item.connector == Some("team-reports") => glyph(&icons::CHART_COLUMN),
        COLLAB => glyph(&icons::USERS),
        BOT => glyph(&panels::icons::BOT),
        _ if item.emoji.is_empty()
            && let Some(kind) = item.connector =>
        {
            panels::connections::brand_mark_sized(connector_widget::app(kind), size, k)
        }
        _ if item.emoji.is_empty() => glyph(if item.mail {
            &panels::icons::MAIL
        } else {
            &icons::LAYOUT_DASHBOARD
        }),
        _ => text(item.emoji)
            .font(font(k, size, 400.0))
            .color(k.c.text_muted),
    }
}

fn bookmark_initials<'a, 'b>(
    items: impl IntoIterator<Item = &'b Bookmark<'a>>,
) -> HashMap<&'a str, String>
where
    'a: 'b,
{
    let mut groups: Vec<_> = items
        .into_iter()
        .filter(|r| !matches!(r.id, BOT | COLLAB | SPACE | USAGE))
        .map(|item| {
            let icon = match item.emoji {
                "" if item.mail => "mail",
                "" => item
                    .connector
                    .map(connector_widget::app)
                    .unwrap_or("widget"),
                e => e,
            };
            let initial = item
                .name
                .chars()
                .find(|c| c.is_alphabetic())
                .map(|c| c.to_ascii_uppercase());
            (
                (icon, item.connector.map(connector_widget::team)),
                initial,
                item.name.as_str(),
                item.id,
            )
        })
        .collect();
    groups.sort_unstable();
    let mut marks = HashMap::new();
    for group in groups.chunk_by(|a, b| a.0 == b.0).filter(|g| g.len() > 1) {
        let mut n = 0;
        for peers in group.chunk_by(|a, b| a.1 == b.1) {
            for &(_, initial, _, id) in peers {
                let mark = match initial {
                    Some(c) if peers.len() == 1 => c.to_string(),
                    _ => {
                        n += 1;
                        n.to_string()
                    }
                };
                marks.insert(id, mark);
            }
        }
    }
    marks
}

fn desktop_mark(
    s: &State,
    k: &Kit,
    item: &Bookmark<'_>,
    size: f32,
    initial: Option<String>,
) -> (El, Option<El>) {
    let icon = || bookmark_mark(s, k, item, size).font(theme::ui(size, 400.0));
    let Some(letter) = initial else {
        return (icon(), None);
    };
    let placeholder = item.emoji.is_empty() && !item.mail && item.connector.is_none();
    let u = size / 15.0;
    let (side, sz, weight) = if placeholder {
        (16.0 * u, 11.0 * u, 600.0)
    } else {
        (12.0 * u, 9.5 * u, 650.0)
    };
    let sz = match letter.chars().count() {
        1 => sz,
        2 => sz - 1.5,
        d => side * 1.4 / d as f32,
    };
    let cue = el()
        .key("initial")
        .size(side, side)
        .center()
        .a11y_hidden()
        .child(
            text(letter)
                .font(theme::ui(sz, weight))
                .color(k.c.text_base)
                .group_color(k.c.text_accent),
        );
    if placeholder {
        (cue.radius(radius::XS).fill(k.c.text_base.alpha(0.08)), None)
    } else {
        // A team account already occupies the lower right corner.
        let x = if item.connector.is_some_and(connector_widget::team) {
            3.0
        } else {
            RAIL - side - 3.0
        };
        (
            icon(),
            Some(
                cue.absolute(x, STEP - side - 2.0)
                    .radius(radius::PILL)
                    .fill(theme::sheet(s, k)),
            ),
        )
    }
}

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

fn open_tab(key: El, k: &Kit) -> El {
    key.child(
        abs_el("open-tint", [0., 1., RAIL - 3., STEP - 2.])
            .corners([0., radius::MD, radius::MD, 0.])
            .fill(k.c.bg_accent.alpha(0.11))
            .paint_order(-1)
            .inert(),
    )
    .child(
        abs_el("open-pane", [0.0, 6.0, 3.0, 20.0])
            .corners([0., radius::PILL, radius::PILL, 0.])
            .fill(if k.is_increased_contrast() {
                k.c.border_focus
            } else {
                k.c.bg_accent
            })
            .inert(),
    )
}

pub(super) fn mark_open(s: &State, k: &Kit, key: El, id: &str) -> El {
    if (columns(s).iter().any(|c| c.contains(&id)) || glance::active(s, id))
        && glance::linked(s) != Some(id)
    {
        open_tab(key, k)
    } else {
        key
    }
}

fn expanded_tab(s: &State) -> Option<&str> {
    s.island_dock
        .flyout
        .as_deref()
        .or((s.usage.peek && s.panel.is_none()).then_some("usage-entry"))
}

fn return_key(s: &State, id: &str, snap: Option<&RailSnapshot<'_>>) -> String {
    let g = snap.map_or_else(|| glance::group(s, id), |sn| sn.group(id));
    format!(
        "return-{:?}-{}-{}",
        s.backend_session,
        g.is_some(),
        g.unwrap_or(id)
    )
}

fn return_origin(
    s: &State,
    id: &str,
    preview: bool,
    snap: Option<&RailSnapshot<'_>>,
) -> Option<El> {
    if s.motion.reduced_motion() || !glance::return_origin_visible_in(s, id, preview, snap) {
        return None;
    }
    Some(
        el().key(format!("return-from-{id}"))
            .size(28.0, 28.0)
            .pin(None, Some(8.0), Some(8.0), None)
            .inert()
            .a11y_hidden()
            .transition(Transition::none())
            .matched(return_key(s, id, snap))
            .matched_motion(rune::Anim::INSTANT),
    )
}

fn returning(s: &State, id: &str, mark: El, open: bool, snap: Option<&RailSnapshot<'_>>) -> El {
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
        .is_some_and(|p| p["kind"] == "mail" || connector_widget::kind(p).is_some())
    {
        mark.key(format!("return-slot-{id}"))
    } else {
        mark
    };
    mark.transition(Transition::none())
        .matched(return_key(s, id, snap))
        .matched_motion(rune::Curve::tween(
            0.34,
            rune::Easing::cubic(0.25, 0.74, 0.24, 1.0),
        ))
}

fn preview_allowed(s: &State, tx: &rune::Tx) -> bool {
    !tx.pressing() && !popout::covers_main(s) && !popup_open(s) && s.island_dock.carry.is_none()
}

pub(super) fn rail_key(
    s: &State,
    k: &Kit,
    key: &str,
    name: &str,
    mark: El,
    markers: impl IntoIterator<Item = El>,
) -> El {
    let shortcut = match key {
        "space-entry" => Some(SPACE),
        "usage-entry" => Some(USAGE),
        _ => None,
    };
    let mark = if let Some(id) = shortcut {
        returning(s, id, mark, is_shown(s, id) || glance::fixed(s, id), None)
    } else {
        mark
    };
    let active = expanded_tab(s);
    let expanded = active == Some(key) && (narrow(s) || !glance::shown(s));
    let style = font(k, 12.0, 500.0);
    let reach = if expanded {
        let space = s.island_dock.space.get();
        // At high UI zoom the minimum panel width can squeeze the chat column.
        let room = (space.width - space.panel.right - space.rail - BOUNCE).clamp(0., MAX_CAPTION);
        (measure_width(s, name, style).ceil() + 2.0 * LABEL_PAD).min(room)
    } else {
        0.0
    };
    let (rail, open, close, reduced) = (
        rail_width(s),
        Spring::from_motion(0.29, 0.4),
        Spring::from_motion(0.21, 0.08),
        s.motion.reduced_motion(),
    );
    let width = rail + reach;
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
    let joined = expanded && !s.island_dock.carry.as_ref().is_some_and(|d| d.moved);
    let slide = if reduced {
        Transition::none()
    } else {
        Transition::asymmetric(
            Transition::offset(-reach, 0.0),
            Transition::offset(-reach * theme::zoom(s), 0.0),
        )
        .fade_last(0.01)
        .springs(rune::SpringPair::new(open, close))
    };
    let join = if theme::system_opaque(s) {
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
        .child(
            abs_el("track", [join, 0.0, TAB_REACH + TAB_OVERLAP, STEP])
                .clip_x()
                .inert()
                .a11y_hidden()
                .children(joined.then(|| {
                    theme::tab_sheet(el().key("extension"), s, k)
                        .size(width - join, STEP)
                        .radius(theme::glass_radius(s))
                        .matched("island-shelf-tab")
                        .matched_in_place()
                        .matched_motion(TAB_GLIDE)
                        .transition(slide)
                })),
        )
        .child(
            abs_el("glyph", [0.0, 0.0, rail, STEP])
                .center()
                .child(
                    mark.group_scale(1.10)
                        .group_focus_within(key)
                        .group_motion(Spring::from_motion(0.19, 0.38), close),
                )
                .children(markers),
        )
        .child(
            row()
                .key("caption")
                .frame_motion(contents)
                .absolute(rail, 0.0)
                .size((reach - LABEL_PAD).max(0.0), STEP)
                .center_y()
                .clip_x()
                .children(expanded.then(|| {
                    let title = grow_text(name.to_owned(), style, k.c.text_base)
                        .key("title")
                        .ml(LABEL_PAD);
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
    let (hover, focus) = (key.to_owned(), key.to_owned());
    let button = row()
        .key(key.to_owned())
        .role("button")
        .focusable(true)
        .help_when_descendant_truncated("face/caption/title", name, None)
        .hover_group()
        .hover_delays(
            if glance::passing(s) {
                PASS_DWELL
            } else {
                TAB_DWELL
            },
            TAB_DWELL,
        )
        .on_hover_change(move |s: &mut State, inside, tx| {
            if inside {
                glance::rest(s, &hover, tx);
                s.island_dock.flyout = Some(hover.clone());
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
        .radius(radius::MD)
        .press(k.c.pressed)
        .child(face)
        .children(
            (shortcut.is_some() && glance::linked(s) == shortcut).then(|| linked_tab(k, rail)),
        );
    theme::focus_ring(
        k,
        super::icon_key::keeps_typing(button, super::quota::PHONE),
        radius::MD,
    )
}

pub(super) fn once(press: impl Fn(&mut State) + 'static) -> impl Fn(&mut State, &mut rune::Tx) {
    move |s, tx| {
        if !glance::second_press(s, tx) {
            press(s);
        }
    }
}

fn preview_gestures(key: El, id: &str, preview: fn(&mut State, &str)) -> El {
    let (hold, space) = (id.to_owned(), id.to_owned());
    key.on_long_press(move |s: &mut State, _, tx| {
        preview(s, &hold);
        tx.animated();
    })
    .long_press_pointer_kinds([rune::PointerKind::Touch])
    .on_key(move |s: &mut State, ev, tx| {
        if matches!(&ev.key, rune::Key::Text(t) if t == " ") && ev.mods == rune::Mods::default() {
            glance::escape(s);
            preview(s, &space);
            if let Some(first) = glance::first_key(s) {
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

fn gave_way(s: &State, k: &Kit, id: &str, snap: Option<&RailSnapshot<'_>>) -> Option<El> {
    const FADE: &[rune::Beat] = &[rune::Beat::new(0.0), rune::Beat::new(0.9).opacity(0.0)];
    let (panes, until) = s.island_dock.gave_way.as_ref()?;
    if s.motion.reduced_motion() || std::time::Instant::now() >= *until {
        return None;
    }
    let slot = return_key(s, id, snap);
    panes
        .iter()
        .any(|p| return_key(s, p, snap) == slot)
        .then(|| {
            abs_el("gave-way", [0.0, 0.0, rail_width(s), STEP])
                .radius(radius::MD)
                .fill(k.c.bg_accent.alpha(0.3))
                .paint_order(-1)
                .inert()
                .a11y_hidden()
                .sequence(rune::Sequence::new(FADE))
        })
}

pub(super) fn bookmark_button(s: &State, k: &Kit, key: El, id: &str) -> El {
    bookmark_button_in(s, k, key, id, None)
}

fn bookmark_button_in(
    s: &State,
    k: &Kit,
    key: El,
    id: &str,
    snap: Option<&RailSnapshot<'_>>,
) -> El {
    let open = id.to_owned();
    let mut key = key
        .keyboard_focus_only()
        .preserve_focus_on_press(!super::quota::PHONE)
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            if gesture::ends_drag(s, &open, tx) || glance::repeated(s, &open, tx) {
                return;
            }
            let bookmark = glance::bookmark_key(s, &open);
            let focused = tx.focus_visible() && tx.focus_within(&bookmark);
            glance::press(s, &open);
            if focused {
                tx.focus(
                    if open == BOT {
                        "sidebar-minimize".into()
                    } else {
                        bookmark
                    },
                    true,
                );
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
    let (shows, grouped) = (
        glance::opened_in(s, id, snap),
        snap.map_or_else(|| glance::group(s, id), |sn| sn.group(id)),
    );
    key = if !windows::SUPPORTED {
        key.a11y_selected(shows)
    } else if !narrow(s) || grouped.is_some() {
        key.expanded(shows)
    } else if shows {
        key.current(rune::Current::True)
    } else {
        key
    };
    if narrow(s) {
        return key;
    }
    let key = key.children(gave_way(s, k, id, snap));
    let frame = || row().key(format!("bookmark-slot-{id}")).self_start();
    let tab = gesture::bind(s, key, id, true);
    if !gesture::carried_bookmark(s, id) {
        let slot = frame().child(tab);
        if id == BOT {
            return slot;
        }
        let id = id.to_owned();
        return slot
            .hover_delays(TAB_DWELL + PREVIEW_DWELL, Duration::ZERO)
            .on_hover_change(move |s: &mut State, inside, tx| {
                if inside
                    && preview_allowed(s, tx)
                    && s.island_dock.flyout.as_deref().is_some_and(|k| {
                        k.strip_prefix("island-bookmark-") == Some(id.as_str())
                            || (k == "space-entry" && id == SPACE)
                            || (k == "usage-entry" && id == USAGE)
                    })
                {
                    glance::enter(s, &id, false);
                    tx.animated();
                }
            });
    }
    row().self_start().child(
        frame().child(gesture::lift(
            s,
            id,
            true,
            tab.fill(theme::sheet(s, k))
                .scale(1.06)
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
        .w(RAIL)
        .focus_return("island-shelf")
        .on_mount(|_: &mut State, tx| {
            if tx.focus_visible() && tx.focused().is_none() {
                tx.focus("island-restore-all", true);
            }
        })
        .help(tr("恢复挂件"));
        if let Some((words, marks)) = sidebar::hidden_news(s, k) {
            restore = restore.a11y_value(words).child(marks);
        }
        return theme::surface(restore, s, k, 200);
    }
    let (rail, snap) = (rail_width(s), RailSnapshot::build(s));
    let (tucked, visible) = (
        !narrow && !snap.columns.is_empty(),
        snap.visible_leaders(narrow),
    );
    let compact_names = narrow && (visible.len() > 4 || window_width(s) < 360.);
    let mut initials = if narrow {
        HashMap::new()
    } else {
        bookmark_initials(visible.iter().copied())
    };
    let shortcuts = if narrow {
        Vec::new()
    } else {
        sidebar::owner_keys(s, k)
    };
    let footer_h = (shortcuts.len() + 1) as f32 * STEP + 9.0;
    let natural_h = visible.len() as f32 * STEP + 4.0 + footer_h;
    let scrolling = !narrow && natural_h > height;
    let rows = ((height - footer_h - 4.0) / STEP - 0.5).floor() + 0.5;
    let scroll_all = scrolling && rows < 1.0;
    let mut list = if narrow {
        row().gap(4.0)
    } else {
        col().key("island-bookmarks").pt(4.0)
    }
    .on_focus_within_change(|_: &mut State, inside, tx| {
        if inside
            && tx.focus_visible()
            && let Some(b) = tx.focused_path().map(str::to_owned)
        {
            tx.scroll_into_view(b);
        }
    });
    let linked = (!narrow).then(|| glance::linked(s)).flatten();
    for &item in &visible {
        let id = item.id.to_owned();
        let key_name = if id == BOT {
            "sidebar-restore".into()
        } else {
            format!("island-bookmark-{id}")
        };
        let team = item
            .connector
            .and_then(|kind| connector_widget::team_icon(kind, k));
        let grouped = snap.group(&id);
        let members = snap.members(&id);
        let badge = if grouped == Some("mail") {
            mail_badge(
                k,
                &id,
                !narrow,
                members
                    .iter()
                    .filter(|m| glance::link(s, m.id).is_none())
                    .map(|m| mail_unread_count(s, m.id))
                    .sum(),
            )
        } else {
            let badge = shelf_badge(s, &id, k, BadgeStyle::Rail);
            if !narrow && id != BOT && !item.mail {
                badge.map(super::badge::bookmark_dot)
            } else {
                badge
            }
        }
        .or_else(|| {
            s.island_dock
                .fresh
                .contains(&id)
                .then(|| super::badge::bookmark_new(!narrow, k).key(format!("island-badge-{id}")))
        });
        let any_state = |f: fn(&State, &str) -> bool| {
            snap.is_open(&id)
                || f(s, &id)
                || members.iter().any(|m| snap.is_open(m.id) || f(s, m.id))
        };
        let (open, away) = (any_state(glance::active), any_state(glance::fixed));
        let name = match item.connector {
            Some(kind) if !narrow => {
                let scope = if connector_widget::team(kind) {
                    tr("团队")
                } else {
                    tr("个人")
                };
                format!("{}\u{2003}{scope}", item.name)
            }
            _ => item.name.clone(),
        };
        let value = [
            if id == BOT {
                sidebar::news_words(s)
            } else {
                badge.as_ref().and_then(|b| b.label_ref()).map(Into::into)
            },
            grouped.map(|_| t("{0} 个书签", &[&members.len().to_string()])),
        ]
        .into_iter()
        .flatten()
        .reduce(|a, b| format!("{a}, {b}"));
        let mut key = if narrow {
            let (icon_only, style) = (
                compact_names && matches!(item.id, COLLAB | SPACE),
                font(k, 12.0, 500.0),
            );
            let (natural, w) = if icon_only {
                (0.0, 0.0)
            } else {
                let nat = measure_width(s, &item.name, style).ceil();
                (
                    nat,
                    if nat <= 10.0 * style.size {
                        nat
                    } else {
                        (window_width(s) * 0.17).clamp(44.0, 10.0 * style.size)
                    },
                )
            };
            let btn = row()
                .key(key_name)
                .role("button")
                .focusable(true)
                .h(STEP)
                .px(6.0)
                .gap(4.0)
                .center_y()
                .min_w(0.0)
                .radius(radius::MD)
                .hover_group()
                .hover(theme::hover_fill(k))
                .press(k.c.pressed)
                .child(returning(
                    s,
                    &id,
                    bookmark_mark(s, k, item, 16.0),
                    away,
                    Some(&snap),
                ))
                .children(
                    (!icon_only).then(|| clipped(item.name.clone(), style, k.c.text_base).w(w)),
                )
                .children(team)
                .children(badge);
            let btn = if !open && (icon_only || w < natural) {
                btn.help(item.name.clone())
            } else {
                btn
            };
            theme::focus_ring(k, btn, radius::MD)
        } else {
            let team = team.map(|icon| {
                // Leave a point of clearance around the mark where it meets the app icon.
                const TEAM_ICON: f32 = 11.;
                abs_el("team", [RAIL - 16., STEP - 15., 13., 13.])
                    .center()
                    .radius(radius::PILL)
                    .fill(theme::sheet(s, k))
                    .inert()
                    .child(icon.size(TEAM_ICON, TEAM_ICON))
            });
            let (mark, initial) = desktop_mark(s, k, item, 16.0, initials.remove(item.id));
            let caption = value
                .as_ref()
                .filter(|_| expanded_tab(s) == Some(&key_name))
                .map(|v| format!("{name}\u{2003}{v}"));
            rail_key(
                s,
                k,
                &key_name,
                caption.as_deref().unwrap_or(&name),
                returning(s, &id, mark, away, Some(&snap)),
                initial.into_iter().chain(team).chain(badge),
            )
        }
        .label(name);
        if let Some(v) = value {
            key = key.a11y_value(v);
        }
        if !narrow && linked.is_some_and(|f| f == id || members.iter().any(|m| m.id == f)) {
            key = key.child(linked_tab(k, rail));
        } else if open {
            key = if narrow {
                key.fill(k.c.bg_accent.alpha(0.12))
            } else {
                open_tab(key, k)
            };
        }
        if grouped.is_some() {
            key = key.child(
                abs_el("stack-mark", [(rail - 13.0) / 2.0, STEP - 4.0, 13.0, 2.0])
                    .radius(radius::PILL)
                    .fill(k.c.text_muted)
                    .inert(),
            );
        }
        if !narrow || !matches!(item.id, BOT | SPACE) {
            let ctx = id.clone();
            key = key.on_secondary_press(move |s: &mut State, at, _| open_menu(s, &ctx, Some(at)));
        }
        if !scrolling && !narrow {
            key = key.wheel_passes_below();
        }
        list = list.child(bookmark_button_in(s, k, key, &id, Some(&snap)));
    }
    if narrow {
        let strip = ends_preview(
            flex_row("island-shelf", 6.0)
                .role("toolbar")
                .label(tr("挂件"))
                .h(height)
                .child(
                    row()
                        .key("island-shelf-scroll")
                        .min_w(0.0)
                        .grow(1.0)
                        .clip_x()
                        .scroll_x()
                        .scroll_edge_fade(12.0)
                        .child(list)
                        .instant_entrances(),
                )
                .child(
                    icon_button(
                        "island-add",
                        tr("新建挂件"),
                        &icons::PLUS,
                        STEP,
                        k,
                        open_new_widget,
                    )
                    .instant_entrances(),
                ),
        );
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
            [k.c.icon_base, k.c.text_accent],
            false,
        ),
        [],
    )
    .label(tr("新建挂件"))
    .on_press(once(open_new_widget))
    .on_secondary_press(|s, _, _| open_layouts(s));
    let div = 9.0;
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
                el().size(rail - 2. * div, 1.0)
                    .ml(div)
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
        rows * STEP + 4.0 + footer_h
    } else {
        natural_h
    };
    let inset = if tucked { theme::glass_radius(s) } else { 0.0 };
    let glass = theme::surface(
        abs_el("island-shelf-glass", [-inset, 0.0, rail + inset, h]),
        s,
        k,
        199,
    )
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
        let (slack, motion): (f32, rune::Anim) = if expanded_tab(s).is_some() {
            (BOUNCE, TAB_GLIDE.into())
        } else {
            (0.0, Spring::from_motion(0.21, 0.08).into())
        };
        use rune_kit::ScrollBar;
        let mut bar = super::parts::bare_style(k).scroll_only();
        if expanded_tab(s).is_some() {
            bar = bar.thumb(Color::TRANSPARENT);
        }
        list = list
            .self_start()
            .pr(slack + bar.strip())
            .h(if scroll_all { h } else { h - footer_h })
            .frame_motion(motion)
            .scroll(TOP_SCROLL)
            .scroll_edge_fade(12.0)
            .scroll_margin((STEP - font(k, 12.0, 500.0).line_height) / 2.0)
            .scroll_bar_styled(bar)
            .hover_passes_below();
    } else {
        list = col().key("island-bookmarks-scroll-area").child(list);
    }
    ends_preview(
        col()
            .key("island-shelf")
            .role("toolbar")
            .label(tr("挂件"))
            .size(rail, h)
            .frame_motion(glance::FLOW)
            .child(glass)
            .child(list)
            .children(footer),
    )
}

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

#[derive(Clone, Copy, PartialEq, Eq)]
enum BadgeStyle {
    Rail,
    Island,
    Dot,
}

fn mail_unread_count(s: &State, id: &str) -> usize {
    s.mail.boxes.get(id).map_or(0, |b| b.unread_count())
}

fn label_is(label: &str, zh: &str) -> bool {
    label == zh || label == t_server(zh)
}

fn github_attention(s: &State, kind: &str) -> GithubAttention {
    let Some(path) = connector_widget::updates_path(s, kind) else {
        return GithubAttention::None;
    };
    let Some(feed) = s.panel_cache.get(&path).filter(|f| f["error"].is_null()) else {
        return GithubAttention::None;
    };
    let rev = s.panel_cache.revision(&path);
    if let Some((r, lang, att)) = s.island_dock.caches.borrow().github.get(&path)
        && *r == rev
        && *lang == s.language
    {
        return *att;
    }
    let mut att = GithubAttention::None;
    'scan: for project in feed.list("projects") {
        for pr in project.list("updates") {
            let (mut closed, mut urgent, mut review) = (false, false, false);
            for l in pr.list("labels").iter().filter_map(|e| e["label"].as_str()) {
                if label_is(l, "已合并") || label_is(l, "已关闭") {
                    closed = true;
                    break;
                }
                if label_is(l, "检查失败") || label_is(l, "有合并冲突") || label_is(l, "要求修改")
                {
                    urgent = true;
                } else if label_is(l, "待审阅") {
                    review = true;
                }
            }
            if !closed && urgent {
                att = GithubAttention::Urgent;
                break 'scan;
            }
            if !closed && review {
                att = GithubAttention::Review;
            }
        }
    }
    cache_put(
        &mut s.island_dock.caches.borrow_mut().github,
        8,
        path,
        (rev, s.language.clone(), att),
    );
    att
}

fn with_calendar_events<R>(
    s: &State,
    kind: &str,
    f: impl FnOnce(&[CachedMeeting]) -> R,
) -> Option<R> {
    let path = connector_widget::calendar_week_path(s, kind, 0);
    let value = s.panel_cache.get(&path).filter(|v| v["error"].is_null())?;
    let rev = Some(s.panel_cache.revision(&path));
    if !s
        .island_dock
        .caches
        .borrow()
        .calendar
        .get(&path)
        .is_some_and(|(r, _)| *r == rev)
    {
        let parse_ts = |v: &Value| {
            v.as_str()
                .and_then(|r| chrono::DateTime::parse_from_rfc3339(r).ok())
                .map(|d| d.with_timezone(&chrono::Utc))
        };
        let parsed: Vec<_> = value
            .list("events")
            .iter()
            .filter(|e| e["all_day"] != true && e["self_status"] != "declined")
            .filter_map(|e| {
                Some(CachedMeeting {
                    start: parse_ts(&e["start"])?,
                    end: parse_ts(&e["end"]),
                    title: e["title"]
                        .as_str()
                        .unwrap_or_default()
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" "),
                })
            })
            .collect();
        cache_put(
            &mut s.island_dock.caches.borrow_mut().calendar,
            8,
            path.clone(),
            (rev, parsed),
        );
    }
    s.island_dock
        .caches
        .borrow()
        .calendar
        .get(&path)
        .map(|(_, ev)| f(ev))
}

#[cfg(test)]
fn calendar_upcoming(s: &State, kind: &str, now: chrono::DateTime<chrono::Utc>) -> bool {
    announced_meeting(s, kind, now).is_some()
}

fn announced_meeting(
    s: &State,
    kind: &str,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<(i64, String)> {
    let window = chrono::Duration::minutes(15);
    with_calendar_events(s, kind, |events| {
        let mut next: Option<(bool, chrono::DateTime<chrono::Utc>, &str)> = None;
        for ev in events {
            let ongoing = ev.start <= now && ev.end.is_some_and(|end| now < end);
            let soon = ev.start >= now && (ev.start - now) <= window;
            if (soon || ongoing)
                && next.is_none_or(|(b, first, _)| (ongoing, ev.start) < (b, first))
            {
                next = Some((ongoing, ev.start, ev.title.as_str()));
            }
        }
        let (_, start, title) = next?;
        Some((
            ((start - now).num_milliseconds() + 59999) / 60000,
            title.to_owned(),
        ))
    })
    .flatten()
}

fn next_calendar_boundary(
    s: &State,
    kind: &str,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<Duration> {
    with_calendar_events(s, kind, |events| next_boundary_for(events, now)).flatten()
}

fn next_boundary_for(
    events: &[CachedMeeting],
    now: chrono::DateTime<chrono::Utc>,
) -> Option<Duration> {
    let window = chrono::Duration::minutes(15);
    let mut best_ms: Option<i64> = None;
    let mut consider = |ms: i64| {
        if ms > 0 {
            best_ms = Some(best_ms.map_or(ms, |cur| cur.min(ms)));
        }
    };
    for ev in events {
        if ev.start > now {
            let rem = ev.start - now;
            consider(if rem > window {
                (rem - window).num_milliseconds() + 10
            } else {
                ((rem.num_milliseconds() - 1) % 60_000) + 11
            });
        } else if let Some(end) = ev.end
            && end > now
        {
            consider((end - now).num_milliseconds() + 10);
        }
    }
    best_ms.map(|ms| Duration::from_millis(ms.max(50) as u64))
}

fn meeting_line((minutes, title): (i64, String)) -> String {
    let time = if minutes <= 0 {
        tr("进行中")
    } else {
        t("{0} 分钟后", &[&minutes.to_string()])
    };
    if title.is_empty() {
        time
    } else {
        format!("{time}\u{2003}{title}")
    }
}

fn mail_badge(k: &Kit, id: &str, rail: bool, unread: usize) -> Option<El> {
    (unread > 0).then(|| {
        super::badge::bookmark_count(unread as u64, rail, k)
            .key(format!("island-badge-{id}"))
            .label(t("{0} 封未读邮件", &[&unread.to_string()]))
    })
}

fn shelf_badge(s: &State, id: &str, k: &Kit, style: BadgeStyle) -> Option<El> {
    if id == BOT {
        return if style == BadgeStyle::Dot {
            sidebar::news_dot(s, k)
        } else {
            sidebar::news_marks(s, k, style == BadgeStyle::Island)
        };
    }
    if id == COLLAB {
        return if style == BadgeStyle::Dot {
            sidebar::collaboration_dot(s, k)
        } else {
            sidebar::collaboration_marks(s, k, style == BadgeStyle::Island)
        };
    }
    let kind = island(s, id).and_then(|i| i["kind"].as_str())?;
    match kind {
        "mail" => {
            let unread = mail_unread_count(s, id);
            if style == BadgeStyle::Dot {
                (unread > 0)
                    .then(|| super::badge::dot(t("{0} 封未读邮件", &[&unread.to_string()]), k))
            } else {
                mail_badge(k, id, style == BadgeStyle::Rail && !narrow(s), unread)
            }
        }
        "github" | "team-github" => {
            let (tone, lbl) = match github_attention(s, kind) {
                GithubAttention::Urgent => (theme::Kind::Danger, "有 PR 需要处理"),
                GithubAttention::Review => (theme::Kind::Warning, "有 PR 待审阅"),
                GithubAttention::None => return None,
            };
            Some(
                el().key(format!("island-badge-{id}"))
                    .size(8.0, 8.0)
                    .radius(radius::PILL)
                    .fill(theme::status(k.dark, tone).fill)
                    .role("status")
                    .label(tr(lbl)),
            )
        }
        "calendar" | "team-calendar" => {
            let (minutes, _) = announced_meeting(s, kind, chrono::Utc::now())?;
            let label = if minutes <= 0 {
                tr("日程进行中")
            } else {
                tr("即将有日程")
            };
            Some(super::badge::dot(label, k).key(format!("island-badge-{id}")))
        }
        _ => None,
    }
}

fn has_status(s: &State, id: &str) -> bool {
    matches!(
        island(s, id)
            .and_then(|i| i["kind"].as_str())
            .map(connector_widget::app),
        Some("mail" | "github" | "calendar")
    )
}

fn edit(s: &mut State, id: &str, menu: Menu) {
    let Some(item) = island(s, id) else {
        return;
    };
    if connector_widget::read_only(item) {
        return close_popup(s);
    }
    s.island_dock.input = TextEdit::new(if menu == Menu::Icon {
        item["emoji"].as_str().unwrap_or("").into()
    } else {
        connector_widget::name(item).unwrap_or_default()
    });
    s.island_dock.input.focused = menu == Menu::Rename;
    if let Some(Popup::Bookmark { menu: v, .. }) = &mut s.island_dock.popup {
        *v = menu;
    }
}

pub fn close_popup(s: &mut State) {
    popout::end_menu(s, MENU);
    (
        s.island_dock.popup,
        s.island_dock.pending_prompt,
        s.island_dock.server_error,
    ) = (None, None, false);
}

fn edit_owner<'a>(s: &'a State, id: &str) -> Option<&'a str> {
    let w = island(s, id).filter(|w| w["kind"].is_null())?;
    w["bot_id"]
        .as_str()
        .and_then(|o| s.bots.iter().find(|b| b["id"] == o))
        .or_else(|| s.bots.iter().find(|b| b["main"] == true))?["id"]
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
        .and_then(|w| w["name"].as_str())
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
    if let Err(err) = s.composition.set_reply(scope.conversation, Some(reply)) {
        s.error = Some(err);
    }
}

fn open_ask(s: &mut State, id: &str) {
    if island(s, id).is_some_and(|i| i["kind"].is_null()) {
        let from_header = menu_widget(s) == Some(id);
        close_popup(s);
        s.error = None;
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
    matches!(&s.island_dock.popup, Some(Popup::Bookmark { id: o, session, menu: Menu::Clear, .. }) if o == id && *session == s.backend_session)
}

fn clear(s: &mut State, id: &str) {
    if !clear_is_open(s, id)
        || !s.ready
        || s.busy
        || !island(s, id).is_some_and(|i| i["kind"].is_null())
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
    let current = matches!(&s.island_dock.popup, Some(Popup::Bookmark { id: sel, session, menu, .. })
        if sel == id && *session == s.backend_session && *menu == expected);
    if !current || !s.ready || s.busy {
        return;
    }
    if let Some(pin) = s.replies.pins.iter_mut().find(|p| p["id"] == id) {
        match action {
            Action::EditIsland {
                id: target,
                changes,
            } if target == id => {
                for f in ["name", "emoji", "pinned"] {
                    if let Some(v) = changes.get(f) {
                        pin[f] = v.clone();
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
    if island(s, id).is_some_and(|i| {
        !connector_widget::read_only(i)
            && (!matches!(action, Action::DeleteIsland(_))
                || i["kind"].is_null()
                || connector_widget::kind(i).is_some())
    }) {
        edit(s, id, Menu::Actions);
        s.dispatch(action);
    }
}

pub(super) fn choose_icon(s: &mut State, id: &str, emoji: &str) {
    if matches!(&s.island_dock.popup, Some(Popup::Bookmark { id: o, session, menu: Menu::Icon, .. }) if o == id && *session == s.backend_session)
        && s.ready
        && !s.busy
    {
        mutate(
            s,
            id,
            Menu::Icon,
            Action::EditIsland {
                id: id.to_owned(),
                changes: serde_json::json!({"emoji": emoji}),
            },
        );
        close_popup(s);
    }
}

const ADD_ROW: f32 = 36.0;

fn add_choices(s: &State) -> impl Iterator<Item = (&'static str, &'static str, &'static str)> + '_ {
    connector_widget::KINDS.into_iter().filter(|(kind, _, _)| {
        if connector_widget::team(kind) {
            connector_widget::addable(s, kind)
        } else {
            (*kind != "github" || s.developer) && !s.islands.iter().any(|i| i["kind"] == *kind)
        }
    })
}

fn add_height(lines: usize, mobile: bool) -> f32 {
    154.0 + (ADD_ROW + 1.0) * lines as f32 + if mobile { 0.0 } else { 45.0 }
}

fn dialog(
    (s, k): (&State, &Kit),
    (key, title): (&str, &str),
    body: El,
    buttons: Vec<El>,
    close: Option<fn(&mut State)>,
    (w, h): (Option<f32>, f32),
    view: [f32; 2],
) -> El {
    let sheet = panels::dialog_sheet(s, k, key, title, body, buttons, close);
    match w {
        Some(w) => panels::stacked_w(s, k, sheet, w, h, view, dismiss),
        None => panels::stacked(s, k, sheet, h, view, dismiss),
    }
}

fn add_dialog(s: &State, k: &Kit, width: f32, height: f32, phone: bool) -> El {
    let room = if popout::in_prompt(s) {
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
            .role("button")
            .focusable(enabled);
        if enabled {
            super::list_row::boxed(k, line)
        } else {
            line.disabled(true).opacity(0.55)
        }
    };
    let entry = |key, mark: El, name: String, brief: &str, verb: &str, enabled| {
        let (label, ink) = (
            tr(verb),
            if enabled {
                k.c.text_accent
            } else {
                k.c.text_muted
            },
        );
        let hint = format!("{name}, {label}");
        let name_fits = room >= 120.0 && measure_width(s, &name, face) + 48.0 <= room;
        let trailing = rune::icon(
            match verb {
                "添加" => &icons::PLUS,
                "去连接" => &icons::CHEVRON_RIGHT,
                _ => &icons::CIRCLE_ALERT,
            },
            14.0,
        )
        .color(ink);
        action(key, enabled)
            .w_full()
            .label(hint.clone())
            .help(if name_fits { tr(brief) } else { hint })
            .child(mark)
            .child(grow_text(name, face, k.c.text_base))
            .child(trailing)
    };
    let enabled = s.ready && !s.busy;
    let mut rows = Vec::new();
    if s.mail.session.is_some() {
        rows.push(
            entry(
                "island-add-mail".into(),
                super::icons::hover_glyph(
                    &panels::icons::MAIL,
                    20.0,
                    1.8,
                    [k.c.icon_base, k.c.text_accent],
                    false,
                ),
                tr("邮箱"),
                "收信和回信",
                "添加",
                s.ready && !s.mail.busy,
            )
            .on_press(|s: &mut State| {
                if s.ready && !s.mail.busy && s.mail.session.is_some() {
                    close_popup(s);
                    s.mail
                        .enqueue(crate::mail_operations::MailAction::CreateMailbox {
                            settings: false,
                        });
                }
            }),
        );
    }
    let mut setup = Vec::new();
    for (kind, name, brief) in add_choices(s) {
        let app = connector_widget::app(kind);
        let mark = panels::connections::brand_mark_sized(app, 20.0, k);
        let name = if room < 210.0 && app == "calendar" {
            tr("日历")
        } else {
            t_server(name)
        };
        if connector_widget::team(kind) || connector_widget::addable(s, kind) {
            let name = if connector_widget::team(kind) {
                format!("{}\u{2003}{name}", tr("团队"))
            } else {
                name
            };
            rows.push(
                entry(
                    format!("island-add-{kind}"),
                    mark,
                    name,
                    brief,
                    "添加",
                    enabled,
                )
                .on_press(move |s: &mut State| {
                    close_popup(s);
                    connector_widget::add(s, kind);
                }),
            );
        } else if phone {
            let note = tr("在电脑上连接");
            setup.push(
                action(format!("island-connect-{kind}"), false)
                    .opacity(1.0)
                    .w_full()
                    .label(format!("{name}, {note}"))
                    .child(mark.opacity(0.55))
                    .child(super::titled_or_under(
                        clipped(name, face, k.c.text_muted),
                        text(note)
                            .font(font(k, 12.0, 400.0))
                            .color(k.c.text_muted)
                            .wrap_anywhere(),
                    )),
            );
        } else {
            setup.push(
                entry(
                    format!("island-connect-{kind}"),
                    mark,
                    name,
                    brief,
                    "去连接",
                    enabled,
                )
                .on_press(move |s: &mut State| {
                    if s.ready && !s.busy {
                        close_popup(s);
                        panels::connections::connect_widget(s, kind);
                    }
                }),
            );
        }
    }
    rows.extend(setup);
    let widest = prompts::TEMPLATES
        .iter()
        .map(|i| measure_width(s, &tr(i.name), face))
        .fold(0.0_f32, f32::max);
    let cols = if room >= (widest + 12.0) * 2.0 + 1.0 {
        2
    } else {
        1
    };
    let icons_fit = cols == 1 || room >= (widest + 36.0) * 2.0 + 1.0;
    let templates: Vec<_> = prompts::TEMPLATES
        .chunks(cols)
        .enumerate()
        .map(|(i, pair)| {
            let mut line = row().w_full();
            for (j, tpl) in pair.iter().enumerate() {
                if j > 0 {
                    line = line.child(theme::column_rule(k, 0.0));
                }
                let name = tr(tpl.name);
                let key = action(
                    format!("island-template-{}", i * cols + j),
                    prompts::available(s),
                )
                .w(0.0)
                .grow(1.0)
                .min_w(0.0)
                .label(name.clone())
                .help(tr(tpl.brief));
                let key = if icons_fit {
                    key.child(super::icons::hover_glyph(
                        tpl.glyph,
                        16.0,
                        1.8,
                        [k.c.icon_base, k.c.text_accent],
                        false,
                    ))
                } else {
                    key.center()
                };
                line = line.child(key.child(clipped(name, face, k.c.text_base)).on_press(
                    move |s: &mut State| {
                        if prompts::available(s) {
                            prompts::send(s, Some(tpl));
                        }
                    },
                ));
            }
            line
        })
        .collect();
    let pref_h = add_height(rows.len() + templates.len(), narrow(s));
    let body = col()
        .w_full()
        .gap(8.0)
        .child(super::grouped(k, rows))
        .child(
            row().center_y().gap(6.0).child(
                text(tr("模板"))
                    .font(font(k, 12.0, 500.0))
                    .color(k.c.text_muted),
            ),
        )
        .child(super::grouped(k, templates))
        .child(prompts::ask(s, k, "想要什么挂件？"))
        .children(error_notice(s, k));
    let buttons = if narrow(s) {
        Vec::new()
    } else {
        let editing = !s.island_dock.input.text.is_empty() || s.island_dock.has_active_preedit();
        vec![
            panels::small_action(k, "island-layouts", "挂件布局", editing, open_layouts),
            panels::small_action(k, "island-collapse-all", "收起全部挂件", editing, collapse),
        ]
    };
    dialog(
        (s, k),
        ("island-popup", &tr("新建挂件")),
        body,
        buttons,
        Some(dismiss),
        (None, pref_h),
        [width, height],
    )
}

fn error_notice(s: &State, k: &Kit) -> Option<El> {
    s.error.as_deref().map(|e| {
        if s.island_dock.server_error {
            super::notice::danger(k, e)
        } else {
            super::notice::validation(k, e)
        }
    })
}

const LAYOUT_NAME: &str = "island-layout-name";
const WIDGET_NAME: &str = "island-edit-input";

fn text_field_well(
    s: &State,
    k: &Kit,
    key: &'static str,
    label: String,
    placeholder: Option<String>,
    on_submit: impl Fn(&mut State) + 'static,
) -> El {
    let input = &s.island_dock.input;
    let mut field = TextInput::new(input)
        .label(label)
        .width(None)
        .on_edit(|s: &mut State| &mut s.island_dock.input)
        .on_submit(move |s: &mut State, _| on_submit(s))
        .plain();
    if let Some(p) = placeholder {
        field = field.placeholder(p);
    }
    theme::well_state(k, field.build(k), super::field::state(s, key, input)).key(key)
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
            .any(|o| o == id)
}

pub(super) fn collapse(s: &mut State) {
    close_popup(s);
    glance::escape(s);
    s.island_dock.gave_way = None;
    s.island_dock.collapsed = true;
}

fn open_layouts(s: &mut State) {
    close_popup(s);
    s.island_dock.input = TextEdit::new("");
    s.island_dock.popup = Some(Popup::Layouts);
}

fn snapshot(layout: &Layout, panel: PanelBox) -> Value {
    serde_json::json!({"columns":layout.columns,"second":layout.second,"heights":layout.heights,"panel":panel})
}

fn read_layout(v: &Value) -> (Layout, PanelBox) {
    let mut layout = Layout::restore(&v["columns"]);
    layout.restore_sizes(&v["second"], &v["heights"]);
    (layout, PanelBox::restore(&v["panel"]))
}

fn can_save_layout(s: &State) -> bool {
    let d = &s.island_dock;
    let name = d.input.text.trim();
    s.ready
        && matches!(d.popup, Some(Popup::Layouts))
        && !d.has_active_preedit()
        && (name.is_empty() || valid_name(name))
        && !d.layouts.contains_key(name)
}

fn save_layout(s: &mut State) {
    if !can_save_layout(s) {
        return;
    }
    if s.island_dock.input.text.trim().is_empty() {
        return super::field::ask_for(s, LAYOUT_NAME, |s| &mut s.island_dock.input);
    }
    let d = &mut s.island_dock;
    d.layouts
        .insert(d.input.text.trim().to_owned(), snapshot(&d.layout, d.panel));
    d.input = TextEdit::new("");
}

fn apply_layout(s: &mut State, name: &str) {
    if !s.ready || !matches!(s.island_dock.popup, Some(Popup::Layouts)) {
        return;
    }
    let Some(v) = s.island_dock.layouts.get(name) else {
        return;
    };
    let (mut layout, panel) = read_layout(v);
    layout.retain(|id| visible_pane(s, id));
    let ids: Vec<String> = layout.columns.iter().flatten().cloned().collect();
    for id in &ids {
        windows::remove(s, id);
    }
    if ids.iter().any(|id| id == USAGE) {
        panels::usage::open_widget(s);
    }
    (
        s.island_dock.panel,
        s.island_dock.layout,
        s.island_dock.collapsed,
    ) = (panel, layout, false);
    close_popup(s);
    sync(s);
}

fn layouts_dialog(s: &State, k: &Kit, width: f32, height: f32) -> El {
    let d = &s.island_dock;
    let (count, name, label) = (d.layouts.len(), d.input.text.trim(), tr("布局名称"));
    let mut body = col().w_full().gap(6.0).child(text_field_well(
        s,
        k,
        LAYOUT_NAME,
        label.clone(),
        Some(label),
        save_layout,
    ));
    if d.layouts.contains_key(name) || name.chars().count() > 30 {
        let msg = if d.layouts.contains_key(name) {
            "已经有同名的了"
        } else {
            "名称不能超过 30 个字符"
        };
        body = body.child(
            text(tr(msg))
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted),
        );
    }
    for (i, name) in d.layouts.keys().enumerate() {
        let (target, deleted) = (name.clone(), name.clone());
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
                            grow_text(name.clone(), font(k, 13.0, 500.0), k.c.text_base)
                                .max_lines(1),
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
                    t("删除 {0}", &[name]),
                    &icons::TRASH_2,
                    28.0,
                    k,
                    move |s| {
                        if matches!(s.island_dock.popup, Some(Popup::Layouts)) {
                            s.island_dock.layouts.remove(&deleted);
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
    dialog(
        (s, k),
        ("island-layout-popup", &tr("挂件布局")),
        body,
        buttons,
        Some(dismiss),
        (None, 176.0 + count as f32 * 42.0),
        [width, height],
    )
}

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
                Menu::Rename => ("widget-rename", [360., 160.]),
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
    let (clearing, page) = (
        menu == Menu::Clear,
        island(s, id).is_some_and(|i| i["kind"].is_null()),
    );
    let details = tr(if clearing {
        "页面保留，里面存的内容会清掉，无法恢复。"
    } else if page {
        "将从侧栏移除该挂件并清除其本地数据，无法恢复。"
    } else {
        "将从侧栏移除该挂件，不会影响已连接的外部数据，之后可重新添加。"
    });
    let id = id.to_owned();
    let (label, key) = (
        tr(if clearing { "清空" } else { "删除" }),
        if clearing {
            "island-clear-confirm"
        } else {
            "island-delete-confirm"
        },
    );
    super::confirm_dialog::Confirm::ask(
        k,
        (title, &details, &label),
        ("island-popup-close", key),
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
        dismiss,
    )
}

fn unpin(s: &State, k: &Kit, view: [f32; 2], id: String, name: &str) -> El {
    let saved = glance::saved_name(s, &id).is_some();
    let target = panels::settings_line()
        .h(44.)
        .gap(8.)
        .child(rune::icon(&icons::PIN, 16.).color(k.c.icon_base))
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
    let action = tr(if saved {
        "从边栏移除"
    } else {
        "取消固定"
    });
    let dialog = super::confirm_dialog::Confirm::body(
        (
            &action,
            panels::list(k, vec![target]).key("island-unpin-target"),
            &action,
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
    match s.island_dock.popup.as_ref()? {
        Popup::Add => Some(add_dialog(s, k, width, height, super::quota::PHONE)),
        Popup::Layouts => Some(layouts_dialog(s, k, width, height)),
        Popup::Bookmark { id, menu, .. } => {
            let menu = *menu;
            if menu == Menu::Delete
                && let Some(name) = glance::saved_name(s, id)
            {
                return Some(unpin(s, k, [width, height], id.clone(), &name));
            }
            let item = island(s, id)?;
            let (id, title, blocked) = (
                id.clone(),
                connector_widget::name(item).unwrap_or_else(|| tr("挂件")),
                s.busy || !s.ready,
            );
            let name = title.as_str();
            if menu == Menu::Delete && item["kind"] == "reply" {
                return Some(unpin(s, k, [width, height], id, name));
            }
            if matches!(menu, Menu::Clear | Menu::Delete) {
                let prompt = t(
                    if menu == Menu::Clear {
                        "清空「{0}」？"
                    } else {
                        "删除「{0}」挂件？"
                    },
                    &[name],
                );
                return Some(confirm(s, k, width, height, &id, menu, &prompt));
            }
            let (action_title, dw, dh) = match menu {
                Menu::Actions => return None,
                Menu::Rename => (tr("重命名挂件"), 360.0, 180.0),
                Menu::Icon => (tr("更换图标"), 344.0, 480.0),
                Menu::Ask => (tr("让 Bot 修改"), 360.0, 220.0),
                Menu::Clear | Menu::Delete => unreachable!(),
            };
            let header_dismiss = matches!(menu, Menu::Icon | Menu::Ask);
            let mut body = col().w_full().gap(10.0);
            if header_dismiss {
                body = body.child(
                    row()
                        .w_full()
                        .center_y()
                        .gap(8.0)
                        .child(
                            text(action_title.clone())
                                .font(theme::title_font(s, k))
                                .color(k.c.text_base)
                                .grow(1.0)
                                .min_w(0.0),
                        )
                        .child(icon_button_off(
                            "island-popup-close",
                            tr("关闭面板"),
                            &icons::X,
                            28.0,
                            k,
                            !popup_dismissible(s),
                            close_popup,
                        )),
                );
            }
            if !name.is_empty() {
                body = body.child(clipped(name, font(k, 12.0, 400.0), k.c.text_muted).max_lines(1));
            }
            let mut buttons = if header_dismiss {
                Vec::new()
            } else {
                vec![ghost_off(
                    "island-popup-close",
                    tr("取消"),
                    k,
                    !popup_dismissible(s),
                    close_popup,
                )]
            };
            match menu {
                Menu::Icon => {
                    body = body.child(super::emoji_picker::embedded(
                        s,
                        k,
                        super::emoji_picker::Target::Widget(id.clone()),
                        item["emoji"].as_str().unwrap_or(""),
                        (width.min(360.0) - 44.0).max(0.0),
                        blocked,
                    ))
                }
                Menu::Rename => {
                    let save = std::rc::Rc::new(move |s: &mut State| {
                        if s.busy || !s.ready || s.island_dock.input.preedit().is_some() {
                            return;
                        }
                        let value = s.island_dock.input.text.trim().to_owned();
                        if value.is_empty() {
                            return super::field::ask_for(s, WIDGET_NAME, |s| {
                                &mut s.island_dock.input
                            });
                        }
                        if value != title {
                            mutate(
                                s,
                                &id,
                                menu,
                                Action::EditIsland {
                                    id: id.clone(),
                                    changes: serde_json::json!({"name": value}),
                                },
                            );
                        }
                        close_popup(s);
                    });
                    let enter = save.clone();
                    body = body.child(text_field_well(
                        s,
                        k,
                        WIDGET_NAME,
                        tr("挂件名称"),
                        None,
                        move |s| enter(s),
                    ));
                    buttons.push(
                        theme::Button::new(tr("保存"))
                            .variant(rune_kit::ButtonVariant::Submit)
                            .disabled(blocked || s.island_dock.has_active_preedit())
                            .on_press(move |s| save(s))
                            .build(k)
                            .key("island-edit-save"),
                    );
                }
                Menu::Ask => body = body.child(prompts::ask(s, k, "想怎么改")),
                Menu::Actions | Menu::Clear | Menu::Delete => unreachable!(),
            }
            body = body.children(error_notice(s, k));
            if menu == Menu::Rename && popout::in_prompt(s) {
                let zoom = theme::zoom(s);
                body = body.on_layout_tx(move |_: &mut State, [_, _, _, body_h], tx| {
                    if body_h + 104.0 > height + 1.0 {
                        tx.resize_window_instant((width * zoom, (body_h + 104.0).ceil() * zoom));
                    }
                    tx.live_only();
                });
            }
            Some(dialog(
                (s, k),
                ("island-popup", &action_title),
                body,
                buttons,
                None,
                (Some(dw), dh),
                [width, height],
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};
    use serde_json::json;

    #[test]
    fn calendar_meeting_cache_and_wakeup_boundary_are_exact() {
        let base = chrono::DateTime::parse_from_rfc3339("2026-06-01T10:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let at = |secs: i64| base + chrono::Duration::seconds(secs);

        // No upcoming or ongoing events: no periodic wakeup needed.
        assert_eq!(
            next_boundary_for(
                &[CachedMeeting {
                    start: at(-3600),
                    end: Some(at(-1800)),
                    title: "Past".into(),
                }],
                base,
            ),
            None
        );

        // Event 42 minutes away: wakes right when entering the 15-minute window (27m + 10ms).
        let far = next_boundary_for(
            &[CachedMeeting {
                start: at(42 * 60),
                end: Some(at(72 * 60)),
                title: "Standup".into(),
            }],
            base,
        )
        .unwrap();
        assert_eq!(far, Duration::from_millis(27 * 60 * 1000 + 10));

        // Event 7m 23s away: wakes at 23s + 10ms when countdown flips from 8m to 7m.
        let soon = next_boundary_for(
            &[CachedMeeting {
                start: at(7 * 60 + 23),
                end: Some(at(37 * 60)),
                title: "Review".into(),
            }],
            base,
        )
        .unwrap();
        assert_eq!(soon, Duration::from_millis(23_010));

        // Ongoing event ending in 12m: wakes at 12m + 10ms.
        let ongoing = next_boundary_for(
            &[CachedMeeting {
                start: at(-300),
                end: Some(at(12 * 60)),
                title: "Design".into(),
            }],
            base,
        )
        .unwrap();
        assert_eq!(ongoing, Duration::from_millis(12 * 60 * 1000 + 10));

        // Cache parses once per panel_cache revision and invalidates immediately on update.
        let mut s = workbench();
        let path = super::connector_widget::calendar_week_path(&s, "calendar", 0);
        s.panel_cache.insert(
            path.clone(),
            json!({
                "events": [{
                    "title": "  Sync   call ",
                    "start": at(600).to_rfc3339(),
                    "end": at(2400).to_rfc3339(),
                }]
            }),
        );
        assert_eq!(
            announced_meeting(&s, "calendar", base),
            Some((10, "Sync call".into()))
        );
        assert_eq!(s.island_dock.caches.borrow().calendar.len(), 1);
        assert_eq!(
            announced_meeting(&s, "calendar", at(120)),
            Some((8, "Sync call".into()))
        );

        s.panel_cache.insert(
            path,
            json!({
                "events": [{
                    "title": "Demo",
                    "start": at(300).to_rfc3339(),
                    "end": at(1800).to_rfc3339(),
                }]
            }),
        );
        assert_eq!(
            announced_meeting(&s, "calendar", base),
            Some((5, "Demo".into()))
        );
    }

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
    fn dock_save_marks_blank_names() {
        for (key, save) in [
            ("island-layout-name", "island-layout-save"),
            ("island-edit-input", "island-edit-save"),
        ] {
            let mut s = workbench();
            if key == "island-layout-name" {
                open_layouts(&mut s);
            } else {
                manage(&mut s, "one");
                edit(&mut s, "one", Menu::Rename);
                s.island_dock.input = TextEdit::new("   ");
            }
            let mut rt = Runtime::new(
                s,
                |s, cx| {
                    let (w, h) = cx.window_size();
                    popup(s, &crate::theme::kit(false), w, h).unwrap()
                },
                (480.0, 800.0),
                Env::new(false, 1.0),
            );
            tap_quote(&mut rt, save);
            assert!(crate::view::field::marked(
                &rt.state,
                key,
                &rt.state.island_dock.input
            ));
            assert!(rt.state.island_dock.layouts.is_empty());
            assert!(rt.state.actions.is_empty());
            rt.update(|s, _| s.ready = false);
            rt.frame(0.0);
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| e.key.as_deref() == Some(save) && e.disabled)
            );
        }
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
        // The mailbox may just be reading itself again.
        s.mail.refresh_for("pinned");
        super::super::mail::drop_into_draft(&mut s, "pinned", |mail| {
            mail.attach_space_file("mine/guide.txt".into(), "guide.txt".into(), 3)
        });
        assert_eq!(s.mail.card.as_deref(), Some("pinned"));
        assert_eq!(s.mail.compose().unwrap().files.len(), 1);
        assert!(!s.mail.draft_leaving("pinned"));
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
    fn the_order_never_outgrows_what_the_primary_takes_and_drops_what_is_gone_first() {
        let mut s = workbench();
        let gone: Vec<_> = (0..200).map(|n| format!("gone-{n}")).collect();
        s.island_dock.restore_order(&json!(gone));
        assert_eq!(s.island_dock.order.len(), 160);
        move_bookmark(&mut s, "two", -1);
        let order = &s.island_dock.order;
        assert_eq!(order.len(), 26);
        assert_eq!(
            &order[..7],
            ["pinned", COLLAB, BOT, SPACE, "two", "one", "gone-0"]
        );
        // A rail that is longer itself keeps the whole of its order.
        let more = (0..30).map(|n| json!({"id":format!("more-{n}"),"name":"More"}));
        s.islands.extend(more);
        move_bookmark(&mut s, "more-29", -1);
        let order = &s.island_dock.order;
        assert_eq!(order.len(), 36);
        assert_eq!(&order[33..], ["more-27", "more-29", "more-28"]);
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
        assert_eq!((shortcuts[0], shortcuts[2]), (356.0, RAIL));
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
            assert!(icon[0] >= left && icon[0] + icon[2] <= left + RAIL);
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
    fn desktop_bookmarks_and_shortcuts_stay_centered_as_alerts_and_connectors_change() {
        let mut s = workbench();
        s.bots = vec![
            json!({"id":"chat","unread":true}),
            json!({"id":"group","members":["chat"]}),
        ];
        s.selected = Some("chat".into());
        s.islands
            .push(json!({"id":"git","kind":"github","name":"GitHub"}));
        let mut rt = Runtime::new(s, crate::view::view, (1180., 800.), Env::new(false, 1.));
        let check = |rt: &mut Runtime<State>| {
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            let [left, _, w, _] = rt.presented("island-shelf").unwrap().0;
            assert_eq!(w, 40.0);
            for key in [
                "island-bookmark-one",
                "island-add",
                "settings-entry",
                "usage-entry",
            ] {
                let [x, y, w, h] = rt.presented(key).unwrap().0;
                assert_eq!((x, w, h), (left, RAIL, STEP), "{key}");
                let glyph = rt.presented(&format!("{key}/face/glyph")).unwrap().0;
                assert_eq!(glyph, [left, y, w, h], "{key}");
            }
        };
        // The open Bot pane and a developer-only bookmark have no slots on this rail.
        check(&mut rt);
        assert!(rt.find("island-bookmark-git").is_none());
        rt.update(|s, _| s.developer = true);
        check(&mut rt);
        assert!(rt.find("island-bookmark-git").is_some());
        rt.update(|s, _| s.developer = false);
        check(&mut rt);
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
        check(&mut rt);
        assert!(rt.find("island-badge-pinned").is_some());
        rt.update(|s, _| read_mail(s, true));
        check(&mut rt);
        rt.update(|s, _| s.bots[1]["unread"] = json!(true));
        check(&mut rt);
        assert!(rt.find("island-badge-collaboration").is_some());
        rt.update(|s, _| s.bots[1]["unread"] = json!(false));
        check(&mut rt);
        rt.update(|s, _| {
            s.island_dock.fresh.insert("one".into());
        });
        check(&mut rt);
        assert!(rt.find("island-badge-one").is_some());
        rt.update(|s, _| s.island_dock.fresh.clear());
        check(&mut rt);
        rt.update(|s, _| s.island_dock.layout.columns.clear());
        check(&mut rt);
        rt.update(|s, _| s.bots[0]["unread"] = json!(false));
        check(&mut rt);
    }

    #[test]
    fn desktop_bookmarks_keep_only_the_team_corner_and_fit_the_scoped_caption() {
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
        let [_, top, ..] = rt.presented("island-bookmark-shared").unwrap().0;
        assert_eq!(markers.len(), 1);
        let [mx, my, mw, mh] = markers[0];
        assert!(mx >= rail[0] + RAIL / 2.0 && mx + mw <= right);
        assert!(my >= top + STEP / 2.0 && my + mh <= top + STEP);
        for item in rt.state.islands.clone() {
            let key = format!("island-bookmark-{}", item["id"].as_str().unwrap());
            let name = item["name"].as_str().unwrap();
            let glyph = format!("{key}/face/glyph");
            let before = rt.presented(&glyph).unwrap().0;
            assert_eq!((before[0], before[2]), (rail[0], RAIL));
            let (x, y) = rt.find(&key).unwrap();
            dwell(&mut rt, x, y);
            rt.settle_all();
            rt.frame(0.0);
            let [left, _, width, _] = rt.presented(&key).unwrap().0;
            let caption = rt
                .presented(&format!("{key}/face/caption/title"))
                .unwrap()
                .0;
            let title = match item["kind"].as_str() {
                Some("github" | "notion") => format!("{name}\u{2003}{}", tr("个人")),
                Some("team-github") => format!("{name}\u{2003}{}", tr("团队")),
                _ => name.to_owned(),
            };
            let label = rt
                .elements()
                .into_iter()
                .find(|e| e.path.ends_with(&format!("{key}/face/caption/title")))
                .unwrap();
            assert_eq!(label.text.as_deref(), Some(title.as_str()));
            assert!(!label.text_cut);
            let button = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(&key))
                .unwrap();
            assert_eq!(button.label.as_deref(), Some(title.as_str()));
            let text_width = rune::text::measure(&title, &[], style, None).0;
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
    fn clicking_either_corner_of_a_team_bookmark_opens_only_that_account() {
        for corner in ["team", "island-badge-shared"] {
            let mut s = workbench();
            s.developer = true;
            s.islands = vec![
                json!({"id":"mine","kind":"github","name":"GitHub"}),
                json!({"id":"shared","kind":"team-github","name":"GitHub"}),
            ];
            s.island_dock.fresh.insert("shared".into());
            let mut rt = Runtime::new(s, crate::view::view, (1180., 800.), Env::new(false, 1.));
            rt.frame(0.);
            let glyph = |id| format!("island-bookmark-{id}/face/glyph");
            let (mine, shared) = (glyph("mine"), glyph("shared"));
            assert!(rt.find(&format!("{mine}/team")).is_none());
            let [x, y, w, h] = rt.presented(&shared).unwrap().0;
            let team = rt.presented(&format!("{shared}/team")).unwrap().0;
            let alert = rt.presented("island-badge-shared").unwrap().0;
            assert!(alert[1] + alert[3] <= team[1]);
            for r in [team, alert] {
                assert!(r[0] >= x + w / 2. && r[0] + r[2] <= x + w);
                assert!(r[1] >= y && r[1] + r[3] <= y + h);
            }
            let (x, y) = rt.find(&format!("{shared}/{corner}")).unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.);
            assert!(is_shown(&rt.state, "shared"));
            assert!(!is_shown(&rt.state, "mine"));
            assert!(!glance::shown(&rt.state));
            let (x, y) = rt.find(&mine).unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.);
            assert!(is_shown(&rt.state, "mine"));
        }
    }

    #[test]
    fn long_bookmark_captions_stay_on_screen_at_maximum_desktop_zoom() {
        let mut s = workbench();
        s.ui_size = crate::model::UI_SIZE_MAX;
        s.font_size = 18.;
        s.islands[0]["name"] =
            json!("Workshop schedule and travel plans for the international design conference");
        let mut rt = Runtime::new(s, crate::view::view, (761., 600.), Env::new(false, 1.));
        rt.frame(0.);
        let key = "island-bookmark-one";
        let rail = rt.presented("island-shelf").unwrap().0;
        let (x, y) = rt.find(key).unwrap();
        dwell(&mut rt, x, y);
        rt.settle_all();
        rt.frame(0.);
        let [left, _, width, _] = rt.presented(key).unwrap().0;
        assert!(width > rail[2] && left + width <= 761., "{left} + {width}");
        assert_eq!(rt.presented("island-shelf").unwrap().0, rail);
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
            let width = |rt: &Runtime<State>| tab(rt).map_or(RAIL, |[x, _, w, _]| x + w - rail[0]);
            let (x, y) = rt.find(key).unwrap();
            dwell(&mut rt, x, y);
            let target = rt.presented(key).unwrap().0[2];
            assert!(target > RAIL && target < RAIL + TAB_REACH - BOUNCE);
            if reduced {
                assert!(rt.presented("island-bookmark-one/face/caption").unwrap().0[2] > 0.0);
            }
            rt.frame(0.05);
            if reduced {
                assert_eq!(width(&rt), target);
            } else {
                assert!(
                    RAIL < width(&rt) && width(&rt) < target,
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
                    RAIL < width(&rt) && width(&rt) < next,
                    "width {}",
                    width(&rt)
                );
            }
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(width(&rt), RAIL);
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
                assert_eq!((x, w, h), (shelf[0], RAIL, STEP));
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
            (42, false, 0, Some("42"), waiting("42")),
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
            assert_eq!((w, h), (RAIL, STEP));
            let marks = (rt.elements().into_iter())
                .filter(|e| e.path.contains(&format!("{key}/marker/")) && e.role == "status")
                .collect::<Vec<_>>();
            assert_eq!(
                marks.len(),
                usize::from(count.is_some()) + usize::from(unread)
            );
            assert_eq!(marks.iter().find_map(|e| e.text.as_deref()), count);
            for mark in &marks {
                assert!(!mark.text_cut, "{count:?}");
                let [left, top, width, height] = mark.rect;
                assert!(left + width / 2. > x + w / 2. && left + width <= x + w);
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
        let long = "Workshop schedule and travel plans for the international design conference";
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
            assert_eq!((left, width), (shelf[0], RAIL));
            assert_eq!(shelf[2], width);
            let y = top + height * 0.5;
            let move_to = |rt: &mut Runtime<State>, x| {
                dwell(rt, x, y);
                rt.settle_all();
                rt.frame(0.0);
            };
            move_to(&mut rt, left + 18.0);
            let expanded = bounds(&mut rt, key)[2];
            assert_eq!(expanded == RAIL + MAX_CAPTION, help_title.is_some());
            assert!(expanded > RAIL);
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
                        RAIL + rt.presented(&title).unwrap().0[2] + 2.0 * LABEL_PAD
                    );
                } else {
                    assert_eq!(button.rect[2], RAIL);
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
        s.colour_theme = "#3a4fd1".into();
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
    fn a_bookmark_dropped_beside_the_chat_reads_what_it_shows() {
        for (id, kind) in [("pinned", "mail"), ("one", "calendar")] {
            let mut s = workbench();
            s.fixture = true;
            s.islands[0]["kind"] = "calendar".into();
            s.mail.session = Some(4);
            let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
            rt.frame(0.0);
            let read = |s: &State| match kind {
                "mail" => !s.mail.actions.is_empty(),
                _ => s.actions.iter().any(
                    |a| matches!(a, Action::ReadPanel(p) if p == "/connector-widgets/calendar"),
                ),
            };
            let (x, y) = rt.find(&format!("island-bookmark-{id}")).unwrap();
            rt.pointer_down(x, y);
            rt.pointer_move(35.0, 190.0);
            rt.frame(0.0);
            assert!(!read(&rt.state), "{kind}");
            rt.pointer_up(35.0, 190.0);
            rt.frame(0.0);
            assert_eq!(
                rt.state.island_dock.layout.columns,
                vec![vec![id], vec![BOT]]
            );
            assert!(read(&rt.state), "{kind}");
        }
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
        let (quote, edit) = (tr("引用到对话"), tr("让 Bot 修改"));
        let author = "W".repeat(30);
        for (id, covered, archived, words) in [
            ("one", false, false, Some(format!("{edit}\u{2003}{author}"))),
            ("one", true, false, None),
            ("two", false, false, Some(edit.clone())),
            ("pinned", false, false, None),
            ("calendar", false, false, Some(quote.clone())),
            ("notion", false, false, None),
            // The conversation in view takes nothing, that of another Bot does.
            ("calendar", false, true, None),
            ("two", false, true, None),
            ("one", false, true, Some(format!("{edit}\u{2003}{author}"))),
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
        assert!(card.meta.contains("genmuon/genmubot #30"), "{card:?}");
        assert_eq!(card.target, "https://github.com/genmuon/genmubot/pull/30");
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
        assert!(!drag_to_chat(&mut rt, row), "already quoted");
        assert_eq!(rt.state.selected_references().reply.as_ref(), Some(&reply));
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
            // The card's own title, a PR row in it (which opens on a click and is quoted on its
            // own), and the source that stands over a card without a title.
            let face = (rect[0] + 20.0, rect[1] + 12.0);
            let row = rt.find("widget-row-r.0.0.0").unwrap();
            let (rect, _) = rt.presented("widget-card-r.1").expect("a second card");
            let source = (rect[0] + 40.0, rect[1] + 20.0);
            for (part, from, card) in [
                ("face", face, "GitHub"),
                ("row", row, "修登录过期"),
                ("source", source, "今日"),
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
            // A figure that can be pressed carries its card too.
            rt.update(|s, _| {
                crate::view::widget::fixture_load(
                    s,
                    "fixture-widget",
                    r#"widget({ view: () => card({ source: "步数" },
                      stat({ label: "今天", value: "8,204", press: () => {} })) })"#,
                    json!({}),
                );
            });
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let stat = rt.elements();
            let stat = stat
                .iter()
                .find(|e| {
                    e.key
                        .as_deref()
                        .is_some_and(|k| k.starts_with("widget-stat-"))
                })
                .expect("a stat was drawn")
                .rect;
            rt.state.composition = Default::default();
            assert!(drag_to_chat(
                &mut rt,
                (stat[0] + stat[2] / 2.0, stat[1] + stat[3] / 2.0)
            ));
            let reply = rt.state.selected_references().reply;
            assert!(
                reply.as_ref().is_some_and(|r| r.text.contains("步数")),
                "zoom {zoom}: {reply:?}"
            );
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
            let sent = rt.state.mail.transfer_retry.as_ref();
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
            let start = if open == BOT { x + RAIL / 2. } else { x };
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
    fn calendar_badge_only_announces_the_current_phase() {
        for (kind, width) in [
            ("calendar", 1180.0),
            ("team-calendar", 1180.0),
            ("calendar", 390.0),
            ("team-calendar", 390.0),
        ] {
            let mut s = workbench();
            s.fixture = true;
            s.islands = vec![json!({"id": "cal-1", "name": "Calendar", "kind": kind, "emoji": ""})];
            s.island_dock.layout.columns.clear();
            show(&mut s, COLLAB);
            let path = super::connector_widget::calendar_week_path(&s, kind, 0);
            let mut rt = Runtime::new(s, crate::view::view, (width, 800.0), Env::new(false, 1.0));
            let now = chrono::Utc::now();
            let at = |mins| (now + chrono::Duration::minutes(mins)).to_rfc3339();
            for (start, end, expected) in [
                (30, 60, None),
                (10, 40, Some("即将有日程")),
                (-10, 20, Some("日程进行中")),
                (-40, -10, None),
            ] {
                rt.state.panel_cache.insert(
                    path.clone(),
                    json!({"events": [{"title": "Private event", "start": at(start), "end": at(end)}]}),
                );
                rt.invalidate();
                rt.frame(0.0);
                assert_eq!(
                    rt.find("island-badge-cal-1").is_some(),
                    expected.is_some(),
                    "{kind} at {start}, width {width}"
                );
                assert_eq!(
                    spoken_value(&rt, "island-bookmark-cal-1"),
                    expected.map(tr),
                    "{kind} at {start}, width {width}"
                );
            }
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
            count.rect[0] + count.rect[2] / 2. > rail[0] + RAIL / 2.
                && count.rect[0] + count.rect[2] <= rail[0] + RAIL
        );
        let (x, y) = rt.find("sidebar-restore").unwrap();
        let unread = |rt: &Runtime<State>| {
            rt.elements()
                .into_iter()
                .find(|e| {
                    e.path.contains("sidebar-restore/face/glyph/marker/")
                        && e.label == Some(tr("未读"))
                })
                .unwrap()
                .rect
        };
        let dot = unread(&rt);
        assert_eq!(dot, [rail[0] + RAIL - 11.0, y - STEP / 2.0 + 4.0, 5.0, 5.0]);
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
            assert!(before[0] >= rail[0] + RAIL / 2. && before[0] + before[2] <= rail[0] + RAIL);
            let key = format!("island-bookmark-{id}");
            let (x, y) = rt.find(&key).unwrap();
            if id != "mail-1" {
                assert_eq!(
                    before,
                    [rail[0] + RAIL - 11.0, y - STEP / 2.0 + 4.0, 5.0, 5.0]
                );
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
