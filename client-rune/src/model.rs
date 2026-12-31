use rune::TextEdit;
use serde::Deserialize;
use serde_json::Value;
use std::{
    borrow::{Borrow, Cow},
    cell::{Cell, OnceCell, RefCell},
    collections::{HashMap, HashSet},
    hash::Hash,
    ops::{Index, IndexMut},
    path::PathBuf,
    time::{Duration, Instant},
};

pub(crate) const MAX_PANEL_CACHE: usize = 64;
pub(crate) const MAX_PANEL_CACHE_BYTES: usize = 16 * 1024 * 1024;
const MIN_PANEL_CACHE_ENTRIES: usize = 4;
pub(crate) const COMMANDER: &str = "commander";

pub(crate) trait JsonExt {
    fn as_nonempty_str(&self) -> Option<&str>;
    fn str_nonempty(&self, key: &str) -> Option<&str>;
    fn list(&self, key: &str) -> &[Value];
    fn as_list(&self) -> &[Value];
}

impl JsonExt for Value {
    fn as_nonempty_str(&self) -> Option<&str> {
        self.as_str().filter(|s| !s.is_empty())
    }
    fn str_nonempty(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(Self::as_nonempty_str)
    }
    fn list(&self, key: &str) -> &[Value] {
        self.get(key)
            .and_then(Self::as_array)
            .map_or(&[], Vec::as_slice)
    }
    fn as_list(&self) -> &[Value] {
        self.as_array().map_or(&[], Vec::as_slice)
    }
}

pub(crate) fn bookmarks_path(bot: &str) -> String {
    format!("/bots/{}/bookmarks", crate::composition::encode(bot))
}

pub(crate) fn recent_cards_path(bot: &str) -> String {
    format!("/bots/{}/recent-cards", crate::composition::encode(bot))
}

pub(crate) fn reads_chat_shortcuts(path: &str) -> bool {
    path.strip_prefix("/bots/")
        .and_then(|tail| {
            tail.strip_suffix("/bookmarks")
                .or_else(|| tail.strip_suffix("/recent-cards"))
        })
        .is_some_and(|id| !id.is_empty() && !id.contains('/'))
}

fn is_hot_panel_key(key: &str) -> bool {
    matches!(key, USAGE_LIMITS | "/genmu/plan")
}

/// Keys needed while the main window is closed to tray/Dock (usage tray menu, edge bar, and
/// session identity chrome read on reopen without a session reset).
fn is_background_essential_panel_key(key: &str) -> bool {
    is_hot_panel_key(key)
        || key.starts_with(USAGE_LIMITS)
        || matches!(
            key,
            USAGE_TODAY
                | "/computers"
                | crate::view::panels::TEAM
                | crate::view::panels::OWNED_TEAMS
        )
        || crate::hooks::default_hooks()
            .policy()
            .company_me_path
            .is_some_and(|path| path == key)
}

fn estimated_json_bytes(value: &Value) -> usize {
    match value {
        Value::Null | Value::Bool(_) => 8,
        Value::Number(_) => 16,
        Value::String(text) => 24 + text.len(),
        Value::Array(items) => 24 + items.iter().map(estimated_json_bytes).sum::<usize>(),
        Value::Object(map) => {
            32 + map
                .iter()
                .map(|(k, v)| 24 + k.len() + estimated_json_bytes(v))
                .sum::<usize>()
        }
    }
}

// Payload, size, last access and last write. Reading a panel only affects eviction.
type CachedPanel = (Value, usize, Cell<u64>, u64);

#[derive(Default)]
pub struct PanelCache {
    entries: HashMap<String, CachedPanel>,
    tick: Cell<u64>,
    total_bytes: usize,
    bytes_dirty: bool,
}

pub struct PanelCacheEntry<'a> {
    cache: &'a mut PanelCache,
    key: String,
}

impl<'a> PanelCacheEntry<'a> {
    pub fn or_default(self) -> &'a mut Value {
        if !self.cache.contains_key(&self.key) {
            self.cache.insert(self.key.clone(), Value::Null);
        }
        self.cache.get_mut(&self.key).expect("inserted cache entry")
    }
}

impl PanelCache {
    pub fn new() -> Self {
        Self::default()
    }

    fn next_tick(&self) -> u64 {
        let next = self.tick.get().wrapping_add(1);
        self.tick.set(next);
        next
    }

    pub(crate) fn revision(&self, key: &str) -> u64 {
        self.entries[key].3
    }

    fn sync_bytes(&mut self) {
        if !self.bytes_dirty {
            return;
        }
        let mut total = 0usize;
        for (key, (value, bytes, _, _)) in &mut self.entries {
            let current = key.len().saturating_add(estimated_json_bytes(value));
            *bytes = current;
            total = total.saturating_add(current);
        }
        self.total_bytes = total;
        self.bytes_dirty = false;
    }

    fn evict(&mut self, protect: &str) {
        while self.entries.len() > MAX_PANEL_CACHE
            || (self.total_bytes > MAX_PANEL_CACHE_BYTES
                && self.entries.len() > MIN_PANEL_CACHE_ENTRIES)
        {
            let victim = self
                .entries
                .iter()
                .filter(|(k, _)| k.as_str() != protect && !is_hot_panel_key(k))
                .min_by_key(|(_, (_, _, last_used, _))| last_used.get())
                .or_else(|| {
                    self.entries
                        .iter()
                        .filter(|(k, _)| k.as_str() != protect)
                        .min_by_key(|(_, (_, _, last_used, _))| last_used.get())
                })
                .map(|(k, _)| k.clone());
            let Some(victim) = victim else {
                break;
            };
            if let Some((_, removed_bytes, _, _)) = self.entries.remove(&victim) {
                self.total_bytes = self.total_bytes.saturating_sub(removed_bytes);
            }
        }
    }

    pub fn insert(&mut self, key: String, value: Value) -> Option<Value> {
        self.sync_bytes();
        let bytes = key.len().saturating_add(estimated_json_bytes(&value));
        let tick = self.next_tick();
        let old = self
            .entries
            .insert(key.clone(), (value, bytes, Cell::new(tick), tick));
        if let Some((_, old_bytes, _, _)) = &old {
            self.total_bytes = self.total_bytes.saturating_sub(*old_bytes);
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.evict(&key);
        old.map(|(value, _, _, _)| value)
    }

    pub fn get<Q>(&self, key: &Q) -> Option<&Value>
    where
        String: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        let (value, _, last_used, _) = self.entries.get(key)?;
        last_used.set(self.next_tick());
        Some(value)
    }

    pub fn get_mut<Q>(&mut self, key: &Q) -> Option<&mut Value>
    where
        String: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        let tick = self.next_tick();
        let (value, _, last_used, revision) = self.entries.get_mut(key)?;
        last_used.set(tick);
        *revision = tick;
        self.bytes_dirty = true;
        Some(value)
    }

    pub fn contains_key<Q>(&self, key: &Q) -> bool
    where
        String: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.entries.contains_key(key)
    }

    pub fn remove<Q>(&mut self, key: &Q) -> Option<Value>
    where
        String: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        let (value, removed_bytes, _, _) = self.entries.remove(key)?;
        if !self.bytes_dirty {
            self.total_bytes = self.total_bytes.saturating_sub(removed_bytes);
        }
        Some(value)
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.total_bytes = 0;
        self.bytes_dirty = false;
    }

    /// Keep tray and identity data plus the feeds still displayed in desktop widgets.
    #[doc(hidden)]
    pub fn trim_for_background(&mut self, keep: &[String]) {
        self.entries
            .retain(|key, _| is_background_essential_panel_key(key) || keep.contains(key));
        self.entries.shrink_to_fit();
        self.bytes_dirty = true;
        self.sync_bytes();
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn retain<F>(&mut self, mut f: F)
    where
        F: FnMut(&String, &Value) -> bool,
    {
        self.sync_bytes();
        self.entries.retain(|k, (v, bytes, _, _)| {
            let keep = f(k, v);
            if !keep {
                self.total_bytes = self.total_bytes.saturating_sub(*bytes);
            }
            keep
        });
    }

    pub fn entry(&mut self, key: String) -> PanelCacheEntry<'_> {
        PanelCacheEntry { cache: self, key }
    }
}

impl Extend<(String, Value)> for PanelCache {
    fn extend<T: IntoIterator<Item = (String, Value)>>(&mut self, iter: T) {
        for (key, value) in iter {
            self.insert(key, value);
        }
    }
}

impl<Q> Index<&Q> for PanelCache
where
    String: Borrow<Q>,
    Q: Hash + Eq + ?Sized,
{
    type Output = Value;

    fn index(&self, key: &Q) -> &Self::Output {
        self.get(key).expect("no entry found for key")
    }
}

impl<Q> IndexMut<&Q> for PanelCache
where
    String: Borrow<Q>,
    Q: Hash + Eq + ?Sized,
{
    fn index_mut(&mut self, key: &Q) -> &mut Self::Output {
        self.get_mut(key).expect("no entry found for key")
    }
}

impl<'a> IntoIterator for &'a PanelCache {
    type Item = (&'a String, &'a Value);
    type IntoIter = std::iter::Map<
        std::collections::hash_map::Iter<'a, String, CachedPanel>,
        fn((&'a String, &'a CachedPanel)) -> (&'a String, &'a Value),
    >;

    fn into_iter(self) -> Self::IntoIter {
        self.entries.iter().map(|(k, (v, _, _, _))| (k, v))
    }
}

impl<'a> IntoIterator for &'a mut PanelCache {
    type Item = (&'a String, &'a mut Value);
    type IntoIter = std::iter::Map<
        std::collections::hash_map::IterMut<'a, String, CachedPanel>,
        fn((&'a String, &'a mut CachedPanel)) -> (&'a String, &'a mut Value),
    >;

