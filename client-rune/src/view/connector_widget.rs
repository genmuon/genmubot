//! The widgets of the owner's own apps, drawn here rather than by a Bot: GitHub's project
//! updates, the calendar's coming week, and Notion's pages (the ones opened last, or a search).
//! Each reads its route into `panel_cache`; a failed read is kept there as `{"error": …}` until
//! the owner refreshes. A team's admin has each once more through the team Bots' connectors
//! (Team connectors): kind `team-github` and so on, read under `/team/`, marked on its bookmark.
use super::*;
use genmubot_client_core::i18n::t_server;
use serde_json::json;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(crate) mod calendar;
pub(crate) mod notion;
pub(crate) mod pull;

/// Each connector with a widget, the name its add row shows and what it does.
pub(super) const KINDS: [(&str, &str, &str); 6] = [
    ("github", "GitHub", "近 7 天的 PR 更新"),
    ("calendar", "Google 日历", "未来 7 天的日程"),
    ("notion", "Notion", "搜索页面"),
    ("team-github", "GitHub", "近 7 天的 PR 更新"),
    ("team-calendar", "Google 日历", "未来 7 天的日程"),
    ("team-notion", "Notion", "搜索页面"),
];
const TEAM: &str = "team-";
const TEAM_ROUTE: &str = "/team";

/// The app a widget of `kind` reads: `team-github` is GitHub too.
pub(crate) fn app(kind: &str) -> &str {
    kind.strip_prefix(TEAM).unwrap_or(kind)
}

/// Whether a widget of `kind` reads through the team Bots' connectors.
pub(crate) fn team(kind: &str) -> bool {
    kind.starts_with(TEAM)
}

/// The scope's slot in what each scope keeps apart: 0 the owner's own, 1 the team's.
fn slot(kind: &str) -> usize {
    usize::from(team(kind))
}

/// Team widget operations use a distinct route so an older server cannot run them as personal.
pub(crate) fn at(kind: &str, path: &str) -> String {
    if team(kind) {
        format!("{TEAM_ROUTE}{path}")
    } else {
        path.to_owned()
    }
}

fn route(path: &str) -> (usize, &str) {
    match path.strip_prefix(TEAM_ROUTE) {
        Some(path) => (1, path),
        None => (0, path),
    }
}

const REPOS: &str = "/project-updates/repositories";
pub(crate) const DEV_OVERVIEW: &str = "/dev-overview";
const DEV_OVERVIEW_TTL: Duration = Duration::from_secs(15);
pub(crate) const TEAM_SETTINGS: &str = "/team/project-updates/settings";
const TEAM_FEED: &str = "/team/project-updates";
const CALENDAR: &str = "/connector-widgets/calendar";
const NOTION: &str = "/connector-widgets/notion";
const FRESH_PARAM: &str = "&fresh=true";
/// The whole of Notion's sidebar, as nothing is searched for.
const NOTION_LIST: &str = "/connector-widgets/notion?q=";
const LIMIT: usize = 8;
/// The most PRs a repository shows: one page of GitHub's.
const PULLS: u8 = 100;
/// The GitHub widget's repository choices, a menu hung from its header key.
pub(crate) const MENU: &str = "github-repositories";
/// The team GitHub widget's, apart from the owner's own.
pub(crate) const TEAM_MENU: &str = "team-github-repositories";
/// How often shown connector widgets refresh in the background, and how soon after returning
/// into view (window in front, widget shown).
const EVERY: Duration = Duration::from_secs(120);
const CALENDAR_EVERY: Duration = Duration::from_secs(300);
const NOTION_EVERY: Duration = Duration::from_secs(300);
const BACK: Duration = Duration::from_secs(30);
const APP_GITHUB: usize = 0;
const APP_CALENDAR: usize = 1;
const APP_NOTION: usize = 2;

/// The GitHub widget's PR list shows every PR or only those in one state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum PrFilter {
    #[default]
    All,
    Merged,
    Open,
    Draft,
    Closed,
}

impl PrFilter {
    /// The state label a PR wears to pass, none for [`PrFilter::All`].
    fn state(self) -> Option<&'static str> {
        match self {
            Self::All => None,
            Self::Merged => Some("已合并"),
            Self::Open => Some("开放中"),
            Self::Draft => Some("草稿"),
            Self::Closed => Some("已关闭"),
        }
    }

    pub(crate) fn matches(self, pr: &Value) -> bool {
        self.state().is_none_or(|zh| {
            pr.list("labels")
                .iter()
                .filter_map(|label| label["label"].as_str())
                .any(|label| is(label, zh))
        })
    }
}

#[derive(Default)]
pub(crate) struct DevOverviewCache {
    pub data: Option<Value>,
    pub error: Option<String>,
    pub fetched_at: Option<Instant>,
    pub loading: bool,
}

#[derive(Default)]
pub(crate) struct WidgetState {
    /// Reads sent and not yet answered, so a snapshot does not send them again.
    pub(crate) reading: HashSet<String>,
    /// A read already in flight when access changed. Drain it before reusing the same URL.
    pub(crate) discarded: HashSet<String>,
    /// The Notion search's words, and the ones last searched for, each scope's ([`slot`]).
    query: [rune::TextEdit; 2],
    searched: [Option<String>; 2],
    /// Live PR filter search box per scope (personal = 0, team = 1).
    pub(crate) pr_query: [rune::TextEdit; 2],
    pr_cards: [std::cell::RefCell<Option<PrCards>>; 2],
    repo_names: [std::cell::RefCell<Option<RepoNames>>; 2],
    /// Live filter inside the GitHub repository picker menu.
    pub(super) repo_query: rune::TextEdit,
    /// A successful addition, shown once its widget is in the list.
    pub(crate) adding: Option<String>,
    /// The PR whose card is open.
    pub(crate) pull: Option<pull::Pull>,
    /// A missing PR card route opens rows on GitHub for that scope.
    pub(crate) no_card: [bool; 2],
    /// Active PR list filter per scope (personal = 0, team = 1).
    pub(crate) pr_filter: [PrFilter; 2],
    /// Active Calendar week offset (`-4..=8`) and selected calendar ID per scope.
    calendar_week: [i32; 2],
    pub(super) calendar_id: [Option<String>; 2],
    /// Local date when Calendar was last fetched, used to trigger day-rollover refresh.
    calendar_date: [Option<chrono::NaiveDate>; 2],
    /// Last known calendars list per scope so the switcher remains available on secondary errors.
    calendar_list: [Vec<Value>; 2],
    /// The Calendar detail or quick-create card.
    pub(crate) calendar_card: calendar::Card,
    /// The Notion page whose card is open.
    pub(crate) notion: notion::Card,
    /// Cards put away with words in them that were not sent. Opening the same pull request, page
    /// or new form again brings them back.
    pull_drafts: Vec<pull::Draft>,
    calendar_drafts: Vec<calendar::Card>,
    notion_drafts: Vec<notion::Card>,
    /// None until the first reply. Older connections have no grant ID.
    notion_grants: [Option<Option<String>>; 2],
    /// Cards folded shut, by widget and card (`fold` in [`folding`]).
    folded: HashSet<String>,
    /// Per-app (`[github, calendar, notion]`) and per-scope (`[personal, team]`) poll tracking.
    read_at: [[Option<Instant>; 2]; 3],
    in_view: [[bool; 2]; 3],
    /// Last successful refresh timestamp (`HH:MM`) per `(app, slot)`.
    synced_at: [[Option<String>; 2]; 3],
    /// Error from the latest background poll while cached data stays visible, per `(app, slot)`.
    stale_error: [[Option<Value>; 2]; 3],
}

struct RepoNames {
    revision: u64,
    sorted: Arc<[String]>,
}

struct PrCards {
    revision: u64,
    path: String,
    filter: PrFilter,
    query: String,
    language: &'static str,
    date: chrono::NaiveDate,
    received: usize,
    stack: Value,
}

impl WidgetState {
    pub(crate) fn has_active_preedit(&self) -> bool {
        self.repo_query.preedit().is_some()
            || self.query.iter().any(|edit| edit.preedit().is_some())
            || self.pr_query.iter().any(|edit| edit.preedit().is_some())
            || self.calendar_card.has_active_preedit()
            || self.notion.has_active_preedit()
    }
}

/// Preferred Bot to receive a quoted Calendar event or Notion page handoff.
/// Strictly scoped by personal vs. team connector so personal data never lands in a team chat.
pub(super) fn preferred_bot(s: &State, kind: &str) -> Option<(String, Option<String>)> {
    let is_team = team(kind);
    let matches_scope = |bot: &Value| {
        bot["special"] != "cat" && bot["team"].is_object() == is_team && !bot["members"].is_array()
    };
    if let Some(selected) = s.selected.as_deref().filter(|id| !id.is_empty())
        && s.bots
            .iter()
            .any(|bot| bot["id"] == selected && matches_scope(bot))
    {
        return Some((selected.to_owned(), s.thread.clone()));
    }
    s.bots
        .iter()
        .find(|bot| bot["main"] == true && matches_scope(bot))
        .or_else(|| s.bots.iter().find(|bot| matches_scope(bot)))
        .and_then(|bot| bot["id"].as_str())
        .filter(|id| !id.is_empty())
        .map(|id| (id.to_owned(), None))
}

fn app_index(kind: &str) -> usize {
    match app(kind) {
        "github" => APP_GITHUB,
        "calendar" => APP_CALENDAR,
        _ => APP_NOTION,
    }
}

fn widget_app_index(cache_path: &str, base: &str) -> Option<usize> {
    if cache_path == TEAM_FEED || base.starts_with("/project-updates?") {
        Some(APP_GITHUB)
    } else if base == CALENDAR || base.starts_with("/connector-widgets/calendar?") {
        Some(APP_CALENDAR)
    } else if base == NOTION || base.starts_with("/connector-widgets/notion?") {
        Some(APP_NOTION)
    } else {
        None
    }
}

/// Whether the card that folds by `fold` in widget `id` is shut, and the press that flips it.
pub(crate) fn folding(s: &State, id: &str, fold: &str) -> (bool, impl Fn(&mut State) + 'static) {
    let key = format!("{id}\n{fold}");
    let shut = s.connector_widgets.folded.contains(&key);
    (shut, move |s: &mut State| {
        if !s.connector_widgets.folded.remove(&key) {
            s.connector_widgets.folded.insert(key.clone());
        }
    })
}

/// A path these widgets read: the worker fetches it, and a failure is kept like a reply.
pub(crate) fn reads(path: &str) -> bool {
    let (_, base) = route(path);
    base == DEV_OVERVIEW
        || base.starts_with("/connector-widgets/")
        || base.starts_with("/project-updates")
        || pull::files_reads(path)
}

pub(crate) fn sync_dev_overview(s: &mut State, kind: &str) -> bool {
    let idx = slot(kind);
    if !s.developer || !s.ready || s.fixture || s.dev_overview[idx].loading {
        return false;
    }
    if s.dev_overview[idx]
        .fetched_at
        .is_some_and(|at| at.elapsed() < DEV_OVERVIEW_TTL)
    {
        return false;
    }
    let path = at(kind, DEV_OVERVIEW);
    if s.connector_widgets.reading.insert(path.clone()) {
        s.dev_overview[idx].loading = true;
        s.dispatch(Action::ReadPanel(path));
        return true;
    }
    false
}

/// One read. A main server older than the PR card answers 404 for it: that is kept as
/// `{"missing": true}`, and the PR opens on GitHub as it did before there was a card.
/// Structured HTTP errors (`401`/`403`/`429`/`502`) keep their status code so the UI can offer
/// targeted recovery actions such as Reconnect.
pub(crate) fn fetch(client: &genmubot_client_core::Api, path: &str) -> Result<Value, String> {
    // Notion takes several seconds to list: take what the server last had, and `answer` reads
    // again over it.
    let last = (route(path).1 == NOTION_LIST).then(|| format!("{path}&last=true"));
    match client.get_slow_coded(last.as_deref().unwrap_or(path), 30) {
        Err(refusal)
            if refusal.status == 404 && pull::reads(path) && !path.starts_with("/team/") =>
        {
            Ok(json!({"missing": true}))
        }
        Err(refusal) if matches!(refusal.status, 401 | 403 | 429 | 502) => Ok(json!({
            "_connector_error": true,
            "error": refusal.said,
            "status": refusal.status,
        })),
        reply => reply.map_err(|refusal| refusal.said),
    }
}

/// The kind of an app's widget, `team-` and all; `None` for any other widget.
pub(super) fn kind(item: &Value) -> Option<&'static str> {
    KINDS
        .iter()
        .map(|(kind, ..)| *kind)
        .find(|kind| item["kind"] == *kind)
}

/// The mark a widget reading through the team Bots' connectors carries on its bookmark and its
/// pane, so it is told from the owner's own widget of the same app.
pub(super) fn team_mark(item: &Value, k: &Kit) -> Option<El> {
    kind(item).and_then(|kind| team_icon(kind, k))
}

pub(super) fn team_icon(kind: &str, k: &Kit) -> Option<El> {
    team(kind).then(|| {
        rune::icon(&super::panels::icons::USERS_GROUP, 13.0)
            .color(k.c.icon_base)
            .role("img")
            .label(tr("团队连接器"))
    })
}

