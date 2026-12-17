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
const FRESH_PARAM: &str = "&fresh=1";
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
            pr["labels"]
                .as_array()
                .into_iter()
                .flatten()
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
    /// Next Notion list fetch bypasses server cache (`&fresh=1`) after an explicit refresh press.
    notion_fresh: [bool; 2],
    /// Live PR filter search box per scope (personal = 0, team = 1).
    pr_query: [rune::TextEdit; 2],
    pr_cards: [std::cell::RefCell<Option<PrCards>>; 2],
    repo_names: [std::cell::RefCell<Option<RepoNames>>; 2],
    /// Live filter inside the GitHub repository picker menu.
    pub(super) repo_query: rune::TextEdit,
    /// The kind just asked for, shown once its widget is in the list.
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
    let matches_scope =
        |bot: &Value| bot["team"].is_object() == is_team && !bot["members"].is_array();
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
    match client.get_slow_coded(path, 30) {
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
            .color(k.c.text_accent)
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
    let catalog = if team(kind) {
        if !s.hooks.session().is_team_admin(s) {
            return false;
        }
        s.panel_cache
            .get(super::panels::connections::TEAM)
            .map(|team| &team["connectors"])
    } else {
        Some(&s.boot["connectors"])
    };
    (app(kind) != "github" || s.developer)
        && !s.islands.iter().any(|item| item["kind"] == kind)
        && catalog
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .any(|item| {
                item["id"] == app(kind)
                    && item["status"]
                        .as_str()
                        .is_some_and(|status| status != "disconnected")
            })
}

