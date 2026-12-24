//! Widgets as the bot's script (docs/widgets.md): QuickJS runs it on the UI thread, each call
//! capped at 50ms by `genmubot-widget`, and what it returns is drawn with the app's own parts.
//! Every request leaves the UI thread as a `Job`; `pump` runs them on short-lived threads.
use super::*;
use crate::composition::{MessageReply, ReplyFrom, trim_js};
use crate::model::segment;
use genmubot_widget::{Widget, reply};
use serde_json::{Map, json};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};

pub(super) mod answers;
mod nodes;
pub(crate) use answers::Replies;
#[cfg(test)]
mod tests;
pub(super) use nodes::{carried, overlays, overlays_for};

pub(crate) use genmubot_widget::reply::REPLY_CARD;
#[cfg(test)]
use genmubot_widget::reply::{REPLY_DEPTH, REPLY_PARTS, display_only};

const REPLY_CARD_CACHE_CAP: usize = 128;

// Share the original with the default view when no projection was needed. Local edits
// never enter a thread-wide cache, even for two identical replies.
type CachedReplyCard = Option<(Arc<Value>, Arc<Value>)>;

thread_local! {
    static REPLY_CARD_CACHE: RefCell<super::StrCache<CachedReplyCard>> =
        RefCell::new(super::BoundedCache::new(REPLY_CARD_CACHE_CAP, 4 * 1024 * 1024));
    static STREAM_CARD_CACHE: RefCell<super::StrCache<CachedReplyCard>> =
        RefCell::new(super::BoundedCache::new(4,1024*1024));
}

pub(super) fn clear_cache() {
    REPLY_CARD_CACHE.with(|cache| cache.borrow_mut().clear());
    STREAM_CARD_CACHE.with(|cache| cache.borrow_mut().clear());
}

fn parsed(source: &str, streaming: bool, edits: Option<&Value>) -> Option<Arc<Value>> {
    if source.len() > reply::MAX_BYTES {
        return None;
    }
    let cache = if streaming {
        &STREAM_CARD_CACHE
    } else {
        &REPLY_CARD_CACHE
    };
    let (root, initial) = cache.with(|cache| {
        cache.borrow_mut().get_or_insert_str(
            source,
            |v| {
                if v.as_ref()
                    .is_some_and(|(raw, view)| !Arc::ptr_eq(raw, view))
                {
                    source.len() * 2
                } else {
                    source.len()
                }
            },
            |_| {
                let mut root = reply::parse(source)?;
                answers::offer_reset(&mut root);
                let root = Arc::new(root);
                let initial = match reply::resolve(&root, None, false) {
                    std::borrow::Cow::Borrowed(_) => root.clone(),
                    std::borrow::Cow::Owned(tree) => Arc::new(tree),
                };
                Some((root, initial))
            },
        )
    })?;
    if let Some(edits) = edits
        && let std::borrow::Cow::Owned(tree) = reply::resolve(&root, Some(edits), false)
    {
        return Some(Arc::new(tree));
    }
    Some(initial)
}

#[cfg(test)]
pub(crate) fn reply_card(
    s: &State,
    k: &Kit,
    source: &str,
    streaming: bool,
    id: &str,
    from: Option<&str>,
) -> Option<El> {
    reply_card_highlighted(s, k, source, streaming, id, from, false)
}

pub(crate) fn reply_card_highlighted(
    s: &State,
    k: &Kit,
    source: &str,
    streaming: bool,
    id: &str,
    from: Option<&str>,
    highlighted: bool,
) -> Option<El> {
    let node = parsed(source, streaming, s.replies.values(id))?;
    let owner = s
        .selected
        .as_deref()
        .and_then(|chat| answers::author(&s.bots, chat, from))
        .unwrap_or_default();
    // Keep the same row and control keys across the last token. Reserving the handle
    // also prevents the last line from wrapping underneath a newly inserted button.
    let handle = (s.ready && !owner.is_empty()).then(|| {
        if streaming {
            answers::titled(&node).map_or_else(
                || el().w(28.).h(28.),
                |title| answers::title_chip(k, title, &crate::view::icons::PIN, false),
            )
        } else {
            answers::handle(s, k, id, source, &node, owner)
        }
    });
    // One width whatever the sentence above it: the card does not reflow as the reply
    // grows, and what is laid out by the card's width (a drawing's labels, a slider's
    // track) is laid out by the width it really has.
    let room = s.widgets.reply_room.get().clamp(120., 520.);
    let card = nodes::answer(s, k, (&node, owner), id, id, room, handle).w(room);
    // A reply that was stopped or cut mid-card keeps what arrived, and says it is not all.
    // The same shape while it arrives: a field being typed in keeps its place and focus.
    let note = (!streaming && node["p"]["partial"] == true).then(|| {
        text(tr("卡片没有写完，只显示已收到的部分"))
            .font(font(k, 12., 400.))
            .color(k.c.text_muted)
            .wrap_anywhere()
    });
    let mut block = col().gap(6.).child(card).children(note);
    if highlighted {
        block = block
            .radius(crate::theme::radius::MD)
            .fill(k.c.bg_accent.alpha(0.16));
    }
    Some(block)
}

/// A source without `every` is read once per opening.
const NEVER: Duration = Duration::from_secs(365 * 24 * 3600);
/// Wait before retrying a failed `GET /api/islands/{id}/data` hot-refresh.
const DATA_RETRY_BACKOFF: Duration = Duration::from_secs(5);
const MAX_WIDGET_IMAGES: usize = 24;

#[derive(Default)]
pub(crate) struct Widgets {
    pub(super) reply_room: Cell<f32>,
    live: HashMap<String, Live>,
    /// Requests waiting for `pump`; tests read and answer them with `finish`.
    pub(crate) jobs: Vec<Job>,
    session: Option<u32>,
    /// Keeps accepted by this session outlive the pane; code reads wait for them.
    saves: HashMap<String, Save>,
    /// Image addresses a render wanted; `poll` turns them into jobs.
    wanted: RefCell<HashSet<(String, Run, String)>>,
    /// Draw canvas bounds used to scale labels with the chart.
    pub(crate) cards: HashMap<String, [f32; 4]>,
    /// Hovered bar or data point per chart (`"{island}\n{key}"` -> index).
    pub(super) chart_hover: HashMap<String, usize>,
}

impl Widgets {
    pub(crate) fn has_live(&self) -> bool {
        !self.live.is_empty() || !self.jobs.is_empty()
    }

    fn clear_hover(&mut self, id: &str) {
        let prefix = format!("{id}\n");
        self.chart_hover.retain(|k, _| !k.starts_with(&prefix));
    }
}

thread_local! {
    /// Counted for the app, not for a `State`: a state replaced while an answer is on its way
    /// (another account and back, on the same backend session) never opens that answer's run again.
    static RUNS: Cell<u64> = const { Cell::new(0) };
}

/// The existing backend session plus one opening of one code version. Only that run may
/// consume a reply; request IDs and source names are reused by later openings.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Run {
    session: Option<u32>,
    serial: u64,
    version: String,
}