/// Mail starts with the server's default label and may later carry an address or a custom name.
pub(crate) fn name(item: &Value) -> Option<String> {
    let name = item["name"].as_str()?;
    Some(if item["kind"] == "mail" && name == "邮箱" {
        tr("邮箱")
    } else if kind(item).is_some() {
        t_server(name)
    } else {
        name.to_owned()
    })
}

/// Whether the dock shows this widget: GitHub's repositories and PRs are for developer mode,
/// so with it off an existing GitHub widget is hidden (kept, and back when it is on again).
pub(super) fn visible(s: &State, item: &Value) -> bool {
    read_only(item) || s.developer || kind(item).map(app) != Some("github")
}

pub(crate) fn read_only(item: &Value) -> bool {
    item["kind"] == "team-github" && item["read_only"] == true
}

/// Whether the owner can add `kind` now: its app is signed in (GitHub's PRs are for developer
/// mode) and it has no widget yet. A sign-in waiting on Verify again still counts: the widget it
/// had stays then, so one deleted meanwhile comes back the same way, and says what its read hit.
/// A team one is an admin's, signed in under Team connectors.
pub(super) fn addable(s: &State, kind: &str) -> bool {
    (app(kind) != "github" || s.developer)
        && !s.islands.iter().any(|item| item["kind"] == kind)
        && connector(s, kind)
            .and_then(|item| item["status"].as_str())
            .is_some_and(|status| status != "disconnected")
}

fn connector<'a>(s: &'a State, kind: &str) -> Option<&'a Value> {
    let catalog = if team(kind) {
        if !s.hooks.session().is_team_admin(s) {
            return None;
        }
        s.panel_cache
            .get(super::panels::connections::TEAM)
            .map(|team| &team["connectors"])
    } else {
        Some(&s.boot["connectors"])
    };
    catalog?
        .as_array()?
        .iter()
        .find(|item| item["id"] == app(kind))
}

pub(super) fn add(s: &mut State, kind: &str) {
    if s.ready && !s.busy && addable(s, kind) {
        s.dispatch(Action::CreateConnectorIsland(kind.to_owned()));
    }
}

/// The authorized choices in the order they were saved.
fn chosen(s: &State, kind: &str, names: &[String]) -> Vec<String> {
    if team(kind) {
        return s
            .panel_cache
            .get(TEAM_SETTINGS)
            .map(|settings| super::repositories::restore(&settings["repos"]))
            .unwrap_or_default()
            .iter()
            .filter_map(|repo| names.iter().find(|name| name.eq_ignore_ascii_case(repo)))
            .cloned()
            .collect();
    }
    s.repositories
        .chosen
        .iter()
        .filter(|repo| names.binary_search(repo).is_ok())
        .cloned()
        .collect()
}

// Read and validate the directory once per reply, not once per frame, picker and feed.
fn repositories(s: &State, kind: &str) -> Arc<[String]> {
    let path = at(kind, REPOS);
    let mut cache = s.connector_widgets.repo_names[slot(kind)].borrow_mut();
    let Some(list) = s.panel_cache.get(&path).and_then(Value::as_array) else {
        *cache = None;
        return Arc::default();
    };
    let revision = s.panel_cache.revision(&path);
    if let Some(names) = &*cache
        && names.revision == revision
    {
        return names.sorted.clone();
    }
    let mut names: Vec<_> = list
        .iter()
        .filter_map(|row| row["name"].as_str())
        .filter(|name| super::repositories::valid_repo(name))
        .map(str::to_owned)
        .collect();
    names.sort_unstable();
    names.dedup();
    let sorted = Arc::from(names);
    *cache = Some(RepoNames {
        revision,
        sorted: Arc::clone(&sorted),
    });
    sorted
}

/// The repositories the owner's GitHub (or the team's) reaches, for a Bot's Repositories list;
/// `None` until the read is back, `Err` if it failed.
pub(crate) fn bot_repositories(s: &State, team: bool) -> Option<Result<Vec<String>, String>> {
    let kind = if team { "team-github" } else { "github" };
    let reply = s.panel_cache.get(&at(kind, REPOS))?;
    Some(match reply["error"].as_str() {
        Some(error) => Err(error.to_owned()),
        None => Ok(repositories(s, kind).to_vec()),
    })
}

/// Asks for that list unless it is here or on its way; a failed one is asked for again.
pub(crate) fn read_bot_repositories(s: &mut State, team: bool) {
    let path = at(if team { "team-github" } else { "github" }, REPOS);
    if s.panel_cache.get(&path).is_none_or(|list| !list.is_array()) {
        reload(s, path);
    }
}

pub(super) fn updates_path(s: &State, kind: &str) -> Option<String> {
    if team(kind) {
        return Some(TEAM_FEED.into());
    }
    // Before the repository list is back the PRs are asked for the last choice at once, not
    // after it: the server checks the grant either way.
    if s.panel_cache.contains_key(REPOS) {
        let picked = chosen(s, kind, &repositories(s, kind));
        personal_updates_path(s, &picked)
    } else {
        personal_updates_path(s, &s.repositories.chosen)
    }
}

fn personal_updates_path(s: &State, repos: &[String]) -> Option<String> {
    (!repos.is_empty()).then(|| {
        let query: String =
            url::form_urlencoded::byte_serialize(repos.join(",").as_bytes()).collect();
        match s.repositories.pr_count {
            Some(count) => format!("/project-updates?repos={query}&count={count}"),
            None => format!("/project-updates?repos={query}"),
        }
    })
}

/// The Calendar read path for `kind`, carrying week offset and calendar selection when non-default.
fn calendar_path(s: &State, kind: &str) -> String {
    calendar_week_path(s, kind, s.connector_widgets.calendar_week[slot(kind)])
}

pub(super) fn calendar_week_path(s: &State, kind: &str, week: i32) -> String {
    let cal_id = s.connector_widgets.calendar_id[slot(kind)]
        .as_deref()
        .filter(|id| !id.is_empty() && *id != "primary");
    let mut params = Vec::new();
    if week != 0 {
        params.push(format!("week_offset={week}"));
    }
    if let Some(id) = cal_id {
        let enc: String = url::form_urlencoded::byte_serialize(id.as_bytes()).collect();
        params.push(format!("calendar_id={enc}"));
    }
    if params.is_empty() {
        at(kind, CALENDAR)
    } else {
        at(kind, &format!("{CALENDAR}?{}", params.join("&")))
    }
}

/// The search a Notion widget of `kind` shows; with no words, every shelf of the sidebar.
fn notion_path(s: &State, kind: &str) -> String {
    let words = s.connector_widgets.searched[slot(kind)]
        .as_deref()
        .unwrap_or("");
    let query: String = url::form_urlencoded::byte_serialize(words.as_bytes()).collect();
    at(kind, &format!("{NOTION}?q={query}"))
}

// Browsing a different week must not move a detached meeting countdown.
// The second read is only needed for a visible live island in the same scope.
fn live_week(s: &State, kind: &str) -> Option<String> {
    (s.connector_widgets.calendar_week[slot(kind)] != 0
        && s.islands.iter().any(|pane| {
            pane["kind"] == kind
                && pane["id"].as_str().is_some_and(|id| {
                    s.island_dock.windows.get(id).is_some_and(|w| w.is_island())
                        && super::island_dock::foreground(s, id, false)
                        && visible(s, pane)
                })
        }))
    .then(|| calendar_week_path(s, kind, 0))
}

pub(super) fn paths(s: &State, kind: &str) -> Vec<String> {
    if kind == "team-github" {
        let mut paths = vec![TEAM_FEED.into()];
        // Only administrators have a picker. Start its directory with the feed so both
        // can use the same live lookup, even when the menu is opened later.
        if s.hooks.session().is_team_admin(s)
            && s.islands
                .iter()
                .any(|item| item["kind"] == kind && !read_only(item))
        {
            paths.push(at(kind, REPOS));
        }
        return paths;
    }
    match app(kind) {
        "github" => std::iter::once(at(kind, REPOS))
            .chain(updates_path(s, kind))
            .collect(),
        "calendar" => std::iter::once(calendar_path(s, kind))
            .chain(live_week(s, kind))
            .collect(),
        _ => vec![notion_path(s, kind)],
    }
}

/// Each visible feed is read once, even if two panes share it. Personal and team feeds stay distinct.
fn shown_kinds(s: &State, main_visible: bool) -> Vec<&'static str> {
    let mut kinds = Vec::new();
    for id in super::island_dock::shown_ids(s) {
        if super::island_dock::foreground(s, &id, main_visible)
            && let Some(kind) = s
                .islands
                .iter()
                .find(|item| item["id"] == id)
                .and_then(kind)
            && !kinds.contains(&kind)
        {
            kinds.push(kind);
        }
    }
    if main_visible {
        for kind in super::island_dock::glance::kinds(s) {
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
    }
    kinds
}

/// Closing the workbench leaves the detached windows drawing from the same cache, and the open
/// panes with the rows to show at once when it is back.
#[cfg_attr(any(target_os = "ios", target_os = "android"), allow(dead_code))]
pub(crate) fn trim_for_background(s: &mut State) {
    let keep: Vec<_> = shown_kinds(s, true)
        .into_iter()
        .flat_map(|kind| paths(s, kind))
        .collect();
    s.panel_cache.trim_for_background(&keep);
    s.replies.read_again();
    for (idx, kind) in ["github", "team-github"].into_iter().enumerate() {
        if !s.panel_cache.contains_key(&at(kind, REPOS)) {
            s.connector_widgets.repo_names[idx].take();
        }
    }
    for cards in &mut s.connector_widgets.pr_cards {
        cards.get_mut().take_if(|c| !keep.contains(&c.path));
    }
}

/// Sends every read a widget on screen still lacks.
pub(crate) fn read(s: &mut State) {
    if !s.ready {
        return;
    }
    let kinds = shown_kinds(s, crate::desktop::shown());
    // The open PR card's reads are among them: after the backend comes back they are asked again.
    let card = pull::reading(s);
    let wanted: Vec<String> = kinds
        .iter()
        .flat_map(|kind| paths(s, kind))
        .chain(
            (s.panel.as_deref() == Some(TEAM_MENU) && s.hooks.session().is_team_admin(s))
                .then(|| [at("team-github", REPOS), TEAM_SETTINGS.into()])
                .into_iter()
                .flatten(),
        )
        .chain(card)
        .chain(notion::reading(s))
        .collect();
    read_missing(s, wanted);
    for kind in kinds.into_iter().filter(|kind| app(kind) == "github") {
        sync_dev_overview(s, kind);
    }
}

pub(super) fn read_missing(s: &mut State, wanted: Vec<String>) {
    for path in wanted {
        if s.panel_cache.contains_key(&path) || !s.connector_widgets.reading.insert(path.clone()) {
            continue;
        }
        s.dispatch(Action::ReadPanel(path));
    }
}

