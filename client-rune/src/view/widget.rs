//! Widgets as the bot's script (docs/widgets.md): QuickJS runs it on the UI thread, each call
//! capped at 50ms by `genmubot-widget`, and what it returns is drawn with the app's own parts.
//! Every request leaves the UI thread as a `Job`; `pump` runs them on a bounded worker pool.
use super::*;
use super::{connector_widget as cw, island_dock};
use crate::composition::{MessageReply, ReplyFrom, trim_js};
use crate::model::segment;
use crate::theme::{self as T, radius as R};
use genmubot_client_core::i18n;
use genmubot_widget::{Widget, reply};
use rune_kit::ButtonVariant as BV;
use serde_json::{Map, json};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

pub(super) mod answers;
pub(crate) mod nodes;
pub(crate) use answers::Replies;
#[cfg(test)]
mod tests;
pub(super) use nodes::{carried, overlays, overlays_for};

pub(crate) use genmubot_widget::reply::REPLY_CARD;

const REPLY_CARD_CACHE_CAP: usize = 128;
const RESOLVED_CACHE_CAP: usize = 64;

// Share the original with the default view when no projection was needed. Local edits
// are cached per card ID with the revision and the parsed card they came from, so steady-state frames
// never re-clone or re-project an edited reply card.
type CachedReplyCard = Option<(Arc<Value>, Arc<Value>)>;
type ResolvedEntry = (u64, Arc<Value>, Arc<Value>);

thread_local! {
    static REPLY_CARD_CACHE: RefCell<super::StrCache<CachedReplyCard>> =
        RefCell::new(super::BoundedCache::new(REPLY_CARD_CACHE_CAP, 4 * 1024 * 1024));
    static STREAM_CARD_CACHE: RefCell<super::StrCache<CachedReplyCard>> =
        RefCell::new(super::BoundedCache::new(4, 1024 * 1024));
    static RESOLVED_CARD_CACHE: RefCell<HashMap<String, ResolvedEntry>> =
        RefCell::new(HashMap::new());
}

pub(super) fn clear_cache() {
    REPLY_CARD_CACHE.with(|cache| cache.borrow_mut().clear());
    STREAM_CARD_CACHE.with(|cache| cache.borrow_mut().clear());
    RESOLVED_CARD_CACHE.with(|cache| cache.borrow_mut().clear());
    nodes::clear_draw_cache();
}

fn parsed_base(source: &str, streaming: bool) -> CachedReplyCard {
    if source.len() > reply::MAX_BYTES {
        return None;
    }
    let cache = if streaming {
        &STREAM_CARD_CACHE
    } else {
        &REPLY_CARD_CACHE
    };
    cache.with(|c| {
        c.borrow_mut().get_or_insert_str(
            source,
            |v| {
                source.len()
                    * (usize::from(v.as_ref().is_some_and(|(a, b)| !Arc::ptr_eq(a, b))) + 1)
            },
            |_| {
                let mut root = reply::parse(source)?;
                answers::offer_reset(&mut root);
                let root = Arc::new(root);
                let initial = match reply::resolve(&root, None, false) {
                    std::borrow::Cow::Borrowed(_) => Arc::clone(&root),
                    std::borrow::Cow::Owned(tree) => Arc::new(tree),
                };
                Some((root, initial))
            },
        )
    })
}

pub(super) fn parsed(source: &str, streaming: bool) -> Option<Arc<Value>> {
    parsed_base(source, streaming).map(|(_, initial)| initial)
}

pub(super) fn parsed_for(s: &State, source: &str, streaming: bool, id: &str) -> Option<Arc<Value>> {
    let (root, initial) = parsed_base(source, streaming)?;
    let Some(edits) = s.replies.values(id) else {
        return Some(initial);
    };
    let rev = s.replies.revision;
    RESOLVED_CARD_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some((r, of, tree)) = cache.get(id)
            && *r == rev
            && Arc::ptr_eq(of, &root)
        {
            return Some(Arc::clone(tree));
        }
        let resolved = match reply::resolve(&root, Some(edits), false) {
            std::borrow::Cow::Borrowed(_) => Arc::clone(&initial),
            std::borrow::Cow::Owned(tree) => Arc::new(tree),
        };
        if cache.len() >= RESOLVED_CACHE_CAP && !cache.contains_key(id) {
            cache.clear();
        }
        cache.insert(id.to_owned(), (rev, root, Arc::clone(&resolved)));
        Some(resolved)
    })
}

fn pane_txt(k: &Kit, sz: f32, w: f32, c: Color, s: impl rune::el::IntoTextStr) -> El {
    text(s).font(font(k, sz, w)).color(c).wrap_anywhere()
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
    let node = parsed_for(s, source, streaming, id)?;
    let owner = s
        .selected
        .as_deref()
        .and_then(|c| answers::author(&s.bots, c, from))
        .unwrap_or_default();
    let handle = (s.ready && !owner.is_empty()).then(|| {
        if streaming {
            answers::titled(&node).map_or_else(
                || el().w(28.).h(28.),
                |title| answers::title_chip(k, title, &icons::PIN, false),
            )
        } else {
            answers::handle(s, k, id, source, &node, owner)
        }
    });
    let room = s.widgets.reply_room.get().max(120.);
    let card = nodes::answer(s, k, (&node, owner), id, id, room, handle).w(room);
    let note = (!streaming && node["p"]["partial"] == true).then(|| {
        T::inset(k).px(12.).py(8.).child(pane_txt(
            k,
            13.,
            400.,
            k.c.text_muted,
            tr("卡片没有写完，只显示已收到的部分"),
        ))
    });
    let block = col().gap(6.).child(card).children(note);
    Some(if highlighted {
        block
            .radius(R::MD)
            .fill(T::accent_wash(k, T::raised_fill(k)))
    } else {
        block
    })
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
    /// Last measured pane width per widget so reopening renders at the right width immediately.
    pane_widths: HashMap<String, f32>,
}

impl Widgets {
    pub(crate) fn has_live(&self) -> bool {
        !self.live.is_empty() || !self.jobs.is_empty()
    }

    fn clear_hover(&mut self, id: &str) {
        let prefix = format!("{id}\n");
        self.chart_hover.retain(|k, _| !k.starts_with(&prefix));
    }

    fn drop_live(&mut self, id: &str) {
        self.live.remove(id);
        self.clear_hover(id);
    }
}

fn live_mut<'a>(s: &'a mut State, id: &str) -> Option<&'a mut Live> {
    s.widgets.live.get_mut(id)
}

thread_local! {
    /// Counted for the app, not for a `State`: a state replaced while an answer is on its way
    /// (another account and back, on the same backend session) never opens that answer's run again.
    static RUNS: Cell<u64> = const { Cell::new(0) };
}