struct Save {
    run: Run,
    pending: Option<(Run, Value)>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Job {
    Code {
        island: String,
        run: Run,
    },
    Data {
        island: String,
        run: Run,
        data_version: String,
        data_gen: u64,
    },
    Source {
        island: String,
        run: Run,
        name: String,
    },
    Keep {
        island: String,
        run: Run,
        value: Value,
    },
    Approve {
        island: String,
        run: Run,
        version: String,
    },
    Secret {
        island: String,
        run: Run,
        name: String,
        value: String,
    },
    Request {
        island: String,
        run: Run,
        call: u64,
        body: Value,
    },
    Image {
        island: String,
        run: Run,
        url: String,
    },
}

struct Live {
    run: Run,
    /// The backend list and code response, never the guest VM's derived manifest or seen.
    manifest: Value,
    bot_id: Option<String>,
    data_version: String,
    reloading_data: Option<String>,
    data_gen: u64,
    data_retry_after: Option<Instant>,
    code: String,
    widget: Option<Widget>,
    tree: Value,
    /// The one sentence to show instead of the parts: a load, render or handler error.
    error: Option<String>,
    /// A line under the parts that does not replace them (a save that failed).
    note: Option<String>,
    loading: bool,
    data: Map<String, Value>,
    kept: Value,
    /// Cached compact JSON of `data` for private-source URL checks; cleared whenever `data` changes.
    data_text: RefCell<Option<String>>,
    errors: Map<String, Value>,
    due: HashMap<String, Instant>,
    fetching: HashSet<String>,
    timers: Vec<(u64, Duration, Instant)>,
    /// `request()` calls waiting for the owner; the first one is on screen.
    asks: VecDeque<Ask>,
    sending: bool,
    /// The server's 403 for a source: `needs_approval` or `needs_secret:name`.
    blocked: Option<String>,
    width: f32,
    dark: bool,
    /// https pictures of this run: an address is fetched once, true once answered.
    fetched: HashMap<String, bool>,
    fetched_order: VecDeque<String>,
    images: HashMap<String, rune::Image>,
    image_order: VecDeque<String>,
    /// https image URLs referenced by the current rendered tree; protected from eviction.
    active_images: HashSet<String>,
}

struct Ask {
    body: Value,
    /// Only the host's current input event can grant this, never the widget's JSON.
    immediate: bool,
}

impl Live {
    fn busy(&self) -> bool {
        self.loading
            || self.sending
            || self.reloading_data.is_some()
            || !self.fetching.is_empty()
            || (self.widget.is_none() && self.error.is_none())
            || self.fetched.values().any(|done| !done)
    }

    // A temporary collapse pauses idle panes. In-flight replies still require a visible run,
    // so a pane waiting for one must be reopened instead of resuming a stale loading state.
    fn can_pause(&self, s: &State, id: &str) -> bool {
        super::island_dock::parked(s, id)
            && !self.busy()
            && self.run.session == s.widgets.session
            && island(s, id).is_some_and(|item| {
                is_widget(item)
                    && item["version"] == self.run.version
                    && item["manifest"] == self.manifest
                    && item["bot_id"].as_str() == self.bot_id.as_deref()
                    && readable(item, self)
            })
    }

    fn new(run: Run, item: &Value) -> Self {
        Self {
            run,
            manifest: item["manifest"].clone(),
            bot_id: item["bot_id"].as_str().map(str::to_owned),
            data_version: item["data_version"].as_str().unwrap_or_default().to_owned(),
            reloading_data: None,
            data_gen: 0,
            data_retry_after: None,
            code: String::new(),
            widget: None,
            tree: Value::Null,
            error: None,
            note: None,
            loading: false,
            data: Map::new(),
            kept: Value::Null,
            data_text: RefCell::new(None),
            errors: Map::new(),
            due: HashMap::new(),
            fetching: HashSet::new(),
            timers: Vec::new(),
            asks: VecDeque::new(),
            sending: false,
            blocked: None,
            width: 270.0,
            dark: false,
            fetched: HashMap::new(),
            fetched_order: VecDeque::new(),
            images: HashMap::new(),
            image_order: VecDeque::new(),
            active_images: HashSet::new(),
        }
    }

    fn image_cap(&self) -> usize {
        MAX_WIDGET_IMAGES.max(self.active_images.len())
    }

    fn prune_fetched(&mut self) {
        let cap = self.image_cap();
        while self.fetched.len() > cap {
            let evict_pos = self
                .fetched_order
                .iter()
                .position(|u| !self.active_images.contains(u) && self.fetched.get(u) == Some(&true))
                .or_else(|| {
                    self.fetched_order
                        .iter()
                        .position(|u| !self.active_images.contains(u))
                });
            let Some(evict_pos) = evict_pos else {
                break;
            };
            let Some(old) = self.fetched_order.remove(evict_pos) else {
                break;
            };
            self.fetched.remove(&old);
            self.images.remove(&old);
            self.image_order.retain(|u| u != &old);
        }
    }

    fn prune_images(&mut self) {
        let cap = self.image_cap();
        while self.images.len() > cap {
            let Some(pos) = self
                .image_order
                .iter()
                .position(|u| !self.active_images.contains(u))
            else {
                break;
            };
            let Some(old) = self.image_order.remove(pos) else {
                break;
            };
            self.images.remove(&old);
            self.fetched.remove(&old);
            self.fetched_order.retain(|u| u != &old);
        }
        self.prune_fetched();
    }

    fn record_fetch(&mut self, url: String) -> bool {
        if self.fetched.contains_key(&url) {
            return false;
        }
        self.fetched.insert(url.clone(), false);
        self.fetched_order.push_back(url);
        self.prune_fetched();
        true
    }

    fn insert_image(&mut self, url: String, image: rune::Image) {
        if let Some(pos) = self.image_order.iter().position(|u| u == &url) {
            self.image_order.remove(pos);
        }
        self.image_order.push_back(url.clone());
        self.images.insert(url, image);
        self.prune_images();
    }

    fn with_data_text<R>(&self, f: impl FnOnce(&str) -> R) -> R {
        let mut slot = self.data_text.borrow_mut();
        if slot.is_none() {
            *slot = Some(serde_json::to_string(&self.data).unwrap_or_default());
        }
        f(slot.as_deref().unwrap_or_default())
    }

    fn render(&mut self) {
        let Some(widget) = &self.widget else { return };
        match widget.render() {
            Ok(tree) => self.accept_tree(tree),
            Err(error) => self.error = Some(error),
        }
    }

    fn private_sources(&self) -> bool {
        self.manifest["sources"]
            .as_object()
            .into_iter()
            .flat_map(|sources| sources.values())
            .any(|source| {
                source["connector"].is_string()
                    || source["headers"]
                        .as_object()
                        .into_iter()
                        .flat_map(|headers| headers.values())
                        .any(|header| {
                            header
                                .as_str()
                                .is_some_and(|text| text.contains("{secret:"))
                        })
            })
    }

    fn allows_url(&self, address: &str) -> bool {
        let private = self.private_sources();
        if !private {
            return allowed_url(false, &self.code, "", address);
        }
        self.with_data_text(|data| allowed_url(true, &self.code, data, address))
    }

    fn accept_tree(&mut self, tree: Value) {
        let private = self.private_sources();
        fn checked(tree: &Value, private: bool, code: &str, data: &str) -> bool {
            let props = &tree["p"];
            for key in ["logo", "cover", "image", "open"] {
                if props[key]
                    .as_str()
                    .is_some_and(|url| !allowed_url(private, code, data, url))
                {
                    return false;
                }
            }
            let address = match tree["t"].as_str() {
                Some("image") => props["src"].as_str(),
                Some("link") => props["url"].as_str(),
                _ => None,
            };
            if address.is_some_and(|url| !allowed_url(private, code, data, url)) {
                return false;
            }
            tree["c"]
                .as_array()
                .into_iter()
                .flatten()
                .all(|child| checked(child, private, code, data))
        }
        let ok = if private {
            let slot = self.data_text.get_mut();
            if slot.is_none() {
                *slot = Some(serde_json::to_string(&self.data).unwrap_or_default());
            }
            checked(&tree, true, &self.code, slot.as_deref().unwrap_or_default())
        } else {
            checked(&tree, false, &self.code, "")
        };
        if ok {
            fn collect_tree_images(tree: &Value, out: &mut HashSet<String>) {
                let props = &tree["p"];
                for key in ["logo", "cover", "image"] {
                    if let Some(url) = props[key].as_str()
                        && url.starts_with("https://")
                    {
                        out.insert(url.to_owned());
                    }
                }
                if tree["t"].as_str() == Some("image")
                    && let Some(url) = props["src"].as_str()
                    && url.starts_with("https://")
                {
                    out.insert(url.to_owned());
                }
                for child in tree["c"].as_array().into_iter().flatten() {
                    collect_tree_images(child, out);
                }
            }
            self.active_images.clear();
            collect_tree_images(&tree, &mut self.active_images);
            self.tree = tree;
            self.error = None;
            self.prune_images();
        } else {
            self.error = Some(tr("挂件链接不在其代码或数据源允许的范围内"));
        }
    }

    fn set(&mut self, patch: Value) {
        if let Some(widget) = &self.widget
            && let Err(error) = widget.set(&patch)
        {
            self.error = Some(error);
        }
    }