/// A reply, or a failure kept as one: a widget's read is not retried until the owner asks.
pub(crate) fn answer(s: &mut State, path: String, reply: Result<Value, String>) {
    // Refresh and polling share the same in-flight entry and cache key.
    let path = match path.strip_suffix(FRESH_PARAM) {
        Some(base) if route(base).1.starts_with("/connector-widgets/notion?q=") => base.to_owned(),
        _ => path,
    };
    // Not asked for since the backend last changed: a late reply from before.
    if !s.connector_widgets.reading.remove(&path) {
        return;
    }
    let (overview_slot, is_dev_overview) = {
        let (idx, base) = route(&path);
        (idx, base == DEV_OVERVIEW)
    };
    if s.connector_widgets.discarded.remove(&path) {
        if is_dev_overview {
            s.dev_overview[overview_slot].loading = false;
        }
        read(s);
        return;
    }
    let (reply, error_status): (Result<Value, String>, Option<u64>) = match reply {
        Ok(value)
            if value["_connector_error"] == true
                || (value["error"]
                    .as_str()
                    .is_some_and(|msg| !msg.trim().is_empty())
                    && (notion::writes(&path) || calendar::writes(&path))) =>
        {
            (
                Err(value["error"].as_str().unwrap_or("").to_owned()),
                value["status"].as_u64(),
            )
        }
        other => (other, None),
    };
    if is_dev_overview {
        let cache = &mut s.dev_overview[overview_slot];
        cache.loading = false;
        cache.fetched_at = Some(Instant::now());
        match reply {
            Ok(value) => {
                cache.data = Some(value);
                cache.error = None;
            }
            Err(error) => {
                cache.error = Some(error);
            }
        }
        return;
    }
    if notion::writes(&path) {
        return notion::wrote(s, &path, reply);
    }
    if calendar::writes(&path) {
        return calendar::wrote(s, &path, reply);
    }
    if pull::writes(&path) {
        return pull::wrote(s, &path, reply);
    }
    if pull::preview_reads(&path) {
        return pull::preview_answered(s, path, reply);
    }
    let cache_path = path;
    let (slot, base) = route(&cache_path);
    let app_i = widget_app_index(&cache_path, base);
    if let Some(app_i) = app_i {
        s.connector_widgets.read_at[app_i][slot] = Some(Instant::now());
    }
    let is_ok = reply.is_ok();
    // Rows from an earlier read: shown at once, and never as if they were read now.
    let stale = matches!(&reply, Ok(value) if value["stale"] == true);
    let value = reply.unwrap_or_else(|error| {
        let mut obj = serde_json::json!({ "error": error });
        if let Some(code) = error_status {
            obj["status"] = serde_json::json!(code);
        }
        obj
    });
    // Transient failures can keep the old rows. A directory or denied read cannot.
    if !is_ok
        && !cache_path.starts_with(TEAM_FEED)
        && base != REPOS
        && !matches!(error_status, Some(401 | 403))
        && s.panel_cache
            .get(&cache_path)
            .is_some_and(|old| old["error"].is_null())
    {
        if let Some(app_i) = app_i {
            s.connector_widgets.stale_error[app_i][slot] = Some(value);
        }
        return;
    }
    if is_ok && base.starts_with(NOTION) {
        notion::observe(s, slot, value["grant_id"].as_str());
    }
    if value["missing"] == true {
        return pull::missing(s, &cache_path);
    }
    if let Some(app_i) = app_i.filter(|_| !stale) {
        if is_ok {
            let now_local = chrono::Local::now();
            s.connector_widgets.synced_at[app_i][slot] =
                Some(now_local.format("%H:%M").to_string());
            s.connector_widgets.stale_error[app_i][slot] = None;
            if app_i == APP_CALENDAR {
                s.connector_widgets.calendar_date[slot] = Some(now_local.date_naive());
                if let Some(calendars) = value["calendars"].as_array().filter(|c| !c.is_empty()) {
                    s.connector_widgets.calendar_list[slot] = calendars.clone();
                }
            }
        } else {
            s.connector_widgets.stale_error[app_i][slot] = None;
        }
    }
    if cache_path == TEAM_FEED {
        if value["projects"].is_array() || matches!(error_status, Some(401 | 403)) {
            retain_team_pulls(s, |repo| team_project_visible(&value, repo));
        } else if s
            .connector_widgets
            .pull
            .as_ref()
            .is_some_and(|card| card.kind == "team-github")
        {
            // A failed refresh hides private data, but cannot establish which grant changed.
            dismiss_card_menu(s, pull::CARD);
            if s.panel.as_deref() == Some(pull::CARD) {
                pull::close(s);
            }
        }
        // Only a detail opened from the current feed can be shown or fetched again.
        let keep: HashSet<String> = pull::reading(s).into_iter().collect();
        discard_paths(s, |key| {
            key.starts_with("/team/")
                && (pull::reads(key) || pull::files_reads(key) || pull::preview_reads(key))
                && !keep.contains(key)
        });
    }
    let is_pull_detail = pull::reads(&cache_path);
    let new_directory = cache_path == REPOS && value.is_array();
    if stale {
        // Rows already on screen are no older than these.
        let shown = s.panel_cache.get(&cache_path);
        if shown.is_none_or(|old| !old["error"].is_null()) {
            s.panel_cache.insert(cache_path.clone(), value);
        }
        return reload(s, cache_path);
    }
    s.panel_cache.insert(cache_path, value);
    if new_directory {
        // A selection may have lost access while the previous PR request was in flight.
        let current = updates_path(s, "github");
        discard_paths(s, |path| {
            path.starts_with("/project-updates?") && Some(path) != current.as_deref()
        });
        read(s);
    } else if is_pull_detail && s.panel.as_deref() == Some(pull::CARD) {
        read(s);
    }
}

fn discard_paths(s: &mut State, matches: impl Fn(&str) -> bool) {
    s.panel_cache.retain(|path, _| !matches(path));
    s.connector_widgets.discarded.extend(
        s.connector_widgets
            .reading
            .iter()
            .filter(|path| matches(path))
            .cloned(),
    );
}

fn retain_team_pulls(s: &mut State, allowed: impl Fn(&str) -> bool) {
    let keep = |card: &pull::Pull| card.kind != "team-github" || allowed(&card.repo);
    let w = &mut s.connector_widgets;
    w.pull_drafts.retain(|(card, _)| keep(card));
    if w.pull.as_ref().is_some_and(|card| !keep(card)) {
        forget_panel(s, pull::CARD);
    }
}

fn forget_drafts(s: &mut State, kind: &str) {
    let w = &mut s.connector_widgets;
    let panel = match app(kind) {
        "github" => {
            w.pull_drafts.retain(|(card, _)| card.kind != kind);
            if w.pull.as_ref().is_none_or(|card| card.kind != kind) {
                return;
            }
            pull::CARD
        }
        "notion" => {
            let scope = slot(kind);
            w.notion_drafts.retain(|card| card.kind != kind);
            w.notion_grants[scope] = None;
            w.query[scope] = Default::default();
            w.searched[scope] = None;
            discard_paths(s, |path| {
                let (index, base) = route(path);
                index == scope && base.starts_with(NOTION)
            });
            if s.connector_widgets.notion.kind != kind {
                return;
            }
            s.connector_widgets.notion = Default::default();
            notion::CARD
        }
        "calendar" => {
            w.calendar_drafts.retain(|card| card.kind != kind);
            if w.calendar_card.kind != kind {
                return;
            }
            w.calendar_card = Default::default();
            calendar::CARD
        }
        _ => return,
    };
    forget_panel(s, panel);
}

fn forget_panel(s: &mut State, panel: &str) {
    dismiss_card_menu(s, panel);
    if panel == pull::CARD {
        pull::forget(s);
    } else if s.panel.as_deref() == Some(panel) {
        s.panel = None;
    }
}

fn dismiss_card_menu(s: &mut State, panel: &str) {
    if super::context_menu::shows(s, panel) {
        if s.panel.as_deref() == Some(super::context_menu::PANEL) {
            super::context_menu::close(s);
        }
        s.text_menu = None;
    }
}

pub(super) fn account_changed(s: &mut State, team_scope: bool, id: &str, next: Option<&Value>) {
    if let Some((kind, _, _)) = KINDS
        .into_iter()
        .find(|(k, _, _)| team(k) == team_scope && app(k) == id)
        && let Some(old) = connector(s, kind)
        && next.is_none_or(|new| {
            // Notion displays a tool count, which can change without a new sign-in.
            let replaced = if id == "notion"
                && (!new["grant_id"].is_null() || notion::grant(s, kind).is_some())
            {
                new["grant_id"].as_str() != notion::grant(s, kind)
            } else {
                new["account"] != old["account"]
            };
            replaced || new["status"] == "disconnected" && old["status"] != "disconnected"
        })
    {
        forget_drafts(s, kind);
    }
}

pub(crate) fn catalog_changed(s: &mut State, shared: bool, catalog: &Value) {
    let Some(rows) = catalog["connectors"].as_array() else {
        return;
    };
    for (kind, _, _) in KINDS {
        if team(kind) == shared {
            let id = app(kind);
            account_changed(s, shared, id, rows.iter().find(|row| row["id"] == id));
        }
    }
}

pub(crate) fn changed_accounts(s: &mut State, boot: &Value, team_changed: bool) {
    catalog_changed(s, false, boot);
    if team_changed {
        for (kind, _, _) in KINDS {
            if team(kind) {
                forget_drafts(s, kind);
            }
        }
    }
}

/// The same list arrives from normal polling and after a mailbox operation.
pub(crate) fn replace_islands(s: &mut State, islands: Vec<Value>) {
    fn access<'a>(items: &'a [Value], kind: &str) -> Option<(&'a Value, bool)> {
        items
            .iter()
            .find(|item| item["kind"] == kind)
            .map(|item| (&item["id"], read_only(item)))
    }
    for (kind, _, _) in KINDS {
        let previous = access(&s.islands, kind);
        if previous == access(&islands, kind) {
            continue;
        }
        if previous.is_some() {
            forget_drafts(s, kind);
        }
        if kind != "team-github" {
            continue;
        }
        s.connector_widgets.pr_cards[slot("team-github")].take();
        s.connector_widgets.repo_names[slot("team-github")].take();
        super::popout::end_menu(s, TEAM_MENU);
        discard_paths(s, |key| key.starts_with(TEAM_FEED));
        s.connector_widgets.read_at[APP_GITHUB][1] = None;
        s.connector_widgets.synced_at[APP_GITHUB][1] = None;
        s.connector_widgets.stale_error[APP_GITHUB][1] = None;
    }
    s.islands = islands;
}

pub(crate) fn saved_team_settings(s: &mut State, reply: Result<Value, String>) {
    if !s.hooks.session().is_team_admin(s) {
        return;
    }
    match reply {
        Ok(settings) => {
            if let Some(repos) = settings["repos"].as_array() {
                retain_team_pulls(s, |repo| {
                    repos
                        .iter()
                        .filter_map(Value::as_str)
                        .any(|name| name.eq_ignore_ascii_case(repo))
                });
            }
            discard_paths(s, |path| {
                path == TEAM_FEED
                    || path == TEAM_SETTINGS
                    || (path.starts_with("/team/")
                        && (pull::reads(path)
                            || pull::files_reads(path)
                            || pull::preview_reads(path)))
            });
            s.panel_cache.insert(TEAM_SETTINGS.into(), settings);
            read(s);
        }
        Err(error) => {
            s.error = Some(error);
        }
    }
}

/// Reads shown connector widgets again over what they show, without a loading state in between.
/// Each pane follows its own window's visibility. Returns how soon it wants to run again.
pub(crate) fn poll(s: &mut State, now: Instant, visible: bool) -> Option<Duration> {
    let shown = shown_kinds(s, visible);
    if !visible && shown.is_empty() {
        s.connector_widgets.in_view = Default::default();
        return None;
    }
    // Resolve the dock once across all six feeds.
    let mut next = KINDS
        .into_iter()
        .filter_map(|(kind, ..)| poll_one(s, kind, now, shown.contains(&kind), visible))
        .min();
    if s.developer {
        for kind in shown.into_iter().filter(|kind| app(kind) == "github") {
            let fetched = s.dev_overview[slot(kind)].fetched_at;
            let wait = match fetched {
                Some(at) if at + DEV_OVERVIEW_TTL > now => (at + DEV_OVERVIEW_TTL) - now,
                _ if sync_dev_overview(s, kind) => Duration::ZERO,
                _ => DEV_OVERVIEW_TTL,
            };
            next = Some(next.map_or(wait, |d| d.min(wait)));
        }
    }
    next
}

fn poll_one(
    s: &mut State,
    kind: &str,
    now: Instant,
    pane_open: bool,
    main_visible: bool,
) -> Option<Duration> {
    let app_i = app_index(kind);
    let slot = slot(kind);
    let card_open = match app_i {
        APP_GITHUB => s
            .connector_widgets
            .pull
            .as_ref()
            .is_some_and(|card| card.kind == kind),
        APP_CALENDAR => {
            s.panel.as_deref() == Some(calendar::CARD)
                && s.connector_widgets.calendar_card.kind == kind
        }
        _ => false,
    };
    let shown = main_visible && card_open || pane_open;
    let back = shown && !s.connector_widgets.in_view[app_i][slot];
    s.connector_widgets.in_view[app_i][slot] = shown;
    if !shown {
        return None;
    }
    let last_read = s.connector_widgets.read_at[app_i][slot]?;
    let (every, rollover_today) = match app_i {
        APP_GITHUB => (EVERY, None),
        APP_CALENDAR => {
            let today = chrono::Local::now().date_naive();
            let rollover = s.connector_widgets.calendar_date[slot]
                .is_some_and(|prev| prev != today)
                .then_some(today);
            (CALENDAR_EVERY, rollover)
        }
        _ => {
            if s.connector_widgets.searched[slot].is_some() {
                return None;
            }
            (NOTION_EVERY, None)
        }
    };
    let due = if rollover_today.is_some() {
        now
    } else {
        last_read + if back { BACK } else { every }
    };
    if due > now {
        return Some(due - now);
    }
    let path = match app_i {
        APP_GITHUB => updates_path(s, kind)?,
        APP_CALENDAR => calendar_path(s, kind),
        _ => notion_path(s, kind),
    };
    if s.ready && s.connector_widgets.reading.insert(path.clone()) {
        s.connector_widgets.read_at[app_i][slot] = Some(now);
        if let Some(today) = rollover_today {
            s.connector_widgets.calendar_date[slot] = Some(today);
            let cal_prefix = at(kind, CALENDAR);
            s.panel_cache.retain(|cached, _| {
                cached == &path
                    || !(cached == &cal_prefix
                        || cached
                            .strip_prefix(&cal_prefix)
                            .is_some_and(|rest| rest.starts_with('?')))
            });
        }
        s.dispatch(Action::ReadPanel(path));
        if app_i == APP_CALENDAR
            && let Some(current) = live_week(s, kind)
            && s.connector_widgets.reading.insert(current.clone())
        {
            s.dispatch(Action::ReadPanel(current));
        }
        // The action goes out with the next frame.
        return Some(Duration::ZERO);
    }
    Some(every)
}

pub(super) fn refresh_feed(s: &mut State, kind: &str) {
    if let Some(feed) = updates_path(s, kind) {
        s.panel_cache.remove(&feed);
    }
    read(s);
}