/// The existing backend session plus one opening of one code version. Only that run may
/// consume a reply; request IDs and source names are reused by later openings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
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

/// Single-map image/fetch LRU keyed by URL with generation ordering.
#[derive(Default)]
struct ImageStore {
    /// Whether it was answered, its order (0: it failed and may be asked for again), the picture
    /// and how many answers it took.
    entries: HashMap<String, (bool, u64, Option<rune::Image>, u8)>,
    seq: u64,
}

impl ImageStore {
    pub(super) fn get(&self, url: &str) -> Option<&rune::Image> {
        self.entries.get(url)?.2.as_ref()
    }

    #[cfg(test)]
    fn contains_key(&self, url: &str) -> bool {
        self.entries.get(url).is_some_and(|e| e.2.is_some())
    }

    fn put(
        &mut self,
        url: String,
        img: Option<rune::Image>,
        cap: usize,
        active: &HashSet<String>,
    ) -> bool {
        let old = self.entries.get(&url);
        if img.is_none() && old.is_some_and(|e| e.1 != 0) {
            return false;
        }
        let tries = old.map_or(0, |e| e.3);
        self.seq = self.seq.wrapping_add(1);
        self.entries
            .insert(url, (img.is_some(), self.seq, img, tries));
        self.prune(cap, active);
        true
    }

    /// Lets the pictures that failed be asked for again. One that failed three times is gone.
    fn retry(&mut self) {
        for (done, order, img, tries) in self.entries.values_mut() {
            if *done && img.is_none() && *tries < 3 {
                *order = 0;
            }
        }
    }