    fn sources(&self) -> Vec<(String, u64)> {
        self.manifest["sources"]
            .as_object()
            .map(|sources| {
                sources
                    .iter()
                    .map(|(name, s)| (name.clone(), s["every"].as_u64().unwrap_or(0)))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn secrets(&self) -> Vec<String> {
        self.manifest["needs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|need| need.as_str()?.strip_prefix("secret:").map(str::to_owned))
            .collect()
    }
}

/// Final native-host check: VM-side declarations and seen can be changed by the guest.
fn allowed_url(private: bool, code: &str, data: &str, address: &str) -> bool {
    if let Some((kind, bytes)) = address.split_once(";base64,")
        && matches!(
            kind,
            "data:image/png" | "data:image/jpeg" | "data:image/gif" | "data:image/webp"
        )
        && !bytes.is_empty()
        && bytes
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"+/=".contains(&byte))
    {
        return true;
    }
    address.starts_with("https://")
        && address.len() > "https://".len()
        && address.encode_utf16().count() <= 2048
        && !address.chars().any(char::is_whitespace)
        && (!private || code.contains(address) || data.contains(address))
}

/// The URL held by a drawn link/row is checked again when its actual click is consumed.
pub(super) fn open_url(s: &mut State, id: &str, address: String) {
    let Some(live) = s.widgets.live.get_mut(id) else {
        // An app's own widget has no program; its links come from the app, https only.
        if address.starts_with("https://")
            && island(s, id)
                .and_then(super::connector_widget::kind)
                .is_some()
        {
            s.dispatch(Action::OpenUrl(address));
        }
        return;
    };
    if live.allows_url(&address) {
        s.dispatch(Action::OpenUrl(address));
    } else {
        live.error = Some(tr("挂件链接不在其代码或数据源允许的范围内"));
    }
}

pub(super) fn island<'a>(s: &'a State, id: &str) -> Option<&'a Value> {
    s.islands.iter().find(|item| item["id"] == id)
}

fn island_mut<'a>(s: &'a mut State, id: &str) -> Option<&'a mut Value> {
    s.islands.iter_mut().find(|item| item["id"] == id)
}

/// Parts drawn for a widget that has no program (an app's own widget): the same renderer.
pub(super) fn parts(s: &State, k: &Kit, id: &str, node: &Value) -> El {
    nodes::tree(s, k, id, node)
}

/// What [`parts`] reads beyond its node, for whoever keeps the result between draws.
pub(super) fn parts_env(s: &State, id: &str) -> impl std::hash::Hash + use<> {
    (
        s.widgets.live.get(id).map(|live| live.width.to_bits()),
        super::conversation::typing(s, super::quota::PHONE),
    )
}

pub(super) fn preview_status(s: &State, id: &str) -> (bool, bool) {
    let Some(live) = s.widgets.live.get(id) else {
        return (false, false);
    };
    let reading = live.loading || live.reloading_data.is_some() || !live.fetching.is_empty();
    (reading, live.error.is_some())
}

/// A card as the chat quotes it.
pub(super) fn displayed<'a>(s: &'a State, id: &str) -> Option<&'a Value> {
    s.widgets
        .live
        .get(id)
        .map(|live| &live.tree)
        .filter(|tree| !tree.is_null())
}

pub(super) fn reply_tree(s: &State, id: &str) -> Option<Arc<Value>> {
    let source = s.replies.pin(id).and_then(|p| p["source"].as_str())?;
    parsed(source, false, s.replies.values(id))
}

pub(super) fn markdown(card: &Value) -> String {
    nodes::markdown(card)
}

/// A plain widget (not mail) whose code the server has.
pub(super) fn is_widget(item: &Value) -> bool {
    item["kind"].is_null() && item["version"].as_str().is_some_and(|v| !v.is_empty())
}

impl Job {
    fn run_scope(&self) -> &Run {
        match self {
            Self::Code { run, .. }
            | Self::Data { run, .. }
            | Self::Source { run, .. }
            | Self::Keep { run, .. }
            | Self::Approve { run, .. }
            | Self::Secret { run, .. }
            | Self::Request { run, .. }
            | Self::Image { run, .. } => run,
        }
    }

    fn island(&self) -> &str {
        match self {
            Self::Code { island, .. }
            | Self::Data { island, .. }
            | Self::Source { island, .. }
            | Self::Keep { island, .. }
            | Self::Approve { island, .. }
            | Self::Secret { island, .. }
            | Self::Request { island, .. }
            | Self::Image { island, .. } => island,
        }
    }

    fn run(&self, api: &genmubot_client_core::Api) -> Result<Value, String> {
        let at = |island: &str, rest: &str| format!("/islands/{}{rest}", segment(island));
        if self.run_scope().session != api.session() {
            return Err(tr("后台连接已断开，请重试"));
        }
        match self {
            Self::Code { island, .. } => api.get(&at(island, "/code")),
            Self::Data { island, .. } => api.get(&at(island, "/data")),
            Self::Source { island, run, name } => api.post_slow(
                &at(island, &format!("/sources/{}", segment(name))),
                json!({ "version": run.version }),
                30,
            ),
            Self::Keep { island, value, .. } => api.post(&at(island, "/data"), value.clone()),
            Self::Approve {
                island, version, ..
            } => api.post(&at(island, "/approve"), json!({ "version": version })),
            Self::Secret {
                island,
                name,
                value,
                ..
            } => api.put(
                &at(island, &format!("/secrets/{}", segment(name))),
                json!({ "value": value }),
            ),
            Self::Request { island, body, .. } => {
                api.post_slow(&at(island, "/request"), body.clone(), 30)
            }
            Self::Image { island, run, url } => api.post_slow(
                &at(island, "/image"),
                json!({ "url": url, "version": run.version }),
                30,
            ),
        }
    }
}

fn ctx(s: &State, id: &str, item: Option<&Value>) -> Value {
    let currency = s.boot["currency"]
        .as_str()
        .filter(|code| matches!(*code, "USD" | "JPY" | "CNY"))
        .unwrap_or("USD");
    json!({
        "locale": genmubot_client_core::i18n::current(),
        "currency": currency,
        "island_id": id,
        "bot_id": item.and_then(|item| item["bot_id"].as_str()),
    })
}

fn extract_kept(reply: &Value) -> Value {
    if let Some(obj) = reply.as_object() {
        if let Some(kept) = obj.get("kept") {
            return kept.clone();
        }
        if let Some(data) = obj.get("data") {
            return data.clone();
        }
    }
    reply.clone()
}

/// Shown widget panes, in dock order.
fn shown(s: &State) -> Vec<String> {
    super::island_dock::shown_ids(s)
        .into_iter()
        .filter(|id| island(s, id).is_some_and(is_widget))
        .collect()
}