fn refresh(s: &mut State, kind: &str) {
    let prefix = match app(kind) {
        "github" => "/project-updates",
        "calendar" => CALENDAR,
        _ => NOTION,
    };
    let app_i = app_index(kind);
    let idx = slot(kind);
    if app_i == APP_GITHUB {
        s.dev_overview[idx].fetched_at = None;
    }
    s.connector_widgets.stale_error[app_i][idx] = None;
    let prefix = at(kind, prefix);
    s.panel_cache.retain(|path, _| !path.starts_with(&prefix));
    read(s);
}

/// One in-place reload per path. Keep successful content usable while waiting.
fn reload(s: &mut State, path: String) {
    if s.panel_cache
        .get(&path)
        .is_some_and(|v| v["error"].is_string())
    {
        s.panel_cache.remove(&path);
    }
    if s.ready && s.connector_widgets.reading.insert(path.clone()) {
        // Only an explicit Notion reload bypasses the server cache. The pending
        // read and the displayed rows share the normal, scope-specific key.
        let request = if route(&path).1.starts_with("/connector-widgets/notion?q=") {
            format!("{path}{FRESH_PARAM}")
        } else {
            path
        };
        s.dispatch(Action::ReadPanel(request));
    }
}

pub(super) fn manual_refresh(s: &mut State, kind: &str) {
    let idx = slot(kind);
    if app(kind) == "github" {
        s.dev_overview[idx].fetched_at = None;
    } else if !shown_kinds(s, crate::desktop::shown()).contains(&kind) {
        refresh(s, kind);
        return;
    }
    let feeds = paths(s, kind);
    if app(kind) != "github" {
        let prefix = at(
            kind,
            if app(kind) == "notion" {
                NOTION
            } else {
                CALENDAR
            },
        );
        s.panel_cache
            .retain(|path, _| !path.starts_with(&prefix) || feeds.contains(path));
    }
    s.connector_widgets.stale_error[app_index(kind)][idx] = None;
    for path in feeds {
        reload(s, path);
    }
    read(s);
}

/// A reply's words are in the language it was read in, and a PR's labels are told apart by
/// those words: after a change of language every widget is read again.
pub(crate) fn reread(s: &mut State) {
    for (kind, ..) in KINDS {
        refresh(s, kind);
    }
}

/// The header key that reads the widget again.
pub(super) fn refresh_key(s: &State, k: &Kit, id: &str, kind: &'static str) -> El {
    icon_button_off(
        format!("island-refresh-{id}"),
        tr("刷新"),
        &icons::REFRESH,
        super::island_dock::key_size(s, id),
        k,
        !s.ready,
        move |s| manual_refresh(s, kind),
    )
}

pub(super) fn body(
    s: &State,
    k: &Kit,
    id: &str,
    kind: &'static str,
    [width, height]: [f32; 2],
) -> El {
    let (tools, content) = match app(kind) {
        "github" => github(s, k, id, kind, width),
        "calendar" => calendar(s, k, id, kind),
        _ => notion(s, k, id, kind),
    };
    let scroll = |content: El| {
        super::parts::scrollbar(
            k,
            crate::theme::ring_room(
                col()
                    .key("connector-widget")
                    .grow(1.0)
                    .min_h(0.0)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .child(content.w_full().gap(10.0)),
            )
            .mr(-super::parts::SCROLL_ROOM),
        )
    };
    let Some(tools) = tools else {
        return scroll(content);
    };
    // Leave at least a row below the controls, even when panes are stacked. GitHub
    // has two rows of controls. In a short pane everything can scroll out of the way.
    let minimum = if app(kind) == "github" { 210.0 } else { 166.0 };
    let page = col()
        .w_full()
        .gap(8.0)
        .child(super::island_dock::glance::toolbar(s, id, tools));
    if height < minimum {
        scroll(page.child(content))
    } else {
        let list = scroll(content);
        let list = if app(kind) == "github" {
            super::island_dock::glance::list_arrival(s, id, list)
        } else {
            list
        };
        page.grow(1.0).min_h(0.0).child(list)
    }
}

/// The widget's data as the parts a Bot's widget is built from (`widget::parts`): the same
/// cards and rows, each card carried into the chat by dragging it there. With no card to show
/// the pane says `none` in a line, so no app's widget is ever a blank pane.
fn parts(s: &State, k: &Kit, id: &str, mut cards: Vec<Value>, none: &str) -> El {
    if cards.is_empty() {
        cards.push(json!({"t": "empty", "p": {"value": tr(none)}}));
    }
    let stack = with_children(json!({"t": "stack"}), cards);
    super::widget::parts(s, k, id, &stack)
}

// Move the completed rows into their parent. json! would serialize the entire subtree again.
fn with_children(mut node: Value, children: Vec<Value>) -> Value {
    node["c"] = Value::Array(children);
    node
}

/// A row of an app's widget was pressed: a PR, Notion page, or Calendar event opens in its card
/// here. False for any other row, which then opens its address.
pub(crate) fn open(s: &mut State, id: &str, row: &Value) -> bool {
    if pull::open(s, id, &row["pull"]) {
        return true;
    }
    if row["notion"]
        .as_str()
        .is_some_and(|url| notion::open(s, id, url))
    {
        return true;
    }
    if row["calendar_event"].is_object() {
        let widget_kind = row["calendar_kind"]
            .as_str()
            .and_then(|k| KINDS.iter().map(|(kind, ..)| *kind).find(|kind| *kind == k))
            .or_else(|| {
                s.islands
                    .iter()
                    .find(|item| item["id"] == id)
                    .and_then(kind)
                    .filter(|k| app(k) == "calendar")
            });
        if let Some(kind) = widget_kind {
            calendar::open(s, kind, &row["calendar_event"]);
            return true;
        }
    }
    false
}

/// An answer can refer to a connected repository without creating a sidebar widget.
/// Shared feeds must still go through the member's own list of visible repositories.
pub(super) fn open_reply_pull(s: &mut State, kind: &'static str, repo: &str, number: u64) -> bool {
    let item = s
        .islands
        .iter()
        .find(|i| i["kind"] == kind && visible(s, i));
    let shared = item.is_some_and(read_only);
    if !shared {
        if !s.developer || (team(kind) && !s.hooks.session().is_team_admin(s)) {
            return false;
        }
        match connector(s, kind) {
            Some(c) if c["policy"] == "closed" || c["status"] != "connected" => return false,
            None if item.is_none() => return false,
            _ => {}
        }
    }
    pull::open_reference(
        s,
        kind,
        &format!("https://github.com/{repo}/pull/{number}"),
        shared,
    )
}

/// Resolve only within the source connector, using the same access checks as a widget
/// press. In particular, a team link never falls through to the personal connector.
pub(super) fn open_reference(s: &mut State, card: &crate::composition::WidgetCard) -> bool {
    let Some(item) = s
        .islands
        .iter()
        .find(|item| item["kind"] == card.kind && visible(s, item))
    else {
        return false;
    };
    let (Some(kind), Some(id)) = (kind(item), item["id"].as_str().map(str::to_owned)) else {
        return false;
    };
    match app(kind) {
        "github" => pull::open_reference(s, kind, &card.target, read_only(item)),
        "notion" => {
            // A different search may have replaced the sidebar. The page endpoint
            // validates the page ID and reads it through this connector, never a browser.
            let page = url::Url::parse(&card.target).is_ok_and(|url| {
                url.scheme() == "https"
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.port().is_none()
                    && url.host_str().is_some_and(|host| {
                        host == "notion.so"
                            || host.ends_with(".notion.so")
                            || host.ends_with(".notion.com")
                    })
            });
            page && notion::open(s, &id, &card.target)
        }
        "calendar" => {
            let event = s
                .panel_cache
                .get(&calendar_path(s, kind))
                .and_then(|v| v["events"].as_array())
                .and_then(|events| {
                    let mut matching = events.iter().filter(|event| event["url"] == card.target);
                    let event = matching.next()?;
                    matching.next().is_none().then_some(event)
                })
                .cloned();
            if let Some(event) = event {
                calendar::open(s, kind, &event);
                return true;
            }
            false
        }
        _ => false,
    }
}

fn row_of(title: &str, meta: &str, open: Option<&str>) -> Value {
    json!({"t": "row", "p": {"title": title, "meta": meta, "open": open.unwrap_or("")}})
}

fn needs_reauth(value: &Value) -> bool {
    match value["status"].as_u64() {
        Some(401) => true,
        Some(403) | None => value["error"]
            .as_str()
            .is_some_and(notice::connector_auth_error),
        _ => false,
    }
}

fn retry_button(s: &State, k: &Kit, key: &str, kind: &'static str) -> El {
    super::panels::beside_chat(
        s,
        k,
        rune_kit::ButtonVariant::Neutral,
        &format!("{key}-{kind}"),
        "重试",
        !s.ready,
        move |s| manual_refresh(s, kind),
    )
}

fn reconnect_button(s: &State, k: &Kit, value: &Value, kind: &'static str) -> Option<El> {
    use super::panels::connections;
    (needs_reauth(value) && connections::can_reconnect(s, team(kind))).then(|| {
        super::panels::beside_chat(
            s,
            k,
            rune_kit::ButtonVariant::Submit,
            &format!("connector-reconnect-{kind}"),
            "重新连接",
            !s.ready || s.busy,
            move |s| connections::reconnect(s, team(kind), Some(app(kind))),
        )
    })
}

/// What a read stands at: nothing yet, a failure with recovery buttons, or the reply.
fn reply<'a>(s: &'a State, k: &Kit, path: &str, kind: &'static str) -> Result<&'a Value, Box<El>> {
    match s.panel_cache.get(path) {
        None => Err(Box::new(super::loading(k).key("connector-reading"))),
        Some(value) => match value["error"].as_str() {
            Some(error) => {
                let mut actions = row()
                    .w_full()
                    .gap(6.0)
                    .center_y()
                    .flex_wrap()
                    .child(retry_button(s, k, "connector-retry", kind));
                if let Some(action) = reconnect_button(s, k, value, kind) {
                    actions = actions.child(action);
                }
                Err(Box::new(
                    col()
                        .w_full()
                        .gap(6.0)
                        .child(notice::danger(k, error))
                        .child(actions),
                ))
            }
            None => Ok(value),
        },
    }
}

pub(super) fn refresh_error<'a>(s: &'a State, kind: &str) -> Option<&'a Value> {
    s.connector_widgets.stale_error[app_index(kind)][slot(kind)].as_ref()
}