    fn prune(&mut self, cap: usize, active: &HashSet<String>) {
        while self.entries.len() > cap {
            let Some(old) = self
                .entries
                .iter()
                .filter(|(u, _)| !active.contains(*u))
                .min_by_key(|(_, (done, seq, ..))| (!done, *seq))
                .map(|(u, _)| u.clone())
            else {
                break;
            };
            self.entries.remove(&old);
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.values().filter(|e| e.2.is_some()).count()
    }

    #[cfg(test)]
    fn fetched_len(&self) -> usize {
        self.entries.len()
    }
}

#[derive(Default)]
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
    tree_rev: u64,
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
    images: ImageStore,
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
            || self.images.entries.values().any(|e| !e.0)
    }

    fn can_pause(&self, s: &State, id: &str) -> bool {
        island_dock::parked(s, id)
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
            width: UNMEASURED,
            ..Self::default()
        }
    }

    fn bump_data(&mut self) {
        self.reloading_data = None;
        self.data_retry_after = None;
        self.data_gen = self.data_gen.wrapping_add(1);
    }

    fn update(&mut self, patch: Value) {
        self.set(patch);
        self.render();
    }

    fn record_fetch(&mut self, url: String) -> bool {
        self.images.put(
            url,
            None,
            MAX_WIDGET_IMAGES.max(self.active_images.len()),
            &self.active_images,
        )
    }

    fn insert_image(&mut self, url: String, image: rune::Image) {
        self.images.put(
            url,
            Some(image),
            MAX_WIDGET_IMAGES.max(self.active_images.len()),
            &self.active_images,
        );
    }

    fn with_data_text<R>(&self, f: impl FnOnce(&str) -> R) -> R {
        let mut slot = self.data_text.borrow_mut();
        f(slot.get_or_insert_with(|| serde_json::to_string(&self.data).unwrap_or_default()))
    }

    fn render(&mut self) {
        if let Some(widget) = &self.widget {
            match widget.render() {
                Ok(tree) => self.accept_tree(tree),
                Err(error) => self.error = Some(error),
            }
        }
    }

    fn private_sources(&self) -> bool {
        self.manifest["sources"]
            .as_object()
            .into_iter()
            .flat_map(Map::values)
            .any(|s| {
                s["connector"].is_string()
                    || s["headers"]
                        .as_object()
                        .into_iter()
                        .flat_map(Map::values)
                        .any(|h| h.as_str().is_some_and(|t| t.contains("{secret:")))
            })
    }

    fn allows_url(&self, address: &str) -> bool {
        if self.private_sources() {
            self.with_data_text(|data| allowed_url(true, &self.code, data, address))
        } else {
            allowed_url(false, &self.code, "", address)
        }
    }

    /// Validate all URLs and collect active `https://` image URLs in a single tree pass.
    fn accept_tree(&mut self, tree: Value) {
        fn inspect(
            tree: &Value,
            private: bool,
            code: &str,
            data: &str,
            imgs: &mut HashSet<String>,
        ) -> bool {
            let p = &tree["p"];
            let keys: &[&str] = match tree["t"].as_str() {
                Some("image") => &["logo", "cover", "image", "open", "src"],
                Some("link") => &["logo", "cover", "image", "open", "url"],
                _ => &["logo", "cover", "image", "open"],
            };
            for &k in keys {
                if let Some(url) = p[k].as_str() {
                    if !allowed_url(private, code, data, url) {
                        return false;
                    }
                    if !matches!(k, "open" | "url") && url.starts_with("https://") {
                        imgs.insert(url.to_owned());
                    }
                }
            }
            tree["c"]
                .as_array()
                .into_iter()
                .flatten()
                .all(|c| inspect(c, private, code, data, imgs))
        }
        let (private, mut found) = (self.private_sources(), HashSet::new());
        let ok = if private {
            self.with_data_text(|data| inspect(&tree, true, &self.code, data, &mut found))
        } else {
            inspect(&tree, false, &self.code, "", &mut found)
        };
        if ok {
            self.active_images = found;
            self.tree = tree;
            self.tree_rev = self.tree_rev.wrapping_add(1);
            self.error = None;
            self.images.prune(
                MAX_WIDGET_IMAGES.max(self.active_images.len()),
                &self.active_images,
            );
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

    fn source_iter(&self) -> impl Iterator<Item = (&str, u64)> {
        self.manifest["sources"]
            .as_object()
            .into_iter()
            .flat_map(Map::iter)
            .map(|(n, s)| (n.as_str(), s["every"].as_u64().unwrap_or(0)))
    }

    fn secret_iter(&self) -> impl Iterator<Item = &str> {
        self.manifest["needs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|n| n.as_str()?.strip_prefix("secret:"))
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
            .all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b))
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
        if address.starts_with("https://") && island(s, id).and_then(cw::kind).is_some() {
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
    (
        live.loading || live.reloading_data.is_some() || !live.fetching.is_empty(),
        live.error.is_some(),
    )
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
    parsed_for(s, source, false, id)
}

pub(super) fn markdown(card: &Value) -> String {
    nodes::markdown(card)
}

/// A plain widget (not mail) whose code the server has.
pub(super) fn is_widget(item: &Value) -> bool {
    item["kind"].is_null() && item["version"].as_str().is_some_and(|v| !v.is_empty())
}

impl Job {
    fn header(&self) -> (&str, &Run) {
        match self {
            Self::Code { island, run }
            | Self::Data { island, run, .. }
            | Self::Source { island, run, .. }
            | Self::Keep { island, run, .. }
            | Self::Approve { island, run, .. }
            | Self::Secret { island, run, .. }
            | Self::Request { island, run, .. }
            | Self::Image { island, run, .. } => (island, run),
        }
    }

    #[cfg(test)]
    fn run_scope(&self) -> &Run {
        self.header().1
    }

    fn run(&self, api: &genmubot_client_core::Api) -> Result<Value, String> {
        let (island, run) = self.header();
        if run.session != api.session() {
            return Err(tr("后台连接已断开，请重试"));
        }
        let at = |rest: &str| format!("/islands/{}{rest}", segment(island));
        match self {
            Self::Code { .. } => api.get(&at("/code")),
            Self::Data { .. } => api.get(&at("/data")),
            Self::Source { name, .. } => api.post_slow(
                &at(&format!("/sources/{}", segment(name))),
                json!({ "version": run.version }),
                30,
            ),
            Self::Keep { value, .. } => api.post(&at("/data"), value.clone()),
            Self::Approve { version, .. } => {
                api.post(&at("/approve"), json!({ "version": version }))
            }
            Self::Secret { name, value, .. } => api.put(
                &at(&format!("/secrets/{}", segment(name))),
                json!({ "value": value }),
            ),
            Self::Request { body, .. } => api.post_slow(&at("/request"), body.clone(), 30),
            Self::Image { url, .. } => api.post_slow(
                &at("/image"),
                json!({ "url": url, "version": run.version }),
                30,
            ),
        }
    }
}

/// A pane's width until it is measured, the strip its scroll bar takes included.
const UNMEASURED: f32 = 278.0;

fn initial_width(s: &State, id: &str) -> f32 {
    if let Some(&w) = s.widgets.pane_widths.get(id)
        && w >= 40.0
    {
        return w;
    }
    let pane = if island_dock::narrow(s) {
        island_dock::window_width(s)
    } else {
        island_dock::width(s)
    };
    if (64.0..=520.0).contains(&pane) {
        (pane - 24.0).max(40.0)
    } else {
        UNMEASURED
    }
}

fn ctx(s: &State, id: &str, item: Option<&Value>, width: f32, dark: bool) -> Value {
    let currency = s.boot["currency"]
        .as_str()
        .filter(|c| matches!(*c, "USD" | "JPY" | "CNY"))
        .unwrap_or("USD");
    json!({
        "locale": i18n::current(), "currency": currency, "island_id": id,
        "bot_id": item.and_then(|i| i["bot_id"].as_str()), "width": width.round(), "dark": dark,
    })
}

/// Returns the next wake and whether a widget changed without waiting for a reply.
pub(crate) fn poll(s: &mut State, now: Instant, main_visible: bool) -> (Option<Duration>, bool) {
    let shown: Vec<String> = island_dock::shown_ids(s)
        .into_iter()
        .filter(|id| island(s, id).is_some_and(is_widget))
        .collect();
    let gone: Vec<_> = s
        .widgets
        .live
        .iter()
        .filter(|(id, live)| {
            if shown.contains(id) {
                island(s, id).is_none_or(|i| i["version"] != live.run.version)
            } else {
                !live.can_pause(s, id)
            }
        })
        .map(|(id, _)| id.clone())
        .collect();
    gone.iter().for_each(|id| s.widgets.drop_live(id));
    let (mut wake, mut changed) = (None::<Instant>, false);
    let mut soon = |at: Instant| wake = Some(wake.map_or(at, |w| w.min(at)));
    for id in shown {
        if !island_dock::showing_body(s, &id, main_visible) {
            if let Some(live) = live_mut(s, &id) {
                live.timers
                    .iter_mut()
                    .filter(|(.., at)| *at <= now)
                    .for_each(|(_, every, at)| *at = now + *every);
            }
            continue;
        }
        let Some(item) = island(s, &id).cloned() else {
            continue;
        };
        if !s.widgets.live.contains_key(&id) {
            let run = Run {
                session: s.widgets.session,
                serial: RUNS.with(|r| r.replace(r.get() + 1) + 1),
                version: item["version"].as_str().unwrap_or_default().to_owned(),
            };
            let mut live = Live::new(run, &item);
            (live.width, live.dark) = (initial_width(s, &id), T::with_system(s, s.dark).dark);
            s.widgets.clear_hover(&id);
            s.widgets.live.insert(id.clone(), live);
        }
        let live = s.widgets.live.get_mut(&id).expect("shown run");
        if live.widget.is_none() {
            if !live.loading && live.error.is_none() && !s.widgets.saves.contains_key(&id) {
                live.loading = true;
                s.widgets.jobs.push(Job::Code {
                    island: id.clone(),
                    run: live.run.clone(),
                });
            }
            continue;
        }
        let item_bot = item["bot_id"].as_str().map(str::to_owned);
        if live.bot_id != item_bot {
            live.bot_id = item_bot;
            live.update(json!({ "bot_id": live.bot_id }));
            changed = true;
        }
        if let Some(dv) = item["data_version"].as_str() {
            if dv == live.data_version {
                live.data_retry_after = None;
            } else if live.reloading_data.as_deref() != Some(dv)
                && !s.widgets.saves.contains_key(&id)
            {
                if let Some(at) = live.data_retry_after.filter(|at| *at > now) {
                    soon(at);
                } else {
                    live.bump_data();
                    live.reloading_data = Some(dv.to_owned());
                    let (run, data_gen) = (live.run.clone(), live.data_gen);
                    s.widgets.jobs.push(Job::Data {
                        island: id.clone(),
                        run,
                        data_version: dv.to_owned(),
                        data_gen,
                    });
                }
            }
        }
        if readable(&item, live) {
            let mut due_now = Vec::new();
            for (name, every) in live.source_iter() {
                if live.fetching.contains(name) {
                    continue;
                }
                let due = live.due.get(name).copied().unwrap_or(now);
                if due <= now {
                    due_now.push((name.to_owned(), every));
                } else if due - now < NEVER / 2 {
                    soon(due);
                }
            }
            for (name, every) in due_now {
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
            }
        }
        let fired: Vec<u64> = live
            .timers
            .iter_mut()
            .filter(|(.., at)| *at <= now)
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
                .and_then(|l| l.widget.as_ref())
                .map(|w| w.tick(timer));
            apply(s, &id, effects, now, false);
            changed = true;
        }
        if let Some(live) = s.widgets.live.get(&id) {
            live.timers.iter().for_each(|(.., at)| soon(*at));
        }
    }
    let wanted: Vec<_> = s.widgets.wanted.borrow_mut().drain().collect();
    for (id, run, url) in wanted {
        if island_dock::showing_body(s, &id, main_visible)
            && current(s, &id, &run)
            && let Some(live) = live_mut(s, &id)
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
    item["approval"]["needed"] != true || item["approval"]["granted"] == true
}

fn readable(item: &Value, live: &Live) -> bool {
    approved(item)
        && live.blocked.is_none()
        && live.secret_iter().all(|name| item["secrets"][name] == true)
}

fn queue_keep(s: &mut State, island: String, run: Run, value: Value) {
    if let Some(save) = s.widgets.saves.get_mut(&island) {
        save.pending = Some((run, value));
    } else {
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

fn apply(
    s: &mut State,
    id: &str,
    effects: Option<Result<Value, String>>,
    now: Instant,
    direct: bool,
) {
    let (Some(effects), Some(live)) = (effects, live_mut(s, id)) else {
        return;
    };
    let effects = match effects {
        Ok(e) => e,
        Err(error) => {
            live.error = Some(error);
            return;
        }
    };
    if let Some(value) = effects.get("keep") {
        live.kept = value.clone();
        live.bump_data();
        let run = live.run.clone();
        queue_keep(s, id.into(), run, value.clone());
    }
    let live = live_mut(s, id).expect("still live");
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
            Some(n) => {
                live.due.insert(n.into(), now);
            }
            None => live.due.values_mut().for_each(|at| *at = now),
        }
    }
    if let Some(timers) = effects["timers"].as_array() {
        let old = std::mem::take(&mut live.timers);
        live.timers = timers
            .iter()
            .filter_map(|p| {
                let (t, every) = (
                    p[0].as_u64()?,
                    Duration::from_millis(p[1].as_u64()?.max(16)),
                );
                let at = old
                    .iter()
                    .find(|(id, ..)| *id == t)
                    .map_or(now + every, |(.., at)| *at);
                Some((t, every, at))
            })
            .collect();
    }
    live.render();
    let opened: Vec<_> = effects["open"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|u| u.as_str().map(str::to_owned))
        .collect();
    opened.into_iter().for_each(|url| open_url(s, id, url));
    if s.widgets
        .live
        .get(id)
        .is_some_and(|l| l.asks.front().is_some_and(|a| a.immediate))
    {
        accept(s, id);
    }
}

fn appearance(ask: &Value) -> bool {
    ask["connector"] == genmubot_widget::OWN
        && ask["method"] == "PATCH"
        && ask["path"] == genmubot_widget::LOOK
}

pub(super) fn saving(s: &State, id: &str) -> bool {
    s.widgets.saves.contains_key(id)
}

pub(super) fn fire(s: &mut State, run: Option<&Run>, id: &str, handler: u64, value: Value) {
    let Some(run) = run else { return };
    if !s.ready || (!s.fixture && s.backend_session != run.session) || !current(s, id, run) {
        return;
    }
    let effects = s
        .widgets
        .live
        .get(id)
        .and_then(|l| l.widget.as_ref())
        .map(|w| w.event(handler, &value));
    apply(s, id, effects, Instant::now(), true);
}

pub(super) fn measured(s: &mut State, id: &str, width: f32) {
    if width >= 40.0 {
        s.widgets.pane_widths.insert(id.to_owned(), width);
    }
    if let Some(live) = live_mut(s, id)
        && live.widget.is_some()
        && (live.width - width).abs() >= 1.0
    {
        live.width = width;
        live.update(json!({ "width": width.round() }));
    }
}

fn themed(s: &mut State, id: &str, dark: bool) {
    if let Some(live) = live_mut(s, id)
        && live.widget.is_some()
        && live.dark != dark
    {
        live.dark = dark;
        live.update(json!({ "dark": dark }));
    }
}

pub(crate) fn run_scope(s: &State, id: &str) -> Option<Run> {
    s.widgets.live.get(id).map(|l| l.run.clone())
}

fn current(s: &State, id: &str, run: &Run) -> bool {
    run.session == s.widgets.session
        && s.widgets.live.get(id).is_some_and(|l| &l.run == run)
        && island(s, id).is_some_and(|i| i["version"].as_str() == Some(run.version.as_str()))
        && island_dock::is_shown(s, id)
}

/// The answer to a job, from `pump` or a test.
pub(crate) fn finish(s: &mut State, job: Job, result: Result<Value, String>) {
    let (id_ref, run) = job.header();
    if run.session != s.widgets.session || (!s.fixture && s.backend_session != run.session) {
        return;
    }
    if let Job::Image { island, run, url } = &job
        && let Some(live) = live_mut(s, island)
        && &live.run == run
        && let Some(entry) = live.images.entries.get_mut(url)
    {
        entry.0 = true;
        entry.3 += 1;
    }
    if !matches!(job, Job::Keep { .. }) && !current(s, id_ref, run) {
        return;
    }
    let now = Instant::now();
    match job {
        Job::Image { island, url, .. } => {
            use base64::Engine;
            if let Ok(Value::String(enc)) = result
                && let (Some(cache), Ok(bytes)) = (
                    &s.images,
                    base64::engine::general_purpose::STANDARD.decode(enc),
                )
            {
                let img = cache.load(bytes);
                if let Some(live) = live_mut(s, &island) {
                    live.insert_image(url, img);
                }
            }
        }
        Job::Code { island, run } => {
            let item = self::island(s, &island).cloned();
            let (width, dark) = (initial_width(s, &island), T::with_system(s, s.dark).dark);
            let base = ctx(s, &island, item.as_ref(), width, dark);
            let Some(live) = live_mut(s, &island) else {
                return;
            };
            (live.loading, live.width, live.dark) = (false, width, dark);
            let reply = match result {
                Ok(r) => r,
                Err(error) => {
                    live.error = Some(error);
                    return;
                }
            };
            if reply["version"].as_str() != Some(run.version.as_str()) {
                return;
            }
            live.code = reply["code"].as_str().unwrap_or_default().to_owned();
            if let Some(dv) = reply["data_version"].as_str() {
                live.data_version = dv.to_owned();
            }
            live.bump_data();
            match Widget::load(&live.code) {
                Ok(widget) => {
                    let initial = widget.initial_effects().clone();
                    live.widget = Some(widget);
                    live.kept = reply["kept"].clone();
                    let mut patch = base;
                    patch["kept"] = reply["kept"].clone();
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
            let Some(live) = live_mut(s, &island) else {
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
                    let fresh = reply
                        .as_object()
                        .and_then(|o| o.get("kept").or_else(|| o.get("data")))
                        .unwrap_or(&reply)
                        .clone();
                    live.data_version = reply["data_version"]
                        .as_str()
                        .unwrap_or(&data_version)
                        .to_owned();
                    (live.data_retry_after, live.note, live.kept) = (None, None, fresh.clone());
                    if live.widget.is_some() {
                        live.update(json!({ "kept": fresh }));
                    }
                }
                Err(error) => {
                    live.data_retry_after = Some(now + DATA_RETRY_BACKOFF);
                    live.note = Some(i18n::t("挂件数据同步失败：{0}", &[&error]));
                }
            }
        }
        Job::Source { island, name, .. } => {
            let allowed = self::island(s, &island)
                .zip(s.widgets.live.get(&island))
                .is_some_and(|(i, l)| readable(i, l));
            let Some(live) = live_mut(s, &island) else {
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
                    // The network is there: pictures that failed get another try.
                    live.images.retry();
                }
                Err(error) => {
                    if error == "needs_approval" || error.starts_with("needs_secret:") {
                        live.blocked = Some(error.clone());
                    }
                    live.errors.insert(name, Value::String(error));
                }
            }
            live.update(json!({ "data": live.data, "errors": live.errors }));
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
                let live = live_mut(s, &island).expect("current run");
                match result {
                    Ok(reply) => {
                        live.note = None;
                        if let Some(dv) = reply["data_version"].as_str() {
                            live.data_version = dv.to_owned();
                        }
                    }
                    Err(error) => live.note = Some(i18n::t("挂件内容没保存：{0}", &[&error])),
                }
            }
            if let Some((run, value)) = save.pending {
                queue_keep(s, island, run, value);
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
            Err(error) => {
                if let Some(l) = live_mut(s, &island) {
                    l.note = Some(error);
                }
            }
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
            Err(error) => {
                if let Some(l) = live_mut(s, &island) {
                    l.note = Some(error);
                }
            }
        },
        Job::Request {
            island, call, body, ..
        } => {
            if result.is_ok() && appearance(&body) {
                crate::controller::apply_shared_preferences(s, &body["body"]);
            }
            let Some(live) = live_mut(s, &island) else {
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

fn unblock(s: &mut State, id: &str, now: Instant) {
    if let Some(live) = live_mut(s, id) {
        (live.blocked, live.note) = (None, None);
        live.due.values_mut().for_each(|at| *at = now);
    }
}

fn secret_key(id: &str, name: &str) -> String {
    format!("widget-secret-{id}-{name}")
}

type Done = (Job, Result<Value, String>);
thread_local! {
    static DONE: (mpsc::Sender<Done>, RefCell<mpsc::Receiver<Done>>) = {
        let (send, receive) = mpsc::channel();
        (send, RefCell::new(receive))
    };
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
    let session = api.as_ref().and_then(|a| a.session());
    if s.widgets.session != session {
        s.widgets = Widgets {
            session,
            ..Widgets::default()
        };
    }
    let Some(api) = api.filter(|a| a.is_current() && s.ready) else {
        return false;
    };
    let visible = cfg!(any(target_os = "ios", target_os = "android")) || crate::desktop::visible();
    let now = Instant::now();
    let (wake, mut changed) = poll(s, now, visible);
    let min_dur = |a: Option<Duration>, b: Option<Duration>| match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, y) => x.or(y),
    };
    let wake = min_dur(wake, cw::poll(s, now, visible));
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    let window_wake = crate::desktop::main_window();
    #[cfg(any(target_os = "ios", target_os = "android"))]
    let window_wake: Option<()> = None;
    let has_instant_wake = window_wake.is_some();
    DONE.with(|(send, receive)| {
        for job in std::mem::take(&mut s.widgets.jobs) {
            let (jid, jrun) = job.header();
            if !matches!(job, Job::Keep { .. }) && !current(s, jid, jrun) {
                if let Job::Image { island, run, url } = job
                    && let Some(live) = live_mut(s, &island)
                    && live.run == run
                {
                    live.images.entries.remove(&url);
                }
                continue;
            }
            let (send, api) = (send.clone(), api.clone());
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            let wake_handle = window_wake.clone();
            // A thread each: a slow image must not hold up a save, an approval or another widget.
            std::thread::spawn(move || {
                let result = job.run(&api);
                let _ = send.send((job, result));
                #[cfg(not(any(target_os = "ios", target_os = "android")))]
                if let Some(w) = wake_handle {
                    w.wake_app();
                }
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
        .any(|(id, l)| l.busy() && island_dock::showing_body(s, id, visible))
        || !s.widgets.saves.is_empty();
    // A job sent before there was a window has nothing to wake, so look now and then anyway.
    let fallback = if !s.widgets.jobs.is_empty() || (busy && !has_instant_wake) {
        Some(Duration::from_millis(100))
    } else {
        busy.then_some(Duration::from_secs(1))
    };
    if let Some(w) = min_dur(wake, fallback) {
        tx.wake_after(w.max(Duration::from_millis(16)));
    }
    changed
}

/// A scene is drawn once, before its pane is measured: this is what a docked one measures.
#[cfg(any(test, feature = "fixtures"))]
pub(crate) fn fixture_docked(s: &mut State) {
    for live in s.widgets.live.values_mut() {
        live.width = 252.0;
    }
}

/// Headless scenes load a widget's code and sources without a server.
#[cfg(any(test, feature = "fixtures"))]
pub(crate) fn fixture_load(s: &mut State, id: &str, code: &str, data: Value) {
    if let Some(item) = island_mut(s, id) {
        item["manifest"] = Widget::load(code)
            .map(|w| w.manifest().clone())
            .unwrap_or(Value::Null);
    }
    island_dock::fixture_show(s, id);
    let version = island(s, id)
        .and_then(|i| i["version"].as_str())
        .unwrap_or("v1")
        .to_owned();
    s.widgets.drop_live(id);
    poll(s, Instant::now(), true);
    let pos = s
        .widgets
        .jobs
        .iter()
        .position(|j| matches!(j, Job::Code { island, .. } if island == id))
        .expect("fixture code read");
    let job = s.widgets.jobs.remove(pos);
    finish(
        s,
        job,
        Ok(json!({ "code": code, "version": version, "kept": null })),
    );
    for (name, value) in data.as_object().into_iter().flatten() {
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

/// Headless scenes press the first button a widget drew, as an owner would.
#[cfg(any(test, feature = "fixtures"))]
pub(crate) fn fixture_press_first(s: &mut State, id: &str) {
    fn first(node: &Value) -> Option<u64> {
        if node["t"] == "button" {
            return node["p"]["press"]["$h"].as_u64();
        }
        node["c"].as_array()?.iter().find_map(first)
    }
    if let Some(h) = s.widgets.live.get(id).and_then(|l| first(&l.tree)) {
        let run = run_scope(s, id);
        fire(s, run.as_ref(), id, h, Value::Null);
    }
}

/// Drag sources outside the widget renderer can still stage a plain quote.
pub fn stage_quote(s: &mut State, name: &str, text: &str) {
    stage_card(s, name, text, None);
}

pub(super) fn stage_card_for(
    s: &mut State,
    conversation: crate::composition::Conversation,
    name: &str,
    text: &str,
    mut card: Option<crate::composition::WidgetCard>,
) {
    if trim_js(text).is_empty() || s.backend_session.is_none() && !s.fixture {
        return;
    }
    if let Some(card) = &mut card
        && !card.matches_row(text)
    {
        card.target.clear();
    }
    let result = if let Some(card) = card {
        s.composition.append_source(
            conversation,
            crate::composition::WidgetSource {
                card,
                name: name.to_owned(),
                text: text.to_owned(),
            },
        )
    } else {
        s.composition.reply_with_sources(
            conversation,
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

pub(super) fn stage_card(
    s: &mut State,
    name: &str,
    text: &str,
    card: Option<crate::composition::WidgetCard>,
) {
    if trim_js(text).is_empty() || s.backend_session.is_none() && !s.fixture {
        return;
    }
    if s.selected.is_none()
        && let Some(main) = s
            .bots
            .iter()
            .find(|b| b["main"] == true)
            .and_then(|b| b["id"].as_str())
    {
        s.select_bot(main.to_owned());
    }
    let Some(scope) = s.composition_scope() else {
        return;
    };
    stage_card_for(s, scope.conversation, name, text, card);
}

/// After the server clears a widget's stored data, reset an open runtime's `kept` cleanly.
pub(super) fn cleared(s: &mut State, id: &str) {
    let Some(live) = live_mut(s, id) else { return };
    live.kept = Value::Null;
    live.data_version.clear();
    live.bump_data();
    if live.widget.is_some() {
        live.update(json!({ "kept": Value::Null }));
    }
}

/// Top-level `data` and `kept` key names for an open widget (names only, never values).
pub(super) fn diagnostic_keys(s: &State, id: &str) -> (Vec<String>, Vec<String>) {
    let Some(live) = s.widgets.live.get(id) else {
        return (Vec::new(), Vec::new());
    };
    let sorted = |iter: serde_json::map::Keys<'_>| {
        let mut keys: Vec<String> = iter.cloned().collect();
        keys.sort();
        keys
    };
    (
        sorted(live.data.keys()),
        live.kept
            .as_object()
            .map_or_else(Vec::new, |o| sorted(o.keys())),
    )
}

/// The pane body: the checks the server asks for, then the parts or the error.
pub(super) fn body(s: &State, k: &Kit, id: &str) -> El {
    let Some(item) = island(s, id) else {
        return el();
    };
    let live = s.widgets.live.get(id);
    let mut page = col().key(format!("widget-{id}")).w_full().gap(10.0);
    if let Some(err) = item["schedule_error"]
        .as_str()
        .map(str::trim)
        .filter(|e| !e.is_empty())
    {
        page = page.child(schedule_warning(s, k, id, err));
    }
    let (blocked, busy) = (live.and_then(|l| l.blocked.as_deref()), !s.ready);
    if !approved(item) || blocked == Some("needs_approval") {
        page = page.child(approval(s, k, id, item, busy));
    } else if let Some(live) = live {
        for name in live.secret_iter() {
            if item["secrets"][name] != true || blocked == Some(&format!("needs_secret:{name}")) {
                page = page.child(secret(s, k, id, name, busy));
            }
        }
    }
    if let Some(ask) = live.and_then(|l| l.asks.front()).filter(|a| !a.immediate) {
        page = page.child(confirm(
            s,
            k,
            id,
            &ask.body,
            live.is_some_and(|l| l.sending),
        ));
    }
    page = page.child(match live {
        Some(Live {
            error: Some(err), ..
        }) => failure(s, k, id, err),
        Some(live) if !live.tree.is_null() => nodes::tree(s, k, id, &live.tree),
        _ => row()
            .key("widget-loading")
            .w_full()
            .h(80.0)
            .center()
            .child(super::parts::spinner(k, 16.0)),
    });
    if let Some(note) = live.and_then(|l| l.note.as_deref()) {
        page = page.child(
            T::card(k)
                .key("widget-note")
                .px(10.0)
                .py(8.0)
                .child(pane_txt(k, 13.0, 400.0, k.c.text_muted, note)),
        );
    }
    let (dark, themed_id, measured_id) = (k.dark, id.to_owned(), id.to_owned());
    let loaded = live.filter(|l| l.widget.is_some()).map(|l| l.run.serial);
    page = page.child(
        el().key(format!("widget-theme-{dark}-{loaded:?}"))
            .absolute(0.0, 0.0)
            .on_layout(move |s: &mut State, _| themed(s, &themed_id, dark)),
    );
    let scroll = col()
        .key("widget-scroll")
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(page)
        .on_layout(move |s: &mut State, rect| measured(s, &measured_id, rect[2] - T::RING));
    super::parts::scrollbar(k, scroll.pl(T::RING).pt(T::RING))
        .ml(-T::RING)
        .mt(-T::RING)
}

#[derive(Clone, Copy)]
enum Btn {
    /// The compact key, on the line that says what went wrong.
    Line,
    Submit,
    Ghost,
}

fn btn(
    k: &Kit,
    key: impl Into<String>,
    lbl: &str,
    kind: Btn,
    off: bool,
    on: impl Fn(&mut State) + 'static,
) -> El {
    let b = T::Button::new(tr(lbl))
        .control_size(rune_kit::ControlSize::Small)
        .disabled(off)
        .on_press(on);
    let b = match kind {
        Btn::Submit => b.variant(BV::Submit),
        Btn::Ghost => b.variant(BV::Ghost),
        Btn::Line => b.compact(),
    };
    super::icon_key::keeps_typing(b.build_wrapped(k), super::quota::PHONE).key(key.into())
}

fn btn_row(btns: impl IntoIterator<Item = El>) -> El {
    row()
        .w_full()
        .gap(6.0)
        .flex_wrap()
        .justify_end()
        .children(btns)
}

fn notice(
    k: &Kit,
    key: &str,
    title: String,
    lines: impl IntoIterator<Item = String>,
    controls: El,
) -> El {
    T::raise_on(k, col(), T::face_fill(k))
        .key(key)
        .w_full()
        .gap(6.0)
        .padding(12.0)
        .radius(R::MD)
        .child(pane_txt(k, 13.0, 600.0, k.c.text_base, title))
        .children(
            lines
                .into_iter()
                .map(|l| pane_txt(k, 12.0, 400.0, k.c.text_muted, l)),
        )
        .child(controls.mt(4.0))
}

fn approval(s: &State, k: &Kit, id: &str, item: &Value, busy: bool) -> El {
    let asks = item["approval"]["asks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|ask| format!("• {}", i18n::t_server(ask)));
    let version = s
        .widgets
        .live
        .get(id)
        .map(|l| l.run.version.clone())
        .filter(|v| !v.is_empty())
        .or_else(|| item["version"].as_str().map(str::to_owned))
        .unwrap_or_default();
    let island = id.to_owned();
    let ok = btn(k, "widget-approve", "允许", Btn::Submit, busy, move |s| {
        if let Some(run) = run_scope(s, &island)
            && run.version == version
            && current(s, &island, &run)
        {
            s.widgets.jobs.push(Job::Approve {
                island: island.clone(),
                run,
                version: version.clone(),
            });
        }
    });
    notice(
        k,
        "widget-approval",
        tr("这个挂件要你允许："),
        asks,
        btn_row([ok]),
    )
}

fn secret(s: &State, k: &Kit, id: &str, name: &str, busy: bool) -> El {
    let key = secret_key(id, name);
    let edit = s.edits.get(&key).cloned().unwrap_or_default();
    let (ek, sk, island, sec) = (key.clone(), key.clone(), id.to_owned(), name.to_owned());
    let save = move |s: &mut State| {
        let value = s
            .edits
            .get(&sk)
            .map(|e| trim_js(&e.text).to_owned())
            .unwrap_or_default();
        if value.is_empty() {
            super::field::ask_for(s, &sk, |s| s.edits.entry(sk.clone()).or_default());
        } else if let Some(run) = run_scope(s, &island) {
            s.widgets.jobs.push(Job::Secret {
                island: island.clone(),
                run,
                name: sec.clone(),
                value,
            });
        }
    };
    let save2 = save.clone();
    let field = TextInput::new(&edit)
        .secure()
        .label(name.to_owned())
        .placeholder(tr("密钥"))
        .width(None)
        .disabled(busy)
        .on_edit(move |s: &mut State| s.edits.entry(ek.clone()).or_default())
        .on_submit(move |s: &mut State, _| save2(s))
        .plain()
        .build(k);
    let field = crate::theme::well_state(k, field, super::field::state(s, &key, &edit))
        .key(format!("widget-secret-{name}"))
        .grow(1.0)
        .min_w(0.0);
    let b = btn(
        k,
        format!("widget-secret-save-{name}"),
        "保存",
        Btn::Submit,
        busy,
        save,
    );
    notice(
        k,
        &format!("widget-secret-card-{name}"),
        i18n::t("填写密钥「{0}」", &[name]),
        [],
        row()
            .w_full()
            .gap(6.0)
            .flex_wrap()
            .center_y()
            .child(field.min_w(120.0))
            .child(b),
    )
}

fn confirm(s: &State, k: &Kit, id: &str, ask: &Value, sending: bool) -> El {
    use super::timeline::approvals;
    let mut shown = crate::presentation::redacted_approval_display(ask);
    let (method, path) = (
        shown["method"].as_str().unwrap_or("POST").to_owned(),
        shown["path"].as_str().unwrap_or_default().to_owned(),
    );
    let mut verb = "批准";
    let mut target = "";
    let (service, doing) = if shown["connector"] == genmubot_widget::OWN {
        let place: Vec<&str> = path
            .split('/')
            .map(|p| {
                s.bots
                    .iter()
                    .find(|b| b["id"] == p)
                    .and_then(|b| b["name"].as_str())
                    .unwrap_or(p)
            })
            .collect();
        shown["path"] = place.join("/").into();
        let change = genmubot_widget::change(&method, &path);
        if let Some(action) = change
            && !matches!(path.as_str(), genmubot_widget::LOOK | "/settings")
        {
            verb = action;
            if path.starts_with("/bots/") {
                target = place.get(2).copied().unwrap_or_default();
            }
        }
        (
            "Genmubot",
            change.map_or_else(|| approvals::doing(&method, &path), tr),
        )
    } else {
        (
            approvals::connector(s, ask["connector"].as_str().unwrap_or_default()),
            approvals::doing(&method, &path),
        )
    };
    // A press can be delivered after the queue advanced or the widget reopened.
    let decide = |act: fn(&mut State, &str)| {
        let (id, run, call) = (id.to_owned(), run_scope(s, id), ask["id"].as_u64());
        move |s: &mut State| {
            if let (Some(run), Some(call)) = (&run, call)
                && s.ready
                && (s.fixture || s.backend_session == run.session)
                && current(s, &id, run)
                && let Some(live) = s.widgets.live.get(&id)
                && !live.sending
                && live.asks.front().is_some_and(|a| a.body["id"] == call)
            {
                act(s, &id);
            }
        }
    };
    // A pending send belongs to the previous card.
    let disabled = sending || !s.ready;
    let approve = btn(
        k,
        "widget-request-confirm",
        verb,
        Btn::Submit,
        disabled,
        decide(accept),
    );
    let controls = btn_row([
        btn(
            k,
            "widget-request-cancel",
            "取消",
            Btn::Ghost,
            disabled,
            decide(decline),
        ),
        if target.trim().is_empty() {
            approve
        } else {
            approve.label(format!("{}, {target}", tr(verb)))
        },
    ]);
    notice(
        k,
        "widget-request",
        tr("挂件要替你操作："),
        [format!("{service}\u{2003}{doing}")],
        col()
            .w_full()
            .gap(10.0)
            .children(approvals::asked(&shown, true, &[], k))
            .child(controls),
    )
}

fn accept(s: &mut State, id: &str) {
    if !run_scope(s, id).is_some_and(|run| current(s, id, &run)) {
        return;
    }
    let Some(live) = live_mut(s, id).filter(|l| !l.sending) else {
        return;
    };
    let Some(mut ask) = live.asks.pop_front() else {
        return;
    };
    live.sending = true;
    let call = ask.body["id"].as_u64().unwrap_or_default();
    if let Some(fields) = ask.body.as_object_mut() {
        fields.remove("id");
    }
    let run = live.run.clone();
    s.widgets.jobs.push(Job::Request {
        island: id.into(),
        run,
        call,
        body: ask.body,
    });
}

fn decline(s: &mut State, id: &str) {
    let Some(ask) = live_mut(s, id).and_then(|l| l.asks.pop_front()) else {
        return;
    };
    let call = ask.body["id"].as_u64().unwrap_or_default();
    let effects = s
        .widgets
        .live
        .get(id)
        .and_then(|l| l.widget.as_ref())
        .map(|w| w.done(call, &Value::Null, Some("The owner declined")));
    apply(s, id, effects, Instant::now(), false);
}

/// What went wrong and the keys for it, on one line. They go below it where it is too narrow.
fn trouble(line: El, key: &str, keys: impl IntoIterator<Item = El>) -> El {
    line.key(key).role("alert").flex_wrap().child(
        row()
            .w_full()
            .min_w(0.0)
            .gap(6.0)
            .flex_wrap()
            .justify_end()
            .children(keys),
    )
}

/// The reason is a line of the widget's code: it goes to the Bot, not on the page.
fn schedule_warning(s: &State, k: &Kit, id: &str, error: &str) -> El {
    let (island, said) = (id.to_owned(), error.to_owned());
    let fix = btn(
        k,
        "widget-schedule-fix",
        "让 AI 修",
        Btn::Line,
        !s.ready || s.busy,
        move |s| {
            island_dock::ask_fix(s, &island, &said, "schedule");
        },
    );
    trouble(
        super::notice::caution(k, tr("挂件定时更新失败了")),
        "widget-schedule-error",
        [fix],
    )
}

fn failure(s: &State, k: &Kit, id: &str, error: &str) -> El {
    let (again, island, said) = (id.to_owned(), id.to_owned(), error.to_owned());
    let keys = [
        btn(k, "widget-retry", "重试", Btn::Line, !s.ready, move |s| {
            s.widgets.drop_live(&again)
        }),
        btn(
            k,
            "widget-fix",
            "让 AI 修",
            Btn::Line,
            !s.ready || s.busy,
            move |s| {
                island_dock::ask_fix(s, &island, &said, "runtime");
            },
        ),
    ];
    // A line of the widget's code says nothing to its reader; the Bot gets it.
    let words = if [
        "widget.js:",
        "The widget took over ",
        "The code took too long to start",
    ]
    .iter()
    .any(|code| error.contains(code))
    {
        tr("挂件出错了")
    } else {
        error.to_owned()
    };
    trouble(super::notice::validation(k, words), "widget-error", keys)
}

/// A source can be refreshed only while its current widget can read it.
pub(super) fn refresh_enabled(s: &State, id: &str) -> Option<bool> {
    let live = s.widgets.live.get(id)?;
    let has = live.manifest["sources"]
        .as_object()
        .is_some_and(|m| !m.is_empty());
    (has && readable(island(s, id)?, live)).then_some(s.ready && live.fetching.is_empty())
}

pub(super) fn refresh_sources(s: &mut State, id: &str) {
    if refresh_enabled(s, id) == Some(true)
        && let Some(live) = s.widgets.live.get_mut(id)
    {
        let now = Instant::now();
        live.due.values_mut().for_each(|at| *at = now);
        // The pictures get their tries back.
        live.images.entries.values_mut().for_each(|e| e.3 = 0);
    }
}

pub(super) fn refresh_key(s: &State, k: &Kit, id: &str) -> Option<El> {
    let enabled = refresh_enabled(s, id)?;
    let id = id.to_owned();
    Some(icon_button_off(
        format!("island-refresh-{id}"),
        tr("刷新"),
        &icons::REFRESH,
        island_dock::key_size(s, &id),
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
            live.insert_image(url, images.load(pixel.clone()));
            assert!(live.images.len() <= MAX_WIDGET_IMAGES);
            assert!(live.images.fetched_len() <= MAX_WIDGET_IMAGES);
        }
        assert_eq!(live.images.len(), MAX_WIDGET_IMAGES);
        assert_eq!(live.images.fetched_len(), MAX_WIDGET_IMAGES);
        assert!(!live.images.contains_key("https://example.test/img/0.png"));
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
            live.insert_image(url.clone(), images.load(pixel.clone()));
        }
        // All 32 visible images stay cached and never trigger re-fetch thrashing.
        assert_eq!(live.images.len(), count);
        assert_eq!(live.images.fetched_len(), count);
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
        assert_eq!(live.images.fetched_len(), MAX_WIDGET_IMAGES);
        assert!(live.images.contains_key(&urls[0]));
        assert!(live.images.contains_key(&urls[1]));
    }

    #[test]
    fn edited_reply_card_resolution_cache_hits_and_invalidates_on_edit() {
        clear_cache();
        let mut s = State::default();
        let source = r#"[{"t":"slider","p":{"key":"n","min":0,"max":10,"value":2}},{"t":"stat","p":{"label":"Total","value":{"field":"n","mul":5}}}]"#;
        s.replies.set("reply-cache-test", "n", json!(4));
        let first = parsed_for(&s, source, false, "reply-cache-test").unwrap();
        assert_eq!(first["c"][1]["p"]["value"], "20");

        // Same revision returns the exact same cached Arc without re-projecting.
        let second = parsed_for(&s, source, false, "reply-cache-test").unwrap();
        assert!(Arc::ptr_eq(&first, &second));

        // Updating the edit bumps revision and invalidates the cache entry.
        s.replies.set("reply-cache-test", "n", json!(7));
        let third = parsed_for(&s, source, false, "reply-cache-test").unwrap();
        assert!(!Arc::ptr_eq(&first, &third));
        assert_eq!(third["c"][1]["p"]["value"], "35");
    }

    #[test]
    fn initial_code_load_receives_theme_and_known_width_in_single_render() {
        let code = r#"
            let renders = 0;
            widget({
                view: ({ dark, width }) => {
                    renders++;
                    return text(`r=${renders};dark=${dark};w=${width}`);
                }
            });
        "#;
        let mut s = State {
            ready: true,
            fixture: true,
            dark: true,
            theme_mode: "dark".into(),
            islands: vec![json!({"id":"w", "name":"Init", "version":"v1"})],
            ..State::default()
        };
        s.widgets.pane_widths.insert("w".into(), 312.0);
        fixture_load(&mut s, "w", code, json!({}));
        assert_eq!(
            s.widgets.live["w"].tree["p"]["value"],
            "r=1;dark=true;w=312"
        );
        // Subsequent layout callbacks with matching theme and width must NOT re-render.
        themed(&mut s, "w", true);
        measured(&mut s, "w", 312.0);
        assert_eq!(
            s.widgets.live["w"].tree["p"]["value"],
            "r=1;dark=true;w=312"
        );
    }
}