/// Returns the next wake and whether a widget changed without waiting for a reply.
pub(crate) fn poll(s: &mut State, now: Instant, main_visible: bool) -> (Option<Duration>, bool) {
    let shown = shown(s);
    let gone: Vec<_> = s
        .widgets
        .live
        .iter()
        .filter(|(id, live)| {
            if shown.contains(id) {
                island(s, id).is_none_or(|item| item["version"] != live.run.version)
            } else {
                !live.can_pause(s, id)
            }
        })
        .map(|(id, _)| id.clone())
        .collect();
    for id in gone {
        // Saving lives outside Live, so closing neither loses B nor sends it alongside A.
        s.widgets.live.remove(&id);
        s.widgets.clear_hover(&id);
    }
    let mut wake: Option<Instant> = None;
    let mut changed = false;
    let mut soon = |at: Instant| wake = Some(wake.map_or(at, |w| w.min(at)));
    for id in shown {
        if !super::island_dock::showing_body(s, &id, main_visible) {
            // Keep the VM, but skip missed ticks and defer new code reads until visible.
            if let Some(live) = s.widgets.live.get_mut(&id) {
                for (_, every, at) in &mut live.timers {
                    if *at <= now {
                        *at = now + *every;
                    }
                }
            }
            continue;
        }
        let Some(item) = island(s, &id).cloned() else {
            continue;
        };
        if !s.widgets.live.contains_key(&id) {
            let serial = RUNS.with(|runs| runs.replace(runs.get() + 1) + 1);
            let run = Run {
                session: s.widgets.session,
                serial,
                version: item["version"].as_str().unwrap_or_default().to_owned(),
            };
            s.widgets.clear_hover(&id);
            s.widgets.live.insert(id.clone(), Live::new(run, &item));
        }
        let live = s.widgets.live.get_mut(&id).expect("shown run");
        if live.widget.is_none()
            && !live.loading
            && live.error.is_none()
            && !s.widgets.saves.contains_key(&id)
        {
            live.loading = true;
            s.widgets.jobs.push(Job::Code {
                island: id.clone(),
                run: live.run.clone(),
            });
            continue;
        }
        if live.widget.is_none() {
            continue;
        }
        let item_bot_id = item["bot_id"].as_str().map(str::to_owned);
        if live.bot_id != item_bot_id {
            live.bot_id = item_bot_id;
            live.set(json!({ "bot_id": live.bot_id }));
            live.render();
            changed = true;
        }
        if let Some(server_dv) = item.get("data_version").and_then(Value::as_str) {
            if server_dv == live.data_version {
                live.data_retry_after = None;
            } else if live.reloading_data.as_deref() != Some(server_dv)
                && !s.widgets.saves.contains_key(&id)
            {
                match live.data_retry_after {
                    Some(retry_at) if retry_at > now => soon(retry_at),
                    _ => {
                        live.data_retry_after = None;
                        live.data_gen = live.data_gen.wrapping_add(1);
                        let data_gen = live.data_gen;
                        live.reloading_data = Some(server_dv.to_owned());
                        s.widgets.jobs.push(Job::Data {
                            island: id.clone(),
                            run: live.run.clone(),
                            data_version: server_dv.to_owned(),
                            data_gen,
                        });
                    }
                }
            }
        }
        if readable(&item, live) {
            for (name, every) in live.sources() {
                if live.fetching.contains(&name) {
                    continue;
                }
                let due = *live.due.entry(name.clone()).or_insert(now);
                if due <= now {
                    live.fetching.insert(name.clone());
                    live.due.insert(
                        name.clone(),
                        now + if every == 0 {
                            NEVER
                        } else {
                            Duration::from_secs(every)
                        },
                    );
                    s.widgets.jobs.push(Job::Source {
                        island: id.clone(),
                        run: live.run.clone(),
                        name,
                    });
                } else if due - now < NEVER / 2 {
                    soon(due);
                }
            }
        }
        let fired: Vec<u64> = live
            .timers
            .iter_mut()
            .filter(|(_, _, at)| *at <= now)
            .map(|(timer, every, at)| {
                *at = now + *every;
                *timer
            })
            .collect();
        for timer in fired {
            let effects = s
                .widgets
                .live
                .get(&id)
                .and_then(|live| live.widget.as_ref())
                .map(|w| w.tick(timer));
            apply(s, &id, effects, now, false);
            changed = true;
        }
        if let Some(live) = s.widgets.live.get(&id) {
            for (_, _, at) in &live.timers {
                soon(*at);
            }
        }
    }
    let wanted: Vec<_> = s.widgets.wanted.borrow_mut().drain().collect();
    for (id, run, url) in wanted {
        if super::island_dock::showing_body(s, &id, main_visible)
            && current(s, &id, &run)
            && let Some(live) = s.widgets.live.get_mut(&id)
            && live.allows_url(&url)
            && live.record_fetch(url.clone())
        {
            s.widgets.jobs.push(Job::Image {
                island: id,
                run,
                url,
            });
        }
    }
    (wake.map(|at| at.saturating_duration_since(now)), changed)
}

fn approved(item: &Value) -> bool {
    let approval = &item["approval"];
    approval["needed"] != true || approval["granted"] == true
}

/// Whether this run may read its sources: allowed, not refused since, every secret filled.
fn readable(item: &Value, live: &Live) -> bool {
    approved(item)
        && live.blocked.is_none()
        && live
            .secrets()
            .iter()
            .all(|name| item["secrets"][name] == true)
}

/// Applies what a handler, timer or reply asked for, then draws again.
fn apply(
    s: &mut State,
    id: &str,
    effects: Option<Result<Value, String>>,
    now: Instant,
    direct: bool,
) {
    let Some(effects) = effects else { return };
    let Some(live) = s.widgets.live.get_mut(id) else {
        return;
    };
    let effects = match effects {
        Ok(effects) => effects,
        Err(error) => {
            live.error = Some(error);
            return;
        }
    };
    if let Some(value) = effects.get("keep") {
        live.kept = value.clone();
        live.data_gen = live.data_gen.wrapping_add(1);
        live.reloading_data = None;
        live.data_retry_after = None;
        let run = live.run.clone();
        if let Some(save) = s.widgets.saves.get_mut(id) {
            save.pending = Some((run, value.clone()));
        } else {
            s.widgets.saves.insert(
                id.into(),
                Save {
                    run: run.clone(),
                    pending: None,
                },
            );
            s.widgets.jobs.push(Job::Keep {
                island: id.into(),
                run,
                value: value.clone(),
            });
        }
    }
    let live = s.widgets.live.get_mut(id).expect("still live");
    live.asks.extend(
        effects["requests"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|body| Ask {
                immediate: direct && appearance(body),
                body: body.clone(),
            }),
    );
    for name in effects["refresh"].as_array().into_iter().flatten() {
        match name.as_str() {
            Some(name) => {
                live.due.insert(name.into(), now);
            }
            None => live.due.values_mut().for_each(|at| *at = now),
        }
    }
    if let Some(timers) = effects["timers"].as_array() {
        let old = std::mem::take(&mut live.timers);
        live.timers = timers
            .iter()
            .filter_map(|pair| {
                let timer = pair[0].as_u64()?;
                let every = Duration::from_millis(pair[1].as_u64()?.max(16));
                let at = old
                    .iter()
                    .find(|(t, ..)| *t == timer)
                    .map_or(now + every, |(.., at)| *at);
                Some((timer, every, at))
            })
            .collect();
    }
    live.render();
    let opened: Vec<String> = effects["open"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|url| url.as_str().map(str::to_owned))
        .collect();
    for url in opened {
        open_url(s, id, url);
    }
    if s.widgets
        .live
        .get(id)
        .is_some_and(|live| live.asks.front().is_some_and(|ask| ask.immediate))
    {
        accept(s, id);
    }
}

fn appearance(ask: &Value) -> bool {
    ask["connector"] == genmubot_widget::OWN
        && ask["method"] == "PATCH"
        && ask["path"] == genmubot_widget::LOOK
}

/// A keep() still on its way to the server.
pub(super) fn saving(s: &State, id: &str) -> bool {
    s.widgets.saves.contains_key(id)
}

/// A press, change or submit on part handler `handler`.
pub(super) fn fire(s: &mut State, run: Option<&Run>, id: &str, handler: u64, value: Value) {
    let Some(run) = run else { return };
    if !s.ready || (!s.fixture && s.backend_session != run.session) || !current(s, id, run) {
        return;
    }
    let effects = s
        .widgets
        .live
        .get(id)
        .and_then(|live| live.widget.as_ref())
        .map(|w| w.event(handler, &value));
    apply(s, id, effects, Instant::now(), true);
}

/// The pane's content width, as `width` in the widget's ctx.
pub(super) fn measured(s: &mut State, id: &str, width: f32) {
    let Some(live) = s.widgets.live.get_mut(id) else {
        return;
    };
    if live.widget.is_some() && (live.width - width).abs() >= 1.0 {
        live.width = width;
        live.set(json!({ "width": width.round() }));
        live.render();
    }
}

/// Whether the pane is drawn dark, as `dark` in the widget's ctx.
fn themed(s: &mut State, id: &str, dark: bool) {
    let Some(live) = s.widgets.live.get_mut(id) else {
        return;
    };
    if live.widget.is_some() && live.dark != dark {
        live.dark = dark;
        live.set(json!({ "dark": dark }));
        live.render();
    }
}

pub(crate) fn run_scope(s: &State, id: &str) -> Option<Run> {
    s.widgets.live.get(id).map(|live| live.run.clone())
}

fn current(s: &State, id: &str, run: &Run) -> bool {
    run.session == s.widgets.session
        && s.widgets.live.get(id).is_some_and(|live| &live.run == run)
        && island(s, id).is_some_and(|item| item["version"].as_str() == Some(run.version.as_str()))
        && super::island_dock::is_shown(s, id)
}