fn stale_banner(s: &State, k: &Kit, kind: &'static str) -> Option<El> {
    let error = refresh_error(s, kind)?;
    Some(
        row()
            .key(format!("connector-stale-{kind}"))
            .w_full()
            .gap(6.0)
            .px(8.0)
            .py(4.0)
            .center_y()
            .flex_wrap()
            .radius(crate::theme::radius::MD)
            .fill(crate::theme::tint(k))
            .role("status")
            .child(
                rune::icon(&icons::CIRCLE_ALERT, 14.0)
                    .color(k.c.warning.fg)
                    .a11y_hidden(),
            )
            .child(
                text(tr("更新失败，显示缓存数据"))
                    .font(font(k, 12.0, 400.0))
                    .color(k.c.warning.fg)
                    .wrap_anywhere()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(retry_button(s, k, "connector-stale-retry", kind))
            .children(reconnect_button(s, k, error, kind)),
    )
}

fn synced_footer(s: &State, k: &Kit, kind: &str) -> Option<El> {
    let app_i = app_index(kind);
    let idx = slot(kind);
    if s.connector_widgets.stale_error[app_i][idx].is_some() {
        return None;
    }
    let ts = s.connector_widgets.synced_at[app_i][idx].as_deref()?;
    Some(
        row()
            .key(format!("connector-synced-{kind}"))
            .w_full()
            .justify_end()
            .px(4.0)
            .child(
                text(genmubot_client_core::i18n::t("更新于 {0}", &[ts]))
                    .font(font(k, 12.0, 400.0))
                    .color(k.c.text_faint),
            ),
    )
}

/// A repository bookmark narrows the visible feed. It never changes the list
/// selected by the owner, or expands the repositories a member can see.
pub(super) fn has_project(s: &State, kind: &str, repo: &str) -> bool {
    match kind {
        "team-github" => s
            .panel_cache
            .get(TEAM_FEED)
            .is_some_and(|feed| team_project_visible(feed, repo)),
        "github" => chosen(s, kind, &repositories(s, kind))
            .iter()
            .any(|r| r == repo),
        _ => false,
    }
}

/// An empty name stands for every repository, here and in [`visit_cards`].
pub(super) fn focus_project(s: &mut State, id: &str, repo: String) {
    if let Some(kind) = s.islands.iter().find(|v| v["id"] == id).and_then(kind)
        && (repo.is_empty() || has_project(s, kind, &repo))
    {
        let idx = slot(kind);
        s.connector_widgets.pr_query[idx] = rune::TextEdit::new(&repo);
        s.connector_widgets.pr_filter[idx] = PrFilter::All;
    }
}

/// The widget is narrowed to this repository, as [`focus_project`] leaves it.
pub(super) fn lists_project(s: &State, id: &str, repo: &str) -> bool {
    super::island_dock::island(s, id)
        .and_then(kind)
        .map(slot)
        .is_some_and(|idx| {
            let widgets = &s.connector_widgets;
            widgets.pr_filter[idx] == PrFilter::All
                && widgets.pr_query[idx].text.trim().eq_ignore_ascii_case(repo)
        })
}

/// Every card the widget shows now, for carrying the whole widget into the chat.
pub(super) fn cards(s: &State, kind: &str) -> Vec<Value> {
    let mut cards = Vec::new();
    visit_cards(s, kind, None, usize::MAX, |card| {
        cards.push(card.clone());
        true
    });
    cards
}

/// Whether the whole widget has anything to carry.
pub(super) fn quotable(s: &State, kind: &str) -> bool {
    let mut any = false;
    visit_cards(s, kind, None, 1, |_| {
        any = true;
        false
    });
    any
}

/// A small preview borrows the same per-revision PR tree as the full widget.
/// A saved repository can be narrower than the current search or filter.
pub(super) fn visit_cards(
    s: &State,
    kind: &str,
    repo: Option<&str>,
    limit: usize,
    mut visit: impl FnMut(&Value) -> bool,
) {
    let other = match app(kind) {
        "github" => {
            let (path, picked) = if team(kind) {
                (TEAM_FEED.to_owned(), Vec::new())
            } else {
                let picked = chosen(s, kind, &repositories(s, kind));
                let Some(path) = personal_updates_path(s, &picked) else {
                    return;
                };
                (path, picked)
            };
            let Some(value) = s.panel_cache.get(&path) else {
                return;
            };
            if let Some(repo) = repo {
                for found in value.list("projects") {
                    let name = found["repo"].as_str().unwrap_or_default();
                    if (repo.is_empty() || name == repo)
                        && has_project(s, kind, name)
                        && let Some(card) =
                            project(found, &[name.to_owned()], PrFilter::All, "", limit)
                        && !visit(&card)
                    {
                        break;
                    }
                }
            } else {
                let feed = project_stack(s, slot(kind), &path, &picked, value);
                for card in feed.stack.list("c") {
                    if !visit(card) {
                        break;
                    }
                }
            }
            return;
        }
        "calendar" => s
            .panel_cache
            .get(&calendar_path(s, kind))
            .map(|v| day_cards(v, kind)),
        _ => s.panel_cache.get(&notion_path(s, kind)).map(page_cards),
    };
    for card in other.as_deref().unwrap_or_default() {
        if !visit(card) {
            break;
        }
    }
}

/// Dropping the whole widget on the chat quotes what it shows, as a card dragged there does.
pub(super) fn quote(s: &mut State, id: &str) {
    let Some(item) = s.islands.iter().find(|item| item["id"] == id) else {
        return;
    };
    let (Some(kind), Some(name)) = (kind(item), name(item)) else {
        return;
    };
    let text = cards(s, kind)
        .iter()
        .map(super::widget::markdown)
        .collect::<Vec<_>>()
        .join("\n\n");
    let card = super::source_card::summary(
        kind,
        &name,
        text.lines().next().unwrap_or("").trim_matches('*'),
    );
    super::widget::stage_card(s, &name, &text, Some(card));
}

/// The GitHub widget whose repository menu is open: the team one's while `TEAM_MENU` is.
fn menu_kind(s: &State) -> &'static str {
    if s.panel.as_deref() == Some(TEAM_MENU) {
        "team-github"
    } else {
        "github"
    }
}

/// The GitHub widget's key: the island it belongs to, where the repository menu hangs.
pub(super) fn menu_widget(s: &State) -> Option<&str> {
    let kind = menu_kind(s);
    let widget = s.islands.iter().find(|item| item["kind"] == kind)?;
    widget["id"].as_str()
}

pub(super) fn menu_anchor(s: &State) -> Option<String> {
    menu_widget(s).map(super::island_dock::more_anchor)
}

pub(super) fn open_menu(s: &mut State, kind: &str) {
    if team(kind) && !s.hooks.session().is_team_admin(s) {
        return;
    }
    s.menu_at = None;
    s.repositories.pr_preview = None;
    s.connector_widgets.repo_query = rune::TextEdit::new("");
    s.panel = Some(if team(kind) { TEAM_MENU } else { MENU }.into());
    if team(kind) {
        reload(s, TEAM_SETTINGS.to_owned());
        reload(s, at(kind, REPOS));
    } else {
        read_bot_repositories(s, false);
    }
}

/// Every authorized repository, the chosen ones ticked. A press outside closes the picker.
pub(super) fn menu(s: &State, k: &Kit) -> Option<super::menu::Menu> {
    let kind = menu_kind(s);
    if team(kind) && !s.hooks.session().is_team_admin(s) {
        return None;
    }
    let names = repositories(s, kind);
    // Keep the picker steady while filtering or selecting. Reserve room for the checkmark
    // and measure one candidate, even for a directory with thousands of entries.
    let narrow = super::island_dock::narrow(s);
    let width = if narrow {
        (super::island_dock::window_width(s) - 16.0).max(156.0)
    } else {
        let longest = names.iter().max_by_key(|name| name.len());
        let label = longest.map_or(0.0, |name| {
            rune::text::measure(name, &[], font(k, 13.0, 500.0), None).0
        });
        (label + 48.0).ceil().clamp(208.0, 320.0)
    };
    let row_width = width - 8.0;
    let inner = row_width - 16.0;
    let mut list = super::menu::Menu::new(width).compact().sheet(narrow);
    if names.is_empty() {
        let repos_path = at(kind, REPOS);
        let face = font(k, 12.0, 400.0);
        if let Some(error) = s
            .panel_cache
            .get(&repos_path)
            .and_then(|v| v["error"].as_str())
            .or_else(|| {
                team(kind)
                    .then(|| {
                        s.panel_cache
                            .get(TEAM_SETTINGS)
                            .and_then(|v| v["error"].as_str())
                    })
                    .flatten()
            })
        {
            let msg = t_server(error);
            let (_, h) = rune::text::measure(&msg, &[], face, Some(inner));
            list = list.raw(
                col()
                    .key("github-repos-failed")
                    .w_full()
                    .px(8.0)
                    .py(6.0)
                    .gap(6.0)
                    .child(
                        text(msg)
                            .font(face)
                            .color(crate::theme::danger(k))
                            .wrap_anywhere(),
                    )
                    .child(row().child(super::panels::small_action(
                        k,
                        "github-repo-menu-retry",
                        "重试",
                        !s.ready,
                        move |s| open_menu(s, kind),
                    ))),
                row_width,
                h + 44.0,
            );
        } else if s.panel_cache.contains_key(&repos_path) {
            let msg = if s.panel_cache.get(&repos_path).is_some_and(Value::is_array) {
                tr("还没有已授权的 GitHub 仓库。")
            } else {
                tr("无法读取仓库。")
            };
            let (_, h) = rune::text::measure(&msg, &[], face, Some(inner));
            list = list.raw(
                row()
                    .key("github-repos-empty")
                    .w_full()
                    .px(8.0)
                    .py(6.0)
                    .center_y()
                    .child(text(msg).font(face).color(k.c.text_muted).wrap_anywhere()),
                row_width,
                h + 12.0,
            );
        } else {
            list = list.raw(
                super::loading(k).key("github-repos-loading"),
                row_width,
                78.0,
            );
        }
        return Some(list);
    }
    let picked = chosen(s, kind, &names);
    let count = genmubot_client_core::i18n::t(
        "仓库 {0}/{1}",
        &[&picked.len().to_string(), &LIMIT.to_string()],
    );
    let face = font(k, 12.0, 500.0);
    let shown = s
        .repositories
        .pr_preview
        .or_else(|| {
            if team(kind) {
                s.panel_cache
                    .get(TEAM_SETTINGS)
                    .and_then(|settings| settings["count"].as_u64())
                    .and_then(|count| u8::try_from(count).ok())
            } else {
                s.repositories.pr_count
            }
        })
        .unwrap_or(PULLS);
    // Any count from 1 to 100, a point at every ten. Dragging moves the key; letting go reads.
    let slider = super::parts::Slider {
        key: "repository-pr-count".into(),
        label: tr("每个仓库的 PR"),
        value: f32::from(shown),
        min: 1.0,
        max: f32::from(PULLS),
        step: 1.0,
        width: inner,
        value_text: shown.to_string(),
        ticks: Some(10.0),
        disabled: !s.ready || s.busy || (team(kind) && !team_settings_ready(s)),
    }
    .build(
        k,
        |s: &mut State, count| s.repositories.pr_preview = Some(count.round() as u8),
        move |s: &mut State, count| {
            s.repositories.pr_preview = None;
            let count = count.round() as u8;
            if team(kind) {
                save_team_settings(s, json!({"count":count}));
            } else {
                s.repositories.pr_count = Some(count);
                read(s);
            }
        },
    );
    list = list
        .raw(
            col()
                .key("github-repos-settings")
                .w_full()
                .px(8.0)
                .child(super::panels::heading(
                    k,
                    "每个仓库的 PR",
                    Some(shown.to_string()),
                ))
                .child(slider),
            row_width,
            48.0,
        )
        .raw(
            row()
                .key("github-repos-count")
                .w_full()
                .px(8.0)
                .center_y()
                .gap(8.0)
                .child(text(count).font(face).color(k.c.text_muted).max_lines(1))
                .child(el().grow(1.0).h(1.0).fill(crate::theme::separator(k))),
            row_width,
            20.0,
        );
    if names.len() > 6 {
        list = list.raw(
            row()
                .key("github-repos-filter")
                .w_full()
                .px(4.0)
                .py(2.0)
                .child(
                    crate::theme::search(
                        k,
                        TextInput::new(&s.connector_widgets.repo_query)
                            .label(tr("搜索仓库"))
                            .placeholder(tr("搜索仓库"))
                            .on_edit(|s: &mut State| &mut s.connector_widgets.repo_query)
                            .on_key(|s: &mut State, event, _| {
                                crate::theme::escape_clears(
                                    &mut s.connector_widgets.repo_query,
                                    event,
                                )
                            }),
                        s.connector_widgets.repo_query.focused,
                    )
                    .key("github-repo-menu-search")
                    .w_full(),
                ),
            row_width,
            36.0,
        );
    }
    let query = s
        .connector_widgets
        .repo_query
        .text
        .trim()
        .to_ascii_lowercase();
    let names = if query.is_empty() {
        names
    } else {
        names
            .iter()
            .filter(|name| name.to_ascii_lowercase().contains(&query))
            .cloned()
            .collect()
    };
    let pending = team(kind) && (s.busy || !team_settings_ready(s));
    let selection = move |picked: &[String], name: &String| {
        let checked = picked.contains(name);
        (checked, pending || (!checked && picked.len() >= LIMIT))
    };
    if names.len() > 32 {
        let (row_height, gap) = list.row_metrics();
        let height = (row_height + gap) * names.len() as f32 - gap;
        // virtual_rows_version covers keys only. A region can keep the mounted rows too:
        // both lazy closures depend only on the directory and the inputs below.
        let keys_version = (
            s.backend_session,
            kind,
            s.panel_cache.revision(&at(kind, REPOS)),
            &query,
        );
        let version = (
            keys_version,
            &picked,
            pending,
            row_height.to_bits(),
            gap.to_bits(),
            k.dark,
            &k.c,
            &k.ty,
        );
        let rows = rune::region_with("github-repository-list", version, || {
            let picked = picked.clone();
            let kit = k.clone();
            let keys = names.clone();
            super::virtual_column()
                .w_full()
                // Match Menu::build's raw entry height so the region root stays unchanged.
                .h(height)
                .gap(gap)
                .virtual_rows(
                    names.len(),
                    row_height,
                    move |_: &State, i| format!("repository-{}", keys[i]).into(),
                    move |_: &State, i| {
                        let name = &names[i];
                        let (checked, disabled) = selection(&picked, name);
                        let line = super::menu::line(
                            &kit,
                            format!("repository-{name}"),
                            name.clone(),
                            None,
                            None,
                            false,
                            Some(checked),
                            false,
                        )
                        .min_h(row_height);
                        if disabled {
                            super::menu::disabled_line(line)
                        } else {
                            let repo = name.clone();
                            line.on_press(move |s: &mut State| toggle(s, kind, &repo))
                        }
                    },
                )
                .virtual_rows_version(keys_version)
        });
        list = list.raw(rows, row_width, height);
    } else if names.is_empty() {
        list = list.raw(
            row()
                .key("github-repos-no-match")
                .px(8.0)
                .center_y()
                .child(text(tr("没有找到")).font(face).color(k.c.text_muted)),
            row_width,
            24.0,
        );
    } else {
        for name in names.iter() {
            let (checked, disabled) = selection(&picked, name);
            let repo = name.clone();
            list = list
                .item(format!("repository-{name}"), name, move |s| {
                    toggle(s, kind, &repo)
                })
                .checked(checked)
                .disabled(disabled);
        }
    }
    Some(list)
}

fn choose_repos(s: &State, k: &Kit, kind: &'static str) -> El {
    crate::theme::Button::new(tr("选择仓库"))
        .control_size(rune_kit::ControlSize::Small)
        .variant(rune_kit::ButtonVariant::Neutral)
        .disabled(!s.ready)
        .on_press(move |s: &mut State| open_menu(s, kind))
        .build_beside_chat(s, k)
        .key("choose-repositories")
        .help(tr("选择要关注的 GitHub 仓库"))
        .w_full()
}