pub(super) fn add(s: &mut State, kind: &str) {
    if s.ready && !s.busy && addable(s, kind) {
        s.connector_widgets.adding = Some(kind.to_owned());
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

fn paths(s: &State, kind: &str) -> Vec<String> {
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
        "calendar" => vec![calendar_path(s, kind)],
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
    kinds
}

/// Closing the workbench leaves the detached windows drawing from the same cache.
#[cfg_attr(any(target_os = "ios", target_os = "android"), allow(dead_code))]
pub(crate) fn trim_for_background(s: &mut State) {
    let keep: Vec<_> = shown_kinds(s, false)
        .into_iter()
        .flat_map(|kind| paths(s, kind))
        .collect();
    s.panel_cache.trim_for_background(&keep);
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
    for path in wanted {
        if s.panel_cache.contains_key(&path) {
            continue;
        }
        let (idx, base) = route(&path);
        let is_notion_list = base.starts_with("/connector-widgets/notion?q=");
        let fresh_path = is_notion_list.then(|| format!("{path}{FRESH_PARAM}"));
        if s.connector_widgets.reading.contains(&path)
            || fresh_path
                .as_ref()
                .is_some_and(|fp| s.connector_widgets.reading.contains(fp))
        {
            continue;
        }
        let dispatch_path = if is_notion_list && s.connector_widgets.notion_fresh[idx] {
            s.connector_widgets.notion_fresh[idx] = false;
            fresh_path.unwrap_or(path)
        } else {
            path
        };
        if s.connector_widgets.reading.insert(dispatch_path.clone()) {
            s.dispatch(Action::ReadPanel(dispatch_path));
        }
    }
    for kind in kinds.into_iter().filter(|kind| app(kind) == "github") {
        sync_dev_overview(s, kind);
    }
}

/// A reply, or a failure kept as one: a widget's read is not retried until the owner asks.
pub(crate) fn answer(s: &mut State, path: String, reply: Result<Value, String>) {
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
        Ok(value) if value["_connector_error"] == true => (
            Err(value["error"].as_str().unwrap_or("").to_owned()),
            value["status"].as_u64(),
        ),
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
    let cache_path = path.strip_suffix(FRESH_PARAM).unwrap_or(&path).to_owned();
    let (slot, base) = route(&cache_path);
    let app_i = widget_app_index(&cache_path, base);
    if let Some(app_i) = app_i {
        s.connector_widgets.read_at[app_i][slot] = Some(Instant::now());
    }
    let is_ok = reply.is_ok();
    let value = reply.unwrap_or_else(|error| {
        let mut obj = serde_json::json!({ "error": error });
        if let Some(code) = error_status {
            obj["status"] = serde_json::json!(code);
        }
        obj
    });
    // A failed background read can keep its rows. A directory or a denied GitHub
    // read must supersede the old result even if the refresh started in place.
    if !is_ok
        && !cache_path.starts_with(TEAM_FEED)
        && base != REPOS
        && !(app_i == Some(APP_GITHUB) && matches!(error_status, Some(401 | 403)))
        && s.panel_cache
            .get(&cache_path)
            .is_some_and(|old| old["error"].is_null())
    {
        if let Some(app_i) = app_i {
            s.connector_widgets.stale_error[app_i][slot] = Some(value);
        }
        return;
    }
    if value["missing"] == true {
        return pull::missing(s, &cache_path);
    }
    if let Some(app_i) = app_i {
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
        if s.connector_widgets.pull.as_ref().is_some_and(|card| {
            card.kind == "team-github" && !team_project_visible(&value, &card.repo)
        }) {
            close_team_pull(s);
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

fn close_team_pull(s: &mut State) {
    if s.connector_widgets
        .pull
        .as_ref()
        .is_some_and(|card| card.kind == "team-github")
    {
        if super::context_menu::shows(s, pull::CARD) {
            if s.panel.as_deref() == Some(super::context_menu::PANEL) {
                super::context_menu::close(s);
            }
            s.text_menu = None;
            pull::close(s);
        } else {
            s.connector_widgets.pull = None;
        }
    }
}

/// The same list arrives from normal polling and after a mailbox operation.
pub(crate) fn replace_islands(s: &mut State, islands: Vec<Value>) {
    let team_item = |items: &[Value]| {
        items
            .iter()
            .find(|item| item["kind"] == "team-github")
            .map(|item| (item["id"].clone(), read_only(item)))
    };
    if team_item(&s.islands) != team_item(&islands) {
        close_team_pull(s);
        s.connector_widgets.pr_cards[slot("team-github")].take();
        s.connector_widgets.repo_names[slot("team-github")].take();
        if s.panel.as_deref() == Some(TEAM_MENU) {
            s.panel = None;
        }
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
            close_team_pull(s);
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
        s.dispatch(Action::ReadPanel(path));
    }
}

pub(super) fn manual_refresh(s: &mut State, kind: &str) {
    if app(kind) == "github" {
        let idx = slot(kind);
        s.dev_overview[idx].fetched_at = None;
        s.connector_widgets.stale_error[APP_GITHUB][idx] = None;
        for path in paths(s, kind) {
            reload(s, path);
        }
        read(s);
        return;
    }
    if app(kind) == "notion" {
        s.connector_widgets.notion_fresh[slot(kind)] = true;
    }
    refresh(s, kind);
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
        super::widget::header_key_size(s),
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
    let page = col().w_full().gap(8.0).child(tools);
    if height < minimum {
        scroll(page.child(content))
    } else {
        page.grow(1.0).min_h(0.0).child(scroll(content))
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

fn reconnect_button(s: &State, k: &Kit, value: &Value, kind: &'static str) -> Option<El> {
    use super::panels::connections;
    (needs_reauth(value) && connections::can_reconnect(s, team(kind))).then(|| {
        super::panels::small_primary(
            k,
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
                let mut actions = row().w_full().gap(6.0).center_y().flex_wrap().child(
                    super::panels::small_action(
                        k,
                        &format!("connector-retry-{kind}"),
                        "重试",
                        !s.ready,
                        move |s| manual_refresh(s, kind),
                    ),
                );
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

fn stale_banner(s: &State, k: &Kit, kind: &'static str) -> Option<El> {
    let app_i = app_index(kind);
    let idx = slot(kind);
    let error = s.connector_widgets.stale_error[app_i][idx].as_ref()?;
    Some(
        row()
            .key(format!("connector-stale-{kind}"))
            .w_full()
            .gap(6.0)
            .px(8.0)
            .py(4.0)
            .center_y()
            .flex_wrap()
            .radius(crate::theme::radius::SM)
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
            .child(super::panels::small_action(
                k,
                &format!("connector-stale-retry-{kind}"),
                "重试",
                !s.ready,
                move |s| manual_refresh(s, kind),
            ))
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

/// Every card the widget shows now, for carrying the whole widget into the chat.
pub(super) fn cards(s: &State, kind: &str) -> Vec<Value> {
    let idx = slot(kind);
    let filter = s.connector_widgets.pr_filter[idx];
    let query = s.connector_widgets.pr_query[idx].text.trim();
    match app(kind) {
        "github" if team(kind) => s
            .panel_cache
            .get(TEAM_FEED)
            .map(|value| project_cards(&team_projects(value), value, filter, query).1)
            .unwrap_or_default(),
        "github" => {
            let picked = chosen(s, kind, &repositories(s, kind));
            personal_updates_path(s, &picked)
                .and_then(|path| s.panel_cache.get(&path))
                .map(|value| project_cards(&picked, value, filter, query).1)
                .unwrap_or_default()
        }
        "calendar" => s
            .panel_cache
            .get(&calendar_path(s, kind))
            .map(|value| day_cards(value, kind))
            .unwrap_or_default(),
        _ => s
            .panel_cache
            .get(&notion_path(s, kind))
            .map(page_cards)
            .unwrap_or_default(),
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
    menu_widget(s).map(|id| {
        if super::island_dock::detached(s, id) || super::island_dock::narrow(s) {
            format!("island-more-{id}")
        } else {
            format!("island-repositories-{id}")
        }
    })
}

/// The header key that opens the repository choices.
pub(super) fn repositories_key(s: &State, k: &Kit, id: &str, kind: &'static str) -> El {
    let key = format!("island-repositories-{id}");
    s.motion.mark_mounted_anchor(&key);
    icon_button_off(
        key,
        tr("选择仓库"),
        &icons::LIST_CHECKS,
        super::widget::header_key_size(s),
        k,
        !s.ready,
        move |s: &mut State| open_menu(s, kind),
    )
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
                row()
                    .key("github-repos-loading")
                    .w_full()
                    .px(8.0)
                    .py(6.0)
                    .gap(8.0)
                    .center_y()
                    .child(super::parts::spinner(k, 14.0))
                    .child(text(tr("正在读取")).font(face).color(k.c.text_muted)),
                row_width,
                32.0,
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
    let selection = move |name: &String| {
        let checked = picked.contains(name);
        (checked, pending || (!checked && picked.len() >= LIMIT))
    };
    if names.len() > 32 {
        let (row_height, gap) = list.row_metrics();
        let kit = k.clone();
        let keys = names.clone();
        let height = (row_height + gap) * names.len() as f32 - gap;
        let rows = super::virtual_column()
            .key("github-repository-list")
            .w_full()
            .gap(gap)
            .virtual_rows(
                names.len(),
                row_height,
                move |_: &State, i| format!("repository-{}", keys[i]).into(),
                move |_: &State, i| {
                    let name = &names[i];
                    let (checked, disabled) = selection(name);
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
            .virtual_rows_version((kind, s.panel_cache.revision(&at(kind, REPOS)), &query));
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
            let (checked, disabled) = selection(name);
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
        .build(k)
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
            let url = pr["url"]
                .as_str()
                .filter(|u| !u.is_empty())
                .map(str::to_owned)
                .or_else(|| {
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

    // The title folds the card shut.
    let (folded, flip) = folding(s, id, "bot-status");
    let header = row()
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
        .min_h(24.0)
        .px(6.0)
        .gap(8.0)
        .center_y()
        .radius(crate::theme::radius::XS)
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
        .padding(8.0)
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
        let Some(bot_id) = bot["bot_id"].as_str().filter(|id| !id.is_empty()) else {
            continue;
        };
        let name = bot["name"]
            .as_str()
            .filter(|n| !n.is_empty())
            .unwrap_or(bot_id);
        let status = bot["status"].as_str().unwrap_or("idle");
        let working = status == "running";
        let thread_id = bot["thread_id"]
            .as_str()
            .filter(|t| !t.is_empty())
            .map(str::to_owned);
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
            .px(6.0)
            .gap(6.0)
            .center_y()
            .radius(crate::theme::radius::XS)
            .child(mark)
            .child(
                text(name)
                    .font(font(k, 12.0, 500.0))
                    .color(k.c.text_base)
                    .max_lines(1)
                    .truncate(),
            );
        bot_btn = bot_btn.on_press(move |s: &mut State| {
            s.select_bot_and_thread(&jump_id, jump_thread.as_deref());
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
    let has_text = !edit.text.is_empty();
    let mut bar = row()
        .key("github-pr-search-row")
        .w_full()
        .gap(4.0)
        .center_y()
        .child(
            crate::theme::search(
                k,
                TextInput::new(edit)
                    .label(tr("搜索 PR"))
                    .placeholder(tr("搜索 PR 标题、编号或作者"))
                    .on_edit(move |s: &mut State| &mut s.connector_widgets.pr_query[idx])
                    .on_key(move |s: &mut State, event, _| {
                        crate::theme::escape_clears(&mut s.connector_widgets.pr_query[idx], event)
                    }),
                edit.focused,
            )
            .key(format!("github-pr-search{tail}"))
            .grow(1.0)
            .min_w(0.0),
        );
    if has_text {
        bar = bar.child(icon_button(
            format!("github-pr-search-clear{tail}"),
            tr("清除搜索"),
            &icons::X,
            28.0,
            k,
            move |s: &mut State| {
                s.connector_widgets.pr_query[idx] = rune::TextEdit::new("");
            },
        ));
    }
    bar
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
                page.child(row().w_full().child(super::panels::small_action(
                    k,
                    &format!("connector-retry-{kind}"),
                    "重试",
                    !s.ready,
                    move |s| manual_refresh(s, kind),
                ))),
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
    value["projects"]
        .as_array()
        .into_iter()
        .flatten()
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
            project(found, picked, filter, query)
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
    let mut labels = pr["labels"]
        .as_array()
        .into_iter()
        .flatten()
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

fn project(value: &Value, picked: &[String], filter: PrFilter, query: &str) -> Option<Value> {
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
        let updates = value["updates"].as_array().into_iter().flatten();
        let rows: Vec<Value> = updates
            .filter(|pr| filter.matches(pr) && pr_matches_query(pr, query))
            .filter_map(|pr| pull_row(repo, private, pr))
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
        json!({"t": "card", "p": {"title": short(repo, picked), "fold": (!filtered).then_some(repo)}}),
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
    for event in value["events"].as_array().into_iter().flatten() {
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
        .join(" · ");
        let title = event["title"]
            .as_str()
            .filter(|t| !t.is_empty())
            .map_or_else(|| tr("（无标题）"), str::to_owned);
        let url = event["url"]
            .as_str()
            .filter(|url| url.starts_with("https://"))
            .or_else(|| {
                event["id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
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
                        format!("{} · {wk}", tr("今天"))
                    } else if date == tomorrow {
                        format!("{} · {wk}", tr("明天"))
                    } else {
                        format!("{} · {wk}", date.format("%m-%d"))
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
                text(format!("{} · {}", tr("今天"), week_range_label(0)))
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
            .build(k)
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
            let Some(cid) = cal["id"].as_str().filter(|id| !id.is_empty()) else {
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
                super::tabs::choice(
                    k,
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
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| {
            let untitled = tr("未命名");
            let name = item["title"]
                .as_str()
                .filter(|t| !t.is_empty())
                .unwrap_or(&untitled);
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
    let shelves = value["sections"].as_array().into_iter().flatten();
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
    let mut top = row().w_full().gap(6.0).center_y().child(
        crate::theme::search(
            k,
            TextInput::new(&state.query[slot])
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
                }),
            state.query[slot].focused,
        )
        .key(format!("notion-search{tail}"))
        .grow(1.0)
        .min_w(0.0),
    );
    if has_search {
        top = top.child(icon_button(
            format!("notion-search-clear{tail}"),
            tr("清除搜索"),
            &icons::X,
            28.0,
            k,
            move |s: &mut State| {
                s.connector_widgets.query[slot] = rune::TextEdit::new("");
                s.connector_widgets.searched[slot] = None;
                read(s);
            },
        ));
    }
    top = top.child(icon_button_off(
        format!("notion-new{tail}"),
        tr("新建页面"),
        &icons::PLUS,
        28.0,
        k,
        !s.ready,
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
mod tests {
    use super::*;

    #[test]
    fn filtering_hides_unmatched_repositories_without_hiding_errors_or_changing_coverage() {
        let repos = ["org/a".into(), "org/b".into(), "org/c".into()];
        let mut reply = json!({"projects":[
            {"repo":"org/a","status":"ok","updates":[{"subject":"Release","number":1}]},
            {"repo":"org/b","status":"ok","updates":[]},
            {"repo":"org/c","status":"unauthorized"}
        ]});
        let (received, found) = project_cards(&repos, &reply, PrFilter::All, "release");
        assert_eq!(received, 3);
        assert_eq!(found.len(), 2);
        assert!(found[0]["p"]["fold"].is_null());
        assert_eq!(found[1]["c"][0]["t"], "text");
        reply["projects"].as_array_mut().unwrap().pop();
        assert_eq!(
            project_cards(&repos, &reply, PrFilter::All, "not-found"),
            (2, Vec::new())
        );
        let (_, restored) = project_cards(&repos, &reply, PrFilter::All, "");
        assert_eq!(restored.len(), 2);
        assert_eq!(restored[0]["p"]["fold"], "org/a");
    }

    #[test]
    fn search_stays_visible_on_long_feeds_but_can_scroll_away_in_a_short_pane() {
        for height in [160.0, 380.0] {
            let mut s = State::default();
            crate::fixtures::github_widget(&mut s);
            let mut rt = rune::Runtime::new(
                s,
                |s, cx| {
                    let (w, h) = cx.window_size();
                    col().w_full().h_full().padding(12.0).child(body(
                        s,
                        &crate::theme::kit(false),
                        "fixture-github",
                        "github",
                        [w, h],
                    ))
                },
                (300.0, height),
                rune::Env::new(false, 1.0),
            );
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let top = |rt: &rune::Runtime<State>, key: &str| rt.presented(key).unwrap().0[1];
            let search = top(&rt, "github-pr-search");
            let card = top(&rt, "widget-card-r.0");
            rt.wheel(150.0, height - 32.0, -90.0);
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            assert!(top(&rt, "widget-card-r.0") < card);
            assert_eq!(top(&rt, "github-pr-search") == search, height > 200.0);
        }
    }

    #[test]
    fn pr_rows_follow_repository_page_scope_filter_and_feed_updates() {
        let mut s = State::default();
        for (path, subject) in [
            ("page1", "First"),
            ("page2", "Second"),
            (TEAM_FEED, "Shared"),
        ] {
            s.panel_cache.insert(
                path.into(),
                json!({"projects":[{"repo":"org/app","status":"ok",
                "updates":[{"number":7,"subject":subject}]}]}),
            );
        }
        let picked = ["org/app".to_owned()];
        let show = |s: &State, idx, path: &str| {
            let view = project_stack(s, idx, path, &picked, &s.panel_cache[path]);
            // Reading the same rows twice does not replace the borrowed tree.
            let same = project_stack(s, idx, path, &picked, &s.panel_cache[path]);
            assert!(std::ptr::eq(&*view, &*same));
            view.stack["c"][0]["c"][0]["c"][0]["p"]["title"].clone()
        };
        assert_eq!(show(&s, 0, "page1"), "First");
        assert_eq!(show(&s, 0, "page2"), "Second");
        assert_eq!(show(&s, 1, TEAM_FEED), "Shared");
        s.connector_widgets.pr_query[0] = rune::TextEdit::new("unknown");
        assert!(show(&s, 0, "page2").is_null());
        assert_eq!(show(&s, 1, TEAM_FEED), "Shared");
        s.connector_widgets.pr_query[0] = rune::TextEdit::default();
        s.connector_widgets.pr_filter[0] = PrFilter::Merged;
        assert!(show(&s, 0, "page2").is_null());
        s.connector_widgets.pr_filter[0] = PrFilter::All;
        assert_eq!(show(&s, 0, "page2"), "Second");
        s.panel_cache["page2"]["projects"][0]["updates"][0]["subject"] = json!("Revised");
        assert_eq!(show(&s, 0, "page2"), "Revised");
        trim_for_background(&mut s);
        assert!(
            s.connector_widgets
                .pr_cards
                .iter()
                .all(|slot| slot.borrow().is_none())
        );
    }

    #[test]
    fn pr_rows_ignore_other_panels_but_follow_each_feed_write() {
        let mut s = State::default();
        let picked = ["org/app".to_owned()];
        let feed = |subject: &str| {
            json!({"projects":[{"repo":"org/app","status":"ok",
            "updates":[{"number":7,"subject":subject}]}]})
        };
        for (idx, path) in ["personal", TEAM_FEED].into_iter().enumerate() {
            let render = |s: &State, expected: &str| {
                let feed = project_stack(s, idx, path, &picked, &s.panel_cache[path]);
                assert_eq!(feed.stack["c"][0]["c"][0]["c"][0]["p"]["title"], expected);
                s.connector_widgets.pr_cards[idx]
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .revision
            };
            s.panel_cache.insert(path.into(), feed("Initial"));
            let first = render(&s, "Initial");
            s.panel_cache.insert(CALENDAR.into(), json!({}));
            s.panel_cache[CALENDAR]["events"] = json!([]);
            s.panel_cache.retain(|key, _| key != CALENDAR);
            assert_eq!(render(&s, "Initial"), first);
            s.panel_cache.insert(path.into(), feed("Updated"));
            assert_ne!(render(&s, "Updated"), first);
            *s.panel_cache.entry(path.into()).or_default() = feed("Edited");
            render(&s, "Edited");
            s.panel_cache.remove(path);
            s.panel_cache.insert(path.into(), feed("Reopened"));
            render(&s, "Reopened");
            for (_, value) in &mut s.panel_cache {
                *value = feed("Bulk edit");
            }
            render(&s, "Bulk edit");
        }
    }

    #[test]
    fn a_new_directory_drops_revoked_feeds_and_their_late_replies() {
        let mut s = State::default();
        s.repositories.chosen = vec!["org/a".into(), "org/b".into()];
        s.panel_cache
            .insert(REPOS.into(), json!([{"name":"org/a"}, {"name":"org/b"}]));
        let old = updates_path(&s, "github").unwrap();
        s.panel_cache.insert(old.clone(), json!({"projects":[]}));
        s.panel_cache
            .insert(TEAM_FEED.into(), json!({"projects":[]}));
        s.connector_widgets
            .reading
            .extend([old.clone(), REPOS.into()]);
        answer(
            &mut s,
            REPOS.into(),
            Ok(json!([{"name":"org/b"}, {"name":"org/c"}])),
        );
        assert_eq!(
            updates_path(&s, "github").as_deref(),
            Some("/project-updates?repos=org%2Fb")
        );
        assert!(!s.panel_cache.contains_key(&old));
        answer(
            &mut s,
            old.clone(),
            Ok(json!({"projects":[{"repo":"org/a"}]})),
        );
        assert!(!s.panel_cache.contains_key(&old));
        assert!(s.panel_cache.contains_key(TEAM_FEED));
        let path = updates_path(&s, "github").unwrap();
        s.panel_cache.insert(path.clone(), json!({"projects":[]}));
        s.connector_widgets.reading.insert(path.clone());
        answer(
            &mut s,
            path.clone(),
            Ok(json!({"_connector_error":true, "error":"Forbidden", "status":403})),
        );
        assert_eq!(s.panel_cache.get(&path).unwrap()["status"], 403);
    }

    #[test]
    fn github_poll_uses_current_grants_in_saved_order_when_due() {
        for (grants, expected) in [
            (json!([]), None),
            (json!([{"name":"x/a"}]), Some("x%2Fa")),
            (json!([{"name":"x/b"}]), Some("x%2Fb")),
            (
                json!([{"name":"x/a"},{"name":"x/b"},{"name":"x/b"}]),
                Some("x%2Fb%2Cx%2Fa"),
            ),
        ] {
            let mut s = State {
                ready: true,
                ..State::default()
            };
            s.repositories.chosen = vec!["x/b".into(), "x/a".into()];
            s.repositories.pr_count = Some(20);
            let now = Instant::now();
            s.connector_widgets.read_at[APP_GITHUB][0] = Some(now);
            s.connector_widgets.in_view[APP_GITHUB][0] = true;
            assert_eq!(poll_one(&mut s, "github", now, true, true), Some(EVERY));
            assert!(s.actions.is_empty());
            s.panel_cache.insert(REPOS.into(), grants);
            let paths: HashSet<_> = expected
                .into_iter()
                .map(|repos| format!("/project-updates?repos={repos}&count=20"))
                .collect();
            poll_one(&mut s, "github", now + EVERY, true, true);
            assert_eq!(s.connector_widgets.reading, paths);
        }
    }

    #[test]
    fn large_connector_lists_mount_on_demand_and_keep_the_full_quote() {
        let mut s = State {
            fixture: true,
            ..State::default()
        };
        crate::fixtures::github_widget(&mut s);
        let feed = updates_path(&s, "github").unwrap();
        let project = &mut s.panel_cache.get_mut(&feed).unwrap()["projects"][0];
        project["updates"] = (1..=100)
            .map(|i| json!({"number": i, "subject": format!("Change {i}")}))
            .collect();
        let mut rt = rune::Runtime::new(
            s,
            |s, _| {
                col().w_full().h_full().child(body(
                    s,
                    &crate::theme::kit(false),
                    "fixture-github",
                    "github",
                    [360.0, 480.0],
                ))
            },
            (320.0, 480.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("widget-row-r.0.0.0").is_some());
        assert!(
            !rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Change 100"))
        );
        let quote = crate::view::widget::markdown(&cards(&rt.state, "github")[0]);
        assert!(quote.contains("Change 100"));
        rt.update(|_, tx| tx.scroll_into_view("widget-slot-r.0.0.99"));
        crate::view::market::tests::tap(&mut rt, "widget-row-r.0.0.99");
        assert!(
            pull::path(rt.state.connector_widgets.pull.as_ref().unwrap()).ends_with("&number=100")
        );
    }

    #[test]
    fn a_pr_row_says_the_one_most_pressing_thing_about_it() {
        let stands = |names: &[&str]| {
            let labels: Vec<Value> = names.iter().map(|name| json!({"label": name})).collect();
            let pr = json!({"number": 7, "subject": "修登录", "labels": labels});
            let row = pull_row("org/app", false, &pr).unwrap();
            assert_eq!(row["p"]["title"], "修登录");
            assert_eq!(row["p"]["notes"][1], json!(["#7", ""]));
            row["p"]["notes"][0].clone()
        };
        // What is wrong comes before what is pending, whatever order GitHub's labels are in.
        assert_eq!(
            stands(&["开放中", "待审阅", "有合并冲突", "检查失败"]),
            json!(["检查失败", "danger"])
        );
        assert_eq!(
            stands(&["开放中", "检查通过", "待审阅"]),
            json!(["待审阅", "success"])
        );
        // Good news does not hide that the PR still cannot be merged.
        assert_eq!(
            stands(&["开放中", "检查通过", "审阅通过", "合并受限"]),
            json!(["合并受限", "success"])
        );
        // What nobody reported is not worth a word.
        assert_eq!(
            stands(&["开放中", "检查未报告", "审阅未报告"]),
            json!(["开放中", "success"])
        );
        assert_eq!(stands(&["草稿", "检查通过"]), json!(["草稿", ""]));
        assert_eq!(stands(&["草稿", "检查失败"]), json!(["检查失败", "danger"]));
        // Once merged, its checks and reviews are history.
        assert_eq!(
            stands(&["已合并", "检查失败", "要求修改"]),
            json!(["已合并", ""])
        );
    }

    #[test]
    fn notion_shows_every_shelf_under_its_name_and_a_search_as_one_list() {
        let page =
            |title: &str| json!({"title": title, "url": "https://www.notion.so/p", "icon": "📊"});
        let shelves = json!({"sections": [
            {"label": "私人", "pages": [page("周报"), page("计划")]},
            {"label": "共享", "pages": []},
        ]});
        let cards = page_cards(&shelves);
        assert_eq!(cards.len(), 1, "an empty shelf has no card");
        assert_eq!(cards[0]["p"]["title"], "私人");
        assert_eq!(cards[0]["c"][0]["c"][0]["p"]["title"], "📊 周报");
        let found = page_cards(&json!({"pages": [{"title": "周报", "icon": "https://x/i.png"}]}));
        assert_eq!(found[0]["p"]["title"], Value::Null);
        assert_eq!(found[0]["c"][0]["c"][0]["p"]["title"], "周报");
    }

    #[test]
    fn a_repository_goes_by_its_own_name_unless_two_chosen_share_it() {
        let picked = ["a/app".to_owned(), "b/app".to_owned(), "a/site".to_owned()];
        assert_eq!(short("a/site", &picked), "site");
        assert_eq!(short("a/app", &picked), "a/app");
    }

    #[test]
    fn pr_filter_keeps_only_prs_in_its_state() {
        let pr = |labels: &[&str]| {
            json!({
                "number": 1,
                "subject": "t",
                "labels": labels.iter().map(|l| json!({"label": l})).collect::<Vec<_>>()
            })
        };
        let merged = pr(&["已合并", "检查失败"]);
        let open = pr(&["开放中", "待审阅"]);
        let draft = pr(&["草稿", "检查未报告"]);
        let closed = pr(&["已关闭"]);
        // Labels arrive in the owner's language.
        let open_en = pr(&[t_server("开放中").as_str()]);
        let all = [&merged, &open, &draft, &closed];
        for item in all {
            assert!(PrFilter::All.matches(item));
        }
        for (filter, only) in [
            (PrFilter::Merged, &merged),
            (PrFilter::Open, &open),
            (PrFilter::Draft, &draft),
            (PrFilter::Closed, &closed),
        ] {
            for item in all {
                assert_eq!(filter.matches(item), std::ptr::eq(item, only), "{filter:?}");
            }
        }
        assert!(PrFilter::Open.matches(&open_en));
    }

    #[test]
    fn pr_row_appends_tracked_bot_note_when_bot_is_on_duty() {
        let following = json!({
            "number": 12,
            "subject": "Fix flaky CI",
            "labels": [{"label": "开放中"}, {"label": "检查失败"}],
            "tracked_by": [
                {"bot_id": "b1", "bot_name": "DevBot", "thread_id": "t1", "following": true, "working": false}
            ]
        });
        let row = pull_row("org/app", false, &following).unwrap();
        assert_eq!(row["p"]["notes"][2], json!(["DevBot 跟进中", "iris"]));

        let passive = json!({
            "number": 13,
            "subject": "Docs",
            "labels": [{"label": "开放中"}],
            "tracked_by": [
                {"bot_id": "b2", "bot_name": "DocBot", "thread_id": "t2", "following": false, "working": false}
            ]
        });
        let row = pull_row("org/app", false, &passive).unwrap();
        assert_eq!(row["p"]["notes"][2], json!(["DocBot", "iris"]));
    }

    #[test]
    fn pull_files_routes_are_read_by_connector_widget_without_triggering_no_card() {
        for path in [
            "/project-updates/pull/files?repo=org%2Fdemo&number=7&page=1",
            "/team/project-updates/pull/files?repo=org%2Fdemo&number=7&page=2",
        ] {
            assert!(reads(path), "{path}");
            assert!(pull::files_reads(path), "{path}");
            assert!(
                !pull::reads(path),
                "404 on /files must never match pull::reads or set no_card: {path}"
            );
        }
    }

    #[test]
    fn dev_overview_strip_renders_and_jumps_to_bot_or_opens_pr() {
        assert!(reads(DEV_OVERVIEW));
        assert!(reads("/team/dev-overview"));
        let mut s = State {
            developer: true,
            ready: true,
            backend_session: Some(1),
            bots: vec![
                json!({"id": "b1", "name": "Alpha"}),
                json!({"id": "b2", "name": "Beta"}),
            ],
            selected: Some("b1".into()),
            ..State::default()
        };
        assert!(sync_dev_overview(&mut s, "github"));
        assert!(s.dev_overview[0].loading);
        assert!(!s.dev_overview[1].loading);
        assert!(s.actions.iter().any(|a| match a {
            Action::Scoped { action, .. } => {
                matches!(action.as_ref(), Action::ReadPanel(p) if p == DEV_OVERVIEW)
            }
            Action::ReadPanel(p) => p == DEV_OVERVIEW,
            _ => false,
        }));
        // Second sync while loading is a no-op.
        assert!(!sync_dev_overview(&mut s, "github"));

        answer(
            &mut s,
            DEV_OVERVIEW.into(),
            Ok(json!({
                "bots": [
                    {
                        "bot_id": "b2",
                        "name": "Beta",
                        "status": "running",
                        "thread_id": "t-beta",
                        "repo": "acme/app",
                        "branch": "feat/overview",
                        "pr": {
                            "repo": "acme/app",
                            "number": 99,
                            "url": "https://github.com/acme/app/pull/99",
                            "following": true
                        }
                    }
                ],
                "summary": {"running": 1, "waiting_approval": 0, "failed": 0, "idle": 1, "tracked_prs": 1}
            })),
        );
        assert!(!s.dev_overview[0].loading);
        assert!(
            !sync_dev_overview(&mut s, "github"),
            "15s TTL prevents immediate refetch"
        );

        let mut rt = rune::Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                dev_overview_strip(s, &k, "fixture-github", "github").unwrap_or_else(col)
            },
            (400.0, 260.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("dev-overview-strip").is_some());

        // Clicking bot row switches to b2 and thread t-beta.
        let (bx, by) = rt.find("dev-overview-bot-b2").unwrap();
        rt.pointer_down(bx, by);
        rt.pointer_up(bx, by);
        rt.frame(0.0);
        assert_eq!(rt.state.selected.as_deref(), Some("b2"));
        assert_eq!(rt.state.thread.as_deref(), Some("t-beta"));

        // Clicking #99 PR badge opens PR card (or falls back to OpenUrl when no_card is set).
        let (px, py) = rt.find("dev-overview-pr-b2-99").unwrap();
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(0.0);
        assert!(rt.state.connector_widgets.pull.is_some());
    }

    /// The Bot Status card: its title folds it, a working Bot spins where an idle one shows a dot,
    /// and the PRs a working Bot is on take turns at the row's right end.
    #[test]
    fn bot_status_folds_spins_while_working_and_takes_turns_through_its_prs() {
        let mut s = State {
            developer: true,
            ..State::default()
        };
        let pr = |n: u64| json!({"repo": "acme/app", "number": n});
        s.dev_overview[0].data = Some(json!({
            "bots": [
                {"bot_id": "b1", "name": "Alpha", "status": "running", "pr": pr(7),
                 "prs": [pr(7), pr(8)]},
                {"bot_id": "b2", "name": "Beta", "status": "idle", "pr": pr(5)}
            ],
            "summary": {"running": 1, "idle": 1}
        }));
        let mut rt = rune::Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                dev_overview_strip(s, &k, "fixture-github", "github").unwrap_or_else(col)
            },
            (400.0, 260.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("dev-overview-working-b1").is_some());
        assert!(
            rt.find("dev-overview-working-b2").is_none(),
            "idle keeps its dot"
        );
        // Beta's one PR stands still; Alpha's two take turns in one clipped slot.
        assert!(rt.find("dev-overview-pr-b2-5").is_some());
        assert!(rt.find("dev-overview-prs-b2").is_none());
        let slot = rt.find("dev-overview-prs-b1").expect("turns");
        assert!(rt.find("dev-overview-pr-b1-8").is_some());
        assert!(rt.find("dev-overview-pr-b1-7-again").is_some());
        // First #7 is in the slot, a turn later #8 slid into its place.
        let press = |rt: &mut rune::Runtime<State>, at: f64| {
            rt.frame(at);
            rt.state.connector_widgets.pull = None;
            rt.pointer_down(slot.0, slot.1);
            rt.pointer_up(slot.0, slot.1);
            rt.frame(at);
            rt.state.connector_widgets.pull.as_ref().map(pull::path)
        };
        let opened = |n: u64| Some(format!("/project-updates/pull?repo=acme%2Fapp&number={n}"));
        assert_eq!(press(&mut rt, 0.5), opened(7));
        assert_eq!(
            press(&mut rt, f64::from(PR_HOLD + PR_SLIDE) + 1.0),
            opened(8)
        );

        // The title folds the rows away and opens them again.
        let fold = rt.find("dev-overview-fold").unwrap();
        rt.pointer_down(fold.0, fold.1);
        rt.pointer_up(fold.0, fold.1);
        rt.frame(10.0);
        assert!(rt.find("dev-overview-bot-b1").is_none());
        assert!(rt.find("dev-overview-fold").is_some());
        rt.pointer_down(fold.0, fold.1);
        rt.pointer_up(fold.0, fold.1);
        rt.frame(10.0);
        assert!(rt.find("dev-overview-bot-b1").is_some());
    }

    #[test]
    fn a_turn_holds_each_pr_then_slides_to_the_next() {
        let stops = pr_turns(2);
        assert_eq!(stops.first(), Some(&[0.0, 0.0]));
        assert_eq!(stops.last(), Some(&[1.0, 1.0]));
        assert!(
            stops
                .windows(2)
                .all(|w| w[0][0] <= w[1][0] && w[0][1] <= w[1][1])
        );
        // Held on the second PR (half the slide) most of the second half.
        assert!(stops.contains(&[0.5, 0.5]));
        assert_eq!(
            bot_prs(&json!({"pr": {"repo": "a/b", "number": 3}})).len(),
            1
        );
        assert!(bot_prs(&json!({"pr": null, "prs": []})).is_empty());
    }

    #[test]
    fn team_github_routes_dev_overview_to_team_endpoint_and_separate_cache() {
        let team_path = at("team-github", DEV_OVERVIEW);
        assert_eq!(team_path, "/team/dev-overview");
        assert!(reads(&team_path));

        let mut s = State {
            developer: true,
            ready: true,
            backend_session: Some(1),
            bots: vec![
                json!({"id": "personal-bot", "name": "PersonalBot"}),
                json!({"id": "team-bot", "name": "TeamBot"}),
            ],
            ..State::default()
        };

        assert!(sync_dev_overview(&mut s, "github"));
        assert!(sync_dev_overview(&mut s, "team-github"));
        assert!(s.dev_overview[0].loading);
        assert!(s.dev_overview[1].loading);
        let has_read = |actions: &[Action], target: &str| {
            actions.iter().any(|a| match a {
                Action::Scoped { action, .. } => {
                    matches!(action.as_ref(), Action::ReadPanel(p) if p == target)
                }
                Action::ReadPanel(p) => p == target,
                _ => false,
            })
        };
        assert!(has_read(&s.actions, "/dev-overview"));
        assert!(has_read(&s.actions, "/team/dev-overview"));

        answer(
            &mut s,
            "/dev-overview".into(),
            Ok(json!({
                "bots": [{"bot_id": "personal-bot", "name": "PersonalBot", "status": "running"}],
                "summary": {"running": 1, "waiting_approval": 0, "failed": 0}
            })),
        );
        answer(
            &mut s,
            "/team/dev-overview".into(),
            Ok(json!({
                "bots": [{"bot_id": "team-bot", "name": "TeamBot", "status": "waiting_approval"}],
                "summary": {"running": 0, "waiting_approval": 1, "failed": 0}
            })),
        );
        assert!(!s.dev_overview[0].loading);
        assert!(!s.dev_overview[1].loading);

        let mut rt = rune::Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                col()
                    .w_full()
                    .gap(8.0)
                    .children(dev_overview_strip(s, &k, "fixture-github", "github"))
                    .children(dev_overview_strip(s, &k, "fixture-team", "team-github"))
            },
            (400.0, 320.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("dev-overview-bot-personal-bot").is_some());
        assert!(rt.find("dev-overview-bot-personal-bot-team").is_none());
        assert!(rt.find("dev-overview-bot-team-bot-team").is_some());
        assert!(rt.find("dev-overview-bot-team-bot").is_none());
    }

    #[test]
    fn structured_errors_offer_retry_and_reconnect_only_when_auth_failed() {
        assert!(!needs_reauth(&json!({"error":"连接失败，请稍后重试"})));
        assert!(!needs_reauth(
            &json!({"status":403,"error":"Access denied"})
        ));
        assert!(needs_reauth(
            &json!({"status":403,"error":"应用权限不足，请重新连接并授予所需权限。"})
        ));
        let mut s = State {
            ready: true,
            ..State::default()
        };
        let cal_path = CALENDAR.to_owned();
        s.connector_widgets.reading.insert(cal_path.clone());
        answer(
            &mut s,
            cal_path.clone(),
            Ok(json!({
                "_connector_error": true,
                "error": "Token expired",
                "status": 401
            })),
        );
        assert_eq!(s.panel_cache[&cal_path]["status"], 401);

        let mut rt = rune::Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                match reply(s, &k, CALENDAR, "calendar") {
                    Ok(_) => col(),
                    Err(el) => *el,
                }
            },
            (400.0, 200.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("connector-retry-calendar").is_some());
        assert!(rt.find("connector-reconnect-calendar").is_some());

        // Clicking Reconnect opens Market -> Apps and selects "calendar".
        let (rx, ry) = rt.find("connector-reconnect-calendar").unwrap();
        rt.pointer_down(rx, ry);
        rt.pointer_up(rx, ry);
        rt.frame(0.0);
        assert!(crate::view::stage::shows(
            &rt.state,
            crate::view::stage::MARKET
        ));
        assert_eq!(rt.state.stage.market, crate::view::market::sheet::APPS);

        // 502 error without auth keywords shows Retry only.
        rt.update(|s, _| {
            s.panel_cache.insert(
                cal_path.clone(),
                json!({"error": "Upstream timeout", "status": 502}),
            );
        });
        rt.frame(0.0);
        assert!(rt.find("connector-retry-calendar").is_some());
        assert!(rt.find("connector-reconnect-calendar").is_none());
    }

    #[test]
    fn background_poll_failure_keeps_cached_data_and_shows_stale_banner() {
        let mut s = State {
            ready: true,
            ..State::default()
        };
        let cal_path = CALENDAR.to_owned();
        s.connector_widgets.reading.insert(cal_path.clone());
        answer(&mut s, cal_path.clone(), Ok(json!({"events": []})));
        assert!(s.connector_widgets.synced_at[APP_CALENDAR][0].is_some());
        assert!(s.connector_widgets.stale_error[APP_CALENDAR][0].is_none());

        // Background poll fails -> cached data stays, stale_error is recorded.
        s.connector_widgets.reading.insert(cal_path.clone());
        answer(&mut s, cal_path.clone(), Err("network down".into()));
        assert!(s.panel_cache[&cal_path]["error"].is_null());
        assert_eq!(
            s.connector_widgets.stale_error[APP_CALENDAR][0]
                .as_ref()
                .and_then(|value| value["error"].as_str()),
            Some("network down")
        );

        let mut rt = rune::Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                body(s, &k, "cal-1", "calendar", [380.0, 280.0])
            },
            (380.0, 280.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("connector-stale-calendar").is_some());
        assert!(rt.find("connector-stale-retry-calendar").is_some());
        assert!(rt.find("connector-reconnect-calendar").is_none());
        rt.update(|s, _| {
            s.connector_widgets.reading.insert(cal_path.clone());
            answer(
                s,
                cal_path.clone(),
                Ok(json!({"_connector_error":true, "status":401, "error":"Expired"})),
            );
        });
        rt.frame(0.0);
        assert!(rt.find("connector-reconnect-calendar").is_some());
        assert!(rt.find("connector-synced-calendar").is_none());
    }

    fn shared_calendars() -> State {
        let mut s = State {
            ready: true,
            fixture: true,
            islands: vec![
                json!({"id":"first","kind":"calendar"}),
                json!({"id":"second","kind":"calendar"}),
                json!({"id":"team","kind":"team-calendar"}),
            ],
            ..State::default()
        };
        s.island_dock.layout.columns =
            vec![vec!["first".into(), "second".into()], vec!["team".into()]];
        s
    }

    #[test]
    fn collapsed_connectors_pause_and_shared_feeds_poll_once_per_scope() {
        let mut s = shared_calendars();
        assert_eq!(shown_kinds(&s, true), vec!["calendar", "team-calendar"]);
        let start = Instant::now();
        s.connector_widgets.read_at[APP_CALENDAR] = [Some(start); 2];
        s.connector_widgets.reading.clear();
        s.actions.clear();
        super::island_dock::collapse(&mut s);
        let now = start + Duration::from_secs(600);
        assert!(poll(&mut s, now, true).is_none());
        assert!(s.actions.is_empty());
        super::island_dock::fixture_show(&mut s, "first");
        s.connector_widgets.reading.clear();
        s.actions.clear();
        assert_eq!(poll(&mut s, now, true), Some(Duration::ZERO));
        assert_eq!(
            s.connector_widgets.reading,
            HashSet::from([CALENDAR.to_owned(), at("team-calendar", CALENDAR)])
        );
        assert!(poll(&mut s, now, false).is_none());
        assert_eq!(s.connector_widgets.in_view[APP_CALENDAR], [false, false]);
    }

    #[test]
    fn detached_connectors_share_a_feed_while_docked_feeds_sleep() {
        let size = (1180.0, 800.0);
        let mut rt = rune::App::new(rune::AppSpec::new(
            "Workbench",
            size,
            shared_calendars,
            crate::view::view,
        ))
        .headless_runtime(size, rune::Env::new(false, 1.0));
        rt.frame(0.0);
        rt.update(|s, tx| {
            super::island_dock::fixture_detach(s, "first", tx);
            super::island_dock::fixture_detach(s, "second", tx);
        });
        rt.frame(0.0);
        let s = &mut rt.state;
        assert_eq!(shown_kinds(s, false), ["calendar"]);
        let team = at("team-calendar", CALENDAR);
        s.panel_cache.insert(CALENDAR.into(), json!({"events":[]}));
        s.panel_cache.insert(team.clone(), json!({"events":[]}));
        trim_for_background(s);
        assert!(s.panel_cache.contains_key(CALENDAR));
        assert!(!s.panel_cache.contains_key(&team));
        let start = Instant::now();
        s.connector_widgets.read_at[APP_CALENDAR] = [Some(start); 2];
        s.connector_widgets.reading.clear();
        s.actions.clear();
        let now = start + CALENDAR_EVERY;
        assert_eq!(poll(s, now, false), Some(Duration::ZERO));
        assert_eq!(poll(s, now, false), Some(CALENDAR_EVERY));
        assert_eq!(s.actions.len(), 1);
        assert_eq!(
            s.connector_widgets.reading,
            HashSet::from([CALENDAR.to_owned()])
        );
        assert_eq!(poll(s, now, true), Some(Duration::ZERO));
        assert_eq!(s.actions.len(), 2);
        assert!(s.connector_widgets.reading.contains(&team));
    }

    #[test]
    fn poll_refreshes_calendar_on_day_rollover_and_notion_only_when_not_searching() {
        let mut s = State {
            ready: true,
            islands: vec![
                json!({"id": "cal", "kind": "calendar"}),
                json!({"id": "no", "kind": "notion"}),
            ],
            ..State::default()
        };
        super::island_dock::fixture_show(&mut s, "cal");
        super::island_dock::fixture_show(&mut s, "no");
        let start = Instant::now();
        s.connector_widgets.read_at[APP_CALENDAR][0] = Some(start);
        s.connector_widgets.read_at[APP_NOTION][0] = Some(start);
        s.connector_widgets.calendar_date[0] =
            Some(chrono::Local::now().date_naive() - chrono::Duration::days(1));
        s.connector_widgets.searched[0] = Some("roadmap".into());
        s.connector_widgets.reading.clear();
        s.actions.clear();

        // Day rollover refreshes Calendar immediately; active search suppresses Notion poll.
        poll(&mut s, start + Duration::from_secs(5), true);
        assert!(
            s.actions
                .iter()
                .any(|a| matches!(a, Action::ReadPanel(p) if p == CALENDAR))
        );
        assert!(
            !s.actions
                .iter()
                .any(|a| matches!(a, Action::ReadPanel(p) if p.starts_with(NOTION)))
        );

        // Clearing search and advancing > 5 minutes triggers Notion poll.
        s.actions.clear();
        s.connector_widgets.searched[0] = None;
        s.connector_widgets.reading.clear();
        s.connector_widgets.calendar_date[0] = Some(chrono::Local::now().date_naive());
        poll(&mut s, start + Duration::from_secs(305), true);
        assert!(
            s.actions
                .iter()
                .any(|a| matches!(a, Action::ReadPanel(p) if p == "/connector-widgets/notion?q="))
        );
    }

    #[test]
    fn manual_notion_refresh_appends_fresh_once_and_caches_under_canonical_path() {
        let mut s = State {
            ready: true,
            islands: vec![json!({"id": "no", "kind": "notion"})],
            ..State::default()
        };
        super::island_dock::fixture_show(&mut s, "no");
        let canonical = "/connector-widgets/notion?q=";
        let fresh = "/connector-widgets/notion?q=&fresh=1";
        s.panel_cache
            .insert(canonical.into(), json!({"sections": []}));
        s.connector_widgets.reading.clear();
        s.actions.clear();

        manual_refresh(&mut s, "notion");
        assert!(
            s.actions
                .iter()
                .any(|a| matches!(a, Action::ReadPanel(p) if p == fresh))
        );
        assert!(!s.connector_widgets.notion_fresh[0]);

        answer(
            &mut s,
            fresh.into(),
            Ok(json!({"sections": [{"label": "私人", "pages": [{"title": "新页"}]}]})),
        );
        assert!(s.panel_cache.contains_key(canonical));
        assert!(!s.panel_cache.contains_key(fresh));
    }

    #[test]
    fn pr_search_filters_by_subject_number_and_author() {
        let pr1 = json!({"number": 42, "subject": "Fix OAuth", "author": "alice", "labels": [{"label": "开放中"}]});
        let pr2 = json!({"number": 108, "subject": "Add calendar", "author": "bob", "labels": [{"label": "开放中"}]});
        assert!(pr_matches_query(&pr1, "oauth"));
        assert!(pr_matches_query(&pr1, "#42"));
        assert!(pr_matches_query(&pr1, "42"));
        assert!(pr_matches_query(&pr1, "ALICE"));
        assert!(!pr_matches_query(&pr1, "bob"));
        assert!(pr_matches_query(&pr2, "bob"));
        assert!(!pr_matches_query(&pr2, "#42"));
    }

    #[test]
    fn calendar_path_day_cards_and_open_wire_week_calendar_and_detail_card() {
        let mut s = State {
            ready: true,
            islands: vec![json!({"id": "cal", "kind": "calendar"})],
            ..State::default()
        };
        assert_eq!(calendar_path(&s, "calendar"), "/connector-widgets/calendar");
        s.connector_widgets.calendar_week[0] = 2;
        s.connector_widgets.calendar_id[0] = Some("team@example.com".into());
        assert_eq!(
            calendar_path(&s, "calendar"),
            "/connector-widgets/calendar?week_offset=2&calendar_id=team%40example.com"
        );

        let reply = json!({
            "events": [{
                "id": "e1",
                "title": "Design Sync",
                "start": "2099-01-01T10:00:00Z",
                "end": "2099-01-01T11:00:00Z",
                "all_day": false,
                "place": "",
                "url": "https://calendar.google.com/event?eid=e1",
                "meeting_url": "https://meet.google.com/xyz"
            }]
        });
        let cards = day_cards(&reply, "calendar");
        assert_eq!(cards.len(), 1);
        assert!(cards[0]["p"]["fold"].is_string());
        let row = &cards[0]["c"][0]["c"][0]["p"];
        assert_eq!(cards[0]["c"][0]["p"]["lined"], true);
        assert!(row["meta"].as_str().unwrap().ends_with(&tr("视频会议")));
        assert!(row["notes"].is_null());
        assert!(row["calendar_event"].is_object());
        assert!(open(&mut s, "cal", row));
        assert_eq!(s.panel.as_deref(), Some(calendar::CARD));
    }

    #[test]
    fn notion_sections_are_foldable_and_read_only_team_github_can_quote() {
        let shelves = json!({"sections": [{"label": "工作区", "pages": [{"title": "文档"}]}]});
        let cards = page_cards(&shelves);
        assert_eq!(cards[0]["p"]["fold"], "工作区");
        let search_res = page_cards(&json!({"pages": [{"title": "结果"}]}));
        assert!(search_res[0]["p"].get("fold").is_none());

        let mut s = State {
            bots: vec![json!({"id": "b1", "name": "MyBot"})],
            selected: Some("b1".into()),
            islands: vec![
                json!({"id": "tgh", "kind": "team-github", "name": "GitHub", "read_only": true}),
            ],
            ..State::default()
        };
        s.panel_cache.insert(
            TEAM_FEED.into(),
            json!({"projects": [{"repo": "co/app", "status": "ok", "updates": [{"number": 3, "subject": "Shared PR", "labels": [{"label": "开放中"}]}]}]}),
        );
        quote(&mut s, "tgh");
        // Verify quote did not bail out on read_only team-github (stage_quote ran).
        assert!(!cards_for_test(&s, "team-github").is_empty());
    }

    fn cards_for_test(s: &State, kind: &str) -> Vec<Value> {
        cards(s, kind)
    }

    #[test]
    fn calendar_day_rollover_failure_backs_off_and_prunes_other_cached_weeks() {
        let mut s = State {
            ready: true,
            islands: vec![json!({"id": "cal", "kind": "calendar"})],
            ..State::default()
        };
        super::island_dock::fixture_show(&mut s, "cal");
        let start = Instant::now();
        let today = chrono::Local::now().date_naive();
        let other_week = "/connector-widgets/calendar?week_offset=1";
        s.panel_cache.insert(CALENDAR.into(), json!({"events": []}));
        s.panel_cache
            .insert(other_week.into(), json!({"events": []}));
        s.connector_widgets.read_at[APP_CALENDAR][0] = Some(start);
        s.connector_widgets.calendar_date[0] = Some(today - chrono::Duration::days(1));
        s.connector_widgets.reading.clear();
        s.actions.clear();

        let wait = poll(&mut s, start + Duration::from_secs(5), true);
        assert_eq!(wait, Some(Duration::ZERO));
        assert_eq!(s.connector_widgets.calendar_date[0], Some(today));
        assert!(s.panel_cache.contains_key(CALENDAR));
        assert!(!s.panel_cache.contains_key(other_week));
        assert!(
            s.actions
                .iter()
                .any(|a| matches!(a, Action::ReadPanel(p) if p == CALENDAR))
        );

        // Failing the rollover fetch (stale-cache path) must NOT re-trigger a 0ms poll storm.
        answer(&mut s, CALENDAR.into(), Err("429 Too Many Requests".into()));
        s.actions.clear();
        let after_err =
            s.connector_widgets.read_at[APP_CALENDAR][0].unwrap() + Duration::from_millis(50);
        let next = poll(&mut s, after_err, true);
        assert!(next.is_some_and(|d| d > Duration::from_secs(200)));
        assert!(s.actions.is_empty());

        // Same when no cached calendar existed (hard error path).
        s.panel_cache.remove(CALENDAR);
        s.connector_widgets.calendar_date[0] = Some(today - chrono::Duration::days(1));
        s.connector_widgets.reading.clear();
        let wait = poll(&mut s, after_err + Duration::from_secs(1), true);
        assert_eq!(wait, Some(Duration::ZERO));
        answer(
            &mut s,
            CALENDAR.into(),
            Ok(json!({"_connector_error": true, "error": "Upstream 502", "status": 502})),
        );
        s.actions.clear();
        let after_hard_err =
            s.connector_widgets.read_at[APP_CALENDAR][0].unwrap() + Duration::from_millis(50);
        let next = poll(&mut s, after_hard_err, true);
        assert!(next.is_some_and(|d| d > Duration::from_secs(200)));
        assert!(s.actions.is_empty());
    }

    #[test]
    fn preferred_bot_scopes_personal_and_team_bots_strictly() {
        let mut s = State {
            bots: vec![
                json!({"id": "personal-main", "name": "Mine", "main": true}),
                json!({"id": "personal-alt", "name": "Alt"}),
                json!({"id": "team-bot", "name": "Team", "team": {"role": "admin"}}),
                json!({"id": "room", "name": "Room", "members": ["a", "b"]}),
                json!({"id": "team-room", "name": "TeamRoom", "team": {"role": "admin"}, "members": ["a"]}),
            ],
            selected: Some("team-bot".into()),
            thread: Some("t-team".into()),
            ..State::default()
        };

        // Personal Calendar/Notion must NEVER route to the selected Team Bot.
        assert_eq!(
            preferred_bot(&s, "calendar"),
            Some(("personal-main".into(), None))
        );
        assert_eq!(
            preferred_bot(&s, "notion"),
            Some(("personal-main".into(), None))
        );
        // Team Calendar/Notion keeps the selected Team Bot + thread.
        assert_eq!(
            preferred_bot(&s, "team-calendar"),
            Some(("team-bot".into(), Some("t-team".into())))
        );
        assert_eq!(
            preferred_bot(&s, "team-notion"),
            Some(("team-bot".into(), Some("t-team".into())))
        );

        // Personal selection routes personal widgets to it, and team widgets to the team bot.
        s.selected = Some("personal-alt".into());
        s.thread = Some("t-own".into());
        assert_eq!(
            preferred_bot(&s, "calendar"),
            Some(("personal-alt".into(), Some("t-own".into())))
        );
        assert_eq!(
            preferred_bot(&s, "team-calendar"),
            Some(("team-bot".into(), None))
        );

        // When only Team Bots and rooms exist, personal widgets return None.
        s.bots
            .retain(|b| b["team"].is_object() || b["members"].is_array());
        s.selected = Some("team-bot".into());
        assert_eq!(preferred_bot(&s, "calendar"), None);
        assert_eq!(preferred_bot(&s, "notion"), None);
    }

    #[test]
    fn broken_secondary_calendar_keeps_switcher_to_return_to_primary() {
        let mut s = State {
            ready: true,
            islands: vec![json!({"id": "cal-1", "kind": "calendar"})],
            ..State::default()
        };
        let primary_path = CALENDAR.to_owned();
        s.connector_widgets.reading.insert(primary_path.clone());
        answer(
            &mut s,
            primary_path,
            Ok(json!({
                "calendar_id": "primary",
                "calendars": [
                    {"id": "primary", "name": "主日历", "primary": true},
                    {"id": "broken@example.com", "name": "工作", "primary": false}
                ],
                "events": []
            })),
        );

        // Switch to secondary calendar and fail its fetch with 403.
        s.connector_widgets.calendar_id[0] = Some("broken@example.com".into());
        let secondary_path = calendar_path(&s, "calendar");
        s.connector_widgets.reading.insert(secondary_path.clone());
        answer(
            &mut s,
            secondary_path,
            Ok(json!({"_connector_error": true, "error": "Access denied", "status": 403})),
        );

        let mut rt = rune::Runtime::new(
            s,
            |s, _| {
                body(
                    s,
                    &crate::theme::kit(false),
                    "cal-1",
                    "calendar",
                    [380.0, 280.0],
                )
            },
            (380.0, 320.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("connector-retry-calendar").is_some());
        assert!(rt.find("calendar-select-0").is_some());
        assert!(rt.find("calendar-select-1").is_some());

        // Clicking Primary in the switcher recovers cleanly back to primary.
        let (px, py) = rt.find("calendar-select-0").unwrap();
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(0.0);
        assert_eq!(rt.state.connector_widgets.calendar_id[0], None);
    }
}