/// The answer to a job, from `pump` or a test.
pub(crate) fn finish(s: &mut State, job: Job, result: Result<Value, String>) {
    let run = job.run_scope();
    if run.session != s.widgets.session || (!s.fixture && s.backend_session != run.session) {
        return;
    }
    if let Job::Image { island, run, url } = &job
        && let Some(live) = s.widgets.live.get_mut(island)
        && &live.run == run
        && let Some(done) = live.fetched.get_mut(url)
    {
        *done = true;
    }
    // Keep acknowledgements must drain even after closing. All other replies belong only
    // to the still-shown run, including the exact version the owner allowed.
    if !matches!(job, Job::Keep { .. }) && !current(s, job.island(), run) {
        return;
    }
    let now = Instant::now();
    match job {
        Job::Image { island, url, .. } => {
            let Ok(Value::String(encoded)) = result else {
                return;
            };
            use base64::Engine;
            if let (Some(cache), Ok(bytes)) = (
                &s.images,
                base64::engine::general_purpose::STANDARD.decode(encoded),
            ) {
                let image = cache.load(bytes);
                if let Some(live) = s.widgets.live.get_mut(&island) {
                    live.insert_image(url, image);
                }
            }
        }
        Job::Code { island, run } => {
            let item = self::island(s, &island).cloned();
            let base = ctx(s, &island, item.as_ref());
            let Some(live) = s.widgets.live.get_mut(&island) else {
                return;
            };
            live.loading = false;
            let reply = match result {
                Ok(reply) => reply,
                Err(error) => {
                    live.error = Some(error);
                    return;
                }
            };
            if reply["version"].as_str() != Some(run.version.as_str()) {
                return;
            }
            live.code = reply["code"].as_str().unwrap_or_default().to_owned();
            if let Some(dv) = reply.get("data_version").and_then(Value::as_str) {
                live.data_version = dv.to_owned();
            }
            live.reloading_data = None;
            live.data_retry_after = None;
            live.data_gen = live.data_gen.wrapping_add(1);
            match Widget::load(&live.code) {
                Ok(widget) => {
                    // Top-level every() and the like: handled once, before the first render.
                    let initial = widget.initial_effects().clone();
                    live.widget = Some(widget);
                    live.kept = reply["kept"].clone();
                    let mut patch = base;
                    patch["kept"] = reply["kept"].clone();
                    patch["width"] = json!(live.width.round());
                    live.set(patch);
                    apply(s, &island, Some(Ok(initial)), now, false);
                }
                Err(error) => live.error = Some(error),
            }
        }
        Job::Data {
            island,
            data_version,
            data_gen,
            ..
        } => {
            let saving = s.widgets.saves.contains_key(&island);
            let Some(live) = s.widgets.live.get_mut(&island) else {
                return;
            };
            if live.data_gen != data_gen
                || live.reloading_data.as_deref() != Some(data_version.as_str())
            {
                return;
            }
            live.reloading_data = None;
            if saving {
                return;
            }
            match result {
                Ok(reply) => {
                    let fresh = extract_kept(&reply);
                    let reply_dv = reply
                        .get("data_version")
                        .and_then(Value::as_str)
                        .unwrap_or(&data_version);
                    live.data_version = reply_dv.to_owned();
                    live.data_retry_after = None;
                    live.note = None;
                    live.kept = fresh.clone();
                    if live.widget.is_some() {
                        live.set(json!({ "kept": fresh }));
                        live.render();
                    }
                }
                Err(error) => {
                    live.data_retry_after = Some(now + DATA_RETRY_BACKOFF);
                    live.note = Some(genmubot_client_core::i18n::t(
                        "挂件数据同步失败：{0}",
                        &[&error],
                    ));
                }
            }
        }
        Job::Source { island, name, .. } => {
            // Access can change while a connector read is in flight. Drain the request
            // but never hand its data to a widget that can no longer read this source.
            let allowed = self::island(s, &island)
                .zip(s.widgets.live.get(&island))
                .is_some_and(|(item, live)| readable(item, live));
            let Some(live) = s.widgets.live.get_mut(&island) else {
                return;
            };
            live.fetching.remove(&name);
            if !allowed && result.is_ok() {
                live.due.remove(&name);
                return;
            }
            match result {
                Ok(reply) => {
                    live.data.insert(name.clone(), reply["data"].clone());
                    *live.data_text.get_mut() = None;
                    live.errors.remove(&name);
                }
                Err(error) => {
                    if error == "needs_approval" || error.starts_with("needs_secret:") {
                        live.blocked = Some(error.clone());
                    }
                    live.errors.insert(name.clone(), Value::String(error));
                }
            }
            let patch = json!({ "data": live.data, "errors": live.errors });
            live.set(patch);
            live.render();
        }
        Job::Keep { island, run, .. } => {
            if !s
                .widgets
                .saves
                .get(&island)
                .is_some_and(|save| save.run == run)
            {
                return;
            }
            let save = s.widgets.saves.remove(&island).expect("active save");
            if current(s, &island, &run) {
                let live = s.widgets.live.get_mut(&island).expect("current run");
                match result {
                    Ok(reply) => {
                        live.note = None;
                        if let Some(dv) = reply.get("data_version").and_then(Value::as_str) {
                            live.data_version = dv.to_owned();
                        }
                    }
                    Err(error) => {
                        live.note = Some(genmubot_client_core::i18n::t(
                            "挂件内容没保存：{0}",
                            &[&error],
                        ));
                    }
                }
            }
            if let Some((run, value)) = save.pending {
                s.widgets.saves.insert(
                    island.clone(),
                    Save {
                        run: run.clone(),
                        pending: None,
                    },
                );
                s.widgets.jobs.push(Job::Keep { island, run, value });
            }
        }
        Job::Approve {
            island,
            version,
            run,
        } => match result {
            Ok(_) if version == run.version => {
                if let Some(item) = island_mut(s, &island) {
                    item["approval"]["granted"] = true.into();
                }
                unblock(s, &island, now);
            }
            Ok(_) => {}
            Err(error) => note(s, &island, error),
        },
        Job::Secret { island, name, .. } => match result {
            Ok(_) => {
                if let Some(item) = island_mut(s, &island) {
                    if !item["secrets"].is_object() {
                        item["secrets"] = json!({});
                    }
                    item["secrets"][&name] = true.into();
                }
                s.edits.remove(&secret_key(&island, &name));
                unblock(s, &island, now);
            }
            Err(error) => note(s, &island, error),
        },
        Job::Request {
            island, call, body, ..
        } => {
            // Shown at once, as a click on the settings page is; the sync finds nothing to do.
            if result.is_ok() && appearance(&body) {
                crate::controller::apply_shared_preferences(s, &body["body"]);
            }
            let Some(live) = s.widgets.live.get_mut(&island) else {
                return;
            };
            live.sending = false;
            let effects = live.widget.as_ref().map(|w| match &result {
                Ok(reply) => w.done(call, &reply["reply"], None),
                Err(error) => w.done(call, &Value::Null, Some(error)),
            });
            apply(s, &island, effects, now, false);
        }
    }
}

fn note(s: &mut State, id: &str, error: String) {
    if let Some(live) = s.widgets.live.get_mut(id) {
        live.note = Some(error);
    }
}

fn unblock(s: &mut State, id: &str, now: Instant) {
    if let Some(live) = s.widgets.live.get_mut(id) {
        live.blocked = None;
        live.note = None;
        live.due.values_mut().for_each(|at| *at = now);
    }
}

fn secret_key(id: &str, name: &str) -> String {
    format!("widget-secret-{id}-{name}")
}

type Done = (Job, Result<Value, String>);

thread_local! {
    static DONE: (std::sync::mpsc::Sender<Done>, RefCell<std::sync::mpsc::Receiver<Done>>) = {
        let (send, receive) = std::sync::mpsc::channel();
        (send, RefCell::new(receive))
    };
}

thread_local! {
    static API: RefCell<Option<genmubot_client_core::Api>> = const { RefCell::new(None) };
}

/// The owner's API for the widgets' requests, as the controller connects it on every platform.
pub(crate) fn connected(api: genmubot_client_core::Api) {
    API.with(|slot| *slot.borrow_mut() = Some(api));
}