fn pr_filter_chips(s: &State, k: &Kit, width: f32, kind: &'static str) -> El {
    let slot = slot(kind);
    let current = s.connector_widgets.pr_filter[slot];
    let tail = if team(kind) { "-team" } else { "" };
    let strip_key = format!("github-pr-filter{tail}");
    let iconic = width < 290.0 + (s.font_size - 14.0).max(0.0) * 10.0;
    let mut strip = super::tabs::choices(k, &strip_key, "筛选 PR");
    for (filter, key_part, glyph) in [
        (PrFilter::All, "all", &icons::GRID2_X2),
        (PrFilter::Merged, "merged", &icons::CHECK),
        (PrFilter::Open, "open", &icons::GIT_BRANCH),
        (PrFilter::Draft, "draft", &super::panels::icons::PENCIL),
        (PrFilter::Closed, "closed", &icons::X),
    ] {
        strip = strip.child(super::tabs::named(
            s,
            k,
            &strip_key,
            &format!("github-pr-filter-{key_part}{tail}"),
            &tr(filter.state().unwrap_or("全部")),
            glyph,
            iconic,
            current == filter,
            false,
            move |s: &mut State| s.connector_widgets.pr_filter[slot] = filter,
        ));
    }
    row()
        .key("github-pr-filter-row")
        .w_full()
        .child(strip.shrink().min_w(0.0).scroll_x())
}

fn dev_overview_status_dot(k: &Kit, status: &str) -> Color {
    match status {
        "running" => crate::theme::status(k.dark, crate::theme::Kind::Success).fill,
        "waiting_approval" => k.c.warning.fg,
        "failed" => crate::theme::danger(k),
        _ => k.c.text_muted.alpha(0.55),
    }
}

/// How long a working Bot's PR holds the row's right end before the next slides up into its
/// place, and how long the slide takes.
const PR_HOLD: f32 = 3.0;
const PR_SLIDE: f32 = 0.35;
/// The most PRs a row takes turns showing.
const PR_TURNS: usize = 8;
/// The box a Bot's status mark stands in at the start of its row.
const MARK: f32 = 14.0;

/// The PRs a Bot is working on (`prs`), else the one it worked on last (`pr`): repository,
/// number and address.
fn bot_prs(bot: &Value) -> Vec<(&str, u64, String)> {
    let list: Vec<&Value> = match bot["prs"].as_array() {
        Some(prs) if !prs.is_empty() => prs.iter().collect(),
        _ => vec![&bot["pr"]],
    };
    list.into_iter()
        .filter_map(|pr| {
            let number = pr["number"].as_u64().filter(|&n| n > 0)?;
            let repo = pr["repo"].as_str().unwrap_or("");
            let url = pr.str_nonempty("url").map(str::to_owned).or_else(|| {
                (!repo.is_empty()).then(|| format!("https://github.com/{repo}/pull/{number}"))
            })?;
            Some((repo, number, url))
        })
        .take(PR_TURNS)
        .collect()
}

/// Where the column of `n` PRs (and the first again at the bottom) stands through one turn, as
/// a share of the whole slide: each holds still, then slides up into the next's place.
fn pr_turns(n: usize) -> &'static [[f32; 2]] {
    static STOPS: std::sync::OnceLock<Vec<Vec<[f32; 2]>>> = std::sync::OnceLock::new();
    &STOPS.get_or_init(|| {
        (0..=PR_TURNS)
            .map(|n| {
                let n = n.max(1) as f32;
                let slide = PR_SLIDE / (PR_HOLD + PR_SLIDE) / n;
                let mut stops = vec![[0.0, 0.0]];
                for i in 0..n as usize {
                    let (at, next) = (i as f32 / n, (i + 1) as f32 / n);
                    stops.push([next - slide, at]);
                    stops.push([next, next]);
                }
                stops
            })
            .collect()
    })[n]
}

fn dev_overview_strip(s: &State, k: &Kit, id: &str, kind: &'static str) -> Option<El> {
    if !s.developer {
        return None;
    }
    let overview = s.dev_overview[slot(kind)].data.as_ref()?;
    let bots = overview["bots"].as_array().filter(|b| !b.is_empty())?;
    let tail = if team(kind) { "-team" } else { "" };

    let dot = |color: Color| {
        el().size(6.0, 6.0)
            .radius(crate::theme::radius::PILL)
            .fill(color)
            .a11y_hidden()
    };

    // Inset the 4pt highlights by 4pt inside the 8pt card. The folded card stays 40pt tall.
    let (folded, flip) = folding(s, id, "bot-status");
    let header = conversation::goes_on_typing(s, row())
        .key(format!("dev-overview-fold{tail}"))
        .role("button")
        .label(tr("Bot 状态"))
        .expanded(!folded)
        .focusable(true)
        .focus_halo(k, crate::theme::radius::XS)
        .hover(crate::theme::hover_fill(k))
        .cursor(rune::Cursor::Pointer)
        .w_full()
        .min_w(0.0)
        .min_h(32.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .child(
            text(tr("Bot 状态"))
                .font(font(k, 12.0, 600.0))
                .color(k.c.text_weak)
                .max_lines(1)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(crate::view::disclosure_chevron(k, !folded))
        .on_press(flip);

    let mut strip = col()
        .key(format!("dev-overview-strip{tail}"))
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .padding(4.0)
        .radius(crate::theme::radius::MD)
        .fill(crate::theme::face_fill(k))
        .border(1.0, k.c.border_muted)
        .child(header);
    if folded {
        return Some(strip);
    }

    let detached = !s.fixture && super::island_dock::detached(s, id);
    let pr_chip = |bot_id: &str, repo: &str, number: u64, url: String, again: bool| {
        let caption = format!("#{number}");
        let chip = row()
            .key(format!(
                "dev-overview-pr-{bot_id}-{number}{}{tail}",
                if again { "-again" } else { "" }
            ))
            .role("button")
            .label(format!("{repo} {caption}"))
            .focusable(!again)
            .focus_halo(k, crate::theme::radius::PILL)
            .hover(crate::theme::hover_fill(k))
            .cursor(rune::Cursor::Pointer)
            .h(24.0)
            .px(6.0)
            .center_y()
            .radius(crate::theme::radius::PILL)
            .fill(k.c.text_base.alpha(0.05))
            .child(
                text(caption)
                    .font(crate::theme::tnum(font(k, 12.0, 500.0)))
                    .color(k.c.text_accent)
                    .max_lines(1),
            )
            .on_press(move |s: &mut State| {
                let open_in_card =
                    !s.connector_widgets.no_card[slot(kind)] && pull::open_link_with(s, &url, kind);
                if !open_in_card {
                    s.dispatch(Action::OpenUrl(url.clone()));
                }
            });
        // The first PR again under the last, so the turn comes round without a jump.
        if again { chip.a11y_hidden() } else { chip }
    };

    for bot in bots {
        let Some(bot_id) = bot.str_nonempty("bot_id") else {
            continue;
        };
        let name = bot.str_nonempty("name").unwrap_or(bot_id);
        let status = bot["status"].as_str().unwrap_or("idle");
        let working = status == "running";
        let thread_id = bot.str_nonempty("thread_id").map(str::to_owned);
        let jump_id = bot_id.to_owned();
        let jump_thread = thread_id.clone();

        // A working Bot turns its spokes where the others show a dot, both in the same box.
        let mark = if working {
            super::parts::activity(k, MARK).key(format!("dev-overview-working-{bot_id}{tail}"))
        } else {
            el().size(MARK, MARK)
                .center()
                .child(dot(dev_overview_status_dot(k, status)))
        };
        let mut bot_btn = row()
            .key(format!("dev-overview-bot-{bot_id}{tail}"))
            .role("button")
            .label(if working {
                format!("{name} {}", tr("工作中"))
            } else {
                name.to_owned()
            })
            .focusable(true)
            .focus_halo(k, crate::theme::radius::XS)
            .hover(crate::theme::hover_fill(k))
            .cursor(rune::Cursor::Pointer)
            .grow(1.0)
            .min_w(0.0)
            .min_h(24.0)
            .px(10.0)
            .gap(6.0)
            .center_y()
            .child(mark)
            .child(
                text(name)
                    .font(font(k, 12.0, 500.0))
                    .color(k.c.text_base)
                    .max_lines(1)
                    .truncate(),
            );
        bot_btn = bot_btn.on_press(move |s: &mut State, tx: &mut rune::Tx| {
            s.select_bot_and_thread(&jump_id, jump_thread.as_deref());
            conversation::type_next(s, tx);
            if detached {
                crate::desktop::return_to_window();
            }
        });

        let mut line = row().w_full().min_w(0.0).gap(4.0).center_y().child(bot_btn);
        let prs = bot_prs(bot);
        match prs.len() {
            0 => {}
            1 => {
                let (repo, number, url) = prs[0].clone();
                line = line.child(pr_chip(bot_id, repo, number, url, false));
            }
            // Reduced motion: every PR side by side instead of taking turns.
            _ if s.motion.reduced_motion() => {
                for (repo, number, url) in prs {
                    line = line.child(pr_chip(bot_id, repo, number, url, false));
                }
            }
            n => {
                let (repo, number, url) = prs[0].clone();
                let mut column = col();
                for (repo, number, url) in prs {
                    column = column.child(pr_chip(bot_id, repo, number, url, false));
                }
                column = column
                    .child(pr_chip(bot_id, repo, number, url, true))
                    .min_h(24.0 * (n + 1) as f32)
                    .looping(
                        rune::LoopSpec::slide(
                            f64::from((PR_HOLD + PR_SLIDE) * n as f32),
                            [0.0, 0.0],
                            [0.0, -(n as f32) / (n + 1) as f32],
                        )
                        .easing(rune::Easing::Piecewise(pr_turns(n))),
                    );
                line = line.child(
                    el().key(format!("dev-overview-prs-{bot_id}{tail}"))
                        .h(24.0)
                        .clip_rounded(crate::theme::radius::PILL)
                        .child(column),
                );
            }
        }
        strip = strip.child(line);
    }

    Some(strip)
}

fn pr_search_box(s: &State, k: &Kit, kind: &'static str) -> El {
    let idx = slot(kind);
    let tail = if team(kind) { "-team" } else { "" };
    let edit = &s.connector_widgets.pr_query[idx];
    let input = TextInput::new(edit)
        .label(tr("搜索 PR"))
        .placeholder(tr("搜索 PR 标题、编号或作者"))
        .on_edit(move |s: &mut State| &mut s.connector_widgets.pr_query[idx])
        .on_key(move |s: &mut State, event, _| {
            crate::theme::escape_clears(&mut s.connector_widgets.pr_query[idx], event)
        });
    let input = if edit.text.is_empty() {
        input
    } else {
        input.trailing(super::panels::search_clear(
            k,
            format!("github-pr-search-clear{tail}"),
            "清除搜索",
            false,
            move |s| {
                let focused = s.connector_widgets.pr_query[idx].focused;
                s.connector_widgets.pr_query[idx] = rune::TextEdit::new("");
                s.connector_widgets.pr_query[idx].focused = focused;
            },
        ))
    };
    row().key("github-pr-search-row").w_full().center_y().child(
        crate::theme::search(k, input, edit.focused)
            .key(format!("github-pr-search{tail}"))
            .grow(1.0)
            .min_w(0.0),
    )
}

// Chat input can redraw the dock on every keystroke. Keep only the rendered row data for the
// active filter in each scope. Always check the current feed and repository access first.
fn project_stack<'a>(
    s: &'a State,
    idx: usize,
    path: &str,
    picked: &[String],
    value: &Value,
) -> std::cell::Ref<'a, PrCards> {
    let cache = &s.connector_widgets.pr_cards[idx];
    let revision = s.panel_cache.revision(path);
    let filter = s.connector_widgets.pr_filter[idx];
    let query = s.connector_widgets.pr_query[idx].text.trim();
    let language = genmubot_client_core::i18n::current();
    let date = chrono::Local::now().date_naive();
    if !cache.borrow().as_ref().is_some_and(|c| {
        c.revision == revision
            && c.path == path
            && c.filter == filter
            && c.query == query
            && c.language == language
            && c.date == date
    }) {
        let (received, cards) = if path == TEAM_FEED {
            project_cards(&team_projects(value), value, filter, query)
        } else {
            project_cards(picked, value, filter, query)
        };
        cache.replace(Some(PrCards {
            revision,
            path: path.to_owned(),
            filter,
            query: query.to_owned(),
            language,
            date,
            received,
            stack: with_children(json!({"t": "stack"}), cards),
        }));
    }
    std::cell::Ref::map(cache.borrow(), |c| c.as_ref().unwrap())
}