    fn into_iter(self) -> Self::IntoIter {
        self.bytes_dirty = true;
        // A bulk mutable borrow exposes every payload to edits.
        let revision = self.next_tick();
        for entry in self.entries.values_mut() {
            entry.3 = revision;
        }
        self.entries.iter_mut().map(|(k, (v, _, _, _))| (k, v))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachmentScope {
    pub session: u32,
    pub bot: String,
    pub thread: Option<String>,
    pub key: String,
}

#[derive(Clone, Debug)]
pub struct PendingUpload {
    pub key: String,
    pub name: String,
    pub size: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SearchScope {
    #[default]
    All,
    Chat,
    Space,
    Memory,
    Widgets,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct SearchHit {
    pub entry_id: i64,
    pub bot_id: String,
    pub text: String,
    pub from: String,
    pub thread: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct SpaceSearchHit {
    pub path: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub snippet: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct MemorySearchHit {
    pub kind: String,
    #[serde(default)]
    pub bot_id: Option<String>,
    #[serde(default)]
    pub bot: Option<String>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub snippet: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct SearchResults {
    pub chat: Vec<SearchHit>,
    pub space: Vec<SpaceSearchHit>,
    pub memory: Vec<MemorySearchHit>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchRead {
    pub session: u32,
    pub serial: u64,
    pub words: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchLocation {
    pub scope: crate::composition::Scope,
    pub entry_id: i64,
    pub assistant: bool,
    pub card: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BotStatus {
    Waiting,
    Working,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FindRead {
    pub scope: crate::composition::Scope,
    pub serial: u64,
    pub words: String,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct FindHit {
    pub entry_id: i64,
    pub from: String,
    pub task_id: String,
}

/// The find bar of the open conversation.
#[derive(Default)]
pub(crate) struct Find {
    pub open: bool,
    pub input: TextEdit,
    pub read: Option<FindRead>,
    pub due: Option<f64>,
    /// Oldest first. None until the answer is in.
    pub hits: Option<Vec<FindHit>>,
    pub at: usize,
}

#[derive(Default)]
pub(crate) struct SearchState {
    pub find: Find,
    pub input: TextEdit,
    pub scope: SearchScope,
    pub bot_status: Option<BotStatus>,
    pub selected_index: usize,
    pub hits: Vec<SearchHit>,
    pub space_hits: Vec<SpaceSearchHit>,
    pub memory_hits: Vec<MemorySearchHit>,
    pub error: Option<String>,
    pub serial: u64,
    pub find_serial: u64,
    pub page_serial: u64,
    pub read: Option<SearchRead>,
    pub due: Option<f64>,
    pub loading: bool,
    pub location: Option<SearchLocation>,
    pub reading_history: bool,
    pub highlight: Option<(i64, Instant)>,
    pub highlight_card: Option<usize>,
}

impl SearchState {
    pub fn clear_results(&mut self) {
        self.hits.clear();
        self.space_hits.clear();
        self.memory_hits.clear();
        self.selected_index = 0;
        self.error = None;
        self.read = None;
        self.due = None;
        self.loading = false;
    }

    fn clear_location(&mut self) {
        self.location = None;
        self.reading_history = false;
        self.highlight = None;
        self.highlight_card = None;
    }
}

pub(crate) const USAGE_RANGES: [(u32, &str, &str); 3] = [
    (7, "7 天", "/usage?days=7"),
    (30, "30 天", "/usage?days=30"),
    (0, "全部", "/usage?days=0"),
];
pub(crate) const USAGE_LIMITS: &str = "/usage/limits";
pub(crate) const USAGE_STORAGE: &str = "/usage/storage";
pub(crate) const USAGE_BUDGET: &str = "/usage/budget";
pub(crate) const USAGE_TODAY: &str = "/bots/overview";
/// The approvals the phone's Bot list decides in place.
pub(crate) const WAITING: &str = "/actions/waiting";
pub(crate) const NODE_API_UPGRADE: &str =
    "使用节点的 API 供应商前，请更新主服务器和这台电脑上的 Genmubot。";

pub(crate) fn node_catalogue_needs_api_upgrade(data: &Value) -> bool {
    data["company"] != true && data["providers"].is_array() && data["node_vendors"] != true
}

pub(crate) fn valid_cli_code(code: &str) -> bool {
    !code.trim().is_empty() && code.len() <= 2048 && !code.chars().any(char::is_control)
}

pub(crate) fn cli_job_active(job: &Value) -> bool {
    matches!(
        job["stage"].as_str(),
        Some("installing" | "signing_in" | "upgrading")
    )
}

pub(crate) fn waiting_for_cli_login(job: &Value) -> bool {
    job["stage"] == "signing_in" && job["confirming"] != true
}

pub(crate) fn machine_cli_subscriptions(data: &Value) -> bool {
    data["isolated_primary"] == true && data["machine_cli_subscriptions"] == true
}

pub(crate) fn machine_cli_ready(provider: &Value) -> bool {
    // Older work computers only accept Codex and Claude. Require a positive
    // capability from the target before offering Antigravity on a shared Mac.
    let offered = match provider["id"].as_str() {
        Some("codex" | "claude") => provider["machine_cli"] != false,
        Some("antigravity") => provider["machine_cli"] == true,
        _ => false,
    };
    offered && provider["signed_in"] == true && crate::composition::models::cli_ready(provider)
}

/// A team Bot (the entry's `team` on it) that whoever signed in only chats with: not an admin.
pub(crate) fn chat_only(bot: &Value) -> bool {
    bot["team"].is_object() && bot["team"]["role"] != "admin"
}

#[derive(PartialEq, Eq)]
pub(crate) enum CatalogueRead {
    Pending { read: u64, retry: bool },
    Failed(String),
}

impl CatalogueRead {
    pub(crate) fn stale(&self) -> bool {
        matches!(self, Self::Failed(_) | Self::Pending { retry: true, .. })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UsageUnit {
    #[default]
    Auto,
    Cost,
    Tokens,
}

pub struct UsageState {
    pub days: u32,
    pub report: Value,
    pub report_stale: bool,
    pub error: Option<String>,
    pub pending: bool,
    pub next_scan: Option<Instant>,
    pub next_today: Option<Instant>,
    pub today_stopped: bool,
    pub unit: UsageUnit,
    pub today_open: bool,
    pub peek: bool,
    /// The screen edge's usage card is open, so the page's data is read as if the panel were.
    pub edge: bool,
    /// The usage sheet is widened, in the main window and the screen edge's card alike; it opens
    /// widened until narrowed.
    pub wide: bool,
    pub storage: bool,
    /// One queued or running scan for this session, shared by the window and the edge card.
    pub storage_pending: bool,
    pub storage_error: Option<String>,
    pub budget_editing: bool,
    pub budget_busy: bool,
    pub budget_error: Option<String>,
    pub export_busy: bool,
    /// What went through on the page, said there until it opens again.
    pub notice: Option<String>,
}

impl Default for UsageState {
    fn default() -> Self {
        Self {
            days: 30,
            report: Value::Null,
            report_stale: false,
            error: None,
            pending: false,
            next_scan: None,
            next_today: None,
            today_stopped: false,
            unit: UsageUnit::Auto,
            today_open: false,
            peek: false,
            edge: false,
            wide: true,
            storage: false,
            storage_pending: false,
            storage_error: None,
            budget_editing: false,
            budget_busy: false,
            budget_error: None,
            export_busy: false,
            notice: None,
        }
    }
}

/// The file a message too long to send as words goes in.
pub(crate) const LONG_MESSAGE_FILE: &str = "message.txt";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SendOrigin {
    Composer,
    QueuedComposer,
    FollowUpComposer(String),
    SupplementComposer(String),
    Widget,
}

impl SendOrigin {
    pub(crate) fn defers(&self) -> bool {
        matches!(self, Self::QueuedComposer | Self::FollowUpComposer(_))
    }
}

#[derive(Debug, serde::Deserialize, PartialEq, Hash)]
pub(crate) struct QueuedMessage {
    pub task: String,
    pub text: String,
    pub has_attachments: bool,
    #[serde(default)]
    pub follow_up: Option<String>,
    #[serde(default)]
    pub receiving: bool,
    #[serde(default)]
    pub held: bool,
}

/// Work the Bot handed to a background run of itself from this conversation, still going.
#[derive(Debug, serde::Deserialize, PartialEq, Clone)]
pub(crate) struct BackgroundRun {
    pub task_id: String,
    pub title: String,
}

pub(crate) struct QueueEditor {
    pub task: String,
    pub expected: String,
    pub text: TextEdit,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, serde::Serialize, Deserialize)]
pub(crate) struct ModelTarget {
    pub bot: String,
    /// None changes the Bot's choice. An empty string identifies a company main conversation.
    pub thread: Option<String>,
}

impl ModelTarget {
    pub(crate) fn matches(&self, bot: &str, thread: &str) -> bool {
        self.bot == bot && self.thread.as_deref().is_none_or(|tab| tab == thread)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ModelChangeStatus {
    Saving(u64),
    Failed,
}

impl ModelChangeStatus {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Saving(_) => "正在切换模型…",
            Self::Failed => "模型切换失败，请重新选择。",
        }
    }
}

/// The group a new Bot goes into: one that exists, or one made for it by name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GroupPick {
    Id(String),
    New(String),
}

impl GroupPick {
    /// The group's id, made now if needed. A same-named group is reused, so a retry after a
    /// failed create does not leave a second one.
    pub(crate) fn resolve(&self, api: &genmubot_client_core::Api) -> Result<String, String> {
        let name = match self {
            Self::Id(id) => return Ok(id.clone()),
            Self::New(name) => name.trim(),
        };
        let listed = api.get("/bot-groups")?;
        let found = listed
            .list("groups")
            .iter()
            .find(|group| group["name"] == name && group.str_nonempty("id").is_some());
        let group = match found {
            Some(group) => group.clone(),
            None => api.post("/bot-groups", serde_json::json!({"name": name}))?,
        };
        group
            .str_nonempty("id")
            .map(str::to_owned)
            .ok_or_else(|| "分组请求已提交，但返回结果不完整。请先刷新分组。".into())
    }
}

#[derive(Clone)]
pub enum TeamChange {
    Post(Value),
    Put(Value),
    Patch(Value),
    Delete,
}

impl TeamChange {
    pub fn body(&self) -> Option<&Value> {
        match self {
            Self::Post(body) | Self::Put(body) | Self::Patch(body) => Some(body),
            Self::Delete => None,
        }
    }
}

#[derive(Clone)]
pub enum TeamReply {
    Page(&'static str),
    WithTeamStatus(&'static str),
    ReloadOnError(String),
    Inline(String),
}

/// Active tab inside the right-hand `chat_side` panel (Developer Mode unlocks Changes & Terminal;
/// an active personal virtual browser unlocks Browser even outside Developer Mode).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, Deserialize)]
pub enum ChatSideTab {
    #[default]
    Overview,
    /// How much of the model's context the chat has used; everyone's, like the key that shows it.
    Context,
    Changes,
    Terminal,
    Browser,
}

/// How `chat_side` stands, as this device keeps it for the next start.
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, Deserialize)]
pub struct ChatSideSaved {
    pub open: bool,
    pub tab: ChatSideTab,
    /// `[chat_side_width, chat_side_wide_width, chat_side_height]`.
    pub size: [f32; 3],
}

#[derive(Clone, Debug)]
pub struct GithubPreviewRead {
    pub path: String,
    pub view: u64,
    pub head_sha: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchActionItem {
    pub id: String,
    pub payload_hash: String,
    /// Team Bot ID when routing to a team Bot (`?bot=<id>`), or `None` for personal workbench.
    pub bot: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DownloadTarget {
    File {
        bot: String,
        id: String,
        name: String,
    },
    Workspace {
        bot: String,
        path: String,
        name: String,
    },
    Space {
        path: String,
        name: String,
    },
    Bytes {
        route: String,
        name: String,
        limit: usize,
        open: bool,
    },
    View {
        route: String,
        name: String,
    },
}

#[derive(Clone)]
pub enum Action {
    BotOperation(crate::bot_operations::BotAction),
    Scoped {
        session: u32,
        action: Box<Action>,
    },
    SetAutostart(bool),
    Refresh,
    LoadOlder,
    SearchChats(SearchRead),
    FindInChat(FindRead),
    ReadLocalChats(crate::view::local_chats::Read),
    UpgradeLocalChats(crate::view::local_chats::Upgrade),
    OpenDocument(String),
    Space(crate::view::space::Request),
    ReadRepositories(crate::view::repositories::Read),
    /// GitHub repositories granted to the connector in the open tab.
    ReadConnectorRepositories(crate::view::panels::connections::RepositoryRead),
    ReadBotIntro(crate::view::bot_intro::Read),
    ReadDesktopReply(crate::view::island_dock::companions::ReplyRead),
    Screen(crate::view::panels::screen::Request),
    Connector(crate::view::panels::connections::Request),
    ConnectorWait(crate::view::panels::connections::Request),
    FindOlder {
        location: SearchLocation,
        serial: u64,
    },
    SelectBot(String, Option<String>, u64),
    DeselectBot,
    SelectThread(Option<String>, u64),
    ReadMainAfterClosedTab {
        bot: String,
        tab: String,
        view: u64,
    },
    NewThread,
    Send {
        origin: SendOrigin,
        session: u32,
        bot: String,
        thread: Option<String>,
        key: String,
        sent: String,
        attachment_ids: Vec<String>,
        snapshot: crate::composition::SendSnapshot,
    },
    Reaction(crate::composition::ReactionAction),
    ForgetTurn(crate::composition::ForgetTurn),
    ShowAnswer(crate::composition::ShowAnswer),
    RevertTurn(crate::composition::RevertTurn),
    ReapplyTurn(crate::composition::ReapplyTurn),
    HandoffThread {
        scope: crate::composition::Scope,
        bot: String,
        source_thread: Option<String>,
    },
    ForkThread {
        scope: crate::composition::Scope,
        bot: String,
        source_thread: Option<String>,
        up_to_task_id: String,
    },
    RetrySnapshot(crate::composition::SendSnapshot),
    LoadMentionFiles {
        scope: crate::composition::Scope,
        path: String,
        read: u64,
    },
    AttachWorkspaceFile {
        scope: AttachmentScope,
        key: String,
        path: String,
        size: u64,
    },
    Download(DownloadTarget),
    LoadDrafts {
        scope: AttachmentScope,
        revision: u64,
        read: u64,
    },
    UploadFiles {
        scope: AttachmentScope,
        files: Vec<(String, PathBuf)>,
    },
    /// A file made in the app, not read from disk: a pasted image, or a file of the space.
    UploadBytes {
        scope: AttachmentScope,
        key: String,
        name: String,
        bytes: Vec<u8>,
    },
    RemoveAttachment {
        scope: AttachmentScope,
        id: String,
    },
    /// Capture the visible task before a refresh can replace it with its successor.
    Stop(String),
    EditQueued {
        scope: crate::composition::Scope,
        task: String,
        expected: String,
        content: String,
        resume: bool,
    },
    CancelQueued {
        scope: crate::composition::Scope,
        task: String,
        expected: String,
    },
    PromoteQueued {
        target: String,
        scope: crate::composition::Scope,
        task: String,
        expected: String,
    },
    Retry(String),
    /// Wakes the group member whose reply (this task) failed, to answer again.
    RetryRoomTurn(String),
    Approve {
        /// The card's Bot: one on the Bot list is decided wherever the person is.
        bot: String,
        id: String,
        payload_hash: String,
        allow: bool,
    },
    ApproveSshImport {
        bot: String,
        id: String,
        payload_hash: String,
    },
    ApproveAlways {
        id: String,
        payload_hash: String,
        /// An engine's step: keep the yes for this tab of the chat only.
        thread: bool,
    },
    /// Approve a connector write as the owner changed it on the card: `changes` is a list of
    /// `{at, value}`, each a JSON pointer into the request and its new value.
    ApproveEdited {
        bot: String,
        id: String,
        payload_hash: String,
        changes: Value,
    },
    BatchActions {
        items: Vec<BatchActionItem>,
        approve: bool,
    },
    TakeMailApproval {
        id: String,
        payload_hash: String,
        island: String,
        draft: crate::mail_operations::DraftData,
    },
    Answer {
        id: String,
        payload_hash: String,
        answer: String,
        secret: Option<String>,
        secrets: Option<Vec<String>>,
        skip: bool,
        /// A secure reply is bound to the Bot shown on the card.
        bot: Option<String>,
    },
    CreateBot {
        name: String,
        emoji: String,
        appearance: serde_json::Map<String, Value>,
        group: Option<GroupPick>,
        approval: Option<String>,
        purpose: String,
        /// Optional provider engine chosen at creation time (`None` = automatic).
        provider: Option<String>,
    },
    ClaimCat {
        name: String,
        question: Option<String>,
    },
    SaveRoom {
        id: Option<String>,
        name: String,
        members: Vec<String>,
        rename: bool,
        reseat: bool,
        upgrade: bool,
    },
    Coordinate {
        room: String,
        plan_id: String,
        action: String,
        index: Option<usize>,
    },
    SaveBot {
        id: String,
        body: Value,
    },
    ChooseModel {
        id: String,
        body: Value,
    },
    /// A chat tab's own model, effort and speed.
    ChooseTabModel {
        id: String,
        thread: String,
        body: Value,
    },
    ChooseCompanyModel {
        id: String,
        body: Value,
    },
    CloseThread {
        target: crate::composition::Conversation,
        confirmed: bool,
    },
    UpdateThreadMeta {
        bot: String,
        thread: String,
        title: Option<Option<String>>,
        pinned: Option<bool>,
    },
    ToggleBookmark {
        bot: String,
        entry_id: i64,
        /// Target bookmark state: `true` to add (`POST`), `false` to remove (`DELETE`).
        bookmarked: bool,
    },
    ExportThreadCopy {
        bot: String,
        thread: Option<String>,
    },
    ExportThreadToSpace {
        bot: String,
        thread: Option<String>,
    },
    EditIsland {
        id: String,
        changes: Value,
    },
    ClearIsland(String),
    DeleteIsland(String),
    /// Adds the connector's own widget (`github`, `notion`, `calendar`), or finds the one there is.
    CreateConnectorIsland(String),
    SaveSettings(Value),
    MoveSpace(String),
    SaveUsageBudget {
        daily_usd: Option<f64>,
        monthly_usd: Option<f64>,
        warn_percent: u8,
    },
    ExportUsageCsv {
        days: u32,
    },
    CreateBackup {
        include_space: bool,
    },
    DeleteBackup {
        id: String,
    },
    ExportBackup {
        id: String,
        passphrase: String,
        include_secrets: bool,
    },
    PickImportBackup,
    ImportBackup {
        path: String,
        passphrase: Option<String>,
    },
    AccountSignOut,
    Team {
        path: String,
        change: TeamChange,
        reply: TeamReply,
    },
    ProviderOperation {
        id: String,
        operation: String,
        body: Value,
        computer: Option<String>,
    },
    SaveVendor {
        id: Option<String>,
        body: Value,
        computer: Option<String>,
    },
    DeleteVendor {
        id: String,
        computer: Option<String>,
    },
    SetLanguage(String),
    ReadPanel(String),
    ReadGithubPreview(GithubPreviewRead),
    ReadVaultItem {
        path: String,
        ticket: String,
    },
    ReadChatModels {
        path: String,
        read: u64,
    },
    /// A change through an app's widget (a Notion page saved or deleted): a POST, answered
    /// like that widget's reads.
    ConnectorWrite(String, Value),
    Routine {
        bot_id: String,
        change: RoutineChange,
    },
    OpenUrl(String),
    /// Opens the user's native desktop terminal at `cwd` (or home). Never executes a command.
    OpenTerminal {
        cwd: Option<String>,
    },
    #[allow(dead_code)]
    Ext(std::sync::Arc<dyn crate::hooks::ExtAction>),
    /// What the phone's recognizer heard, for the dictation `ticket` started.
    #[cfg(any(test, target_os = "ios", target_os = "android"))]
    Dictated {
        ticket: u64,
        answer: Value,
    },
}

#[derive(Clone, Debug)]
pub enum RoutineChange {
    Create(Value),
    Update { id: String, body: Value },
    Run(String),
    Retry(String),
    Delete(String),
}

impl Action {
    pub fn team_page(path: String, change: TeamChange, page: &'static str) -> Self {
        Self::Team {
            path,
            change,
            reply: TeamReply::Page(page),
        }
    }

    pub(crate) fn attachment_session(&self) -> Option<u32> {
        match self {
            Self::LoadDrafts { scope, .. }
            | Self::UploadFiles { scope, .. }
            | Self::UploadBytes { scope, .. }
            | Self::RemoveAttachment { scope, .. }
            | Self::AttachWorkspaceFile { scope, .. } => Some(scope.session),
            Self::LoadMentionFiles { scope, .. } => Some(scope.session),
            _ => None,
        }
    }

    pub fn is_mutation(&self) -> bool {
        if let Self::BotOperation(action) = self {
            return action.is_mutation();
        }
        if let Self::Ext(ext) = self {
            return ext.is_mutation();
        }
        matches!(
            self,
            Self::Stop(_)
                | Self::EditQueued { .. }
                | Self::CancelQueued { .. }
                | Self::PromoteQueued { .. }
                | Self::RetrySnapshot(_)
                | Self::RetryRoomTurn(_)
                | Self::Reaction(_)
                | Self::ForgetTurn(_)
                | Self::ShowAnswer(_)
                | Self::RevertTurn(_)
                | Self::ReapplyTurn(_)
                | Self::HandoffThread { .. }
                | Self::ForkThread { .. }
                | Self::Approve { .. }
                | Self::ApproveSshImport { .. }
                | Self::ApproveAlways { .. }
                | Self::ApproveEdited { .. }
                | Self::BatchActions { .. }
                | Self::TakeMailApproval { .. }
                | Self::Answer { .. }
                | Self::CreateBot { .. }
                | Self::ClaimCat { .. }
                | Self::UpgradeLocalChats(_)
                | Self::SaveRoom { .. }
                | Self::Coordinate { .. }
                | Self::SaveBot { .. }
                | Self::ChooseModel { .. }
                | Self::ChooseTabModel { .. }
                | Self::ChooseCompanyModel { .. }
                | Self::CloseThread { .. }
                | Self::UpdateThreadMeta { .. }
                | Self::ToggleBookmark { .. }
                | Self::ExportThreadToSpace { .. }
                | Self::Connector(_)
                | Self::EditIsland { .. }
                | Self::ClearIsland(_)
                | Self::DeleteIsland(_)
                | Self::CreateConnectorIsland(_)
                | Self::SaveSettings(_)
                | Self::MoveSpace(_)
                | Self::SaveUsageBudget { .. }
                | Self::CreateBackup { .. }
                | Self::DeleteBackup { .. }
                | Self::ImportBackup { .. }
                | Self::AccountSignOut
                | Self::Team { .. }
                | Self::ProviderOperation { .. }
                | Self::SaveVendor { .. }
                | Self::DeleteVendor { .. }
                | Self::Routine { .. }
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TurnEdit {
    pub(crate) conversation: crate::composition::Conversation,
    pub(crate) task: String,
    /// The message as it was sent. Words still equal to it were not typed here.
    pub(crate) original: String,
    pub(crate) saved_text: String,
    pub(crate) saved_references: crate::composition::References,
    pub(crate) saved_attachments: Vec<Value>,
    pub(crate) saved_repositories: Vec<String>,
}

pub(crate) fn conversation_draft_key(conversation: &crate::composition::Conversation) -> String {
    if conversation.thread.is_empty() {
        conversation.bot.clone()
    } else {
        format!("{}#{}", conversation.bot, conversation.thread)
    }
}

/// Words that were not sent, ahead of the draft they were kept apart from.
pub(crate) fn words_ahead(words: &str, draft: &str) -> String {
    if draft.trim().is_empty() {
        words.to_owned()
    } else if words.trim().is_empty() {
        draft.to_owned()
    } else {
        format!("{}\n\n{draft}", words.trim_end())
    }
}

#[derive(Clone, Debug)]
pub(crate) struct PendingSend {
    pub(crate) origin: SendOrigin,
    pub(crate) operation: Option<u64>,
    pub(crate) key: String,
    pub(crate) sent: String,
    pub(crate) attachment_ids: Vec<String>,
    pub(crate) attachments: Vec<Value>,
    pub(crate) repositories: Vec<String>,
    pub(crate) snapshot: crate::composition::SendSnapshot,
    pub(crate) saved_editing_turn: Option<TurnEdit>,
    pub(crate) created_at: String,
}

pub(crate) struct MessageMenu {
    pub scope: crate::composition::Scope,
    pub entry: i64,
    pub confirm_delete: bool,
    pub reactions_only: bool,
    pub selected: Option<String>,
}

/// Cross-platform view state for the native desktop updater, also used by UI fixtures.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UpdateNotice {
    Checking,
    Downloading(String),
    Ready(String),
    Installing(String),
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UpdateCommand {
    Check,
    Restart,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
pub(crate) struct ChatReadPoint {
    pub tab: String,
    pub cursor: i64,
}

/// The open conversation's action list, or its inline editor while renaming.
pub(crate) struct ThreadTools {
    pub id: String,
    pub rename: Option<TextEdit>,
}

pub struct State {
    pub hooks: std::sync::Arc<dyn crate::hooks::ClientHooks>,
    #[allow(dead_code)]
    pub ext: Box<dyn std::any::Any>,
    #[cfg(windows)]
    pub(crate) caption_window: Option<rune::WindowHandle>,
    pub onboarding: crate::onboarding::Onboarding,
    pub(crate) exchange: crate::view::bot_exchange::Open,
    pub motion: crate::view::MotionState,
    /// The system's Increase contrast and Reduce transparency (`theme::observe`).
    pub(crate) increased_contrast: Cell<bool>,
    pub(crate) reduced_transparency: Cell<bool>,
    pub(crate) characters: crate::art::behavior::Characters,
    pub composition: crate::composition::DraftBook,
    pub mention_picker: crate::composition::Picker,
    pub mention_listing: Option<crate::composition::WorkspaceListing>,
    pub mention_loading: bool,
    pub(crate) mention_read: u64,
    pub reactions: Vec<Value>,
    pub(crate) retry_sources: HashMap<String, crate::composition::SendSnapshot>,
    pub bot_details: crate::view::bot_details::DetailsState,
    pub new_bot_look: crate::view::bot_avatar::Look,
    pub bot_menu: crate::view::bot_menu::MenuState,
    pub context_menu: Option<crate::view::context_menu::Target>,
    pub(crate) text_menu: Option<crate::view::context_menu::TextMenu>,
    /// The card a right-click menu stands over, back in front once the menu goes.
    pub(crate) menu_over: Option<String>,
    pub(crate) room: crate::view::room::RoomDraft,
    pub(crate) collaboration_ui: crate::view::coordination::Ui,
    pub(crate) collaboration_filter: Option<TextEdit>,
    pub(crate) model_history: Vec<crate::composition::models::RecentModel>,
    pub(crate) model_menu: crate::view::panels::ModelMenuState,
    pub(crate) model_changes: HashMap<ModelTarget, ModelChangeStatus>,
    pub(crate) pending_computer_moves: HashMap<String, u64>,
    pub(crate) cleared_attempt_bots: Vec<String>,
    pub(crate) pending_composer_speeds: HashMap<ModelTarget, Option<String>>,
    pub(crate) chat_model_reads: HashMap<String, CatalogueRead>,
    pub(crate) chat_model_read: u64,
    pub(crate) emoji_picker: Option<crate::view::emoji_picker::Picker>,
    pub mail: crate::mail_operations::MailState,
    pub content: Option<crate::desktop::content::Request>,
    pub content_line: Option<(u32, u32)>,
    pub content_status: Option<String>,
    pub content_link: Option<String>,
    pub(crate) source_preview: Option<crate::view::source_card::Preview>,
    pub(crate) image_region: Option<crate::view::content::image_region::Preview>,
    pub notify: bool,
    pub notification_preview: bool,
    /// The usage bar on the screen edge (desktop only).
    pub usage_edge: bool,
    /// Providers (`"claude"`) or specific quota ring keys (the provider and a window's name,
    /// joined by `#`) hidden from the desktop screen-edge usage bar. Empty means show all.
    pub usage_edge_hidden: Vec<String>,
    pub usage_edge_computer: Option<String>,
    pub selection_anywhere: bool,
    pub(crate) selection_rules: crate::view::selection_bar::Rules,
    pub selection_trusted: bool,
    /// Global Spotlight-style Quick-Ask hotkey (`Option+Shift+Space` / `Alt+Shift+Space`,
    /// desktop only, this computer's own).
    pub quick_ask_hotkey: bool,
    pub autostart: bool,
    pub autostart_available: bool,
    /// The other signed-in accounts on this computer, each with its avatar; `None` where
    /// there is only ever the one.
    pub accounts: Option<Vec<(u16, String, Option<String>)>>,
    pub signed_out_accounts: Vec<(u16, String)>,
    pub recovering_account: bool,
    pub leave_after_sign_out: Option<u16>,
    /// The window is to move to another account; the desktop takes it on its next poll.
    pub account_request: Option<AccountRequest>,
    pub(crate) startup_update: bool,
    /// A phone that cannot go on (its primary runs another version): replaces every screen.
    pub(crate) fatal: Option<String>,
    pub(crate) update_notice: Option<UpdateNotice>,
    pub(crate) dismissed_update: Option<UpdateNotice>,
    pub(crate) hidden_bots_open: bool,
    pub(crate) hidden_rooms_open: bool,
    /// How much of the update package has arrived, 0–100.
    pub(crate) update_percent: u8,
    pub(crate) update_command: Option<UpdateCommand>,
    pub(crate) release_notes: Option<(String, Vec<Value>)>,
    pub boot: Value,
    pub bots: Vec<Value>,
    /// The Bot list has one inbox. Questions link to their conversation and are never batch actions.
    pub waiting: Vec<Value>,
    pub(crate) review: Option<crate::view::sidebar::review::Review>,
    pub(crate) review_done_until: Option<Instant>,
    /// After a failed read of them: when to ask again, and how many reads failed in a row.
    pub waiting_retry: Option<(Instant, u32)>,
    /// Frozen batch confirmation snapshot for the desktop waiting tray: `(decision, items)`.
    pub(crate) waiting_batch_confirm: Option<(String, Vec<BatchActionItem>)>,
    /// While the providers page shows: when to read its list again.
    pub providers_due: Option<Instant>,
    pub bots_loaded: bool,
    /// Cold-start preview hydrated from disk (`snapshot.json`) before live backend data arrives.
    pub snapshot_preview: bool,
    /// The workbench scope that produced the active cold-start preview.
    pub snapshot_scope: Option<genmubot_client_core::PreferenceScope>,
    pub groups: Vec<Value>,
    pub islands: Vec<Value>,
    pub(crate) popouts: crate::view::popout::Cards,
    pub(crate) island_dock: crate::view::island_dock::DockState,
    pub(crate) widgets: crate::view::widget::Widgets,
    pub(crate) replies: crate::view::widget::Replies,
    pub messages: Vec<Value>,
    pub message_keys: Vec<String>,
    pub(crate) queued_messages: Option<Vec<QueuedMessage>>,
    pub(crate) queue_editor: Option<QueueEditor>,
    pub(crate) supplement_task: Option<String>,
    /// Whether the live turn supports a checkpoint. Older hosts omit this field
    /// and only have explicit queueing and interruption.
    pub(crate) follow_up: Option<bool>,
    pub(crate) background: Vec<BackgroundRun>,
    pub(crate) chat_view: u64,
    pub(crate) chat_loading: bool,
    pub(crate) recovering_main_chat: bool,
    pub(crate) chat_read_error: Option<String>,
    pub(crate) chat_read_point: Option<ChatReadPoint>,
    /// Last-read entry ID captured when opening a Bot with unread messages; cleared on Bot switch or send.
    pub unread_divider_after: Option<i64>,
    /// Highest seen entry ID per conversation key (`draft_key`), used to place the unread divider on return.
    pub(crate) last_read_entries: HashMap<String, i64>,
    /// Set when selecting an unread Bot before its first chat payload arrives (when no prior seen cursor exists).
    pub(crate) pending_unread_divider: bool,
    /// Global code block soft-wrap preference across Markdown messages.
    pub code_wrap: bool,
    /// Long code blocks folded or unfolded against their default, keyed by `CodeBlock::fold_key`.
    pub collapsed_code: HashSet<String>,
    pub(crate) company_conversation_model: Value,
    pub(crate) chat_ui_fingerprint: Option<(u64, u64)>,
    pub message_keys_revision: u64,
    pub threads: Vec<Value>,
    /// Pending approvals count on the Bot's main thread, as reported by the chat endpoint.
    pub main_pending_approvals: u64,
    pub(crate) thread_tools: Option<ThreadTools>,
    /// The private tab a member may open with the selected team Bot, as its chat says.
    pub private_thread: Option<String>,
    pub selected: Option<String>,
    /// Help is a detour. The originating conversation and draft live in thread_of and drafts.
    pub(crate) help_return: Option<String>,
    pub selection_explicitly_cleared: bool,
    pub thread: Option<String>,
    pub(crate) thread_of: HashMap<String, String>,
    /// Groups in the Bot list folded down to their heading; `none` is the ungrouped one.
    pub(crate) folded_groups: std::collections::BTreeSet<String>,
    pub(crate) closing_thread: Option<crate::composition::Scope>,
    pub composer: TextEdit,
    pub(crate) composer_options_open: bool,
    pub composer_height: Option<f32>,
    pub(crate) composer_drag_height: Option<f32>,
    /// A manual adjustment holds the exact height until the next edit or chat change.
    pub(crate) composer_hold_height: bool,
    /// The width the one-line composer gave its words in each shape it has had (with the Input
    /// options key or not, times with words or not), and the composer's width then; past it the
    /// box opens.
    pub(crate) composer_room: [Option<[f32; 2]>; 4],
    /// The composer's width now, so each room follows a resize.
    pub(crate) composer_width: f32,
    /// Where the owner dragged each sheet (settings, usage…), from its centred place.
    pub(crate) panel_moves: HashMap<String, [f32; 2]>,
    /// The dragged sheet's move when the press began.
    pub(crate) panel_grab: [f32; 2],
    /// The file viewer and the space's card fill the window.
    pub(crate) card_full: bool,
    /// Each CardWindow's centre and size as shares of the window (`view/card_window.rs`).
    pub(crate) card_boxes: HashMap<String, [f32; 4]>,
    /// The card's rect when a drag on it or on its rim began.
    pub(crate) card_grab: [f32; 4],
    pub(crate) search: SearchState,
    pub(crate) local_chats: crate::view::local_chats::ImportState,
    pub usage: UsageState,
    pub space: crate::view::space::SpaceState,
    pub(crate) documents:
        std::collections::HashMap<String, std::sync::Arc<crate::view::space::Link>>,
    /// Asked for and not open yet.
    pub(crate) opening: std::collections::HashSet<String>,
    /// The field of each open page, by path.
    pub(crate) pages: HashMap<String, crate::view::space::page::Editor>,
    pub(crate) grid: crate::view::space::grid::Grid,
    pub(crate) repositories: crate::view::repositories::RepositoryState,
    pub(crate) connector_widgets: crate::view::connector_widget::WidgetState,
    pub(crate) dev_overview: [crate::view::connector_widget::DevOverviewCache; 2],
    pub(crate) changes: crate::view::changes::ChangesState,
    pub(crate) intros: crate::view::bot_intro::Intros,
    pub(crate) preview_polls: crate::view::changes::PreviewPolls,
    pub(crate) screen: crate::view::panels::screen::Screen,
    pub(crate) connections: crate::view::panels::connections::ConnectionState,
    pub drafts: HashMap<String, String>,
    #[cfg(any(test, target_os = "ios", target_os = "android"))]
    pub pending_dictation: Option<(u64, crate::composition::Scope)>,
    pub draft_attachments: HashMap<String, Vec<Value>>,
    /// GitHub repositories added with the + menu, per draft; sent as links after the text.
    pub draft_repositories: HashMap<String, Vec<String>>,
    pub uploads: HashMap<String, Vec<PendingUpload>>,
    pub attachment_ready: HashSet<String>,
    pub attachment_errors: HashMap<String, String>,
    pub removing_attachments: HashMap<String, HashSet<String>>,
    pub(crate) attachment_revisions: HashMap<String, u64>,
    pub(crate) attachment_reads: HashMap<String, u64>,
    pub backend_session: Option<u32>,
    pub file_picker: Option<crate::view::FilePicker>,
    #[cfg_attr(not(any(target_os = "ios", target_os = "android")), allow(dead_code))]
    #[allow(clippy::type_complexity)]
    pub pick_kind: Option<Box<dyn FnOnce(&mut State, Vec<std::path::PathBuf>)>>,
    pub download_folder: String,
    pub backup_include_space: bool,
    pub backup_busy: bool,
    pub backup_delete_confirm: Option<String>,
    pub backup_export_confirm: Option<String>,
    pub backup_include_secrets: bool,
    pub backup_import_confirm: Option<String>,
    pub backup_error: Option<String>,
    /// What went through on the backup page, said there until the next step or the page closes.
    pub backup_notice: Option<String>,
    pub pending: HashMap<String, Vec<String>>,
    pub ready: bool,
    pub busy: bool,
    pub running: bool,
    /// Tasks replying in this chat as (task, bot, step), one "thinking" row each. The step is
    /// the tool the task is waiting on, empty while it thinks.
    pub thinking: Vec<(String, String, String)>,
    /// The clock used by live task summaries, refreshed once a second while a task runs.
    pub(crate) task_clock_ms: i64,
    /// Each replying task's checklist, shared by the timeline and the side panel.
    pub plans: std::collections::HashMap<String, Vec<crate::presentation::Step>>,
    /// A message too long to send as words, uploading as a .txt per conversation: upload key & send.
    pub(crate) long_send: HashMap<String, (String, SendOrigin)>,
    /// Uploads of such messages that are not to be sent any more, to remove once they are there.
    pub(crate) unwanted_uploads: HashSet<String>,
    /// Editing the latest turn in place: its saved prior draft & references are restored on cancel
    /// (or after the replacement sends), and the original turn is deleted only when sent.
    pub(crate) editing_turn: Option<TurnEdit>,
    /// In-flight composer send shown optimistically on Frame 0 and rolled back on transport or server failure.
    pub(crate) pending_send: Option<PendingSend>,
    pub(crate) task_heard: HashMap<String, i64>,
    pub status: String,
    pub error: Option<String>,
    pub notice: Option<String>,
    /// The highest spend-budget alert shown as a notice, and on which local day.
    /// Known limit: kept in memory, so a restart can show that day's alert once more.
    pub(crate) budget_alert: Option<(chrono::NaiveDate, u8)>,
    /// Budget reads owed after a run, and when the last one that could start a usage scan went
    /// out (`controller::poll_budget`).
    pub(crate) budget_reads: (u8, Option<Instant>),
    pub(crate) handoff_in_flight: Option<crate::composition::Scope>,
    pub(crate) handoff_is_fork: bool,
    /// In-place compact task ID currently announced by `state.notice`, cleared once settled.
    pub(crate) pending_compact_task: Option<String>,
    /// Latest completed in-place compact message ID seen per dev-context path, used to invalidate
    /// cached context meters even if compaction finished in the background or before a running poll.
    pub(crate) last_seen_compact: HashMap<String, String>,
    pub actions: Vec<Action>,
    pub panel: Option<String>,
    /// Where a right-click opened the menu now showing, in window points.
    pub menu_at: Option<[f32; 2]>,
    /// The menu now showing came up over a half-typed message, which goes on when it closes.
    pub(crate) menu_over_draft: Cell<bool>,
    /// The title-row tab under the pointer: its strip, then its key (`tabs::named`).
    pub tab_hover: Option<(String, String)>,
    /// An icon key's name, said at the finger that rested on it: the words, where in window
    /// points, and until when (`view::key_name`). A phone has no hover to read it from.
    pub(crate) key_name: Option<(String, [f32; 2], std::time::Instant, Option<String>)>,
    pub(crate) message_menu: Option<MessageMenu>,
    pub panel_cache: PanelCache,
    pub routines: crate::view::panels::routines::RoutinesState,
    pub providers_computer: Option<String>,
    pub(crate) providers_order: OnceCell<Vec<String>>,
    pub(crate) repair: Option<crate::view::notice::repair::Return>,
    pub(crate) providers_computers_checked: Option<Instant>,
    /// `/settings` is asked for and not answered yet.
    pub(crate) settings_pending: bool,
    pub edits: HashMap<String, TextEdit>,
    pub stage: crate::view::stage::Stage,
    pub dark: bool,
    pub developer: bool,
    /// This computer sends its crash notes. None of it applies without a folder to keep them in.
    pub crash_reports: bool,
    pub crash_dir: Option<std::path::PathBuf>,
    /// This computer sends its usage counts (`usage.rs`), under the same rule.
    pub usage_stats: bool,
    pub usage_dir: Option<std::path::PathBuf>,
    pub language: String,
    pub fixture: bool,
    pub bridge: Option<crate::controller::Bridge>,
    /// The workbench has been shown once; the start screen no longer waits for its look.
    pub settled: bool,
    /// Oldest loaded entry ID while there are earlier entries to read.
    pub older: Option<i64>,
    /// Which chat page the last automatic "load older" asked for (bot/thread/cursor).
    pub older_asked: String,
    /// Top of the chat scroll in window points.
    pub chat_top: f32,
    /// The chat is scrolled up from its newest message.
    pub chat_away: bool,
    pub(crate) chat_anchor: Option<(String, f32)>,
    pub(crate) chat_positions: HashMap<String, (String, f32)>,
    pub chat_side: bool,
    /// The tab chosen last in `chat_side`. A chat that does not have it shows Overview.
    pub chat_side_tab: ChatSideTab,
    /// Custom dragged width for compact `chat_side` tabs (`Overview` / `Context` / `Changes`; `0.0` uses `280pt`).
    pub chat_side_width: f32,
    /// Custom dragged width for wide `chat_side` tabs (`Terminal` / `Browser`; `0.0` uses `460pt`).
    pub chat_side_wide_width: f32,
    /// Custom dragged height for `chat_side` (0.0: as tall as its tab wants, up to the window).
    pub chat_side_height: f32,
    /// The height `chat_side` was last laid out at, where a pull of its bottom edge starts.
    pub chat_side_drawn: f32,
    /// The drawn `[width, height]` and saved `[chat_side_width, chat_side_wide_width, chat_side_height]`
    /// preferences when a pull of `chat_side`'s edges began, so cancelling restores automatic (`0.0`) sizing.
    pub chat_side_drag: Option<([f32; 2], [f32; 3])>,
    /// `chat_side` as the last wide window left it.
    pub chat_side_saved: ChatSideSaved,
    /// `chat_side_saved` was read at the start and waits for a wide window to bring it back.
    pub chat_side_restore: bool,
    /// Active personal virtual browser metadata from `GET /api/bots/{id}/chat`.
    pub virtual_browser: Option<Value>,
    /// Per-conversation Developer Plan Mode toggle (keyed by `draft_key()`).
    pub plan_mode: HashMap<String, bool>,
    /// Active row index in the `/` slash command menu.
    pub slash_active: usize,
    /// Dismissed slash trigger identity so Escape hides the menu until text changes.
    pub slash_dismissed: Option<String>,
    /// Bottom of each docked mail widget's scroll, by island, in window points.
    pub mail_bottoms: std::collections::HashMap<String, f32>,
    /// Which mail page (island/folder/rows) the last automatic "older mail" asked for.
    pub mail_older_asked: String,
    pub copied: Option<(String, Instant)>,
    pub files_over: bool,
    /// The widget card being dragged toward the chat: where the pointer is, in window points,
    /// and the card's source line, title and hero for the small copy that rides there.
    pub card_carried: Option<([f32; 2], [String; 3])>,
    pub(crate) carry_window: Option<String>,
    pub(crate) chat_carry: Option<crate::view::chat_drop::Carry>,
    pub(crate) pending_drop: Option<(AttachmentScope, crate::view::chat_drop::Item)>,
    /// The Bot row being dragged toward a group heading: where the pointer is, in window
    /// points, the Bot's id and its name for the chip.
    pub bot_carried: Option<([f32; 2], String, String)>,
    /// The group headings now in the Bot list's viewport: a carried Bot lands only on these.
    pub bot_groups_shown: Vec<String>,
    /// The chat tab last scrolled into view.
    pub glass_mode: String,
    /// The chosen theme's id, or the owner's own colour (`theme::THEMES`).
    pub colour_theme: String,
    /// Hue and saturation are lost when the open picker passes through grey or black.
    pub(crate) picker_hs: [f32; 2],
    pub glass_tint: f32,
    /// The tab held down, lifted into glass (`view::lens`).
    pub(crate) lens: Option<crate::view::lens::Held>,
    pub font_size: f32,
    pub ui_size: f32,
    /// UI size while its slider is held: the page zooms only on release, since a zoom moves the
    /// slider out from under the pointer and the value would jump back and forth.
    pub ui_size_held: Option<f32>,
    pub avatars_owner: bool,
    /// The owner's pages kept as buttons on the bar, by `sidebar::ENTRIES` id.
    pub owner_bar: Vec<String>,
    pub selection_bar: Vec<String>,
    pub(crate) selection: Option<String>,
    pub(crate) selection_keys: (bool, Option<String>),
    pub(crate) quick_actions: Vec<crate::view::quick_action::Pending>,
    pub(crate) aside: Option<crate::view::selection_bar::Aside>,
    pub avatars_bot: bool,
    pub send_key: String,
    pub theme_mode: String,
    pub images: Option<rune::ImageCache>,
    pub artwork: RefCell<HashMap<String, rune::Image>>,
}

pub(crate) const UI_SIZE_MIN: f32 = 80.;
pub(crate) const UI_SIZE_MAX: f32 = 130.;
pub(crate) const UI_SIZE_STEP: f32 = 5.;

/// UI size before the owner touches it. A phone is read at arm's length and tapped with a
/// thumb, so everything starts a notch larger there: 14pt text lands on 16, a 28pt key on 32.
pub(crate) const UI_SIZE: f32 = if cfg!(any(target_os = "ios", target_os = "android")) {
    115.0
} else {
    100.0
};

/// Which account the window moves to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountRequest {
    /// The account with this number.
    Switch(u16),
    /// Switch to a signed-out account and request its email code.
    Relogin(u16),
    /// One nobody is signed in to yet.
    Add,
}

impl Default for State {
    fn default() -> Self {
        // Tests measure the text the app shows.
        #[cfg(test)]
        crate::app_spec::set_text_rules();
        let hooks = crate::hooks::default_hooks();
        let ext = hooks.init_state();
        Self {
            hooks,
            ext,
            #[cfg(windows)]
            caption_window: None,
            onboarding: crate::onboarding::Onboarding::default(),
            exchange: Default::default(),
            motion: Default::default(),
            increased_contrast: Default::default(),
            reduced_transparency: Default::default(),
            characters: Default::default(),
            composition: Default::default(),
            mention_picker: Default::default(),
            mention_listing: None,
            mention_loading: false,
            mention_read: 0,
            reactions: vec![],
            retry_sources: HashMap::new(),
            bot_details: Default::default(),
            routines: Default::default(),
            new_bot_look: Default::default(),
            bot_menu: Default::default(),
            context_menu: None,
            text_menu: None,
            menu_over: None,
            room: Default::default(),
            collaboration_ui: Default::default(),
            collaboration_filter: None,
            model_history: Vec::new(),
            model_menu: Default::default(),
            model_changes: HashMap::new(),
            pending_computer_moves: HashMap::new(),
            cleared_attempt_bots: Vec::new(),
            pending_composer_speeds: HashMap::new(),
            chat_model_reads: HashMap::new(),
            chat_model_read: 0,
            emoji_picker: None,
            mail: Default::default(),
            content: None,
            content_line: None,
            content_status: None,
            content_link: None,
            source_preview: None,
            image_region: None,
            notify: false,
            notification_preview: false,
            usage_edge: false,
            usage_edge_hidden: Vec::new(),
            usage_edge_computer: None,
            selection_anywhere: false,
            selection_rules: Default::default(),
            selection_trusted: true,
            quick_ask_hotkey: false,
            autostart: false,
            autostart_available: false,
            accounts: None,
            signed_out_accounts: Vec::new(),
            recovering_account: false,
            account_request: None,
            leave_after_sign_out: None,
            startup_update: false,
            fatal: None,
            update_notice: None,
            dismissed_update: None,
            hidden_bots_open: false,
            hidden_rooms_open: false,
            update_percent: 0,
            release_notes: None,
            update_command: None,
            boot: Value::Null,
            bots: vec![],
            waiting: vec![],
            waiting_retry: None,
            waiting_batch_confirm: None,
            review: None,
            review_done_until: None,
            providers_due: None,
            bots_loaded: false,
            snapshot_preview: false,
            snapshot_scope: None,
            groups: vec![],
            islands: vec![],
            popouts: Default::default(),
            island_dock: Default::default(),
            widgets: Default::default(),
            replies: Default::default(),
            messages: vec![],
            message_keys: vec![],
            queued_messages: None,
            queue_editor: None,
            supplement_task: None,
            follow_up: None,
            background: Vec::new(),
            chat_view: 0,
            chat_loading: false,
            recovering_main_chat: false,
            chat_read_error: None,
            chat_read_point: None,
            unread_divider_after: None,
            last_read_entries: HashMap::new(),
            pending_unread_divider: false,
            code_wrap: false,
            collapsed_code: HashSet::new(),
            company_conversation_model: Value::Null,
            chat_ui_fingerprint: None,
            message_keys_revision: 0,
            threads: vec![],
            main_pending_approvals: 0,
            thread_tools: None,
            private_thread: None,
            selected: None,
            help_return: None,
            selection_explicitly_cleared: false,
            thread: None,
            thread_of: HashMap::new(),
            folded_groups: Default::default(),
            closing_thread: None,
            composer: TextEdit::new(""),
            composer_options_open: false,
            composer_height: None,
            composer_drag_height: None,
            composer_hold_height: true,
            composer_room: [None; 4],
            composer_width: 0.0,
            panel_moves: HashMap::new(),
            card_full: false,
            card_boxes: HashMap::new(),
            card_grab: [0.0; 4],
            panel_grab: [0.0; 2],
            search: SearchState::default(),
            local_chats: Default::default(),
            usage: UsageState::default(),
            space: Default::default(),
            documents: Default::default(),
            opening: Default::default(),
            pages: Default::default(),
            grid: Default::default(),
            repositories: Default::default(),
            connector_widgets: Default::default(),
            dev_overview: Default::default(),
            changes: Default::default(),
            intros: Default::default(),
            preview_polls: Default::default(),
            screen: Default::default(),
            connections: Default::default(),
            drafts: HashMap::new(),
            #[cfg(any(test, target_os = "ios", target_os = "android"))]
            pending_dictation: None,
            draft_attachments: HashMap::new(),
            draft_repositories: HashMap::new(),
            uploads: HashMap::new(),
            attachment_ready: HashSet::new(),
            attachment_errors: HashMap::new(),
            removing_attachments: HashMap::new(),
            attachment_revisions: HashMap::new(),
            attachment_reads: HashMap::new(),
            backend_session: None,
            file_picker: None,
            pick_kind: None,
            download_folder: String::new(),
            backup_include_space: false,
            backup_busy: false,
            backup_delete_confirm: None,
            backup_export_confirm: None,
            backup_include_secrets: false,
            backup_import_confirm: None,
            backup_error: None,
            backup_notice: None,
            pending: HashMap::new(),
            ready: false,
            busy: false,
            running: false,
            thinking: Vec::new(),
            task_clock_ms: 0,
            plans: Default::default(),
            task_heard: Default::default(),
            long_send: HashMap::new(),
            unwanted_uploads: HashSet::new(),
            editing_turn: None,
            pending_send: None,
            status: "正在启动 Genmubot…".into(),
            error: None,
            notice: None,
            budget_alert: None,
            budget_reads: (0, None),
            handoff_in_flight: None,
            handoff_is_fork: false,
            pending_compact_task: None,
            last_seen_compact: HashMap::new(),
            actions: vec![],
            panel: None,
            menu_at: None,
            menu_over_draft: Cell::new(false),
            tab_hover: None,
            key_name: None,
            message_menu: None,
            panel_cache: PanelCache::new(),
            providers_computer: None,
            providers_order: OnceCell::new(),
            repair: None,
            providers_computers_checked: None,
            settings_pending: false,
            edits: HashMap::new(),
            stage: Default::default(),
            dark: false,
            developer: false,
            crash_reports: crate::crashes::default_enabled(),
            crash_dir: None,
            usage_stats: false,
            usage_dir: None,
            language: "zh".into(),
            fixture: false,
            bridge: None,
            settled: false,
            older: None,
            older_asked: String::new(),
            chat_top: 0.0,
            chat_away: false,
            chat_anchor: None,
            chat_positions: HashMap::new(),
            chat_side: false,
            chat_side_tab: ChatSideTab::Overview,
            chat_side_width: 0.0,
            chat_side_wide_width: 0.0,
            chat_side_height: 0.0,
            chat_side_drawn: 0.0,
            chat_side_drag: None,
            chat_side_saved: ChatSideSaved::default(),
            chat_side_restore: false,
            virtual_browser: None,
            plan_mode: HashMap::new(),
            slash_active: 0,
            slash_dismissed: None,
            mail_bottoms: Default::default(),
            mail_older_asked: String::new(),
            copied: None,
            files_over: false,
            card_carried: None,
            carry_window: None,
            chat_carry: None,
            pending_drop: None,
            bot_carried: None,
            bot_groups_shown: Vec::new(),
            glass_mode: "flow".into(),
            colour_theme: "teal".into(),
            picker_hs: [0.0; 2],
            glass_tint: 30.0,
            lens: None,
            font_size: 14.0,
            ui_size: UI_SIZE,
            ui_size_held: None,
            avatars_owner: true,
            owner_bar: vec!["usage".into(), "market".into()],
            selection_bar: crate::view::selection_bar::defaults(),
            selection: None,
            selection_keys: (false, None),
            quick_actions: Vec::new(),
            aside: None,
            avatars_bot: true,
            send_key: "enter".into(),
            theme_mode: "system".into(),
            images: None,
            artwork: RefCell::new(HashMap::new()),
        }
    }
}

pub(crate) fn message_entry_id(message: &Value) -> Option<i64> {
    message["entry"]
        .as_i64()
        .or_else(|| message["id"].as_i64())
        .or_else(|| crate::presentation::entry_ids(message).min())
        .filter(|id| *id > 0)
}

// A single displayed reply can contain several entries, including a later completion.
pub(crate) fn last_message_entry_id(message: &Value) -> Option<i64> {
    crate::presentation::entry_ids(message)
        .chain(message["id"].as_i64())
        .filter(|id| *id > 0)
        .max()
}

pub(crate) fn max_message_entry_id(messages: &[Value]) -> Option<i64> {
    messages.iter().filter_map(last_message_entry_id).max()
}

impl State {
    pub(crate) const MAX_LAST_READ_ENTRIES: usize = 256;
    pub(crate) const MAX_COLLAPSED_CODE: usize = 256;

    pub(crate) fn with_hooks<R>(
        &mut self,
        f: impl FnOnce(&dyn crate::hooks::ClientHooks, &mut Self) -> R,
    ) -> R {
        let hooks = std::sync::Arc::clone(&self.hooks);
        f(hooks.as_ref(), self)
    }

    pub(crate) fn with_runtime<R>(
        &mut self,
        f: impl FnOnce(&dyn crate::hooks::RuntimeHooks, &mut Self) -> R,
    ) -> R {
        let hooks = std::sync::Arc::clone(&self.hooks);
        f(hooks.runtime(), self)
    }

    pub(crate) fn toggle_edit_flag(&mut self, key: &str) -> bool {
        if self.edits.remove(key).is_none() {
            self.edits.insert(key.to_owned(), TextEdit::default());
            true
        } else {
            false
        }
    }

    pub(crate) fn record_last_read_entry(&mut self) {
        if self.selected.is_none() || crate::view::coordination::workspace_visible(self) {
            return;
        }
        let key = self.draft_key();
        if self.chat_away {
            if let Some(anchor) = self.chat_anchor.take() {
                self.chat_positions.insert(key.clone(), anchor);
            }
            if self.last_read_entries.contains_key(&key) {
                return;
            }
        }
        let seen = max_message_entry_id(&self.messages).or_else(|| {
            self.chat_read_point
                .as_ref()
                .map(|point| point.cursor)
                .filter(|&cursor| cursor > 0)
        });
        if let Some(id) = seen {
            self.record_last_read_for(key, id, false);
        }
        self.chat_positions
            .retain(|key, _| self.last_read_entries.contains_key(key));
    }
    pub(crate) fn record_last_read_for(&mut self, key: String, id: i64, reset_stale: bool) {
        if id <= 0 {
            return;
        }
        if let Some(seen) = self.last_read_entries.get_mut(&key) {
            if reset_stale || *seen < id {
                *seen = id;
            }
            return;
        }
        self.last_read_entries.insert(key, id);
        self.bound_last_read_entries();
    }
    pub(crate) fn bound_last_read_entries(&mut self) {
        let current = self.selected.is_some().then(|| self.draft_key());
        if !self.bots.is_empty() {
            self.last_read_entries.retain(|key, _| {
                if current.as_deref() == Some(key.as_str()) {
                    return true;
                }
                let bot = key.split('#').next().unwrap_or(key);
                self.bots
                    .iter()
                    .any(|b| b["id"].as_str() == Some(bot) && b["deleted"] != true)
            });
        }
        while self.last_read_entries.len() > Self::MAX_LAST_READ_ENTRIES {
            let victim = self
                .last_read_entries
                .iter()
                .filter(|(key, _)| current.as_deref() != Some(key.as_str()))
                .min_by(|(ka, va), (kb, vb)| va.cmp(vb).then_with(|| ka.cmp(kb)))
                .map(|(key, _)| key.clone());
            match victim {
                Some(key) => {
                    self.last_read_entries.remove(&key);
                }
                None => break,
            }
        }
    }
    pub(crate) fn toggle_collapsed_code(&mut self, fold_id: String) {
        if !self.collapsed_code.remove(&fold_id) {
            if self.collapsed_code.len() >= Self::MAX_COLLAPSED_CODE
                && let Some(evict) = self.collapsed_code.iter().min().cloned()
            {
                self.collapsed_code.remove(&evict);
            }
            self.collapsed_code.insert(fold_id);
        }
    }
    pub(crate) fn set_collapsed_code_override(&mut self, base_fold_id: &str, collapsed: bool) {
        let open_key = format!("{base_fold_id}:open");
        let closed_key = format!("{base_fold_id}:closed");
        self.collapsed_code.remove(&open_key);
        self.collapsed_code.remove(&closed_key);
        self.toggle_collapsed_code(if collapsed { closed_key } else { open_key });
    }
    pub(crate) fn reset_chat_read(&mut self) {
        self.chat_loading = !self.fixture && self.selected.is_some();
        self.recovering_main_chat = false;
        self.chat_read_error = None;
        self.chat_read_point = None;
        self.unread_divider_after = None;
        self.pending_unread_divider = false;
        self.collapsed_code.clear();
        self.search.reading_history = false;
        self.company_conversation_model = Value::Null;
        self.older = None;
        self.older_asked.clear();
        self.running = false;
        self.composer_options_open = false;
        self.queued_messages = None;
        self.queue_editor = None;
        self.supplement_task = None;
        self.follow_up = None;
        self.background.clear();
    }
    pub(crate) fn begin_chat_view(&mut self) -> u64 {
        self.clear_compact_notice();
        self.pending_drop = None;
        self.island_dock.glance.change_view();
        self.motion.landing.clear();
        self.edits.retain(|key, _| !key.starts_with("checklist-"));
        self.edits.remove("chat-side-plan-folded");
        self.edits.remove("chat-side-history-folded");
        self.chat_view = self.chat_view.wrapping_add(1);
        self.reset_chat_read();
        self.composer_hold_height = false;
        self.chat_view
    }

    pub(crate) fn composer_edited(&mut self) {
        self.composer_hold_height = false;
    }
    pub fn clear_messages(&mut self) {
        self.chat_away = false;
        self.chat_anchor = None;
        self.edits.retain(|key, _| {
            !key.starts_with("secret-")
                && !key.starts_with("diff-note-")
                && !((key.starts_with("changes-")
                    || key.starts_with("side-changes-")
                    || key.starts_with("normal-changes-")
                    || key.starts_with("bubble-changes-"))
                    && key.ends_with("-confirm"))
        });
        self.search.clear_location();
        self.thinking.clear();
        self.plans.clear();
        self.motion.landing.clear();
        self.chat_ui_fingerprint = None;
        if !self.messages.is_empty() {
            self.message_keys_revision = self.message_keys_revision.wrapping_add(1);
            self.messages.clear();
        }
        self.message_keys.clear();
    }
    pub fn sync_message_keys(&mut self) {
        self.message_keys.clear();
        self.message_keys.reserve(self.messages.len());
        for (i, message) in self.messages.iter().enumerate() {
            self.message_keys
                .push(crate::presentation::message_key(message, i));
        }
    }
    pub fn message_key_at(&self, index: usize) -> Cow<'_, str> {
        if self.message_keys.len() == self.messages.len()
            && let Some(key) = self.message_keys.get(index)
        {
            Cow::Borrowed(key.as_str())
        } else {
            Cow::Owned(crate::presentation::message_key(
                &self.messages[index],
                index,
            ))
        }
    }
    /// Each question maps to one vault item, either a single value or its named fields.
    pub(crate) fn secret_inputs(action: &Value) -> Vec<Vec<(String, String)>> {
        let questions = action["request"]["body"].list("questions");
        let (Some(id), Some(hash)) = (
            action.str_nonempty("id"),
            action.str_nonempty("payload_hash"),
        ) else {
            return Vec::new();
        };
        if action["status"] != "pending" || questions.iter().any(|q| q["secret"] != true) {
            return Vec::new();
        }
        questions
            .iter()
            .enumerate()
            .map(|(index, question)| {
                let key = if questions.len() == 1 {
                    format!("secret-{id}-{hash}")
                } else {
                    format!("secret-{id}-{hash}-{index}")
                };
                match question.get("secret_fields") {
                    None => vec![(key, String::new())],
                    Some(fields) => fields
                        .as_list()
                        .iter()
                        .filter_map(Value::as_str)
                        .map(|name| (format!("{key}-{name}"), name.to_owned()))
                        .collect(),
                }
            })
            .collect()
    }

    pub(crate) fn replace_messages(&mut self, mut messages: Vec<Value>) {
        if self.collaborating() {
            for message in &mut messages {
                crate::presentation::hide_coordination_plan(message);
            }
        }
        // Only the controller can supply a fingerprint for the complete replacement.
        self.chat_ui_fingerprint = None;
        // A password belongs only to its currently pending question, never to a
        // later action hash, another chat, or a new backend generation.
        if self.edits.keys().any(|key| key.starts_with("secret-")) {
            let pending: HashSet<String> = messages
                .iter()
                .filter(|message| message["role"] == "question")
                .flat_map(|message| Self::secret_inputs(&message["action"]))
                .flatten()
                .map(|(key, _)| key)
                .collect();
            self.edits
                .retain(|key, _| !key.starts_with("secret-") || pending.contains(key));
        }
        let keys_changed = self.messages.len() != messages.len()
            || self
                .messages
                .iter()
                .rev()
                .zip(messages.iter().rev())
                .any(|(old, new)| old["id"] != new["id"]);
        if keys_changed {
            self.message_keys_revision = self.message_keys_revision.wrapping_add(1);
        }
        self.messages = messages;
        if keys_changed || self.message_keys.len() != self.messages.len() {
            self.sync_message_keys();
        }
    }
    pub fn clear_snapshot_preview(&mut self) {
        self.snapshot_preview = false;
        self.snapshot_scope = None;
    }
    pub fn dispatch(&mut self, action: Action) {
        let action = match action {
            // The turn goes and its message is sent again, so it shows once, then the new reply.
            Action::Retry(task) => match self.retry_sources.get(&task).cloned() {
                Some(mut snapshot) => {
                    // One that failed, was cut off or was stopped is taken out of the chat by
                    // the server as it accepts this message, and the Bot goes on in the same
                    // session. An answered one (Regenerate) gives way to the new answer and can be
                    // shown again (`ShowAnswer`).
                    let unfinished = self.messages.iter().any(|m| {
                        m["task_id"] == task.as_str()
                            && matches!(
                                m["task_status"].as_str(),
                                Some("failed" | "interrupted" | "stopped")
                            )
                    });
                    if unfinished {
                        snapshot.retry_of = Some(task);
                    } else {
                        snapshot.replaces = Some(task);
                    }
                    Action::RetrySnapshot(snapshot)
                }
                None => {
                    self.error = Some("原消息已不在当前对话中，请重新读取。".into());
                    return;
                }
            },
            action => action,
        };
        if matches!(&action, Action::ReadPanel(path) if path == "/settings") {
            self.settings_pending = true;
        }
        if !self.fixture {
            if let Some(session) = self.backend_session {
                self.actions.push(Action::Scoped {
                    session,
                    action: Box::new(action),
                });
            } else if action.is_mutation() {
                crate::controller::fail_unconnected_mutation(self, action);
            } else {
                self.actions.push(action);
            }
        } else {
            self.actions.push(action);
        }
    }
    pub(crate) fn model_operation(&self, action: &Action) -> Option<(ModelTarget, bool)> {
        let (bot, thread, body) = match action {
            Action::ChooseModel { id, body } => (id, None, body),
            Action::ChooseTabModel { id, thread, body } => (id, Some(thread.clone()), body),
            Action::ChooseCompanyModel { id, body } => {
                let shared = self
                    .bots
                    .iter()
                    .any(|bot| bot["id"] == *id && bot["team"].is_object());
                let thread = body["thread"]
                    .as_str()
                    .filter(|_| !shared)
                    .map(str::to_owned);
                (id, thread, body)
            }
            _ => return None,
        };
        // An effort or speed patch can succeed against the old model after a failed selection.
        let switches = ["model", "provider", "vendor", "inherit"]
            .iter()
            .any(|field| body.get(field).is_some())
            || body.as_object().is_some_and(|fields| fields.is_empty());
        Some((
            ModelTarget {
                bot: bot.clone(),
                thread,
            },
            switches,
        ))
    }

    pub(crate) fn model_context_thread(&self, bot: &str) -> &str {
        self.thread
            .as_deref()
            .filter(|_| self.selected.as_deref() == Some(bot))
            .unwrap_or_default()
    }

    fn model_status(&self, bot: &str, thread: &str) -> Option<ModelChangeStatus> {
        self.model_changes
            .iter()
            .filter_map(|(target, &status)| {
                // A pending Bot-wide edit can change the source of any tab. A rejected personal
                // edit holds its main conversation, while independent tab choices remain usable.
                let applies = if status == ModelChangeStatus::Failed {
                    self.model_target_for_feedback(target, bot, thread)
                } else {
                    target.matches(bot, thread)
                };
                applies.then_some(status)
            })
            .max_by_key(|status| matches!(status, ModelChangeStatus::Saving(_)))
    }

    pub(crate) fn model_change_status(&self, bot: &str) -> Option<ModelChangeStatus> {
        self.model_status(bot, self.model_context_thread(bot))
    }

    pub(crate) fn model_target_for_feedback(
        &self,
        target: &ModelTarget,
        bot: &str,
        thread: &str,
    ) -> bool {
        target.matches(bot, thread)
            && (target.thread.is_some()
                || thread.is_empty()
                || self.node_model_unavailable(bot)
                || self
                    .bots
                    .iter()
                    .any(|found| found["id"] == bot && found["team"].is_object()))
    }

    pub(crate) fn bot_model_save_pending(&self, bot: &str) -> bool {
        self.model_changes.iter().any(|(target, status)| {
            target.bot == bot
                && target.thread.is_none()
                && matches!(status, ModelChangeStatus::Saving(_))
        })
    }

    fn conversation_bots<'a>(&'a self, bot: &'a str) -> impl Iterator<Item = &'a str> {
        let lead = self
            .bots
            .iter()
            .find(|b| b["id"] == bot && b["room_mode"] == COMMANDER)
            .and_then(|b| b.list("members").first())
            .and_then(Value::as_str);
        std::iter::once(bot).chain(lead)
    }

    pub(crate) fn computer_move_pending(&self, bot: &str) -> bool {
        self.pending_computer_moves.contains_key(bot)
    }

    pub(crate) fn send_waits_for_computer(&self, bot: &str) -> bool {
        self.conversation_bots(bot)
            .any(|bot| self.computer_move_pending(bot))
    }

    pub(crate) fn send_model_status(&self, bot: &str, thread: &str) -> Option<ModelChangeStatus> {
        self.conversation_bots(bot)
            .enumerate()
            .filter_map(|(index, target)| {
                self.model_status(target, if index == 0 { thread } else { "" })
            })
            .max_by_key(|status| matches!(status, ModelChangeStatus::Saving(_)))
    }

    pub(crate) fn conversation_model_status(&self) -> Option<ModelChangeStatus> {
        self.selected
            .as_deref()
            .and_then(|bot| self.send_model_status(bot, self.model_context_thread(bot)))
    }

    pub(crate) fn node_model_unavailable(&self, id: &str) -> bool {
        let Some(bot) = self.bots.iter().find(|bot| bot["id"] == id) else {
            return false;
        };
        let Some(computer) = bot["computer"].as_str().filter(|_| !chat_only(bot)) else {
            return false;
        };
        let mut catalogue = self.catalogue(Some(id));
        if catalogue.is_null()
            && let Some(settings) = self
                .panel_cache
                .get(&providers_on(Some(computer)))
                .filter(|settings| machine_cli_subscriptions(settings))
        {
            // A just-refreshed node can tell us its sign-in state while the Bot's list reloads.
            catalogue = settings;
        }
        if catalogue["isolated_primary"] == true {
            // A tab can only choose a model within the Bot's engine and vendor.
            if !bot["vendor"].is_string() {
                return !machine_cli_subscriptions(catalogue)
                    || !catalogue["providers"].as_array().is_some_and(|providers| {
                        providers.iter().any(|provider| {
                            provider["id"] == bot["provider"] && machine_cli_ready(provider)
                        })
                    });
            }
            if bot["provider"] != "codex" {
                return true;
            }
        } else if !bot["team"].is_null() || !bot["vendor"].is_string() {
            return false;
        }
        catalogue["company"] != true
            && (node_catalogue_needs_api_upgrade(catalogue)
                || catalogue["vendors"].as_array().is_some_and(|vendors| {
                    !vendors.iter().any(|vendor| {
                        vendor["id"] == bot["vendor"]
                            && crate::composition::models::vendor_has_credentials(vendor)
                    })
                }))
    }

    pub(crate) fn local_execution_unavailable(&self) -> bool {
        self.boot["runners"].as_array().is_some_and(|runners| {
            !runners.is_empty() && runners.iter().all(|runner| runner["enabled"] == false)
        })
    }
    pub(crate) fn follow_up_target(&self) -> Option<&str> {
        let task = self.supplement_task.as_deref()?;
        if self.follow_up != Some(true)
            || !self.selected_attachments().is_empty()
            || !self.selected_repositories().is_empty()
            || crate::composition::too_long(&self.composer.text)
            || self.selected_references() != crate::composition::References::default()
        {
            return None;
        }
        Some(task)
    }

    pub(crate) fn queue_during_run(&self) -> bool {
        self.running
            && self.queued_messages.is_some()
            && !self.is_room_selected()
            && !self.composer.text.trim().eq_ignore_ascii_case("/compact")
            // A run can start before its delivery capabilities arrive. Queue safely
            // during that interval, but leave a direct answer to a question alone.
            && (self.supplement_task.is_some()
                || !self.messages.iter().rev().any(|m| {
                    m["role"] == "question" && m["action"]["status"] == "pending"
                }))
    }

    pub fn queue_send(&mut self) {
        let origin = if self.queue_during_run() {
            match self.follow_up_target() {
                Some(task) => SendOrigin::FollowUpComposer(task.to_owned()),
                None => SendOrigin::QueuedComposer,
            }
        } else {
            SendOrigin::Composer
        };
        self.send_with(origin);
    }
    pub(crate) fn send_with(&mut self, origin: SendOrigin) {
        if self.is_room_selected() && !self.collaborating() {
            return;
        }
        if origin != SendOrigin::Widget && crate::composition::capture_vault_draft(self) {
            return;
        }
        if self.local_execution_unavailable() {
            return;
        }
        let attachment_ids = self
            .selected_attachments()
            .iter()
            .filter_map(|file| file["id"].as_str().map(str::to_owned))
            .collect::<Vec<_>>();
        if !self.ready
            || self.busy
            || self.chat_loading
            || self.long_send_active()
            || !self.attachments_ready()
            || self.attachment_busy()
            || self.composer.preedit().is_some()
            || (self.composer.text.trim().is_empty()
                && attachment_ids.is_empty()
                && self.selected_repositories().is_empty())
            || (origin != SendOrigin::Widget && self.pending_send.is_some())
            || self
                .actions
                .iter()
                .any(|action| matches!(action, Action::Send { .. }))
        {
            return;
        }
        if let Some(bot) = self.selected.clone() {
            if origin == SendOrigin::Composer
                && attachment_ids.is_empty()
                && self.selected_repositories().is_empty()
                && self.composer.text.trim().eq_ignore_ascii_case("/compact")
            {
                if self.queue_handoff_thread() {
                    self.composer = TextEdit::new("");
                    self.composer.focused = true;
                    self.composer_edited();
                } else {
                    self.error = Some(crate::theme::tr(if !self.ready {
                        "后台尚未连接"
                    } else if self.compact_running() || self.handoff_in_flight.is_some() {
                        "正在压缩上下文…"
                    } else if self.running || self.busy {
                        "回复完成后可压缩"
                    } else {
                        "当前对话暂不支持压缩"
                    }));
                }
                return;
            }
            if self.send_waits_for_computer(&bot)
                || self.node_model_unavailable(&bot)
                || self
                    .send_model_status(&bot, self.thread.as_deref().unwrap_or_default())
                    .is_some()
            {
                return;
            }
            let Some(session) = self.backend_session.or(self.fixture.then_some(0)) else {
                return;
            };
            let scope =
                crate::composition::Scope::new(session, bot.clone(), self.thread.as_deref());
            // The chips go out as links after the text, so typed mentions keep their offsets.
            let links: Vec<String> = self
                .selected_repositories()
                .iter()
                .map(|repo| format!("https://github.com/{repo}"))
                .collect();
            let text = match (self.composer.text.trim().is_empty(), links.is_empty()) {
                (_, true) => self.composer.text.clone(),
                (true, false) => links.join("\n"),
                (false, false) => format!("{}\n\n{}", self.composer.text, links.join("\n")),
            };
            if origin != SendOrigin::Widget && crate::composition::too_long(&text) {
                self.send_as_file(origin, text);
                return;
            }
            let mut snapshot = match self.composition.capture(scope, &text, &attachment_ids) {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    self.error = Some(error);
                    return;
                }
            };
            if origin != SendOrigin::Widget && self.is_plan_mode() {
                snapshot.mode = Some("plan".into());
            }
            if origin != SendOrigin::Widget
                && let Some(edit) = self
                    .editing_turn
                    .as_ref()
                    .filter(|edit| edit.conversation == snapshot.scope.conversation)
            {
                snapshot.replaces = Some(edit.task.clone());
            }
            if !matches!(origin, SendOrigin::Widget | SendOrigin::QueuedComposer) {
                self.unread_divider_after = None;
                self.pending_unread_divider = false;
            }
            let key = self.draft_key();
            let sent = self.composer.text.clone();
            if origin != SendOrigin::Widget && self.bridge.is_some() {
                let pending = PendingSend {
                    origin: origin.clone(),
                    operation: None,
                    key: key.clone(),
                    sent: sent.clone(),
                    attachment_ids: attachment_ids.clone(),
                    attachments: self.selected_attachments().to_vec(),
                    repositories: self.selected_repositories().to_vec(),
                    snapshot: snapshot.clone(),
                    saved_editing_turn: self.editing_turn.clone(),
                    created_at: chrono::Utc::now().to_rfc3339(),
                };
                self.begin_optimistic_send(pending);
            }
            if origin != SendOrigin::Widget && self.is_room_selected() {
                crate::view::coordination::open_records(self);
            }
            self.actions.push(Action::Send {
                origin,
                session,
                bot,
                thread: self.thread.clone(),
                key,
                sent,
                attachment_ids,
                snapshot,
            });
        }
    }

    pub(crate) fn begin_optimistic_send(&mut self, pending: PendingSend) {
        self.composition.sent(&pending.snapshot);
        if !pending.repositories.is_empty()
            && let Some(repos) = self.draft_repositories.get_mut(&pending.key)
        {
            repos.retain(|repo| !pending.repositories.iter().any(|sent| sent == repo));
        }
        if !pending.attachment_ids.is_empty()
            && let Some(files) = self.draft_attachments.get_mut(&pending.key)
        {
            files.retain(|file| {
                !file["id"]
                    .as_str()
                    .is_some_and(|id| pending.attachment_ids.iter().any(|sent| sent == id))
            });
        }
        let remaining = self.close_sent_edit(&pending.snapshot);
        if self.draft_key() == pending.key && self.composer.text != remaining {
            self.composer.amend_text(remaining.clone());
            self.composer
                .set_selection(remaining.len(), remaining.len());
            self.composer.clear_history();
            self.composer_edited();
        }
        self.drafts.insert(pending.key.clone(), remaining);
        self.pending_send = Some(pending);
    }

    pub(crate) fn rollback_pending_send(&mut self, turn_already_forgotten: bool) -> bool {
        let Some(pending) = self.pending_send.take() else {
            return false;
        };
        let refs = pending.snapshot.references;
        let current = self.draft_key() == pending.key;
        // With nothing typed since, the edit goes on where it was.
        let reopened = current
            && !turn_already_forgotten
            && pending
                .saved_editing_turn
                .filter(|edit| {
                    let now = &self.composer.text;
                    now.trim().is_empty() || *now == edit.saved_text
                })
                .is_some_and(|edit| {
                    self.open_edit(
                        edit.conversation,
                        edit.task,
                        edit.original,
                        &pending.sent,
                        refs.clone(),
                    )
                });
        self.restore_turn_edit_media(&pending.key, pending.attachments, pending.repositories);
        if reopened {
            return true;
        }
        self.lend_references(&pending.snapshot.scope.conversation, refs);
        self.restore_sent_text(pending.key, &pending.sent);
        true
    }

    pub(crate) fn restore_sent_text(&mut self, key: String, sent: &str) {
        let current = self.draft_key() == key;
        let now = if current {
            self.composer.text.as_str()
        } else {
            self.drafts.get(&key).map_or("", String::as_str)
        };
        let restored = words_ahead(sent, now);
        if current && self.composer.text != restored {
            let end = restored.len();
            self.composer.amend_text(restored.clone());
            self.composer.set_selection(end, end);
            self.composer.clear_history();
            self.composer_edited();
        }
        self.drafts.insert(key, restored);
    }

    pub(crate) fn optimistic_send_message(&self) -> Option<Value> {
        let pending = self.pending_send.as_ref()?;
        if pending.key != self.draft_key()
            || pending.origin == SendOrigin::Widget
            || pending.origin.defers()
        {
            return None;
        }
        let content = pending
            .snapshot
            .display_content
            .as_deref()
            .unwrap_or_else(|| crate::composition::trim_js(&pending.snapshot.original_text));
        if self.messages.iter().rev().take(3).any(|m| {
            m["role"] == "user"
                && m["text"].as_str() == Some(content)
                && m["created_at"]
                    .as_str()
                    .is_some_and(|at| at >= pending.created_at.as_str())
        }) {
            return None;
        }
        let mut row = serde_json::json!({
            "id": "pending-send",
            "role": "user",
            "text": content,
            "created_at": pending.created_at,
            "optimistic_sending": true,
        });
        if pending.snapshot.mode.as_deref() == Some("plan") {
            row["mode"] = serde_json::json!("plan");
        }
        if let Some(reply) = &pending.snapshot.references.reply {
            row["reply"] = reply.value();
        }
        if let Some(mentions) = &pending.snapshot.references.mentions {
            row["mentions"] = mentions.value();
        }
        if !pending.attachments.is_empty() {
            row["attachments"] = serde_json::json!(pending.attachments);
        }
        Some(row)
    }
    /// Words past a message's limit go up as a .txt; once it is there, a line pointing to it is
    /// sent with it (`Event::Uploaded`). The words stay in the composer until then.
    fn send_as_file(&mut self, origin: SendOrigin, text: String) {
        let Some(scope) = self.attachment_scope() else {
            return;
        };
        let name = LONG_MESSAGE_FILE.to_owned();
        if text.len() > crate::attachments::MAX_FILE_BYTES {
            self.error = Some("文件太大，单个不能超过 25 MB。".into());
            return;
        }
        let Some(key) = self.hold_attachment(&scope, name.clone(), Some(text.len() as u64)) else {
            return;
        };
        self.long_send
            .insert(scope.key.clone(), (key.clone(), origin));
        self.upload_held(scope, key, name, text.into_bytes());
    }
    pub(crate) fn long_send_active(&self) -> bool {
        self.long_send.contains_key(&self.draft_key())
    }
    pub(crate) fn collaborating(&self) -> bool {
        self.selected.as_deref().is_some_and(|id| {
            self.bots
                .iter()
                .any(|bot| bot["id"] == id && bot["room_mode"] == COMMANDER)
        })
    }

    pub(crate) fn is_room_selected(&self) -> bool {
        self.bots
            .iter()
            .any(|b| b["id"].as_str() == self.selected.as_deref() && b["members"].is_array())
    }
    pub(crate) fn editing_current_turn(&self) -> bool {
        self.current_edit().is_some()
    }
    pub(crate) fn current_edit(&self) -> Option<&TurnEdit> {
        let bot = self.selected.as_deref()?;
        let current = crate::composition::Conversation::new(bot, self.thread.as_deref());
        self.editing_turn
            .as_ref()
            .filter(|edit| edit.conversation == current)
    }
    /// What was typed while editing a message of the open chat, unless it still reads as sent.
    pub(crate) fn typed_in_edit(&self) -> Option<&str> {
        let edit = self.current_edit()?;
        let words = self.composer.text.as_str();
        (!words.trim().is_empty() && words != edit.original).then_some(words)
    }
    /// The open chat's draft as it stands once the edit under way ends (`leave_edit_turn`).
    pub(crate) fn draft_behind_edit(&self) -> Option<String> {
        let edit = self.current_edit()?;
        let typed = self.typed_in_edit().unwrap_or_default();
        Some(words_ahead(typed, &edit.saved_text))
    }
    /// Loads the latest turn into the composer without mixing into any existing draft and without
    /// deleting the original turn until the replacement is actually sent.
    pub(crate) fn begin_edit_turn(&mut self, task: &str) {
        // The draft is put aside whole: what is still on its way into it comes first.
        if !self.ready
            || self.busy
            || self.pending_send.is_some()
            || self.long_send_active()
            || !self.attachments_ready()
            || self.attachment_busy()
        {
            return;
        }
        let Some(sent) = self.retry_sources.get(task).cloned() else {
            return;
        };
        if crate::composition::protected_chat_text(&sent.original_text) {
            self.error = Some(crate::composition::protected_chat_notice());
            return;
        }
        let at = sent.scope.conversation;
        if self
            .editing_turn
            .as_ref()
            .is_some_and(|edit| edit.task == task && edit.conversation == at)
        {
            return;
        }
        let words = sent.original_text;
        self.open_edit(at, task.to_owned(), words.clone(), &words, sent.references);
    }
    /// Puts a sent message of the open chat into the composer and the draft there aside. False,
    /// with the reason shown, when what the message refers to is refused.
    fn open_edit(
        &mut self,
        at: crate::composition::Conversation,
        task: String,
        original: String,
        words: &str,
        refs: crate::composition::References,
    ) -> bool {
        self.leave_edit_turn();
        let saved_references = self.composition.references(&at);
        if let Err(error) = self
            .composition
            .set_mentions(at.clone(), refs.mentions)
            .and_then(|_| self.composition.set_reply(at.clone(), refs.reply))
        {
            let _ = self
                .composition
                .set_mentions(at.clone(), saved_references.mentions);
            let _ = self.composition.set_reply(at, saved_references.reply);
            self.error = Some(error);
            return false;
        }
        let key = conversation_draft_key(&at);
        *self.attachment_revisions.entry(key.clone()).or_default() += 1;
        self.editing_turn = Some(TurnEdit {
            conversation: at,
            task,
            original,
            saved_text: self.composer.text.clone(),
            saved_references,
            saved_attachments: self.draft_attachments.remove(&key).unwrap_or_default(),
            saved_repositories: self.draft_repositories.remove(&key).unwrap_or_default(),
        });
        let was_focused = self.composer.focused;
        self.composer = TextEdit::new(words);
        self.composer.focused = was_focused;
        self.composer_edited();
        true
    }
    /// Puts files and repositories back into a draft, ahead of those it holds by now.
    pub(crate) fn restore_turn_edit_media(
        &mut self,
        key: &str,
        mut files: Vec<Value>,
        mut repositories: Vec<String>,
    ) {
        for file in self.draft_attachments.remove(key).unwrap_or_default() {
            if !files.iter().any(|kept| kept["id"] == file["id"]) {
                files.push(file);
            }
        }
        for repo in self.draft_repositories.remove(key).unwrap_or_default() {
            if !repositories.contains(&repo) {
                repositories.push(repo);
            }
        }
        if !files.is_empty() {
            self.draft_attachments.insert(key.to_owned(), files);
        }
        if !repositories.is_empty() {
            self.draft_repositories.insert(key.to_owned(), repositories);
        }
        *self.attachment_revisions.entry(key.to_owned()).or_default() += 1;
    }
    /// What words that come back refer to, unless the draft they join has its own.
    pub(crate) fn lend_references(
        &mut self,
        at: &crate::composition::Conversation,
        refs: crate::composition::References,
    ) {
        let own = self.composition.references(at);
        let mut lent = Ok(());
        if own.mentions.is_none() && refs.mentions.is_some() {
            lent = self.composition.set_mentions(at.clone(), refs.mentions);
        }
        if lent.is_ok() && own.reply.is_none() && refs.reply.is_some() {
            lent = self.composition.set_reply(at.clone(), refs.reply);
        }
        if let Err(error) = lent {
            self.error = Some(error);
        }
    }
    /// Every end of an edit goes through here, once. What it had put aside is the draft's again,
    /// beside the files and repositories added since. Returns the draft's key and words.
    fn close_edit(&mut self) -> Option<(String, String)> {
        let edit = self.editing_turn.take()?;
        let key = conversation_draft_key(&edit.conversation);
        // Its words may be on their way up as a file, to be sent once they are there.
        if let Some((upload, _)) = self.long_send.remove(&key) {
            if let Some(pending) = self.uploads.get_mut(&key) {
                pending.retain(|file| file.key != upload);
            }
            self.unwanted_uploads.insert(upload);
        }
        let _ = self
            .composition
            .set_mentions(edit.conversation.clone(), edit.saved_references.mentions);
        let _ = self
            .composition
            .set_reply(edit.conversation, edit.saved_references.reply);
        self.restore_turn_edit_media(&key, edit.saved_attachments, edit.saved_repositories);
        Some((key, edit.saved_text))
    }
    /// The edit that went out as `snapshot` is over. Returns the words it had put aside.
    pub(crate) fn close_sent_edit(
        &mut self,
        snapshot: &crate::composition::SendSnapshot,
    ) -> String {
        let sent = self.editing_turn.as_ref().is_some_and(|edit| {
            edit.conversation == snapshot.scope.conversation
                && snapshot.replaces.as_deref() == Some(edit.task.as_str())
        });
        sent.then(|| self.close_edit())
            .flatten()
            .map(|(_, words)| words)
            .unwrap_or_default()
    }
    /// Drops the edit under way, leaving the original turn intact.
    pub(crate) fn cancel_edit_turn(&mut self) {
        let Some((key, words)) = self.close_edit() else {
            return;
        };
        if self.draft_key() == key {
            let was_focused = self.composer.focused;
            self.composer = TextEdit::new(&words);
            self.composer.focused = was_focused;
            self.composer_edited();
        }
        self.drafts.insert(key, words);
    }
    /// Ends an edit nobody cancelled: what was typed goes on in the draft.
    pub(crate) fn leave_edit_turn(&mut self) {
        let typed = self.typed_in_edit().map(str::to_owned);
        if let Some(words) = typed
            && let Some(edit) = &mut self.editing_turn
        {
            edit.saved_text = words_ahead(&words, &edit.saved_text);
            let at = edit.conversation.clone();
            let refs = self.composition.references(&at);
            let end = words.trim_end().len();
            let caret = (self.composer.anchor.min(end), self.composer.focus.min(end));
            self.cancel_edit_turn();
            self.composer.set_selection(caret.0, caret.1);
            self.lend_references(&at, refs);
        } else {
            self.cancel_edit_turn();
        }
    }
    /// The open conversation is the member's own, which goes without the name it was opened by.
    /// All that was being written under that name goes on, ahead of the draft kept without it.
    pub(crate) fn drop_own_thread_name(&mut self) {
        self.leave_edit_turn();
        let bot = self.selected.clone().unwrap_or_default();
        let named = crate::composition::Conversation::new(bot.clone(), self.thread.as_deref());
        let own = crate::composition::Conversation::new(bot, None);
        let (old, key) = (named.key(), own.key());
        self.thread = None;
        self.remember_thread();
        let left = self.drafts.remove(&old).unwrap_or_default();
        let kept = self.drafts.get(&key).map_or("", String::as_str);
        let words = if self.composer.text.is_empty() && kept.is_empty() {
            left
        } else {
            words_ahead(&self.composer.text, kept)
        };
        if self.composer.text != words {
            let caret = match self.composer.text.trim_end().len() {
                0 => (words.len(), words.len()),
                end => (self.composer.anchor.min(end), self.composer.focus.min(end)),
            };
            self.composer.amend_text(words.clone());
            self.composer.set_selection(caret.0, caret.1);
            self.composer.clear_history();
            self.composer_edited();
        }
        self.drafts.insert(key.clone(), words);
        let refs = self.composition.references(&named);
        self.composition.close(&named);
        self.lend_references(&own, refs);
        let files = self.draft_attachments.remove(&old).unwrap_or_default();
        let repositories = self.draft_repositories.remove(&old).unwrap_or_default();
        self.restore_turn_edit_media(&key, files, repositories);
        if let Some(plan) = self.plan_mode.remove(&old) {
            self.plan_mode.insert(key, plan);
        }
    }
    pub fn draft_key_for(bot: &str, thread: Option<&str>) -> String {
        match thread.filter(|s| !s.is_empty()) {
            Some(thread) => format!("{bot}#{thread}"),
            None => bot.to_owned(),
        }
    }
    pub fn draft_key(&self) -> String {
        Self::draft_key_for(
            self.selected.as_deref().unwrap_or(""),
            self.thread.as_deref(),
        )
    }
    pub(crate) fn invalidate_chat_shortcuts(&mut self, bot: &str) {
        self.panel_cache.remove(&bookmarks_path(bot));
        self.panel_cache.remove(&recent_cards_path(bot));
        if self.selected.as_deref() == Some(bot) {
            self.replies.recent_read = None;
            self.replies.bookmarks_read = None;
        }
    }

    /// A page that did not change is not delivered, so the open conversation's figures are read
    /// again at once. Every other conversation reads its own when it is opened.
    pub(crate) fn invalidate_dev_context(&mut self, bot: &str) {
        if self.selected.as_deref() == Some(bot) {
            self.replies.dev_context_read = None;
            crate::view::sync_dev_context(self);
        }
    }

    pub(crate) fn is_team_bot(&self, bot_id: &str) -> bool {
        self.bots
            .iter()
            .find(|b| b["id"].as_str() == Some(bot_id))
            .map_or_else(|| self.team().is_some(), |b| b["team"].is_object())
    }

    pub(crate) fn normalize_bot_thread<'a>(
        &self,
        bot_id: &str,
        thread: Option<&'a str>,
    ) -> Option<&'a str> {
        let thread = thread.filter(|t| !t.is_empty())?;
        if self.selected.as_deref() == Some(bot_id)
            && self.chat_only()
            && self.private_thread.as_deref() == Some(thread)
        {
            None
        } else {
            Some(thread)
        }
    }

    pub(crate) fn flash_search_card(
        &mut self,
        index: usize,
        entry_id: i64,
        card: Option<usize>,
        tx: &mut rune::Tx,
    ) {
        // An earlier jump may still be reading older pages for its message.
        self.search.clear_location();
        crate::view::timeline::open_narration_for_entry(self, index, entry_id);
        if entry_id > 0 {
            let duration = Duration::from_millis(1800);
            self.search.highlight = Some((entry_id, Instant::now() + duration));
            self.search.highlight_card = card;
            tx.wake_after(duration);
        }
    }

    pub(crate) fn cached_bookmarks(&self, bot: &str) -> Option<&[Value]> {
        let path = bookmarks_path(bot);
        self.panel_cache
            .get(&path)
            .and_then(|value| value["bookmarks"].as_array())
            .map(Vec::as_slice)
    }
    pub(crate) fn is_bookmarked(&self, bot: &str, entry_id: i64) -> bool {
        entry_id > 0
            && self.cached_bookmarks(bot).is_some_and(|items| {
                items
                    .iter()
                    .any(|item| item["entry_id"].as_i64() == Some(entry_id))
            })
    }
    pub(crate) fn remember_thread(&mut self) {
        if let Some(bot) = &self.selected {
            if let Some(thread) = &self.thread {
                self.thread_of.insert(bot.clone(), thread.clone());
            } else {
                self.thread_of.remove(bot);
            }
        }
    }
    pub fn mark_copied(&mut self, key: &str) {
        self.copied = Some((key.to_owned(), Instant::now() + Duration::from_secs(2)));
    }
    pub fn copied(&self, key: &str) -> bool {
        self.copied
            .as_ref()
            .is_some_and(|(k, until)| k == key && Instant::now() < *until)
    }
    pub fn copied_wake(&self) -> Option<Duration> {
        let until = self.copied.as_ref()?.1;
        until.checked_duration_since(Instant::now())
    }

    /// The limits shared by the usage bookmark, widget and screen edge.
    pub(crate) fn edge_limits(&self) -> String {
        match &self.usage_edge_computer {
            Some(id) if self.moves_bots() => format!("{USAGE_LIMITS}?computer={id}"),
            _ => USAGE_LIMITS.into(),
        }
    }

    pub(crate) fn computers(&self, path: &str) -> Option<&[Value]> {
        self.panel_cache.get(path)?["computers"]
            .as_array()
            .map(Vec::as_slice)
    }

    /// The primary is always first. Use the Bot's own list for shared workspaces.
    pub(crate) fn work_computers(&self, path: &str) -> impl Iterator<Item = (&str, &str, bool)> {
        self.computers(path)
            .unwrap_or_default()
            .iter()
            .skip(1)
            .filter_map(|computer| {
                let id = computer.str_nonempty("id")?;
                Some((
                    id,
                    computer.str_nonempty("name").unwrap_or(id),
                    work_computer_online(computer),
                ))
            })
    }

    pub(crate) fn online_desktops(&self) -> Vec<(String, String)> {
        self.work_computers("/computers")
            .filter(|(_, _, online)| *online)
            .map(|(id, name, _)| (id.to_owned(), name.to_owned()))
            .collect()
    }

    /// Whether a specific quota ring is visible on the screen-edge usage bar.
    pub(crate) fn edge_ring_visible(&self, provider: &str, ring_key: &str) -> bool {
        !self
            .usage_edge_hidden
            .iter()
            .any(|entry| entry == provider || entry == ring_key)
    }

    /// Whether a CLI provider has at least one ring shown on the screen-edge usage bar.
    pub(crate) fn edge_provider_shown(&self, provider: &str, ring_keys: &[String]) -> bool {
        if self.usage_edge_hidden.iter().any(|entry| entry == provider) {
            return false;
        }
        if ring_keys.is_empty() {
            return true;
        }
        ring_keys
            .iter()
            .any(|ring_key| self.edge_ring_visible(provider, ring_key))
    }

    /// Toggle a whole CLI provider on or off in the screen-edge usage bar.
    pub(crate) fn set_edge_provider_visible(&mut self, provider: &str, visible: bool) {
        let hash_prefix = format!("{provider}#");
        let colon_prefix = format!("{provider}:");
        self.usage_edge_hidden.retain(|entry| {
            entry != provider
                && !entry.starts_with(&hash_prefix)
                && !entry.starts_with(&colon_prefix)
        });
        if !visible {
            self.usage_edge_hidden.push(provider.to_owned());
        }
    }

    /// Toggle an individual quota ring (e.g. the 5-hour or weekly window, or Antigravity's
    /// `Gemini` pool) on or off in the screen-edge usage bar.
    pub(crate) fn set_edge_ring_visible(
        &mut self,
        provider: &str,
        ring_key: &str,
        all_ring_keys: &[String],
        visible: bool,
    ) {
        if visible {
            if self.usage_edge_hidden.iter().any(|entry| entry == provider) {
                self.usage_edge_hidden.retain(|entry| entry != provider);
                for other in all_ring_keys {
                    if other != ring_key && !self.usage_edge_hidden.iter().any(|e| e == other) {
                        self.usage_edge_hidden.push(other.clone());
                    }
                }
            } else {
                self.usage_edge_hidden.retain(|entry| entry != ring_key);
            }
        } else if !self.usage_edge_hidden.iter().any(|entry| entry == provider)
            && !self.usage_edge_hidden.iter().any(|entry| entry == ring_key)
        {
            self.usage_edge_hidden.push(ring_key.to_owned());
        }
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub(crate) fn turn_edge_computer(&mut self, step: i32) {
        if !self.moves_bots() {
            self.usage_edge_computer = None;
            return;
        }
        let ids: Vec<Option<String>> = std::iter::once(None)
            .chain(self.online_desktops().into_iter().map(|(id, _)| Some(id)))
            .collect();
        let at = ids
            .iter()
            .position(|id| *id == self.usage_edge_computer)
            .unwrap_or(0) as i32;
        // Past the ones already read to have no visible limits.
        let bare = |id: &Option<String>| {
            id.as_ref().is_some_and(|id| {
                let board = self
                    .panel_cache
                    .get(&format!("{USAGE_LIMITS}?computer={id}"));
                board.is_some_and(|board| {
                    crate::desktop::edge::visible_rings(board, &self.usage_edge_hidden).is_empty()
                })
            })
        };
        let mut to = at;
        let mut passed = Vec::new();
        for _ in 0..ids.len() {
            to = (to + step).rem_euclid(ids.len() as i32);
            if !bare(&ids[to as usize]) {
                break;
            }
            passed.extend(ids[to as usize].clone());
        }
        // Read again as they are passed: one signed in since comes back on a later notch.
        for id in passed {
            self.dispatch(Action::ReadPanel(format!("{USAGE_LIMITS}?computer={id}")));
        }
        self.usage_edge_computer = ids[to as usize].clone();
        if self.usage_edge_computer.is_some() {
            self.dispatch(Action::ReadPanel(self.edge_limits()));
        }
    }

    pub fn team(&self) -> Option<&Value> {
        Some(&self.boot["team"]).filter(|team| team.is_object())
    }

    /// Whether the signed-in account can manage execution nodes and model settings.
    pub fn moves_bots(&self) -> bool {
        self.team().is_none_or(|team| team["admin"] == true)
    }

    /// Moving a personal Bot is a separate permission from managing nodes or shared Bots.
    pub fn can_move_bot(&self, bot: &Value) -> bool {
        if bot["team"].is_object() {
            return self.moves_bots();
        }
        self.team().is_none_or(|team| {
            team["guest"] != true
                && team["move_personal_bots"]
                    .as_bool()
                    .unwrap_or(team["admin"] == true)
        })
    }

    /// The open Bot is a team Bot and whoever opened it is not an admin: they only chat with it,
    /// its settings and menu stay shut.
    /// Where `bot`'s models are read: for an admin's team Bot, the company's.
    /// A Bot on another of the owner's desktops, the CLIs of that one (work computers).
    pub fn providers_path(&self, bot: Option<&str>) -> String {
        match bot.and_then(|id| self.bots.iter().find(|b| b["id"] == id)) {
            Some(found) if found["team"]["role"] == "admin" => {
                let mut path = format!("/providers?bot={}", segment(bot.unwrap_or_default()));
                if let Some(computer) = found["computer"].as_str() {
                    path += &format!("&computer={}", segment(computer));
                }
                path
            }
            Some(found) if self.moves_bots() => providers_on(found["computer"].as_str()),
            _ => "/providers".into(),
        }
    }

    /// What the providers page reads: the CLIs of the computer its tab is on.
    pub fn providers_page(&self) -> String {
        providers_on(self.providers_computer.as_deref())
    }

    /// The providers page's list. Another desktop's tab shows only that desktop's own: until it has
    /// answered, the primary's list with its live switches would be saved as that desktop's.
    pub fn providers_data(&self) -> &Value {
        let page = self.providers_page();
        self.panel_cache
            .get(&providers_preview_path(&page, 0))
            .or_else(|| self.panel_cache.get(&page))
            .unwrap_or(&Value::Null)
    }

    /// The CLI sign-ins and upgrades the providers page shows: another desktop's come with its
    /// list, this one's with the bootstrap.
    pub fn cli_source(&self) -> &Value {
        match &self.providers_computer {
            Some(_) => self.providers_data(),
            None => &self.boot,
        }
    }

    pub(crate) fn read_chat_models(&mut self, path: String, refresh: bool) {
        if !self.ready
            || matches!(
                self.chat_model_reads.get(&path),
                Some(CatalogueRead::Pending { .. })
            )
            || (!refresh
                && (self.panel_cache.contains_key(&path)
                    || self.chat_model_reads.contains_key(&path)
                    // The settings read fills this same cache and follows CLI job changes.
                    || (crate::view::panels::active_page(self) == Some("providers")
                        && path == self.providers_page())))
        {
            return;
        }
        self.chat_model_read = self.chat_model_read.wrapping_add(1);
        let read = self.chat_model_read;
        let retry = self
            .chat_model_reads
            .get(&path)
            .is_some_and(CatalogueRead::stale);
        self.chat_model_reads
            .insert(path.clone(), CatalogueRead::Pending { read, retry });
        self.dispatch(Action::ReadChatModels { path, read });
    }

    /// A failed catalogue stays read-only until a retry actually succeeds.
    pub(crate) fn stale_chat_models(&self, bot: &str) -> bool {
        !self.chat_model_reads.is_empty()
            && self
                .chat_model_reads
                .get(&self.providers_path(Some(bot)))
                .is_some_and(CatalogueRead::stale)
    }

    /// `bot`'s models as last read; a team Bot's are never one's own.
    pub fn catalogue(&self, bot: Option<&str>) -> &Value {
        static NONE: Value = Value::Null;
        let path = self.providers_path(bot);
        match self.panel_cache.get(&path) {
            Some(found) => found,
            None if path == "/providers" => &self.boot,
            None => &NONE,
        }
    }

    pub fn private_only(&self) -> bool {
        self.bots.iter().any(|bot| {
            self.selected.is_some()
                && bot["id"].as_str() == self.selected.as_deref()
                && bot["team"]["private_only"] == true
        })
    }

    pub fn chat_only(&self) -> bool {
        let open = self.selected.as_deref();
        self.bots
            .iter()
            .find(|bot| open.is_some() && bot["id"].as_str() == open)
            .is_some_and(chat_only)
    }

    /// Stop ends the first replying turn. In a team Bot someone who only chats
    /// may stop a turn of their own; the server refuses the others'.
    pub fn may_stop(&self) -> bool {
        let Some((task, _, _)) = self.thinking.first().filter(|_| self.chat_only()) else {
            return true;
        };
        !self
            .messages
            .iter()
            .any(|m| m["task_id"].as_str() == Some(task) && self.other_author(m).is_some())
    }

    /// Someone else wrote this message to a team Bot: its author's name.
    pub fn other_author<'a>(&self, message: &'a Value) -> Option<&'a str> {
        let me = self.team()?["me"].as_str()?;
        let author = &message["author"];
        (author["user"].as_str()? != me).then(|| author["name"].as_str().unwrap_or_default())
    }

    /// Opens a Bot on its main conversation, where a widget request or review lands.
    pub fn select_main(&mut self, id: String) {
        if self.selected.as_deref() == Some(id.as_str()) {
            if self.thread.is_some() {
                self.select_thread(None);
            }
        } else {
            self.thread_of.remove(&id);
            self.select_bot(id);
        }
    }

    /// Puts words that were not sent after whatever the conversation's draft holds. True when that
    /// conversation is the open one.
    pub(crate) fn append_draft(
        &mut self,
        conversation: &crate::composition::Conversation,
        text: &str,
    ) -> bool {
        // Match by conversation key rather than session so disconnect/reconnect still restores
        // into the live composer instead of being overwritten by saved(state) on reconnect.
        let key = conversation_draft_key(conversation);
        let after = |draft: &str| match draft.trim_end() {
            "" => text.to_owned(),
            draft => format!("{draft}\n\n{text}"),
        };
        if self.draft_key() != key {
            let draft = self.drafts.entry(key).or_default();
            *draft = after(draft);
            return false;
        }
        // While a sent message is being edited, the draft waits beside it.
        if let Some(edit) = &mut self.editing_turn
            && edit.conversation == *conversation
        {
            edit.saved_text = after(&edit.saved_text);
        } else {
            self.composer.amend_text(after(&self.composer.text));
            self.composer_edited();
        }
        true
    }

    /// Appends an unfinished reference or a user-written note, never a preset request.
    pub fn ask_in_composer(&mut self, question: &str) {
        if crate::composition::protected_chat_text(question) {
            self.error = Some(crate::composition::protected_chat_notice());
            return;
        }
        let draft = self.composer.text.trim_end();
        let text = if draft.is_empty() {
            question.to_owned()
        } else {
            format!("{draft}\n\n{question}")
        };
        self.composer = rune::TextEdit::new(&text);
        self.composer_edited();
    }

    pub(crate) fn allow_chat_texts(&mut self, texts: &[&str]) -> bool {
        if texts
            .iter()
            .any(|text| crate::composition::protected_chat_text(text))
        {
            self.error = Some(crate::composition::protected_chat_notice());
            return false;
        }
        true
    }

    /// Connector summaries send a separate request. A handwritten diff note stays editable
    /// alongside an existing draft.
    pub(crate) fn handoff_selection_note(
        &mut self,
        quote_name: String,
        quote_text: &str,
        max_quote_bytes: usize,
        prompt: &str,
        preset: bool,
    ) -> bool {
        if !self.allow_chat_texts(&[prompt, quote_text, &quote_name]) {
            return false;
        }
        let Some(scope) = self.composition_scope() else {
            return false;
        };
        let clean = quote_text.replace('\0', "");
        let clipped = crate::view::selection_bar::clip(clean.trim(), max_quote_bytes).to_owned();
        let reply = crate::composition::MessageReply {
            sources: vec![],
            card: None,
            entry: 0,
            from: crate::composition::ReplyFrom::Selection,
            text: clipped,
            name: Some(quote_name),
        };
        if preset {
            return crate::view::quick_action::ask(self, prompt, Some(reply));
        }
        if let Err(error) = self.composition.set_reply(scope.conversation, Some(reply)) {
            self.error = Some(error);
            return false;
        }
        let carries = !self.selected_attachments().is_empty()
            || !self.selected_repositories().is_empty()
            || self.editing_turn.is_some();
        if self.composer.text.trim().is_empty() && !carries {
            self.composer = TextEdit::new(prompt);
            self.composer_edited();
            self.queue_send();
        } else {
            self.ask_in_composer(prompt);
        }
        if !self.composer.text.is_empty() {
            let end = self.composer.text.len();
            self.composer.set_selection(end, end);
            self.composer.focused = true;
        }
        true
    }

    pub fn virtual_browser_active(&self) -> bool {
        self.virtual_browser
            .as_ref()
            .is_some_and(|vb| vb["active"] == true)
    }

    fn reset_active_chat(&mut self, clear_threads: bool) {
        self.repair = None;
        self.review = None;
        self.review_done_until = None;
        self.collaboration_ui = Default::default();
        self.search.find = Find::default();
        self.clear_messages();
        self.reactions.clear();
        self.retry_sources.clear();
        self.mention_listing = None;
        self.mention_loading = false;
        self.mention_picker = Default::default();
        self.virtual_browser = None;
        self.changes.preview = None;
        if clear_threads {
            // A returning Bot must check current conversation access before showing titles.
            if let Some(bot) = self.selected.as_deref() {
                self.panel_cache.remove(&recent_cards_path(bot));
            }
            self.threads.clear();
            self.main_pending_approvals = 0;
            self.private_thread = None;
        }
        self.thread_tools = None;
    }

    /// Help keeps its existing chat ID for history, but is never a workspace choice.
    pub(crate) fn work_bots(&self) -> impl Iterator<Item = &Value> {
        self.bots.iter().filter(|bot| bot["special"] != "cat")
    }

    pub(crate) fn leave_help(&mut self) {
        if let Some(id) = self.help_return.take()
            && self
                .work_bots()
                .any(|bot| bot["id"] == id && bot["hidden"] != true && bot["deleted"] != true)
        {
            self.select_bot(id);
        } else {
            self.deselect_bot();
        }
    }

    pub fn select_bot(&mut self, id: String) {
        if self.selected.as_deref() == Some(&id) {
            return;
        }
        self.select_bot_in(id, None);
    }

    fn dismiss_chat_menu(&mut self) {
        if matches!(
            self.panel.as_deref(),
            Some(crate::view::conversation::THREAD_MENU | crate::view::conversation::MORE_MENU)
        ) {
            self.panel = None;
        }
    }

    pub fn select_bot_in(&mut self, id: String, thread: Option<String>) {
        self.mail.cancel_assistant();
        self.leave_edit_turn();
        self.record_last_read_entry();
        self.remember_thread();
        let target = self.bots.iter().find(|bot| bot["id"] == id);
        if self.selected.as_ref() != Some(&id) {
            self.help_return = if target.is_some_and(|bot| bot["special"] == "cat") {
                self.selected.clone()
            } else {
                None
            };
        }
        let target_unread = target.is_some_and(|bot| {
            bot["unread"] == true || bot["unread_cursor"].as_i64().unwrap_or(0) > 0
        });
        self.selection_explicitly_cleared = false;
        self.drafts
            .insert(self.draft_key(), self.composer.text.clone());
        self.selected = Some(id.clone());
        crate::view::bot_details::sync_side_bot(self);
        self.thread = thread.or_else(|| self.thread_of.get(&id).cloned());
        self.remember_thread();
        self.composer = TextEdit::new(
            self.drafts
                .get(&self.draft_key())
                .map(String::as_str)
                .unwrap_or(""),
        );
        self.reset_active_chat(true);
        self.dismiss_chat_menu();
        let team_connectors = self
            .bots
            .iter()
            .find(|bot| bot["id"] == id && bot["team"]["role"] == "admin")
            .and_then(team_connectors_for);
        let view = self.begin_chat_view();
        if target_unread {
            if let Some(&prev) = self
                .last_read_entries
                .get(&self.draft_key())
                .filter(|&&cursor| cursor > 0)
            {
                self.unread_divider_after = Some(prev);
            } else {
                self.pending_unread_divider = true;
            }
        }
        self.dispatch(Action::SelectBot(id, self.thread.clone(), view));
        if let Some(path) = team_connectors {
            self.dispatch(Action::ReadPanel(path));
        }
        self.queue_reload_attachments();
    }
    pub fn deselect_bot(&mut self) {
        self.mail.cancel_assistant();
        self.leave_edit_turn();
        self.record_last_read_entry();
        self.remember_thread();
        if self.selected.is_some() {
            self.drafts
                .insert(self.draft_key(), self.composer.text.clone());
        }
        self.selected = None;
        self.help_return = None;
        crate::view::bot_details::sync_side_bot(self);
        self.selection_explicitly_cleared = true;
        self.thread = None;
        self.composer = TextEdit::new("");
        self.reset_active_chat(true);
        self.dismiss_chat_menu();
        self.running = false;
        self.begin_chat_view();
        self.dispatch(Action::DeselectBot);
    }
    /// Opens an unsent tab. A team member creates it inside their private scope.
    pub(crate) fn new_thread(&mut self) -> Result<(), &'static str> {
        let Some(bot) = self.selected.clone() else {
            return Ok(());
        };
        let thread = if self.chat_only() {
            let Some(own) = self.private_thread.as_deref() else {
                return Ok(());
            };
            let mut random = [0u8; 6];
            getrandom::fill(&mut random).map_err(|_| "没能创建新对话。")?;
            let suffix: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
            format!("{own}-{suffix}")
        } else {
            genmubot_client_core::Api::request_id()
        };
        let pending = self.pending.entry(bot).or_default();
        if pending.len() >= 20 {
            return Err("最多保留 20 个未发送的对话。");
        }
        if !pending.contains(&thread) {
            pending.push(thread.clone());
        }
        self.select_thread(Some(thread));
        Ok(())
    }
    pub fn select_thread(&mut self, thread: Option<String>) {
        self.mail.cancel_assistant();
        self.leave_edit_turn();
        self.record_last_read_entry();
        self.drafts
            .insert(self.draft_key(), self.composer.text.clone());
        self.thread = thread.clone();
        self.remember_thread();
        self.composer = TextEdit::new(
            self.drafts
                .get(&self.draft_key())
                .map(String::as_str)
                .unwrap_or(""),
        );
        self.reset_active_chat(false);
        let view = self.begin_chat_view();
        self.dispatch(Action::SelectThread(thread, view));
        self.queue_reload_attachments();
    }
    pub(crate) fn open_usage(&mut self) {
        self.mail.cancel_assistant();
        self.panel = Some("usage".into());
        // The last report shows at once, its range with it, while a fresh one is read.
        self.usage.report_stale = false;
        self.usage.error = None;
        self.usage.pending = false;
        self.usage.next_scan = None;
        self.usage.next_today = None;
        self.usage.today_stopped = false;
        self.usage.today_open = false;
        self.usage.peek = false;
        self.usage.storage_error = None;
        if !self.usage.budget_editing && !self.usage.budget_busy {
            self.usage.budget_error = None;
        }
        self.read_usage_panel();
    }

    /// Only a visible report needs scan and activity updates. Compact badges use the quota cache.
    pub fn usage_shown(&self) -> bool {
        self.panel.as_deref() == Some("usage")
            || self.usage.edge
            || crate::view::island_dock::usage_widget_shown(self)
    }

    /// Says that something done on the usage page went through: there, or in the chat once the
    /// page is closed.
    pub(crate) fn say_usage(&mut self, words: String) {
        let notice = if self.usage_shown() {
            &mut self.usage.notice
        } else {
            &mut self.notice
        };
        *notice = Some(words);
    }

    pub(crate) fn read_usage_panel(&mut self) {
        self.usage.notice = None;
        if self.usage.storage {
            self.show_usage_storage(true);
        }
        self.read_usage_report(self.usage.days);
        self.dispatch(Action::ReadPanel(USAGE_LIMITS.into()));
        self.dispatch(Action::ReadPanel(USAGE_TODAY.into()));
        self.usage.next_today = None;
        self.usage.today_stopped = false;
    }

    pub(crate) fn show_usage_storage(&mut self, storage: bool) {
        self.usage.storage = storage;
        if storage && (self.fixture || self.backend_session.is_some()) {
            if !self.usage.storage_pending {
                self.usage.storage_pending = true;
                self.usage.storage_error = None;
                self.dispatch(Action::ReadPanel(USAGE_STORAGE.into()));
            }
            if cfg!(any(target_os = "ios", target_os = "android")) && self.team().is_none() {
                self.dispatch(Action::ReadPanel(
                    crate::view::panels::storage::BACKUPS.into(),
                ));
            }
        }
    }

    pub(crate) fn read_usage_report(&mut self, days: u32) {
        let Some((_, _, path)) = USAGE_RANGES.iter().find(|(range, _, _)| *range == days) else {
            return;
        };
        if self.usage.pending && self.usage.days == days {
            return;
        }
        self.usage.days = days;
        self.usage.report_stale = false;
        self.usage.next_scan = None;
        if !self.fixture && self.backend_session.is_none() {
            self.usage.pending = false;
            return;
        }
        self.usage.error = None;
        self.usage.pending = true;
        self.dispatch(Action::ReadPanel((*path).into()));
        self.with_runtime(|rt, s| rt.on_read_usage_report(s, days));
    }

    pub fn open_search(&mut self) {
        self.mail.cancel_assistant();
        self.search.clear_results();
        self.search.scope = SearchScope::All;
        self.search.bot_status = None;
        self.search.selected_index = 0;
        self.search.input = TextEdit::new("");
        self.search.input.focused = true;
        self.panel = Some("search".into());
    }

    pub(crate) fn close_search(&mut self) {
        self.search.clear_results();
        self.search.scope = SearchScope::All;
        self.search.bot_status = None;
        self.search.input = TextEdit::new("");
    }

    pub(crate) fn follow_search_hit(&mut self, hit: &SearchHit) {
        self.follow_entry(hit, None);
    }

    pub(crate) fn follow_entry(&mut self, hit: &SearchHit, card: Option<usize>) {
        let Some(session) = self.backend_session.or(self.fixture.then_some(0)) else {
            return;
        };
        let thread = self
            .normalize_bot_thread(&hit.bot_id, hit.thread.as_deref())
            .map(str::to_owned);
        if self.selected.as_deref() != Some(&hit.bot_id) {
            if thread.is_none() {
                self.thread_of.remove(&hit.bot_id);
            }
            self.select_bot_in(hit.bot_id.clone(), thread);
        } else {
            // Read the latest page even for the currently open tab, then walk toward the hit.
            self.select_thread(thread);
        }
        if self.is_room_selected() {
            crate::view::coordination::open_records(self);
        }
        self.error = None;
        self.search.location = Some(SearchLocation {
            scope: crate::composition::Scope::new(
                session,
                hit.bot_id.clone(),
                self.thread.as_deref(),
            ),
            entry_id: hit.entry_id,
            assistant: hit.from == "bot",
            card,
        });
        self.close_search();
        self.panel = None;
    }

    pub fn edit(&self, key: &str) -> TextEdit {
        self.edits
            .get(key)
            .cloned()
            .unwrap_or_else(|| TextEdit::new(""))
    }
    pub fn composition_scope(&self) -> Option<crate::composition::Scope> {
        Some(crate::composition::Scope::new(
            self.backend_session.or(self.fixture.then_some(0))?,
            self.selected.clone()?,
            self.thread.as_deref(),
        ))
    }
    pub fn references_for(
        &self,
        bot: &str,
        thread: Option<&str>,
    ) -> crate::composition::References {
        self.composition
            .references(&crate::composition::Conversation::new(bot, thread))
    }
    pub fn selected_references(&self) -> crate::composition::References {
        self.selected
            .as_ref()
            .map(|bot| self.references_for(bot, self.thread.as_deref()))
            .unwrap_or_default()
    }
    pub fn set_mentions(&mut self, mentions: Option<crate::composition::Mentions>) {
        let Some(scope) = self.composition_scope() else {
            return;
        };
        if let Err(error) = self.composition.set_mentions(scope.conversation, mentions) {
            self.error = Some(error);
        }
    }
    pub fn queue_reply(
        &mut self,
        entry: i64,
        from: crate::composition::ReplyFrom,
        text: &str,
        name: Option<String>,
    ) {
        let Some(scope) = self.composition_scope() else {
            return;
        };
        match crate::composition::MessageReply::quote(entry, from, text, name).and_then(|reply| {
            self.composition
                .reply_with_sources(scope.conversation, reply)
        }) {
            // Replying hands the keys to the composer.
            Ok(()) => self.composer.focused = true,
            Err(error) => self.error = Some(error),
        }
    }
    pub fn remove_source_for(&mut self, conv: crate::composition::Conversation, index: usize) {
        self.composition.remove_source(conv, index);
    }
    pub fn remove_source(&mut self, index: usize) {
        if let Some(scope) = self.composition_scope() {
            self.remove_source_for(scope.conversation, index);
        }
    }
    pub fn clear_reply(&mut self) {
        if let Some(scope) = self.composition_scope() {
            let _ = self.composition.set_reply(scope.conversation, None);
        }
    }
    fn dispatch_composition(
        &mut self,
        build: impl FnOnce(crate::composition::Scope, &[Value]) -> Result<Action, String>,
    ) -> bool {
        if !self.ready || self.busy {
            return false;
        }
        let Some(scope) = self.composition_scope() else {
            return false;
        };
        match build(scope, &self.reactions) {
            Ok(action) => {
                self.dispatch(action);
                true
            }
            Err(error) => {
                self.error = Some(error);
                false
            }
        }
    }
    pub fn queue_reaction(&mut self, entry: i64, emoji: &str, text: &str) {
        let text = if crate::composition::protected_chat_text(text) {
            ""
        } else {
            text
        };
        self.dispatch_composition(|scope, reactions| {
            crate::composition::ReactionAction::toggle(scope, entry, emoji, reactions, text)
                .map(Action::Reaction)
        });
    }
    pub fn queue_forget_turn(&mut self, task: &str, status: Option<&str>) {
        self.dispatch_composition(|scope, _| {
            crate::composition::ForgetTurn::confirmed(scope, task, status).map(Action::ForgetTurn)
        });
    }
    pub fn queue_revert_turn_with(
        &mut self,
        task: &str,
        files: Vec<String>,
        cumulative: bool,
        dry_run: bool,
    ) -> bool {
        self.dispatch_composition(|scope, _| {
            crate::composition::RevertTurn::new(scope, task).map(|action| {
                Action::RevertTurn(
                    action
                        .with_files(files)
                        .with_cumulative(cumulative)
                        .with_dry_run(dry_run),
                )
            })
        })
    }
    pub fn queue_reapply_turn(&mut self, task: &str, files: Vec<String>) {
        self.dispatch_composition(|scope, _| {
            crate::composition::ReapplyTurn::new(scope, task)
                .map(|action| Action::ReapplyTurn(action.with_files(files)))
        });
    }
    pub(crate) fn can_fork_thread(&self, bot_id: &str) -> bool {
        let Some(bot) = self.bots.iter().find(|b| b["id"].as_str() == Some(bot_id)) else {
            return false;
        };
        if bot["members"].is_array() || !bot["special"].is_null() {
            return false;
        }
        let archived = self.thread.as_deref().is_some_and(|id| {
            self.threads
                .iter()
                .any(|tab| tab["id"] == id && tab["archived"] == true)
        });
        if archived {
            return false;
        }
        let private_member_tab = !self.chat_only()
            && self
                .thread
                .as_deref()
                .is_some_and(|id| id.starts_with("u-"))
            && bot["team"].is_object();
        if private_member_tab {
            return false;
        }
        if self.chat_only() && self.private_thread.is_none() {
            return false;
        }
        true
    }
    // The toast translates the key at render time. The active language can
    // change between posting the task and receiving its completion.
    pub(crate) const COMPACT_NOTICE: &str = "正在压缩上下文…";

    pub(crate) fn clear_compact_notice(&mut self) {
        self.pending_compact_task = None;
        if self.notice.as_deref() == Some(Self::COMPACT_NOTICE) {
            self.notice = None;
        }
    }

    pub(crate) fn compact_running(&self) -> bool {
        (self.handoff_in_flight.is_some() && !self.handoff_is_fork)
            || self
                .messages
                .iter()
                .any(|m| m["origin"] == "compact" && m["running"] == true)
    }
    pub(crate) fn can_compact_thread(&self, bot_id: &str) -> bool {
        if !self.can_fork_thread(bot_id) {
            return false;
        }
        if self.chat_only() && self.thread.as_deref() == Some(":shared") {
            return false;
        }
        true
    }
    pub fn queue_handoff_thread(&mut self) -> bool {
        if !self.ready
            || self.busy
            || self.running
            || self.compact_running()
            || self.handoff_in_flight.is_some()
        {
            return false;
        }
        let Some(scope) = self.composition_scope() else {
            return false;
        };
        let bot_id = scope.conversation.bot.clone();
        if !self.can_compact_thread(&bot_id) {
            return false;
        }
        let source_thread = self.thread.clone().filter(|t| !t.is_empty());
        self.handoff_in_flight = Some(scope.clone());
        self.handoff_is_fork = false;
        self.error = None;
        self.dispatch(Action::HandoffThread {
            scope,
            bot: bot_id,
            source_thread,
        });
        true
    }
    pub fn queue_fork_thread(&mut self, up_to_task_id: String) -> bool {
        if !self.ready || self.busy || self.handoff_in_flight.is_some() {
            return false;
        }
        let up_to_task_id = up_to_task_id.trim().to_owned();
        if up_to_task_id.is_empty() {
            return false;
        }
        let Some(scope) = self.composition_scope() else {
            return false;
        };
        let bot_id = scope.conversation.bot.clone();
        if !self.can_fork_thread(&bot_id) {
            return false;
        }
        let mut saw_any = false;
        let mut saw_forkable = false;
        for message in self
            .messages
            .iter()
            .filter(|m| m["task_id"].as_str().map(str::trim) == Some(up_to_task_id.as_str()))
        {
            saw_any = true;
            let incomplete = message["pending"] == true
                || message["failed"] == true
                || message["streaming"] == true
                || matches!(message["task_status"].as_str(), Some("queued" | "running"));
            if message["origin"] != "notice" && !incomplete {
                saw_forkable = true;
            }
        }
        if saw_any && !saw_forkable {
            return false;
        }
        let source_thread = self.thread.clone().filter(|t| !t.is_empty());
        self.handoff_in_flight = Some(scope.clone());
        self.handoff_is_fork = true;
        self.error = None;
        self.dispatch(Action::ForkThread {
            scope,
            bot: bot_id,
            source_thread,
            up_to_task_id,
        });
        true
    }
    pub fn queue_mention_files(&mut self, path: String) {
        let Some(scope) = self.composition_scope() else {
            return;
        };
        if !self.ready {
            return;
        }
        self.mention_read = self.mention_read.wrapping_add(1);
        self.mention_loading = true;
        self.mention_listing = None;
        self.dispatch(Action::LoadMentionFiles {
            scope,
            path,
            read: self.mention_read,
        });
    }
    pub fn queue_mention_search(&mut self, query: &str) {
        self.queue_mention_files(format!("{}{query}", crate::composition::SEARCH_PREFIX));
    }
    pub fn is_plan_mode(&self) -> bool {
        crate::capabilities::plan_mode(self)
            && self
                .plan_mode
                .get(&self.draft_key())
                .copied()
                .unwrap_or(false)
    }
    pub fn set_plan_mode(&mut self, on: bool) {
        let key = self.draft_key();
        if on && crate::capabilities::plan_mode(self) {
            self.plan_mode.insert(key, true);
        } else {
            self.plan_mode.remove(&key);
        }
    }
    pub fn toggle_plan_mode(&mut self) {
        let next = !self.is_plan_mode();
        self.set_plan_mode(next);
    }
    pub fn select_bot_and_thread(&mut self, bot: &str, thread: Option<&str>) {
        let thread = thread.filter(|t| !t.is_empty()).map(str::to_owned);
        if self.selected.as_deref() == Some(bot) {
            if self.thread != thread {
                self.select_thread(thread);
            }
            return;
        }
        if let Some(t) = thread.clone() {
            self.thread_of.insert(bot.to_owned(), t);
        } else {
            self.thread_of.remove(bot);
        }
        self.select_bot(bot.to_owned());
    }
    pub fn queue_workspace_file(&mut self, path: String, size: u64) {
        let Some(scope) = self.attachment_scope() else {
            return;
        };
        let Some(composition_scope) = self.composition_scope() else {
            return;
        };
        if let Err(error) = crate::composition::attach_workspace(&composition_scope, &path, size) {
            self.error = Some(error);
            return;
        }
        let name = path.rsplit(['/', '\\']).next().unwrap_or("附件").to_owned();
        let Some(key) = self.hold_attachment(&scope, name, Some(size)) else {
            return;
        };
        self.dispatch(Action::AttachWorkspaceFile {
            scope,
            key,
            path,
            size,
        });
    }
    pub fn edit_mut(&mut self, key: &str) -> &mut TextEdit {
        self.edits
            .entry(key.to_owned())
            .or_insert_with(|| TextEdit::new(""))
    }

    pub fn repositories_for(&self, key: &str) -> &[String] {
        self.draft_repositories
            .get(key)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn selected_repositories(&self) -> &[String] {
        self.repositories_for(&self.draft_key())
    }

    pub fn attachments_for(&self, key: &str) -> &[Value] {
        self.draft_attachments
            .get(key)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn selected_attachments(&self) -> &[Value] {
        self.attachments_for(&self.draft_key())
    }

    pub fn pending_uploads_for(&self, key: &str) -> &[PendingUpload] {
        self.uploads.get(key).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn pending_uploads(&self) -> &[PendingUpload] {
        self.pending_uploads_for(&self.draft_key())
    }

    pub fn attachments_ready_for(&self, key: &str) -> bool {
        self.fixture || self.attachment_ready.contains(key)
    }

    pub fn attachments_ready(&self) -> bool {
        self.attachments_ready_for(&self.draft_key())
    }

    pub fn attachment_busy_for(&self, key: &str) -> bool {
        !self.pending_uploads_for(key).is_empty()
            || self
                .removing_attachments
                .get(key)
                .is_some_and(|ids| !ids.is_empty())
    }

    pub fn attachment_busy(&self) -> bool {
        self.attachment_busy_for(&self.draft_key())
    }

    pub fn bot_attachment_scope(&self, bot: &str) -> Option<AttachmentScope> {
        if bot.is_empty() {
            return None;
        }
        let session = self.backend_session.or(self.fixture.then_some(0))?;
        let thread = if self.selected.as_deref() == Some(bot) {
            self.thread.clone()
        } else {
            self.thread_of.get(bot).cloned()
        };
        let key = Self::draft_key_for(bot, thread.as_deref());
        Some(AttachmentScope {
            session,
            bot: bot.to_owned(),
            thread,
            key,
        })
    }

    pub fn attachment_scope(&self) -> Option<AttachmentScope> {
        Some(AttachmentScope {
            session: self.backend_session.or(self.fixture.then_some(0))?,
            bot: self.selected.clone()?,
            thread: self.thread.clone(),
            key: self.draft_key(),
        })
    }

    pub fn ensure_drafts_loaded(&mut self, scope: AttachmentScope) {
        if !self.ready
            || self.attachments_ready_for(&scope.key)
            || (self.attachment_reads.contains_key(&scope.key)
                && !self.attachment_errors.contains_key(&scope.key))
        {
            return;
        }
        self.reload_attachments_for(scope);
    }

    pub fn reload_attachments_for(&mut self, scope: AttachmentScope) {
        if !self.ready {
            return;
        }
        let read = self.attachment_reads.entry(scope.key.clone()).or_default();
        *read = read.wrapping_add(1);
        let read = *read;
        let revision = self
            .attachment_revisions
            .get(&scope.key)
            .copied()
            .unwrap_or(0);
        self.attachment_ready.remove(&scope.key);
        self.attachment_errors.remove(&scope.key);
        self.dispatch(Action::LoadDrafts {
            scope,
            revision,
            read,
        });
    }

    pub fn queue_reload_attachments(&mut self) {
        if let Some(scope) = self.attachment_scope() {
            self.reload_attachments_for(scope);
        }
    }

    pub fn queue_files(&mut self, paths: Vec<PathBuf>) {
        if let Some(scope) = self.attachment_scope() {
            self.queue_files_for(scope, paths);
        }
    }

    pub fn queue_files_for(&mut self, scope: AttachmentScope, paths: Vec<PathBuf>) {
        if paths.is_empty() || !self.reserve_attachments(&scope, paths.len()) {
            return;
        }
        let mut files = Vec::new();
        for path in paths {
            let key = genmubot_client_core::Api::request_id();
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| "附件".into());
            self.uploads
                .entry(scope.key.clone())
                .or_default()
                .push(PendingUpload {
                    key: key.clone(),
                    name,
                    size: None,
                });
            files.push((key, path));
        }
        self.dispatch(Action::UploadFiles { scope, files });
    }

    pub fn queue_bytes(&mut self, name: String, bytes: Vec<u8>) {
        if let Some(scope) = self.attachment_scope() {
            self.queue_bytes_for(scope, name, bytes);
        }
    }

    pub fn queue_bytes_for(&mut self, scope: AttachmentScope, name: String, bytes: Vec<u8>) {
        if bytes.len() > crate::attachments::MAX_FILE_BYTES {
            self.error = Some("文件太大，单个不能超过 25 MB。".into());
            return;
        }
        if let Some(key) = self.hold_attachment(&scope, name.clone(), Some(bytes.len() as u64)) {
            self.upload_held(scope, key, name, bytes);
        }
    }

    pub(crate) fn queue_image_region(
        &mut self,
        scope: AttachmentScope,
        files: Vec<(String, Vec<u8>)>,
    ) -> bool {
        if self.attachment_scope().as_ref() != Some(&scope) {
            return false;
        }
        if files
            .iter()
            .any(|(_, bytes)| bytes.len() > crate::attachments::MAX_FILE_BYTES)
        {
            self.error = Some("文件太大，单个不能超过 25 MB。".into());
            return false;
        }
        if !self.reserve_attachments(&scope, files.len()) {
            return false;
        }
        for (name, bytes) in files {
            self.queue_bytes_for(scope.clone(), name, bytes);
        }
        true
    }

    /// A place in the draft for a file still being fetched: Send waits for it as for an upload.
    pub fn hold_attachment(
        &mut self,
        scope: &AttachmentScope,
        name: String,
        size: Option<u64>,
    ) -> Option<String> {
        if !self.reserve_attachments(scope, 1) {
            return None;
        }
        let key = genmubot_client_core::Api::request_id();
        self.uploads
            .entry(scope.key.clone())
            .or_default()
            .push(PendingUpload {
                key: key.clone(),
                name,
                size,
            });
        Some(key)
    }

    /// The place [`Self::hold_attachment`] kept, given up.
    pub fn release_attachment(&mut self, scope: &AttachmentScope, key: &str) {
        if let Some(pending) = self.uploads.get_mut(&scope.key) {
            pending.retain(|file| file.key != key);
        }
    }

    /// The file for a place [`Self::hold_attachment`] kept, uploaded into it.
    pub fn upload_held(
        &mut self,
        scope: AttachmentScope,
        key: String,
        name: String,
        bytes: Vec<u8>,
    ) {
        if bytes.len() > crate::attachments::MAX_FILE_BYTES {
            self.release_attachment(&scope, &key);
            self.error = Some("文件太大，单个不能超过 25 MB。".into());
            return;
        }
        self.dispatch(Action::UploadBytes {
            scope,
            key,
            name,
            bytes,
        });
    }

    fn reserve_attachments(&mut self, scope: &AttachmentScope, count: usize) -> bool {
        if !self.ready
            || self.backend_session.or(self.fixture.then_some(0)) != Some(scope.session)
            || (!self.fixture && !self.attachment_ready.contains(&scope.key))
        {
            self.error = Some("附件草稿尚未恢复，请重新读取后添加。".into());
            return false;
        }
        let existing = self.draft_attachments.get(&scope.key).map_or(0, Vec::len);
        let pending = self.uploads.get(&scope.key).map_or(0, Vec::len);
        if existing + pending + count > crate::attachments::MAX_DRAFT_FILES {
            self.error = Some("每条消息最多 10 个附件。".into());
            return false;
        }
        self.attachment_errors.remove(&scope.key);
        self.error = None;
        true
    }

    pub fn queue_remove_attachment_for(&mut self, scope: AttachmentScope, id: String) {
        if !self.ready
            || self.busy
            || (self.attachment_scope().as_ref() == Some(&scope) && self.pending_send.is_some())
            || self
                .actions
                .iter()
                .any(|action| matches!(action, Action::Send { .. }))
            || !self
                .attachments_for(&scope.key)
                .iter()
                .any(|file| file["id"] == id)
        {
            return;
        }
        if !self
            .removing_attachments
            .entry(scope.key.clone())
            .or_default()
            .insert(id.clone())
        {
            return;
        }
        self.dispatch(Action::RemoveAttachment { scope, id });
    }

    pub fn queue_remove_attachment(&mut self, id: String) {
        if let Some(scope) = self.attachment_scope() {
            self.queue_remove_attachment_for(scope, id);
        }
    }
}

/// Allow HTTPS or loopback HTTP without credentials, a query or a fragment.
pub(crate) fn api_address(value: &str) -> Option<(url::Url, bool)> {
    let url = url::Url::parse(value.trim()).ok()?;
    let local = match url.host()? {
        url::Host::Domain(name) => matches!(name, "localhost" | "localhost."),
        url::Host::Ipv4(ip) => ip.is_loopback(),
        url::Host::Ipv6(ip) => std::net::IpAddr::V6(ip).to_canonical().is_loopback(),
    };
    ((url.scheme() == "https" || (url.scheme() == "http" && local))
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none())
    .then_some((url, local))
}

/// `/providers` for `computer`'s CLIs; `None` is the primary's.
pub fn providers_on(computer: Option<&str>) -> String {
    match computer {
        Some(id) => format!("/providers?computer={}", segment(id)),
        None => "/providers".into(),
    }
}

pub(crate) fn providers_preview_path(path: &str, pending: usize) -> String {
    let sep = if path.contains('?') { '&' } else { '?' };
    format!("{path}{sep}preview={pending}")
}

pub(crate) fn providers_checking(value: &Value) -> usize {
    value
        .list("providers")
        .iter()
        .filter(|row| row["checking"] == true)
        .count()
}

/// Whether the path reads a primary or work-computer CLI providers page.
pub(crate) fn is_providers_read(path: &str) -> bool {
    path == "/providers" || path.starts_with("/providers?computer=")
}

pub fn segment(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

/// Where `bot` can run, as its workbench lists them: a team Bot's are the team Bots' workbench's.
pub fn computers_for(bot: &Value) -> String {
    match bot["id"].as_str().filter(|_| bot["team"].is_object()) {
        Some(id) => format!("/computers?bot={}", segment(id)),
        None => "/computers".into(),
    }
}

pub(crate) fn team_connectors_read(path: &str) -> bool {
    path.starts_with("/connectors?bot=")
}

/// The connector catalogue for a shared Bot comes from its own workbench.
pub(crate) fn team_connectors_for(bot: &Value) -> Option<String> {
    let id = bot["id"].as_str().filter(|_| bot["team"].is_object())?;
    Some(format!("/connectors?bot={}", segment(id)))
}

pub(crate) fn team_deployment_for(bot: &Value) -> Option<String> {
    let id = bot["id"].as_str().filter(|_| bot["team"].is_object())?;
    Some(format!("/team/bots/{}/deployment", segment(id)))
}

pub(crate) fn team_deployment_read(path: &str) -> bool {
    path.strip_prefix("/team/bots/")
        .and_then(|tail| tail.strip_suffix("/deployment"))
        .is_some_and(|id| !id.is_empty() && !id.contains('/'))
}

pub(crate) fn development_readiness_for(bot: &Value) -> Option<String> {
    let id = bot["id"].as_str().filter(|_| bot["team"].is_object())?;
    Some(format!("/bots/{}/development-readiness", segment(id)))
}

pub(crate) fn is_dev_context_read(path: &str) -> bool {
    let Some(rest) = path.strip_prefix("/bots/") else {
        return false;
    };
    let route = rest.split('?').next().unwrap_or(rest);
    let mut parts = route.split('/');
    matches!(
        (parts.next(), parts.next(), parts.next()),
        (Some(bot), Some("dev-context"), None) if !bot.is_empty()
    )
}

/// Read-only developer workbench endpoints, and what two Bots said to each other, fetched asynchronously via `Action::ReadPanel`.
pub(crate) fn dev_workbench_read(path: &str) -> bool {
    let Some(rest) = path.strip_prefix("/bots/") else {
        return false;
    };
    let route = rest.split('?').next().unwrap_or(rest);
    let mut parts = route.split('/');
    match (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) {
        (Some(bot), Some("dev-context" | "skills"), None, None, None) => !bot.is_empty(),
        (Some(bot), Some("exchanges"), Some(peer), None, None) => {
            !bot.is_empty() && !peer.is_empty()
        }
        (Some(bot), Some("turns"), Some(task), Some("steps"), None) => {
            !bot.is_empty() && !task.is_empty()
        }
        _ => false,
    }
}

pub(crate) fn development_readiness_read(path: &str) -> bool {
    path.strip_prefix("/bots/")
        .and_then(|tail| tail.strip_suffix("/development-readiness"))
        .is_some_and(|id| !id.is_empty() && !id.contains('/'))
}

pub fn deployment_address(target: &Value) -> Option<String> {
    let host = target.str_nonempty("host")?;
    let port = target["port"]
        .as_u64()
        .filter(|port| (1..=65535).contains(port))?;
    Some(if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    })
}

/// Older workbenches only report the helper's online status.
pub(crate) fn work_computer_online(computer: &Value) -> bool {
    computer["work_online"]
        .as_bool()
        .unwrap_or(computer["online"] == true)
}

#[cfg(test)]
#[test]
fn a_new_device_starts_without_developer_mode() {
    assert!(!State::default().developer);
}

#[cfg(test)]
mod panel_cache_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn panel_cache_evicts_lru_entries_at_count_cap() {
        let mut cache = PanelCache::new();
        for i in 0..(MAX_PANEL_CACHE + 10) {
            cache.insert(format!("/p/{i}"), json!({"i": i}));
        }
        assert_eq!(cache.len(), MAX_PANEL_CACHE);
        assert!(!cache.contains_key("/p/0"));
        assert!(!cache.contains_key("/p/9"));
        assert!(cache.contains_key("/p/10"));
        assert_eq!(cache["/p/10"]["i"], 10);

        // Updating an existing entry promotes it so it survives the next eviction.
        cache.insert("/p/10".into(), json!({"i": 100}));
        cache.insert("/p/extra".into(), json!({"i": 999}));
        assert_eq!(cache.len(), MAX_PANEL_CACHE);
        assert!(cache.contains_key("/p/10"));
        assert!(!cache.contains_key("/p/11"));
    }

    #[test]
    fn panel_cache_enforces_byte_budget_while_keeping_recent_entries() {
        let mut cache = PanelCache::new();
        let big = "x".repeat(3 * 1024 * 1024);
        for i in 0..10 {
            cache.insert(format!("/big/{i}"), json!({"blob": big}));
        }
        assert!(cache.len() <= 6);
        assert!(cache.len() >= MIN_PANEL_CACHE_ENTRIES);
        assert!(cache.total_bytes <= MAX_PANEL_CACHE_BYTES);
        assert!(!cache.contains_key("/big/0"));
        assert!(cache.contains_key("/big/9"));

        // Even huge single responses keep at least MIN_PANEL_CACHE_ENTRIES recent items working.
        cache.clear();
        assert_eq!(cache.total_bytes, 0);
        let huge = "y".repeat(6 * 1024 * 1024);
        for i in 0..6 {
            cache.insert(format!("/huge/{i}"), json!({"blob": huge}));
        }
        assert_eq!(cache.len(), MIN_PANEL_CACHE_ENTRIES);
        assert!(!cache.contains_key("/huge/0"));
        assert!(!cache.contains_key("/huge/1"));
        assert!(cache.contains_key("/huge/2"));
        assert!(cache.contains_key("/huge/5"));
    }

    #[test]
    fn panel_cache_promotes_reads_protects_hot_keys_and_tracks_mutated_bytes() {
        let mut cache = PanelCache::new();
        cache.insert(USAGE_LIMITS.into(), json!({"groups": []}));
        cache.insert("/genmu/plan".into(), json!({"plan": "pro"}));
        cache.insert("/read-hot".into(), json!({"v": 1}));
        for i in 0..MAX_PANEL_CACHE {
            // Reading via immutable get(&self) promotes /read-hot so it is not evicted FIFO.
            if i == MAX_PANEL_CACHE / 2 {
                assert_eq!(cache.get("/read-hot"), Some(&json!({"v": 1})));
            }
            cache.insert(format!("/cold/{i}"), json!({"i": i}));
        }
        assert_eq!(cache.len(), MAX_PANEL_CACHE);
        assert!(cache.contains_key(USAGE_LIMITS));
        assert!(cache.contains_key("/genmu/plan"));
        assert!(cache.contains_key("/read-hot"));

        // Mutating via get_mut / IndexMut / entry().or_default() must accurately recompute
        // total_bytes instead of drifting.
        let mut sized = PanelCache::new();
        for key in ["/a", "/b", "/c", "/d", "/e", "/f"] {
            sized.insert(key.into(), json!({}));
        }
        let three_mib = "z".repeat(3 * 1024 * 1024);
        *sized.get_mut("/a").unwrap() = json!({"blob": three_mib});
        sized["/b"] = json!({"blob": "z".repeat(3 * 1024 * 1024)});
        *sized.get_mut("/c").unwrap() = json!({"blob": "z".repeat(3 * 1024 * 1024)});
        *sized.get_mut("/d").unwrap() = json!({"blob": "z".repeat(3 * 1024 * 1024)});
        *sized.entry("/e".into()).or_default() = json!({"blob": "z".repeat(3 * 1024 * 1024)});
        *sized.entry("/g".into()).or_default() = json!({"blob": "z".repeat(3 * 1024 * 1024)});
        // 6 x 3 MiB (~18 MiB) exceeds MAX_PANEL_CACHE_BYTES (16 MiB); next insert reconciles
        // total_bytes and evicts the oldest entries (/f and /a) to drop back under budget.
        sized.insert("/h".into(), json!({"ok": true}));
        assert!(sized.total_bytes <= MAX_PANEL_CACHE_BYTES);
        assert!(!sized.bytes_dirty);
        assert!(!sized.contains_key("/a"));
        assert!(sized.contains_key("/g"));
        assert!(sized.contains_key("/h"));
    }

    mod panel_cache_properties {
        use super::*;
        use proptest::prelude::*;

        #[derive(Clone, Debug)]
        enum Op {
            InsertSmall(usize, u32),
            InsertLarge(usize, usize),
            Get(usize),
            GetMut(usize, u32),
            Remove(usize),
        }

        fn key_for(idx: usize) -> String {
            match idx {
                0 => USAGE_LIMITS.to_owned(),
                1 => "/genmu/plan".to_owned(),
                n => format!("/p/{n}"),
            }
        }

        fn op_strategy() -> impl Strategy<Value = Op> {
            prop_oneof![
                6 => (0usize..96, any::<u32>()).prop_map(|(k, v)| Op::InsertSmall(k, v)),
                1 => (2usize..96, 1usize..=5).prop_map(|(k, mib)| Op::InsertLarge(k, mib)),
                4 => (0usize..96).prop_map(Op::Get),
                2 => (0usize..96, any::<u32>()).prop_map(|(k, v)| Op::GetMut(k, v)),
                2 => (0usize..96).prop_map(Op::Remove),
            ]
        }

        fn small_op_strategy() -> impl Strategy<Value = Op> {
            prop_oneof![
                6 => (2usize..96, any::<u32>()).prop_map(|(k, v)| Op::InsertSmall(k, v)),
                4 => (2usize..96).prop_map(Op::Get),
                2 => (2usize..96, any::<u32>()).prop_map(|(k, v)| Op::GetMut(k, v)),
                2 => (2usize..96).prop_map(Op::Remove),
            ]
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(48))]

            #[test]
            fn panel_cache_enforces_lru_count_and_byte_caps_under_arbitrary_operations(
                mixed_ops in prop::collection::vec(op_strategy(), 1..140),
                lru_ops in prop::collection::vec(small_op_strategy(), 1..160),
            ) {
                // 1. Mixed small + large payloads: entry cap, byte budget, hot keys, byte sum.
                let mut cache = PanelCache::new();
                for op in mixed_ops {
                    match op {
                        Op::InsertSmall(idx, val) => {
                            let key = key_for(idx);
                            let had_hot_usage = cache.contains_key(USAGE_LIMITS);
                            let had_hot_plan = cache.contains_key("/genmu/plan");
                            cache.insert(key.clone(), json!({"v": val}));
                            prop_assert!(cache.len() <= MAX_PANEL_CACHE);
                            prop_assert!(
                                cache.total_bytes <= MAX_PANEL_CACHE_BYTES
                                    || cache.len() <= MIN_PANEL_CACHE_ENTRIES,
                                "byte budget violated: {} bytes across {} entries",
                                cache.total_bytes,
                                cache.len()
                            );
                            prop_assert!(!cache.bytes_dirty);
                            let exact: usize = cache
                                .entries
                                .iter()
                                .map(|(k, (v, _, _, _))| k.len() + estimated_json_bytes(v))
                                .sum();
                            prop_assert_eq!(cache.total_bytes, exact);
                            prop_assert!(cache.contains_key(&key));
                            // Hot keys survive whenever any non-hot, non-protected entry exists.
                            let has_other_cold = cache
                                .entries
                                .keys()
                                .any(|k| k != &key && !is_hot_panel_key(k));
                            if had_hot_usage && has_other_cold {
                                prop_assert!(cache.contains_key(USAGE_LIMITS));
                            }
                            if had_hot_plan && has_other_cold {
                                prop_assert!(cache.contains_key("/genmu/plan"));
                            }
                        }
                        Op::InsertLarge(idx, mib) => {
                            let key = key_for(idx);
                            let blob = "x".repeat(mib * 1024 * 1024);
                            cache.insert(key.clone(), json!({"blob": blob}));
                            prop_assert!(cache.len() <= MAX_PANEL_CACHE);
                            prop_assert!(
                                cache.total_bytes <= MAX_PANEL_CACHE_BYTES
                                    || cache.len() <= MIN_PANEL_CACHE_ENTRIES
                            );
                            prop_assert!(cache.contains_key(&key));
                        }
                        Op::Get(idx) => {
                            let _ = cache.get(&key_for(idx));
                            prop_assert!(cache.len() <= MAX_PANEL_CACHE);
                        }
                        Op::GetMut(idx, val) => {
                            if let Some(slot) = cache.get_mut(&key_for(idx)) {
                                *slot = json!({"mut": val});
                            }
                            prop_assert!(cache.len() <= MAX_PANEL_CACHE);
                        }
                        Op::Remove(idx) => {
                            cache.remove(&key_for(idx));
                            prop_assert!(cache.len() <= MAX_PANEL_CACHE);
                        }
                    }
                }

                // 2. Exact true-LRU model check on cold keys: most-recently-accessed entries are
                // never prematurely evicted before older ones.
                let mut lru = PanelCache::new();
                let mut order: Vec<String> = Vec::new();
                let touch = |order: &mut Vec<String>, key: &str| {
                    if let Some(pos) = order.iter().position(|k| k == key) {
                        order.remove(pos);
                    }
                    order.push(key.to_owned());
                };
                for op in lru_ops {
                    match op {
                        Op::InsertSmall(idx, val) => {
                            let key = key_for(idx);
                            lru.insert(key.clone(), json!({"v": val}));
                            touch(&mut order, &key);
                            while order.len() > MAX_PANEL_CACHE {
                                order.remove(0);
                            }
                        }
                        Op::Get(idx) => {
                            let key = key_for(idx);
                            let hit = lru.get(&key).is_some();
                            let expected_hit = order.iter().any(|k| k == &key);
                            prop_assert_eq!(hit, expected_hit);
                            if hit {
                                touch(&mut order, &key);
                            }
                        }
                        Op::GetMut(idx, val) => {
                            let key = key_for(idx);
                            let hit = if let Some(slot) = lru.get_mut(&key) {
                                *slot = json!({"m": val});
                                true
                            } else {
                                false
                            };
                            let expected_hit = order.iter().any(|k| k == &key);
                            prop_assert_eq!(hit, expected_hit);
                            if hit {
                                touch(&mut order, &key);
                            }
                        }
                        Op::Remove(idx) => {
                            let key = key_for(idx);
                            lru.remove(&key);
                            order.retain(|k| k != &key);
                        }
                        Op::InsertLarge(..) => unreachable!(),
                    }
                    prop_assert_eq!(lru.len(), order.len());
                    for k in &order {
                        prop_assert!(lru.contains_key(k), "recently used key {k} prematurely evicted");
                    }
                }
            }
        }
    }

    #[test]
    fn panel_cache_trim_for_background_releases_reconstructible_entries_and_keeps_tray_keys() {
        let mut cache = PanelCache::new();
        cache.insert(USAGE_LIMITS.into(), json!({"plan": "pro"}));
        cache.insert(format!("{USAGE_LIMITS}?computer=c1"), json!({"rings": []}));
        cache.insert(USAGE_TODAY.into(), json!({"tokens": 42}));
        cache.insert("/computers".into(), json!({"computers": []}));
        cache.insert("/genmu/plan".into(), json!({"active": true}));
        cache.insert("/team".into(), json!({"ok": 1}));
        cache.insert(
            crate::view::panels::OWNED_TEAMS.into(),
            json!({"teams": []}),
        );
        cache.insert("/storage".into(), json!({"blob": "x".repeat(4096)}));
        cache.insert("/bots/b1/bookmarks".into(), json!({"items": [1, 2]}));

        cache.trim_for_background(&[]);

        assert!(cache.contains_key(USAGE_LIMITS));
        assert!(cache.contains_key(&format!("{USAGE_LIMITS}?computer=c1")));
        assert!(cache.contains_key(USAGE_TODAY));
        assert!(cache.contains_key("/computers"));
        assert!(cache.contains_key("/genmu/plan"));
        assert!(cache.contains_key("/team"));
        assert!(cache.contains_key(crate::view::panels::OWNED_TEAMS));
        assert!(!cache.contains_key("/storage"));
        assert!(!cache.contains_key("/bots/b1/bookmarks"));
        assert_eq!(cache.len(), 7);
    }

    #[test]
    fn message_key_at_borrows_precomputed_keys_and_falls_back_when_out_of_sync() {
        let mut state = State::default();
        state.replace_messages(vec![
            json!({"id": "abc", "text": "hello"}),
            json!({"id": 42, "text": "world"}),
            json!({"text": "no-id"}),
        ]);
        assert_eq!(
            state.message_keys,
            vec!["message-abc", "message-42", "message-row-2"]
        );
        assert!(matches!(
            state.message_key_at(0),
            Cow::Borrowed("message-abc")
        ));
        assert!(matches!(
            state.message_key_at(1),
            Cow::Borrowed("message-42")
        ));
        assert!(matches!(
            state.message_key_at(2),
            Cow::Borrowed("message-row-2")
        ));

        // Streaming update with identical IDs preserves revision and borrowed keys.
        let rev = state.message_keys_revision;
        state.replace_messages(vec![
            json!({"id": "abc", "text": "hello"}),
            json!({"id": 42, "text": "world!"}),
            json!({"text": "no-id-2"}),
        ]);
        assert_eq!(state.message_keys_revision, rev);
        assert!(matches!(
            state.message_key_at(1),
            Cow::Borrowed("message-42")
        ));

        // Direct mutation of `messages` (e.g. test push or retain without sync) falls back safely.
        state.messages.push(json!({"id": 99, "text": "direct"}));
        assert!(matches!(
            state.message_key_at(3),
            Cow::Owned(ref key) if key == "message-99"
        ));
        assert!(matches!(
            state.message_key_at(0),
            Cow::Owned(ref key) if key == "message-abc"
        ));

        // Explicit sync restores zero-alloc borrowing.
        state.sync_message_keys();
        assert!(matches!(
            state.message_key_at(3),
            Cow::Borrowed("message-99")
        ));

        // clear_messages empties both vectors.
        state.clear_messages();
        assert!(state.messages.is_empty());
        assert!(state.message_keys.is_empty());
    }
}