/// Desktop and phone alike: advance the widgets, send their jobs through the owner's API and
/// take the answers back.
pub fn pump(s: &mut State, tx: &mut rune::Tx) -> bool {
    let api = API.with(|slot| slot.borrow().clone());
    let session = api.as_ref().and_then(|api| api.session());
    if s.widgets.session != session {
        s.widgets = Widgets {
            session,
            ..Widgets::default()
        };
    }
    let Some(api) = api.filter(|api| api.is_current() && s.ready) else {
        // The session reset above discards foreign work. Preserve accepted saves while
        // this same session is still loading its bootstrap snapshot.
        return false;
    };
    // A phone draws only while it is in front.
    let visible = cfg!(any(target_os = "ios", target_os = "android")) || crate::desktop::visible();
    let now = Instant::now();
    let (wake, mut changed) = poll(s, now, visible);
    let wake = match (wake, super::connector_widget::poll(s, now, visible)) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    DONE.with(|(send, receive)| {
        for job in std::mem::take(&mut s.widgets.jobs) {
            if !matches!(job, Job::Keep { .. }) && !current(s, job.island(), job.run_scope()) {
                if let Job::Image { island, run, url } = job
                    && let Some(live) = s.widgets.live.get_mut(&island)
                    && live.run == run
                {
                    live.fetched.remove(&url);
                    live.fetched_order.retain(|u| u != &url);
                }
                continue;
            }
            let (send, api) = (send.clone(), api.clone());
            std::thread::spawn(move || {
                let result = job.run(&api);
                let _ = send.send((job, result));
            });
        }
        let answers: Vec<_> = receive.borrow().try_iter().collect();
        changed |= !answers.is_empty();
        for (job, result) in answers {
            finish(s, job, result);
        }
    });
    let busy = s
        .widgets
        .live
        .iter()
        .any(|(id, live)| live.busy() && super::island_dock::showing_body(s, id, visible))
        || !s.widgets.saves.is_empty()
        || !s.widgets.jobs.is_empty();
    let wake = match (wake, busy) {
        (Some(wake), true) => Some(wake.min(Duration::from_millis(100))),
        (None, true) => Some(Duration::from_millis(100)),
        (wake, false) => wake,
    };
    if let Some(wake) = wake {
        tx.wake_after(wake.max(Duration::from_millis(16)));
    }
    changed
}

/// Headless scenes load a widget's code and sources without a server.
#[cfg(any(test, feature = "fixtures"))]
pub(crate) fn fixture_load(s: &mut State, id: &str, code: &str, data: Value) {
    // Scenes have no server list; explicitly supply the same saved declaration snapshot.
    if let Some(item) = island_mut(s, id) {
        item["manifest"] = Widget::load(code)
            .map(|widget| widget.manifest().clone())
            .unwrap_or(Value::Null);
    }
    super::island_dock::fixture_show(s, id);
    let version = island(s, id)
        .and_then(|item| item["version"].as_str())
        .unwrap_or("v1")
        .to_owned();
    s.widgets.live.remove(id);
    s.widgets.clear_hover(id);
    poll(s, Instant::now(), true);
    let job = s
        .widgets
        .jobs
        .iter()
        .position(|job| matches!(job, Job::Code { island, .. } if island == id))
        .map(|at| s.widgets.jobs.remove(at))
        .expect("fixture code read");
    finish(
        s,
        job,
        Ok(json!({ "code": code, "version": version, "kept": null })),
    );
    if let Some(sources) = data.as_object() {
        for (name, value) in sources {
            let run = run_scope(s, id).expect("fixture run");
            finish(
                s,
                Job::Source {
                    island: id.into(),
                    run,
                    name: name.clone(),
                },
                Ok(json!({ "data": value })),
            );
        }
    }
}

/// Headless scenes press the first button a widget drew, as an owner would.
#[cfg(any(test, feature = "fixtures"))]
pub(crate) fn fixture_press_first(s: &mut State, id: &str) {
    fn first(node: &Value) -> Option<u64> {
        if node["t"] == "button" {
            return node["p"]["press"]["$h"].as_u64();
        }
        node["c"].as_array()?.iter().find_map(first)
    }
    if let Some(h) = s.widgets.live.get(id).and_then(|live| first(&live.tree)) {
        let run = run_scope(s, id);
        fire(s, run.as_ref(), id, h, Value::Null);
    }
}

/// Drag sources outside the widget renderer can still stage a plain quote.
pub fn stage_quote(s: &mut State, name: &str, text: &str) {
    stage_card(s, name, text, None);
}

pub(super) fn stage_card(
    s: &mut State,
    name: &str,
    text: &str,
    mut card: Option<crate::composition::WidgetCard>,
) {
    if trim_js(text).is_empty() || s.backend_session.is_none() && !s.fixture {
        return;
    }
    if s.selected.is_none()
        && let Some(main) = s
            .bots
            .iter()
            .find(|bot| bot["main"] == true)
            .and_then(|bot| bot["id"].as_str())
    {
        s.select_bot(main.to_owned());
    }
    if let Some(card) = &mut card
        && !card.matches_row(text)
    {
        card.target.clear();
    }
    let Some(scope) = s.composition_scope() else {
        return;
    };
    let result = if let Some(card) = card {
        s.composition.append_source(
            scope.conversation,
            crate::composition::WidgetSource {
                card,
                name: name.to_owned(),
                text: text.to_owned(),
            },
        )
    } else {
        s.composition.reply_with_sources(
            scope.conversation,
            MessageReply {
                sources: vec![],
                card: None,
                entry: 0,
                from: ReplyFrom::Island,
                text: text.to_owned(),
                name: Some(name.to_owned()),
            },
        )
    };
    if let Err(error) = result {
        s.error = Some(error);
    }
}

/// After the server clears a widget's stored data, reset an open runtime's `kept` cleanly.
pub(super) fn cleared(s: &mut State, id: &str) {
    let Some(live) = s.widgets.live.get_mut(id) else {
        return;
    };
    live.kept = Value::Null;
    live.data_version.clear();
    live.reloading_data = None;
    live.data_retry_after = None;
    live.data_gen = live.data_gen.wrapping_add(1);
    if live.widget.is_some() {
        live.set(json!({ "kept": Value::Null }));
        live.render();
    }
}

/// Top-level `data` and `kept` key names for an open widget (names only, never values).
pub(super) fn diagnostic_keys(s: &State, id: &str) -> (Vec<String>, Vec<String>) {
    let Some(live) = s.widgets.live.get(id) else {
        return (Vec::new(), Vec::new());
    };
    let mut data_keys: Vec<String> = live.data.keys().cloned().collect();
    data_keys.sort();
    let mut kept_keys: Vec<String> = live
        .kept
        .as_object()
        .map(|obj| obj.keys().cloned().collect())
        .unwrap_or_default();
    kept_keys.sort();
    (data_keys, kept_keys)
}

/// The pane body: the checks the server asks for, then the parts or the error.
pub(super) fn body(s: &State, k: &Kit, id: &str) -> El {
    let Some(item) = island(s, id) else {
        return el();
    };
    let live = s.widgets.live.get(id);
    let mut page = col().key(format!("widget-{id}")).w_full().gap(10.0);
    if let Some(schedule_error) = item["schedule_error"]
        .as_str()
        .map(str::trim)
        .filter(|e| !e.is_empty())
    {
        page = page.child(schedule_warning(s, k, id, schedule_error));
    }
    let blocked = live.and_then(|l| l.blocked.as_deref());
    let needs_approval = !approved(item) || blocked == Some("needs_approval");
    let busy = !s.ready;
    if needs_approval {
        page = page.child(approval(s, k, id, item, busy));
    }
    let missing: Vec<String> = live
        .map(Live::secrets)
        .unwrap_or_default()
        .into_iter()
        .filter(|name| {
            item["secrets"][name] != true
                || blocked.is_some_and(|b| b.strip_prefix("needs_secret:") == Some(name))
        })
        .collect();
    if !needs_approval {
        for name in &missing {
            page = page.child(secret(s, k, id, name, busy));
        }
    }
    if let Some(ask) = live
        .and_then(|l| l.asks.front())
        .filter(|ask| !ask.immediate)
    {
        page = page.child(confirm(
            s,
            k,
            id,
            &ask.body,
            live.is_some_and(|l| l.sending),
        ));
    }
    match live {
        Some(Live {
            error: Some(error), ..
        }) => page = page.child(failure(s, k, id, error)),
        Some(live) if !live.tree.is_null() => {
            page = page.child(nodes::tree(s, k, id, &live.tree));
        }
        _ => {
            page = page.child(
                row()
                    .key("widget-loading")
                    .w_full()
                    .h(80.0)
                    .center()
                    .child(super::parts::spinner(k, 16.0)),
            )
        }
    }
    if let Some(note) = live.and_then(|l| l.note.as_deref()) {
        page = page.child(
            text(note)
                .key("widget-note")
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted)
                .wrap_anywhere(),
        );
    }
    // Mounted anew when the theme turns or a program arrives, so `ctx.dark` follows both.
    let (dark, themed_id) = (k.dark, id.to_owned());
    let loaded = live.filter(|l| l.widget.is_some()).map(|l| l.run.serial);
    page = page.child(
        el().key(format!("widget-theme-{dark}-{loaded:?}"))
            .absolute(0.0, 0.0)
            .on_layout(move |s: &mut State, _| themed(s, &themed_id, dark)),
    );
    use crate::theme::RING;
    let measured_id = id.to_owned();
    let scroll = col()
        .key("widget-scroll")
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(page)
        .on_layout(move |s: &mut State, rect| measured(s, &measured_id, rect[2] - RING));
    // Reaches out by a focused field's ring and pads it back; the scrollbar's own room is
    // enough on the right.
    super::parts::scrollbar(k, scroll.pl(RING).pt(RING))
        .ml(-RING)
        .mt(-RING)
}