// Only the built-in PR feed owns these rows. Leave the fold and bookmark controls
// outside the memo, and keep scripted widgets and quoted cards on their normal path.
pub(super) fn project_rows(
    s: &State,
    k: &Kit,
    id: &str,
    card: &Value,
    key: &str,
    build: impl FnOnce() -> El,
) -> El {
    let Some(item) = super::island_dock::island(s, id) else {
        return build();
    };
    let Some(kind @ ("github" | "team-github")) = kind(item) else {
        return build();
    };
    let cache = s.connector_widgets.pr_cards[slot(kind)].borrow();
    let Some(feed) = cache.as_ref().filter(|feed| {
        feed.stack
            .list("c")
            .iter()
            .any(|candidate| std::ptr::eq(candidate, card))
    }) else {
        return build();
    };
    let version = (
        (
            feed.revision,
            &feed.path,
            feed.filter.state(),
            &feed.query,
            feed.language,
            feed.date,
        ),
        (
            s.backend_session,
            kind,
            item["name"].as_str(),
            read_only(item),
        ),
        (k.dark, &k.c, &k.ty),
    );
    rune::memo(format!("{id}-{key}"), version, build)
}

fn github(s: &State, k: &Kit, id: &str, kind: &'static str, width: f32) -> (Option<El>, El) {
    let mut page = col()
        .gap(10.0)
        .children(stale_banner(s, k, kind))
        .children(dev_overview_strip(s, k, id, kind));
    let (path, picked) = if team(kind) {
        (TEAM_FEED.to_owned(), Vec::new())
    } else {
        let list = match reply(s, k, REPOS, kind) {
            Ok(list) => list,
            Err(status) => return (None, page.child(*status)),
        };
        if !list.is_array() {
            return (None, page.child(notice::danger(k, tr("无法读取仓库。"))));
        }
        let names = repositories(s, kind);
        if names.is_empty() {
            return (
                None,
                page.child(parts(s, k, id, Vec::new(), "还没有已授权的 GitHub 仓库。")),
            );
        }
        let picked = chosen(s, kind, &names);
        let Some(path) = personal_updates_path(s, &picked) else {
            return (None, page.child(choose_repos(s, k, kind)));
        };
        (path, picked)
    };
    let value = match reply(s, k, &path, kind) {
        Ok(value) => value,
        Err(status) => return (None, page.child(*status)),
    };
    let expected = picked.len();
    let feed = project_stack(s, slot(kind), &path, &picked, value);
    let count = feed.received;
    if count == 0 && team(kind) {
        if s.hooks.session().is_team_admin(s) {
            return (None, page.child(choose_repos(s, k, kind)));
        }
        return (
            None,
            page.child(parts(s, k, id, Vec::new(), "管理员尚未选择共享仓库。"))
                .children(synced_footer(s, k, kind)),
        );
    }
    if !team(kind) && count != expected {
        page = page.child(notice::danger(k, tr("GitHub 只返回了部分信息。")));
        if count == 0 {
            return (
                None,
                page.child(
                    row()
                        .w_full()
                        .child(retry_button(s, k, "connector-retry", kind)),
                ),
            );
        }
    }
    let tools = (count > 0).then(|| {
        col()
            .w_full()
            .gap(6.0)
            .child(pr_search_box(s, k, kind))
            .child(pr_filter_chips(s, k, width, kind))
    });
    let results = if feed.stack["c"].as_array().is_some_and(Vec::is_empty) {
        parts(s, k, id, Vec::new(), "没有符合筛选条件的 PR")
    } else {
        super::widget::parts(s, k, id, &feed.stack)
    };
    (
        tools,
        page.child(results).children(synced_footer(s, k, kind)),
    )
}

fn toggle(s: &mut State, kind: &str, repo: &str) {
    let mut picked = chosen(s, kind, &repositories(s, kind));
    if let Some(at) = picked.iter().position(|name| name == repo) {
        picked.remove(at);
    } else if picked.len() < LIMIT {
        picked.push(repo.to_owned());
    }
    if team(kind) {
        save_team_settings(s, json!({"repos":picked}));
    } else {
        s.repositories.chosen = picked;
        read(s);
    }
}

fn team_settings_ready(s: &State) -> bool {
    s.panel_cache
        .get(TEAM_SETTINGS)
        .is_some_and(|value| value["repos"].is_array() && value["count"].is_u64())
}

fn save_team_settings(s: &mut State, changes: Value) {
    if s.busy || !s.ready || !s.hooks.session().is_team_admin(s) || !team_settings_ready(s) {
        return;
    }
    s.dispatch(Action::Team {
        path: TEAM_SETTINGS.into(),
        change: crate::model::TeamChange::Patch(changes),
        reply: crate::model::TeamReply::ReloadOnError(TEAM_SETTINGS.into()),
    });
}

fn team_project_visible(feed: &Value, repo: &str) -> bool {
    feed["projects"].as_array().is_some_and(|projects| {
        projects
            .iter()
            .any(|project| project["repo"] == repo && project["status"] != "unauthorized")
    })
}

fn team_projects(value: &Value) -> Vec<String> {
    value
        .list("projects")
        .iter()
        .filter_map(|project| project["repo"].as_str().map(str::to_owned))
        .collect()
}

/// One card for each chosen repository the reply has: its PRs, newest first.
// Count returned repositories before filtering. An empty search must not report
// a partial response, hide the search field or offer to reconfigure a team feed.
fn project_cards(
    picked: &[String],
    value: &Value,
    filter: PrFilter,
    query: &str,
) -> (usize, Vec<Value>) {
    let mut received = 0;
    let scoped = picked.iter().find(|r| r.eq_ignore_ascii_case(query.trim()));
    let cards = picked
        .iter()
        .filter_map(|repo| {
            value["projects"]
                .as_array()?
                .iter()
                .find(|project| project["repo"] == repo.as_str())
        })
        .filter_map(|found| {
            received += 1;
            if scoped.is_some_and(|repo| found["repo"] != *repo) {
                return None;
            }
            project(
                found,
                picked,
                filter,
                if scoped.is_some() { "" } else { query },
                usize::MAX,
            )
        })
        .collect();
    (received, cards)
}

fn pr_matches_query(pr: &Value, query: &str) -> bool {
    let q = query.trim();
    if q.is_empty() {
        return true;
    }
    let lower = q.to_ascii_lowercase();
    if pr["subject"]
        .as_str()
        .is_some_and(|s| s.to_ascii_lowercase().contains(&lower))
    {
        return true;
    }
    if pr["author"]
        .as_str()
        .is_some_and(|a| a.to_ascii_lowercase().contains(&lower))
    {
        return true;
    }
    if let Some(number) = pr["number"].as_u64() {
        let num_str = number.to_string();
        let hash_num = format!("#{number}");
        let q_num = lower.strip_prefix('#').unwrap_or(&lower);
        if hash_num.contains(&lower) || (!q_num.is_empty() && num_str.contains(q_num)) {
            return true;
        }
    }
    false
}

/// GitHub returns 404 for private repository pages when the browser is signed out.
fn github_page(path: &str, private: bool) -> String {
    if private {
        let back: String = url::form_urlencoded::byte_serialize(path.as_bytes()).collect();
        format!("https://github.com/login?return_to={back}")
    } else {
        format!("https://github.com{path}")
    }
}

/// What one of a PR's labels says. The server writes them in Chinese and a reply is read in the
/// owner's language, so each is known by either.
#[derive(PartialEq)]
pub(super) enum Mark {
    Merged,
    Open,
    Closed,
    Draft,
    /// Something the owner has to act on.
    Wrong,
    /// Nobody has said: not worth a word.
    Unreported,
    Other,
}

/// What the labels of a PR that can still change say, most pressing first. The first three are
/// for the owner to act on.
const PRESSING: [&str; 9] = [
    "检查失败",
    "有合并冲突",
    "要求修改",
    "检查中",
    "待审阅",
    "合并受限",
    "分支落后",
    "审阅通过",
    "检查通过",
];
const WRONG: usize = 3;

fn is(label: &str, zh: &str) -> bool {
    label == zh || label == t_server(zh)
}

fn rank(label: &str) -> Option<usize> {
    PRESSING.iter().position(|zh| is(label, zh))
}

pub(super) fn mark(label: &str) -> Mark {
    if is(label, "已合并") {
        Mark::Merged
    } else if is(label, "开放中") {
        Mark::Open
    } else if is(label, "已关闭") {
        Mark::Closed
    } else if is(label, "草稿") {
        Mark::Draft
    } else if rank(label).is_some_and(|at| at < WRONG) {
        Mark::Wrong
    } else if is(label, "检查未报告") || is(label, "审阅未报告") {
        Mark::Unreported
    } else {
        Mark::Other
    }
}

/// The repository's own name, when that tells it apart from the others chosen.
fn short<'a>(repo: &'a str, picked: &[String]) -> &'a str {
    fn name(repo: &str) -> &str {
        repo.rsplit('/').next().unwrap_or(repo)
    }
    let same = picked.iter().filter(|other| name(other) == name(repo));
    if same.count() <= 1 { name(repo) } else { repo }
}

/// The primary Bot tracking a PR, preferring one actively following or working.
pub(super) fn tracked_bot(pr: &Value) -> Option<&Value> {
    let entries = pr["tracked_by"].as_array().filter(|arr| !arr.is_empty())?;
    entries
        .iter()
        .find(|entry| entry["following"] == true || entry["working"] == true)
        .or_else(|| entries.first())
}

/// A PR's row, as a letter's in the mailbox: its title, under it the one thing that says where
/// it stands and its number, and at the end the day it last changed. Merged or closed says
/// itself; otherwise what is wrong comes before being a draft, and that before what is pending.
/// The rest of its labels are in its card.
fn pull_row(repo: &str, private: bool, pr: &Value) -> Option<Value> {
    let number = pr["number"].as_u64().filter(|&n| n > 0)?;
    let mut labels = pr
        .list("labels")
        .iter()
        .filter_map(|label| label["label"].as_str());
    let state = labels.next().unwrap_or("");
    let status = mark(state);
    let first = if matches!(status, Mark::Merged | Mark::Closed) {
        None
    } else {
        labels.filter_map(|label| Some((rank(label)?, label))).min()
    };
    let (stands, tone) = match (status, first) {
        (Mark::Merged | Mark::Closed, _) => (state, ""),
        (_, Some((at, label))) if at < WRONG => (label, "danger"),
        (Mark::Draft, _) => (state, ""),
        (_, Some((_, label))) => (label, "success"),
        _ => (state, "success"),
    };
    let mut row = row_of(
        pr["subject"].as_str().unwrap_or(""),
        &pr["updated_at"].as_str().and_then(day).unwrap_or_default(),
        Some(&github_page(&format!("/{repo}/pull/{number}"), private)),
    );
    let mut notes = vec![json!([stands, tone]), json!([format!("#{number}"), ""])];
    if let Some(tracker) = tracked_bot(pr) {
        let bot_name = tracker["bot_name"].as_str().unwrap_or("").trim();
        let active = tracker["following"] == true || tracker["working"] == true;
        let tag = if bot_name.is_empty() {
            if active {
                tr("Bot 跟进中")
            } else {
                tr("Bot 负责")
            }
        } else if active {
            genmubot_client_core::i18n::t("{0} 跟进中", &[bot_name])
        } else {
            bot_name.to_owned()
        };
        notes.push(json!([tag, "iris"]));
    }
    row["p"]["notes"] = Value::Array(notes);
    // Pressed, the row opens the PR's card; quoted into the chat it keeps its address.
    row["p"]["pull"] = json!({"repo": repo, "number": number, "private": private});
    Some(row)
}

fn project(
    value: &Value,
    picked: &[String],
    filter: PrFilter,
    query: &str,
    limit: usize,
) -> Option<Value> {
    let filtered = filter != PrFilter::All || !query.trim().is_empty();
    let repo = value["repo"].as_str().unwrap_or("");
    let status = value["status"].as_str().unwrap_or("");
    let private = value["private"] == true;
    let mut parts = Vec::new();
    let warning = match status {
        "unauthorized" => Some("此仓库不在 GitHub 授权范围内。"),
        "unavailable" => Some("无法读取此仓库的 PR。"),
        "partial" => Some("GitHub 只返回了部分信息。"),
        _ => None,
    };
    if let Some(warning) = warning {
        parts.push(json!({"t": "text", "p": {"value": tr(warning), "tone": "muted"}}));
    }
    if matches!(status, "ok" | "partial") {
        let updates = value.list("updates").iter();
        let rows: Vec<Value> = updates
            .filter(|pr| filter.matches(pr) && pr_matches_query(pr, query))
            .filter_map(|pr| pull_row(repo, private, pr))
            .take(limit)
            .collect();
        if rows.is_empty() && status == "ok" {
            if filtered {
                return None;
            }
            parts.push(json!({"t": "text", "p": {"value": tr("还没有 PR"), "tone": "muted"}}));
        } else if !rows.is_empty() {
            parts.push(with_children(
                json!({"t": "rows", "p": {"lined": true}}),
                rows,
            ));
        }
    }
    // Clearing the filter restores the reader's previous collapsed groups.
    Some(with_children(
        json!({"t": "card", "p": {"title": short(repo, picked), "repository":repo, "fold": (!filtered).then_some(repo)}}),
        parts,
    ))
}

fn when(at: &str) -> Option<chrono::DateTime<chrono::Local>> {
    chrono::DateTime::parse_from_rfc3339(at)
        .ok()
        .map(|at| at.with_timezone(&chrono::Local))
}

/// The day something happened, the year only when it is not this one.
fn day(at: &str) -> Option<String> {
    use chrono::Datelike;
    let at = when(at)?;
    let this_year = at.year() == chrono::Local::now().year();
    let form = if this_year { "%m-%d" } else { "%Y-%m-%d" };
    Some(at.format(form).to_string())
}

fn day_of(event: &Value) -> Option<chrono::NaiveDate> {
    let start = event["start"].as_str()?;
    if event["all_day"] == true {
        chrono::NaiveDate::parse_from_str(start, "%Y-%m-%d").ok()
    } else {
        when(start).map(|at| at.date_naive())
    }
}

pub(super) fn weekday_label(day: chrono::Weekday) -> String {
    use chrono::Weekday::*;
    tr(match day {
        Mon => "周一",
        Tue => "周二",
        Wed => "周三",
        Thu => "周四",
        Fri => "周五",
        Sat => "周六",
        Sun => "周日",
    })
}

fn week_range_label(week_offset: i32) -> String {
    let start =
        chrono::Local::now().date_naive() + chrono::Duration::days(i64::from(week_offset) * 7);
    let end = start + chrono::Duration::days(6);
    format!("{} ~ {}", start.format("%m-%d"), end.format("%m-%d"))
}

/// One foldable card per day, its events in order.
fn day_cards(value: &Value, kind: &str) -> Vec<Value> {
    use chrono::Datelike;
    let today = chrono::Local::now().date_naive();
    let tomorrow = today.succ_opt().unwrap_or(today);
    let mut days: Vec<(Option<chrono::NaiveDate>, Vec<Value>)> = Vec::new();
    for event in value.list("events") {
        let date = day_of(event);
        let time = if event["all_day"] == true {
            tr("全天")
        } else {
            let clock = |key: &str| {
                event[key]
                    .as_str()
                    .and_then(when)
                    .map(|at| at.format("%H:%M").to_string())
            };
            match (clock("start"), clock("end")) {
                (Some(start), Some(end)) => format!("{start} – {end}"),
                (Some(start), None) => start,
                _ => String::new(),
            }
        };
        let video = event["meeting_url"]
            .as_str()
            .filter(|url| url.starts_with("https://"))
            .map(|_| tr("视频会议"));
        let meta = [
            time.as_str(),
            event["place"].as_str().unwrap_or(""),
            video.as_deref().unwrap_or(""),
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\u{2003}");
        let title = event
            .str_nonempty("title")
            .map_or_else(|| tr("（无标题）"), str::to_owned);
        let url = event["url"]
            .as_str()
            .filter(|url| url.starts_with("https://"))
            .or_else(|| {
                event
                    .str_nonempty("id")
                    .map(|_| "https://calendar.google.com")
            });
        let mut row = row_of(&title, &meta, url);
        row["p"]["calendar_event"] = event.clone();
        row["p"]["calendar_kind"] = json!(kind);
        match days.last_mut() {
            Some((day, rows)) if *day == date => rows.push(row),
            _ => days.push((date, vec![row])),
        }
    }
    days.into_iter()
        .map(|(date, rows)| {
            let (title, fold) = match date {
                Some(date) => {
                    let wk = weekday_label(date.weekday());
                    let label = if date == today {
                        format!("{}\u{2003}{wk}", tr("今天"))
                    } else if date == tomorrow {
                        format!("{}\u{2003}{wk}", tr("明天"))
                    } else {
                        format!("{}\u{2003}{wk}", date.format("%m-%d"))
                    };
                    (label, Some(date.format("%Y-%m-%d").to_string()))
                }
                None => (String::new(), None),
            };
            let mut props = json!({"title": title});
            if let Some(key) = fold {
                props["fold"] = json!(key);
            }
            let rows = with_children(json!({"t": "rows", "p": {"lined":true}}), rows);
            with_children(json!({"t": "card", "p": props}), vec![rows])
        })
        .collect()
}

fn calendar(s: &State, k: &Kit, id: &str, kind: &'static str) -> (Option<El>, El) {
    let idx = slot(kind);
    let tail = if team(kind) { "-team" } else { "" };
    let week = s.connector_widgets.calendar_week[idx];
    let center = if week == 0 {
        row()
            .key(format!("calendar-today{tail}"))
            .grow(1.0)
            .min_w(0.0)
            .h(28.0)
            .center()
            .child(
                text(format!("{}\u{2003}{}", tr("今天"), week_range_label(0)))
                    .font(font(k, 12.0, 500.0))
                    .color(k.c.text_base)
                    .truncate(),
            )
    } else {
        crate::theme::Button::new(week_range_label(week))
            .control_size(rune_kit::ControlSize::Small)
            .variant(rune_kit::ButtonVariant::Neutral)
            .disabled(!s.ready)
            .on_press(move |s: &mut State| {
                s.connector_widgets.calendar_week[idx] = 0;
                read(s);
            })
            .build_beside_chat(s, k)
            .key(format!("calendar-today{tail}"))
            .help(tr("回到今天"))
            .grow(1.0)
            .min_w(0.0)
    };
    let toolbar = row()
        .w_full()
        .gap(4.0)
        .center_y()
        .child(icon_button_off(
            format!("calendar-prev{tail}"),
            tr("上一周"),
            &super::panels::icons::CHEVRON_LEFT,
            28.0,
            k,
            !s.ready || week <= -4,
            move |s: &mut State| {
                s.connector_widgets.calendar_week[idx] =
                    (s.connector_widgets.calendar_week[idx] - 1).clamp(-4, 8);
                read(s);
            },
        ))
        .child(center)
        .child(icon_button_off(
            format!("calendar-next{tail}"),
            tr("下一周"),
            &icons::CHEVRON_RIGHT,
            28.0,
            k,
            !s.ready || week >= 8,
            move |s: &mut State| {
                s.connector_widgets.calendar_week[idx] =
                    (s.connector_widgets.calendar_week[idx] + 1).clamp(-4, 8);
                read(s);
            },
        ))
        .child(icon_button_off(
            format!("calendar-new{tail}"),
            tr("新建日程"),
            &icons::PLUS,
            28.0,
            k,
            !s.ready,
            move |s: &mut State| calendar::create(s, kind),
        ));

    let mut page = col().gap(10.0).children(stale_banner(s, k, kind));
    let path = calendar_path(s, kind);
    let current_ok = s.panel_cache.get(&path).filter(|v| v["error"].is_null());
    let calendars: &[Value] = current_ok
        .and_then(|v| v["calendars"].as_array())
        .filter(|c| c.len() > 1)
        .or_else(|| {
            s.panel_cache
                .get(&at(kind, CALENDAR))
                .filter(|v| v["error"].is_null())
                .and_then(|v| v["calendars"].as_array())
                .filter(|c| c.len() > 1)
        })
        .map(Vec::as_slice)
        .unwrap_or_else(|| s.connector_widgets.calendar_list[idx].as_slice());
    if calendars.len() > 1 {
        let active_id = s.connector_widgets.calendar_id[idx]
            .as_deref()
            .or_else(|| current_ok.and_then(|v| v["calendar_id"].as_str()))
            .unwrap_or("primary");
        let mut strip =
            super::tabs::choices(k, &format!("calendar-list{tail}"), "选择日历").gap(0.0);
        for (i, cal) in calendars.iter().enumerate() {
            let Some(cid) = cal.str_nonempty("id") else {
                continue;
            };
            let cname = cal["name"]
                .as_str()
                .filter(|n| !n.trim().is_empty())
                .unwrap_or(cid);
            let is_primary = cal["primary"] == true || cid == "primary";
            let selected = active_id == cid || (active_id == "primary" && is_primary);
            let target_id = (!is_primary).then(|| cid.to_owned());
            strip = strip.child(
                super::tabs::choice_on(
                    k,
                    &format!("calendar-list{tail}"),
                    &format!("calendar-select-{i}{tail}"),
                    cname,
                    selected,
                    !s.ready,
                    move |s: &mut State| {
                        s.connector_widgets.calendar_id[idx] = target_id.clone();
                        read(s);
                    },
                )
                .px(7.0),
            );
        }
        page = page.child(row().w_full().child(strip.shrink().min_w(0.0).scroll_x()));
    }
    let value = match reply(s, k, &path, kind) {
        Ok(value) => value,
        Err(status) => return (Some(toolbar), page.child(*status)),
    };
    let none = if week == 0 {
        "未来 7 天没有日程。"
    } else {
        "这一周没有日程。"
    };
    (
        Some(toolbar),
        page.child(parts(s, k, id, day_cards(value, kind), none))
            .children(synced_footer(s, k, kind)),
    )
}

fn search(s: &mut State, kind: &str) {
    let slot = slot(kind);
    let words = s.connector_widgets.query[slot].text.trim().to_owned();
    // An empty search goes back to the pages opened last.
    s.connector_widgets.searched[slot] = (!words.is_empty()).then_some(words);
    // Searching the same words again reads them afresh.
    s.panel_cache.remove(&notion_path(s, kind));
    read(s);
}

/// One card of pages, under the shelf's name when it has one; no card for no pages.
fn page_card(title: Option<&str>, pages: &Value) -> Option<Value> {
    let rows: Vec<Value> = pages
        .as_list()
        .iter()
        .map(|item| {
            let untitled = tr("未命名");
            let name = item.str_nonempty("title").unwrap_or(&untitled);
            // Notion's emoji for the page; a custom icon is an address, which is not drawn.
            let name = match item["icon"].as_str().filter(|icon| !icon.contains('/')) {
                Some(icon) => format!("{icon} {name}"),
                None => name.to_owned(),
            };
            let edited = item["edited"].as_str().and_then(day).unwrap_or_default();
            let url = item["url"]
                .as_str()
                .filter(|url| url.starts_with("https://"));
            let mut row = row_of(&name, &edited, url);
            // Pressed, the row opens the page's card; quoted into the chat it keeps its address.
            row["p"]["notion"] = json!(url);
            row
        })
        .collect();
    (!rows.is_empty()).then(|| {
        let mut props = json!({"title": title});
        if let Some(label) = title {
            props["fold"] = json!(label);
        }
        let rows = with_children(json!({"t": "rows", "p": {"lined": true}}), rows);
        with_children(json!({"t": "card", "p": props}), vec![rows])
    })
}

/// What a search found, or with none every shelf of the owner's sidebar.
fn page_cards(value: &Value) -> Vec<Value> {
    let shelves = value.list("sections").iter();
    shelves
        .filter_map(|shelf| page_card(shelf["label"].as_str(), &shelf["pages"]))
        .chain(page_card(None, &value["pages"]))
        .collect()
}

fn notion(s: &State, k: &Kit, id: &str, kind: &'static str) -> (Option<El>, El) {
    let state = &s.connector_widgets;
    let slot = slot(kind);
    // Both Notion widgets may be open at once: the team one's keys are its own.
    let tail = if team(kind) { "-team" } else { "" };
    let has_search = !state.query[slot].text.is_empty() || state.searched[slot].is_some();
    let input = TextInput::new(&state.query[slot])
        .label(tr("搜索 Notion"))
        .placeholder(tr("搜索 Notion"))
        .on_edit(move |s: &mut State| &mut s.connector_widgets.query[slot])
        .on_submit(move |s: &mut State, _| search(s, kind))
        .on_key(move |s: &mut State, event, _| {
            if event.key != rune::Key::Escape {
                return false;
            }
            let had_text = !s.connector_widgets.query[slot].text.is_empty();
            let had_search = s.connector_widgets.searched[slot].is_some();
            if !had_text && !had_search {
                return false;
            }
            let focused = s.connector_widgets.query[slot].focused;
            s.connector_widgets.query[slot] = rune::TextEdit::new("");
            s.connector_widgets.query[slot].focused = focused;
            s.connector_widgets.searched[slot] = None;
            read(s);
            true
        });
    let input = if has_search {
        input.trailing(super::panels::search_clear(
            k,
            format!("notion-search-clear{tail}"),
            "清除搜索",
            false,
            move |s| {
                let focused = s.connector_widgets.query[slot].focused;
                s.connector_widgets.query[slot] = rune::TextEdit::new("");
                s.connector_widgets.query[slot].focused = focused;
                s.connector_widgets.searched[slot] = None;
                read(s);
            },
        ))
    } else {
        input
    };
    let top = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(
            crate::theme::search(k, input, state.query[slot].focused)
                .key(format!("notion-search{tail}"))
                .grow(1.0)
                .min_w(0.0),
        )
        .child(icon_button_off(
            format!("notion-new{tail}"),
            tr("新建页面"),
            &icons::PLUS,
            28.0,
            k,
            !s.ready || state.notion_grants[slot].is_none(),
            move |s: &mut State| notion::create(s, kind),
        ));
    let page = col().gap(10.0).children(stale_banner(s, k, kind));
    let value = match reply(s, k, &notion_path(s, kind), kind) {
        Ok(value) => value,
        Err(status) => return (Some(top), page.child(*status)),
    };
    let none = if state.searched[slot].is_some() {
        "没有找到"
    } else {
        "没有页面"
    };
    (
        Some(top),
        page.child(parts(s, k, id, page_cards(value), none))
            .children(synced_footer(s, k, kind)),
    )
}

#[cfg(test)]
mod tests;