/// A boxed notice in the pane: a title, lines, and its own controls under them.
fn notice(k: &Kit, key: &str, title: String, lines: Vec<String>, controls: El) -> El {
    let mut card = crate::theme::raise_on(k, col(), crate::theme::face_fill(k))
        .key(key)
        .w_full()
        .gap(6.0)
        .padding(12.0)
        .radius(crate::theme::radius::MD)
        .child(
            text(title)
                .font(font(k, 13.0, 600.0))
                .color(k.c.text_base)
                .wrap_anywhere(),
        );
    for line in lines {
        card = card.child(
            text(line)
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted)
                .wrap_anywhere(),
        );
    }
    card.child(controls.mt(4.0))
}

fn approval(s: &State, k: &Kit, id: &str, item: &Value, busy: bool) -> El {
    let asks = item["approval"]["asks"]
        .as_array()
        .into_iter()
        .flatten()
        // The server writes these lines in Chinese with the names filled in.
        .filter_map(|ask| ask.as_str())
        .map(|ask| format!("• {}", genmubot_client_core::i18n::t_server(ask)))
        .collect();
    let version = s
        .widgets
        .live
        .get(id)
        .map(|live| live.run.version.clone())
        .filter(|v| !v.is_empty())
        .or_else(|| item["version"].as_str().map(str::to_owned))
        .unwrap_or_default();
    let island = id.to_owned();
    notice(
        k,
        "widget-approval",
        tr("这个挂件要你允许："),
        asks,
        row().justify_end().w_full().child(
            crate::theme::Button::new(tr("允许"))
                .variant(rune_kit::ButtonVariant::Submit)
                .control_size(rune_kit::ControlSize::Small)
                .disabled(busy)
                .on_press(move |s: &mut State| {
                    let Some(run) = run_scope(s, &island) else {
                        return;
                    };
                    if run.version != version || !current(s, &island, &run) {
                        return;
                    }
                    s.widgets.jobs.push(Job::Approve {
                        island: island.clone(),
                        run,
                        version: version.clone(),
                    });
                })
                .build_keeps_typing(k)
                .key("widget-approve"),
        ),
    )
}

fn secret(s: &State, k: &Kit, id: &str, name: &str, busy: bool) -> El {
    let key = secret_key(id, name);
    let edit = s.edits.get(&key).cloned().unwrap_or_default();
    let ready = !busy && !trim_js(&edit.text).is_empty();
    let (edit_key, save_key) = (key.clone(), key.clone());
    let (island, secret) = (id.to_owned(), name.to_owned());
    let save = move |s: &mut State| {
        let value = s
            .edits
            .get(&save_key)
            .map(|e| trim_js(&e.text).to_owned())
            .unwrap_or_default();
        if !value.is_empty() {
            let Some(run) = run_scope(s, &island) else {
                return;
            };
            s.widgets.jobs.push(Job::Secret {
                island: island.clone(),
                run,
                name: secret.clone(),
                value,
            });
        }
    };
    let save_again = save.clone();
    let field = TextInput::new(&edit)
        .secure()
        .label(name.to_owned())
        .placeholder(tr("密钥"))
        .width(None)
        .disabled(busy)
        .on_edit(move |s: &mut State| s.edits.entry(edit_key.clone()).or_default())
        .on_submit(move |s: &mut State, _| save_again(s))
        .build(k)
        .key(format!("widget-secret-{name}"))
        .grow(1.0)
        .min_w(0.0);
    notice(
        k,
        &format!("widget-secret-card-{name}"),
        genmubot_client_core::i18n::t("填写密钥「{0}」", &[name]),
        vec![tr("只存在你的服务器上，挂件读不到。")],
        row().w_full().gap(6.0).center_y().child(field).child(
            crate::theme::Button::new(tr("保存"))
                .variant(rune_kit::ButtonVariant::Submit)
                .control_size(rune_kit::ControlSize::Small)
                .disabled(!ready)
                .on_press(save)
                .build_keeps_typing(k)
                .key(format!("widget-secret-save-{name}")),
        ),
    )
}

/// Like an approval in the chat, in words and never in code: the service, a verb, and what the
/// request carries as rows.
fn confirm(s: &State, k: &Kit, id: &str, ask: &Value, sending: bool) -> El {
    use super::timeline::approvals;
    // The queue keeps the original operation; only the displayed copy is redacted.
    let mut shown = crate::presentation::redacted_approval_display(ask);
    let method = shown["method"].as_str().unwrap_or("POST").to_owned();
    let path = shown["path"].as_str().unwrap_or_default().to_owned();
    let own = shown["connector"] == genmubot_widget::OWN;
    let (service, doing) = if own {
        // Which Bot, by the name the owner knows it by.
        let place: Vec<&str> = path
            .split('/')
            .map(|part| {
                let bot = s.bots.iter().find(|bot| bot["id"] == part);
                bot.and_then(|bot| bot["name"].as_str()).unwrap_or(part)
            })
            .collect();
        shown["path"] = place.join("/").into();
        (
            "Genmubot",
            genmubot_widget::change(&method, &path)
                .map_or_else(|| approvals::doing(&method, &path), tr),
        )
    } else {
        (
            approvals::connector(s, ask["connector"].as_str().unwrap_or_default()),
            approvals::doing(&method, &path),
        )
    };
    let ask = &shown;
    let (cancel_id, accept_id) = (id.to_owned(), id.to_owned());
    let controls = row()
        .w_full()
        .gap(6.0)
        .justify_end()
        .child(
            crate::theme::Button::new(tr("取消"))
                .variant(rune_kit::ButtonVariant::Ghost)
                .control_size(rune_kit::ControlSize::Small)
                .disabled(sending)
                .on_press(move |s: &mut State| decline(s, &cancel_id))
                .build_keeps_typing(k)
                .key("widget-request-cancel"),
        )
        .child(
            crate::theme::Button::new(tr("批准"))
                .variant(rune_kit::ButtonVariant::Submit)
                .control_size(rune_kit::ControlSize::Small)
                .loading(sending)
                .disabled(sending)
                .on_press(move |s: &mut State| accept(s, &accept_id))
                .build_keeps_typing(k)
                .key("widget-request-confirm"),
        );
    notice(
        k,
        "widget-request",
        tr("挂件要替你操作："),
        vec![format!("{service}\u{2003}{doing}")],
        col()
            .w_full()
            .gap(10.0)
            .children(approvals::asked(ask, true, &[], k))
            .child(controls),
    )
}

fn accept(s: &mut State, id: &str) {
    if !run_scope(s, id).is_some_and(|run| current(s, id, &run)) {
        return;
    }
    let Some(live) = s.widgets.live.get_mut(id) else {
        return;
    };
    if live.sending {
        return;
    }
    let Some(ask) = live.asks.pop_front() else {
        return;
    };
    live.sending = true;
    let call = ask.body["id"].as_u64().unwrap_or_default();
    let mut body = ask.body;
    if let Some(fields) = body.as_object_mut() {
        fields.remove("id");
    }
    s.widgets.jobs.push(Job::Request {
        island: id.into(),
        run: live.run.clone(),
        call,
        body,
    });
}

fn decline(s: &mut State, id: &str) {
    let Some(live) = s.widgets.live.get_mut(id) else {
        return;
    };
    let Some(ask) = live.asks.pop_front() else {
        return;
    };
    let call = ask.body["id"].as_u64().unwrap_or_default();
    let effects = live
        .widget
        .as_ref()
        .map(|w| w.done(call, &Value::Null, Some("The owner declined")));
    apply(s, id, effects, Instant::now(), false);
}

fn schedule_warning(s: &State, k: &Kit, id: &str, error: &str) -> El {
    let ink = k.c.warning.fg;
    let (island, said) = (id.to_owned(), error.to_owned());
    row()
        .key("widget-schedule-error")
        .role("alert")
        .w_full()
        .gap(6.0)
        .px(10.0)
        .py(6.0)
        .center_y()
        .radius(crate::theme::radius::MD)
        .fill(crate::theme::tint(k))
        .child(
            rune::icon(&icons::TRIANGLE_ALERT, 16.0)
                .color(ink)
                .a11y_hidden(),
        )
        .child(
            text(error.to_owned())
                .font(font(k, 12.0, 400.0))
                .color(ink)
                .max_lines(2)
                .wrap_anywhere()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            crate::theme::Button::new(tr("让 AI 修"))
                .variant(rune_kit::ButtonVariant::Ghost)
                .control_size(rune_kit::ControlSize::Small)
                .disabled(!s.ready || s.busy)
                .on_press(move |s: &mut State| {
                    super::island_dock::ask_fix(s, &island, &said, "schedule")
                })
                .build_keeps_typing(k)
                .key("widget-schedule-fix"),
        )
}

fn failure(s: &State, k: &Kit, id: &str, error: &str) -> El {
    let (again, island, said) = (id.to_owned(), id.to_owned(), error.to_owned());
    notice(
        k,
        "widget-error",
        tr("挂件出错了"),
        vec![error.to_owned()],
        row()
            .w_full()
            .gap(6.0)
            .justify_end()
            .child(
                crate::theme::Button::new(tr("重试"))
                    .control_size(rune_kit::ControlSize::Small)
                    .disabled(!s.ready)
                    // A new run loads the code again, as closing and opening the pane does.
                    .on_press(move |s: &mut State| {
                        s.widgets.live.remove(&again);
                        s.widgets.clear_hover(&again);
                    })
                    .build_keeps_typing(k)
                    .key("widget-retry"),
            )
            .child(
                crate::theme::Button::new(tr("让 AI 修"))
                    .control_size(rune_kit::ControlSize::Small)
                    .disabled(!s.ready || s.busy)
                    .on_press(move |s: &mut State| {
                        super::island_dock::ask_fix(s, &island, &said, "runtime")
                    })
                    .build_keeps_typing(k)
                    .key("widget-fix"),
            ),
    )
}

/// A source can be refreshed only while its current widget can read it.
pub(super) fn refresh_enabled(s: &State, id: &str) -> Option<bool> {
    let live = s.widgets.live.get(id)?;
    (!live.sources().is_empty() && readable(island(s, id)?, live))
        .then_some(s.ready && live.fetching.is_empty())
}

pub(super) fn refresh_sources(s: &mut State, id: &str) {
    if refresh_enabled(s, id) == Some(true)
        && let Some(live) = s.widgets.live.get_mut(id)
    {
        let now = Instant::now();
        live.due.values_mut().for_each(|at| *at = now);
    }
}

pub(super) fn refresh_key(s: &State, k: &Kit, id: &str) -> Option<El> {
    let enabled = refresh_enabled(s, id)?;
    let id = id.to_owned();
    Some(icon_button_off(
        format!("island-refresh-{id}"),
        tr("刷新"),
        &icons::REFRESH,
        super::island_dock::key_size(s, &id),
        k,
        !enabled,
        move |s| refresh_sources(s, &id),
    ))
}

#[cfg(test)]
mod cache_tests {
    use super::*;

    #[test]
    fn live_widget_caps_images_and_fetched_at_lru_limit_and_caches_data_text() {
        let mut live = Live::new(
            Run {
                session: Some(1),
                serial: 1,
                version: "v1".into(),
            },
            &json!({
                "manifest": {
                    "sources": {
                        "feed": {"connector": "github"}
                    }
                }
            }),
        );
        let images = rune::ImageCache::new(std::sync::Arc::new(|| {}));
        let pixel = base64::Engine::decode(
            &base64::engine::general_purpose::STANDARD,
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8/5+hHgAHggJ/PchI7wAAAABJRU5ErkJggg==",
        )
        .unwrap();

        for i in 0..(MAX_WIDGET_IMAGES + 8) {
            let url = format!("https://example.test/img/{i}.png");
            assert!(live.record_fetch(url.clone()));
            *live.fetched.get_mut(&url).unwrap() = true;
            live.insert_image(url, images.load(pixel.clone()));
            assert!(live.images.len() <= MAX_WIDGET_IMAGES);
            assert!(live.fetched.len() <= MAX_WIDGET_IMAGES);
        }
        assert_eq!(live.images.len(), MAX_WIDGET_IMAGES);
        assert_eq!(live.fetched.len(), MAX_WIDGET_IMAGES);
        assert!(!live.images.contains_key("https://example.test/img/0.png"));
        assert!(!live.fetched.contains_key("https://example.test/img/0.png"));
        assert!(live.images.contains_key("https://example.test/img/8.png"));

        // Private source URL check computes data_text lazily once and invalidates when data changes.
        assert!(live.data_text.borrow().is_none());
        live.data
            .insert("feed".into(), json!({"url": "https://example.test/first"}));
        *live.data_text.get_mut() = None;
        assert!(live.allows_url("https://example.test/first"));
        assert!(!live.allows_url("https://example.test/second"));
        assert!(live.data_text.borrow().is_some());

        live.data
            .insert("feed".into(), json!({"url": "https://example.test/second"}));
        *live.data_text.get_mut() = None;
        assert!(live.allows_url("https://example.test/second"));
        assert!(!live.allows_url("https://example.test/first"));
    }

    #[test]
    fn live_widget_protects_visible_tree_images_above_cap_from_eviction_thrash() {
        let mut live = Live::new(
            Run {
                session: Some(1),
                serial: 2,
                version: "v1".into(),
            },
            &json!({}),
        );
        let images = rune::ImageCache::new(std::sync::Arc::new(|| {}));
        let pixel = base64::Engine::decode(
            &base64::engine::general_purpose::STANDARD,
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8/5+hHgAHggJ/PchI7wAAAABJRU5ErkJggg==",
        )
        .unwrap();

        let count = MAX_WIDGET_IMAGES + 8;
        let urls: Vec<String> = (0..count)
            .map(|i| format!("https://example.test/gallery/{i}.png"))
            .collect();
        let children: Vec<Value> = urls
            .iter()
            .map(|url| json!({"t": "image", "p": {"src": url}}))
            .collect();
        live.accept_tree(json!({"t": "stack", "p": {}, "c": children}));
        assert_eq!(live.active_images.len(), count);

        for url in &urls {
            assert!(live.record_fetch(url.clone()));
            *live.fetched.get_mut(url).unwrap() = true;
            live.insert_image(url.clone(), images.load(pixel.clone()));
        }
        // All 32 visible images stay cached and never trigger re-fetch thrashing.
        assert_eq!(live.images.len(), count);
        assert_eq!(live.fetched.len(), count);
        for url in &urls {
            assert!(live.images.contains_key(url));
            assert!(!live.record_fetch(url.clone()));
        }

        // Updating the tree to 2 images prunes stale entries back to MAX_WIDGET_IMAGES while
        // preserving the 2 currently visible ones.
        live.accept_tree(json!({
            "t": "stack",
            "p": {},
            "c": [
                {"t": "image", "p": {"src": urls[0]}},
                {"t": "image", "p": {"src": urls[1]}}
            ]
        }));
        assert_eq!(live.images.len(), MAX_WIDGET_IMAGES);
        assert_eq!(live.fetched.len(), MAX_WIDGET_IMAGES);
        assert!(live.images.contains_key(&urls[0]));
        assert!(live.images.contains_key(&urls[1]));
    }
}
