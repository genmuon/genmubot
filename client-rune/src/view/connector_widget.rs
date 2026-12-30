//! The widgets of the owner's own apps, drawn here rather than by a Bot: GitHub's project
//! updates, the calendar's coming week, and Notion's pages (the ones opened last, or a search).
//! Each reads its route into `panel_cache`; a failed read is kept there as `{"error": …}` until
//! the owner refreshes. A team's admin has each once more through the team Bots' connectors
//! (Team connectors): kind `team-github` and so on, read under `/team/`, marked on its bookmark.
use super::tabs::{choices, named};
use super::*;
use crate::theme::{self, radius};
use genmubot_client_core::i18n::{t, t_server};
use serde_json::json;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(crate) mod calendar;
mod card;
pub(crate) mod notion;
pub(crate) mod pull;

/// Each connector with a widget, the name its add row shows and what it does.
pub(super) const KINDS: [(&str, &str, &str); 7] = [
    ("github", "GitHub", "近 7 天的 PR 更新"),
    ("calendar", "Google 日历", "未来 7 天的日程"),
    ("notion", "Notion", "搜索页面"),
    ("team-github", "GitHub", "近 7 天的 PR 更新"),
    ("team-calendar", "Google 日历", "未来 7 天的日程"),
    ("team-notion", "Notion", "搜索页面"),
    ("team-reports", "团队报表", "按本人权限查看报表"),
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
const FRESH_PARAM: &str = "fresh=true";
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
const APP_REPORTS: usize = 3;
const REPORTS: &str = "/team/connector-widgets/reports";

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
    calendar_cards: [std::cell::RefCell<Option<PrCards>>; 2],
    notion_cards: [std::cell::RefCell<Option<PrCards>>; 2],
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
    /// A shared report is opened under the viewer's own identity.
    pub(crate) report_id: Option<String>,
    /// Per-app (`[github, calendar, notion, reports]`) and per-scope (`[personal, team]`) poll tracking.
    read_at: [[Option<Instant>; 2]; 4],
    in_view: [[bool; 2]; 4],
    /// Last successful refresh timestamp (`HH:MM`) per `(app, slot)`.
    synced_at: [[Option<String>; 2]; 4],
    /// Error from the latest background poll while cached data stays visible, per `(app, slot)`.
    stale_error: [[Option<Value>; 2]; 4],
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

/// Preferred Bot to receive a quoted connector item or handoff.
/// Personal connectors never route into a team chat; team connectors prefer a selected Team Bot,
/// then a selected Personal Bot (unless `team-github` is restricted to Team Bot handoffs), then
/// any writable Team Bot or Personal Bot.
pub(super) fn preferred_bot(s: &State, kind: &str) -> Option<(String, Option<String>)> {
    let is_team = team(kind);
    let writable = |bot: &Value| {
        bot["special"] != "cat"
            && !bot["members"].is_array()
            && bot["deleted"] != true
            && bot["hidden"] != true
            && bot.str_nonempty("id").is_some()
    };
    let writable_team = |bot: &Value| writable(bot) && bot["team"].is_object();
    let writable_personal = |bot: &Value| writable(bot) && !bot["team"].is_object();
    let open_thread = |bot: &Value| {
        let tid = s.thread.as_deref()?;
        let archived = s
            .threads
            .iter()
            .any(|tab| tab["id"] == tid && tab["archived"] == true);
        let member_private_tab = !s.chat_only() && tid.starts_with("u-") && bot["team"].is_object();
        (!archived && !member_private_tab).then(|| tid.to_owned())
    };
    if !is_team {
        if let Some(selected) = s.selected.as_deref().filter(|id| !id.is_empty())
            && let Some(bot) = s
                .bots
                .iter()
                .find(|bot| bot["id"] == selected && writable_personal(bot))
        {
            return Some((selected.to_owned(), open_thread(bot)));
        }
        return s
            .bots
            .iter()
            .find(|bot| bot["main"] == true && writable_personal(bot))
            .or_else(|| s.bots.iter().find(|bot| writable_personal(bot)))
            .and_then(|bot| bot.str_nonempty("id"))
            .map(|id| (id.to_owned(), None));
    }
    if let Some(selected) = s.selected.as_deref().filter(|id| !id.is_empty())
        && let Some(bot) = s
            .bots
            .iter()
            .find(|bot| bot["id"] == selected && writable_team(bot))
    {
        return Some((selected.to_owned(), open_thread(bot)));
    }
    // Admin `team-github` PR handoff menus list only Team Bots when any exist.
    let pull_team_only = kind == "team-github"
        && !s
            .islands
            .iter()
            .find(|item| item["kind"] == "team-github")
            .is_some_and(read_only)
        && s.bots.iter().any(writable_team);
    if !pull_team_only
        && let Some(selected) = s.selected.as_deref().filter(|id| !id.is_empty())
        && let Some(bot) = s
            .bots
            .iter()
            .find(|bot| bot["id"] == selected && writable_personal(bot))
    {
        return Some((selected.to_owned(), open_thread(bot)));
    }
    s.bots
        .iter()
        .find(|bot| writable_team(bot))
        .or_else(|| {
            (!pull_team_only)
                .then(|| {
                    s.bots
                        .iter()
                        .find(|bot| bot["main"] == true && writable_personal(bot))
                        .or_else(|| s.bots.iter().find(|bot| writable_personal(bot)))
                })
                .flatten()
        })
        .and_then(|bot| bot.str_nonempty("id"))
        .map(|id| (id.to_owned(), None))
}

fn app_index(kind: &str) -> usize {
    match app(kind) {
        "github" => APP_GITHUB,
        "calendar" => APP_CALENDAR,
        "reports" => APP_REPORTS,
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
    } else if cache_path.starts_with(REPORTS) {
        Some(APP_REPORTS)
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
    let ttl = dev_overview_ttl(&s.dev_overview[idx]);
    if s.dev_overview[idx]
        .fetched_at
        .is_some_and(|at| at.elapsed() < ttl)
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
        rune::icon(&super::panels::icons::USERS_GROUP, 14.0)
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
    item["kind"] == "team-reports" || item["kind"] == "team-github" && item["read_only"] == true
}

/// Whether the owner can add `kind` now: its app is signed in (GitHub's PRs are for developer
/// mode) and it has no widget yet. A sign-in waiting on Verify again still counts: the widget it
/// had stays then, so one deleted meanwhile comes back the same way, and says what its read hit.
/// A team one is an admin's, signed in under Team connectors.
pub(super) fn addable(s: &State, kind: &str) -> bool {
    kind != "team-reports"
        && (app(kind) != "github" || s.developer)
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

/// That list while it is open on a Bot's page.
fn open_bot_repositories(s: &State) -> Option<String> {
    let bot = s.bot_details.bot.as_deref()?;
    let bot = s.bots.iter().find(|item| item["id"] == bot)?;
    let kind = if bot["team"].is_object() {
        "team-github"
    } else {
        "github"
    };
    s.bot_details.repos_open.then(|| at(kind, REPOS))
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
        "reports" => vec![report_path(s)],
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
    let w = &mut s.connector_widgets;
    for cards in w
        .pr_cards
        .iter_mut()
        .chain(&mut w.calendar_cards)
        .chain(&mut w.notion_cards)
    {
        cards.get_mut().take_if(|c| !keep.contains(&c.path));
    }
}

/// Sends every read a widget, card or list on screen still lacks.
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
        .chain(open_bot_repositories(s))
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
    let path = match path
        .strip_suffix(FRESH_PARAM)
        .and_then(|p| p.strip_suffix(['?', '&']))
    {
        Some(base) if remembered(base) => base.to_owned(),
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
        && !cache_path.starts_with(REPORTS)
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
    if cache_path.starts_with(REPORTS) && !is_ok {
        s.connector_widgets.synced_at[APP_REPORTS][1] = None;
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
    let dropped = pull::head_read(s, &cache_path, &value);
    s.panel_cache.insert(cache_path, value);
    if new_directory {
        // A selection may have lost access while the previous PR request was in flight.
        let current = updates_path(s, "github");
        discard_paths(s, |path| {
            path.starts_with("/project-updates?") && Some(path) != current.as_deref()
        });
        read(s);
    } else if is_pull_detail || dropped {
        read(s);
    }
}

fn discard_paths(s: &mut State, matches: impl Fn(&str) -> bool) {
    s.panel_cache.retain(|path, _| !matches(path));
    s.connector_widgets.discarded.extend(
        s.connector_widgets
            .reading
            .iter()
            // What came of a write is still said.
            .filter(|path| {
                matches(path)
                    && !(pull::writes(path) || calendar::writes(path) || notion::writes(path))
            })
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

/// Another account must not keep what the last one wrote or read.
fn forget_drafts(s: &mut State, kind: &str) {
    let (scope, prefix) = (slot(kind), app_prefix(kind));
    discard_paths(s, |path| path.starts_with(&prefix));
    let w = &mut s.connector_widgets;
    w.stale_error[app_index(kind)][scope] = None;
    let panel = match app(kind) {
        "reports" => {
            w.report_id = None;
            w.read_at[APP_REPORTS][1] = None;
            w.synced_at[APP_REPORTS][1] = None;
            discard_paths(s, |key| key.starts_with(REPORTS));
            return;
        }
        "github" => {
            w.pull_drafts.retain(|(card, _)| card.kind != kind);
            if w.pull.as_ref().is_none_or(|card| card.kind != kind) {
                return;
            }
            pull::CARD
        }
        "notion" => {
            w.notion_drafts.retain(|card| card.kind != kind);
            w.notion_grants[scope] = None;
            w.query[scope] = Default::default();
            w.searched[scope] = None;
            if w.notion.kind != kind {
                return;
            }
            w.notion = Default::default();
            notion::CARD
        }
        "calendar" => {
            w.calendar_id[scope] = None;
            w.calendar_list[scope].clear();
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
        read(s);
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

const DEV_OVERVIEW_IDLE_TTL: Duration = Duration::from_secs(60);

fn dev_overview_ttl(cache: &DevOverviewCache) -> Duration {
    // Nothing read yet, or a failed read, is not an idle team: try again soon.
    let active = cache.error.is_some()
        || cache.data.as_ref().is_none_or(|d| {
            d.list("bots")
                .iter()
                .any(|b| matches!(b["status"].as_str(), Some("running" | "waiting_approval")))
        });
    if active {
        DEV_OVERVIEW_TTL
    } else {
        DEV_OVERVIEW_IDLE_TTL
    }
}

pub(crate) fn poll(s: &mut State, now: Instant, visible: bool) -> Option<Duration> {
    let shown = shown_kinds(s, visible);
    // A shared report must recheck the viewer even on a brief return to this pane.
    if s.connector_widgets.in_view[APP_REPORTS][1] && !shown.contains(&"team-reports") {
        s.connector_widgets.synced_at[APP_REPORTS][1] = None;
        s.connector_widgets.read_at[APP_REPORTS][1] = None;
        discard_paths(s, |key| key.starts_with(REPORTS));
    }
    if !visible && shown.is_empty() {
        s.connector_widgets.in_view = Default::default();
        return None;
    }
    let mut next = KINDS
        .into_iter()
        .filter_map(|(kind, ..)| poll_one(s, kind, now, shown.contains(&kind), visible))
        .min();
    if s.developer {
        for kind in shown.into_iter().filter(|k| app(k) == "github") {
            let (ttl, fetched) = {
                let ov = &s.dev_overview[slot(kind)];
                (dev_overview_ttl(ov), ov.fetched_at)
            };
            let wait = match fetched {
                Some(at) if at + ttl > now => (at + ttl) - now,
                _ if sync_dev_overview(s, kind) => Duration::ZERO,
                _ => ttl,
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
    let (app_i, slot) = (app_index(kind), slot(kind));
    let card_open = match app_i {
        APP_GITHUB => s
            .connector_widgets
            .pull
            .as_ref()
            .is_some_and(|c| c.kind == kind),
        APP_CALENDAR => {
            s.panel.as_deref() == Some(calendar::CARD)
                && s.connector_widgets.calendar_card.kind == kind
        }
        _ => false,
    };
    let shown = main_visible && card_open || pane_open;
    let back = shown && !s.connector_widgets.in_view[app_i][slot];
    s.connector_widgets.in_view[app_i][slot] = shown;
    if app_i == APP_REPORTS && back && s.ready {
        read_missing(s, vec![report_path(s)]);
    }
    let last_read = shown
        .then(|| s.connector_widgets.read_at[app_i][slot])
        .flatten()?;
    let (every, rollover_today) = match app_i {
        APP_GITHUB | APP_REPORTS => (EVERY, None),
        APP_CALENDAR => {
            let today = chrono::Local::now().date_naive();
            let rollover = s.connector_widgets.calendar_date[slot]
                .is_some_and(|p| p != today)
                .then_some(today);
            (CALENDAR_EVERY, rollover)
        }
        _ if s.connector_widgets.searched[slot].is_some() => return None,
        _ => (NOTION_EVERY, None),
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
        APP_REPORTS => report_path(s),
        _ => notion_path(s, kind),
    };
    if !s.ready || !s.connector_widgets.reading.insert(path.clone()) {
        return Some(every);
    }
    s.connector_widgets.read_at[app_i][slot] = Some(now);
    if let Some(today) = rollover_today {
        s.connector_widgets.calendar_date[slot] = Some(today);
        let pfx = at(kind, CALENDAR);
        s.panel_cache.retain(|k, _| {
            k == &path || !(k == &pfx || k.strip_prefix(&pfx).is_some_and(|r| r.starts_with('?')))
        });
    }
    s.dispatch(Action::ReadPanel(path));
    if app_i == APP_CALENDAR
        && let Some(cur) = live_week(s, kind)
        && s.connector_widgets.reading.insert(cur.clone())
    {
        s.dispatch(Action::ReadPanel(cur));
    }
    Some(Duration::ZERO)
}

pub(super) fn refresh_feed(s: &mut State, kind: &str) {
    if let Some(feed) = updates_path(s, kind) {
        s.panel_cache.remove(&feed);
    }
    read(s);
}

fn app_prefix(kind: &str) -> String {
    at(
        kind,
        match app(kind) {
            "github" => "/project-updates",
            "calendar" => CALENDAR,
            "reports" => "/connector-widgets/reports",
            _ => NOTION,
        },
    )
}

fn refresh(s: &mut State, kind: &str) {
    let (app_i, idx) = (app_index(kind), slot(kind));
    if app_i == APP_GITHUB {
        s.dev_overview[idx].fetched_at = None;
    }
    s.connector_widgets.stale_error[app_i][idx] = None;
    let prefix = app_prefix(kind);
    s.panel_cache.retain(|path, _| !path.starts_with(&prefix));
    read(s);
}

/// Feeds the server answers from its memory unless a refresh asks past it.
fn remembered(path: &str) -> bool {
    let base = route(path).1;
    base.starts_with("/connector-widgets/notion?q=")
        || base == CALENDAR
        || base
            .strip_prefix(CALENDAR)
            .is_some_and(|rest| rest.starts_with('?'))
}

fn past_memory(path: &str) -> String {
    let join = if path.contains('?') { '&' } else { '?' };
    format!("{path}{join}{FRESH_PARAM}")
}

fn reload(s: &mut State, path: String) {
    if s.panel_cache
        .get(&path)
        .is_some_and(|v| v["error"].is_string())
    {
        s.panel_cache.remove(&path);
    }
    if s.ready && s.connector_widgets.reading.insert(path.clone()) {
        let req = if remembered(&path) {
            past_memory(&path)
        } else {
            path
        };
        s.dispatch(Action::ReadPanel(req));
    }
}

pub(super) fn manual_refresh(s: &mut State, kind: &str) {
    let idx = slot(kind);
    if app(kind) == "github" {
        s.dev_overview[idx].fetched_at = None;
    } else if !shown_kinds(s, crate::desktop::shown()).contains(&kind) {
        return refresh(s, kind);
    }
    let feeds = paths(s, kind);
    if app(kind) != "github" {
        let prefix = app_prefix(kind);
        s.panel_cache
            .retain(|p, _| !p.starts_with(&prefix) || feeds.contains(p));
    }
    // Keep the cached-data warning until the feed answers.
    // The retry key of the open PR's card comes here too.
    let card = pull::reading(s);
    s.panel_cache
        .retain(|p, v| v["error"].is_null() || !card.contains(p));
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
        "reports" => reports(s, k, id, kind),
        _ => notion(s, k, id, kind),
    };
    let scroll = |c: El| {
        let sc = col()
            .key("connector-widget")
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(c.w_full().gap(10.0));
        super::parts::scrollbar(
            k,
            crate::theme::ring_room(sc).mr(-super::parts::SCROLL_ROOM),
        )
    };
    let Some(tools) = tools else {
        return scroll(content);
    };
    let is_gh = app(kind) == "github";
    let page = card::v(8.0).child(super::island_dock::glance::toolbar(s, id, tools));
    if height < if is_gh { 210.0 } else { 166.0 } {
        return scroll(page.child(content));
    }
    let list = scroll(content);
    page.grow(1.0).min_h(0.0).child(if is_gh {
        super::island_dock::glance::list_arrival(s, id, list)
    } else {
        list
    })
}

fn report_path(s: &State) -> String {
    s.connector_widgets.report_id.as_deref().map_or_else(
        || format!("{REPORTS}?single=true"),
        |id| format!("{REPORTS}?id={id}"),
    )
}

fn open_report(s: &mut State, id: Option<String>) {
    forget_drafts(s, "team-reports");
    s.connector_widgets.report_id = id;
    reload(s, report_path(s));
}

fn report_metrics(v: &Value) -> Vec<(String, String)> {
    let shown = |key: &str| match &v[key] {
        Value::String(t) if !t.trim().is_empty() => t.clone(),
        Value::Number(n) => n.to_string(),
        _ => "—".into(),
    };
    let mut metrics = Vec::new();
    for (key, label) in [("date", "日期"), ("time_zone", "时区")] {
        if v[key].is_string() {
            metrics.push((tr(label), shown(key)));
        }
    }
    if let Some(days) = v["days"].as_u64() {
        if let Some(source) = v["source"].as_str() {
            metrics.push((tr("来源"), source.to_owned()));
        }
        metrics.push((tr("首次归因"), format!("D{days}")));
        metrics.push((tr("截止日（不含）"), shown("as_of_exclusive")));
    }
    if let Some(scope) = v["placement"].as_str() {
        metrics.push((tr("投放位置"), scope.to_owned()));
    }
    for (key, label) in [
        ("cost", "广告花费"),
        ("clicks", "点击次数"),
        ("impressions", "展示次数"),
        ("net_revenue", "净收入"),
        ("net_roas", "净回收率"),
        ("unattributed", "未归因人数"),
    ] {
        if v.get(key).is_some() {
            let mut value = shown(key);
            if matches!(key, "cost" | "net_revenue")
                && value != "—"
                && let Some(currency) = v["currency"].as_str()
            {
                value.push(' ');
                value.push_str(currency);
            }
            metrics.push((tr(label), value));
        }
    }
    metrics
}

fn build_report_summary(v: &Value) -> String {
    let header = [
        v["name"].as_str().unwrap_or_default(),
        v["bot_name"].as_str().unwrap_or_default(),
        v["customer_id"].as_str().unwrap_or_default(),
    ]
    .into_iter()
    .map(str::trim)
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join(", ");
    let mut lines = Vec::new();
    if !header.is_empty() {
        lines.push(header);
    }
    if v["status"] != "available" {
        lines.push(tr(v
            .str_nonempty("notice")
            .unwrap_or("数据不完整，缺失值不计为零。")));
    }
    for (label, value) in report_metrics(v) {
        lines.push(format!("{label}: {value}"));
    }
    lines.join("\n")
}

fn quote_report(s: &mut State, widget_id: &str) {
    let Some((bot_id, thread_id)) = preferred_bot(s, "team-reports") else {
        return;
    };
    let selected = s.connector_widgets.report_id.as_deref();
    let Some(report) = s
        .panel_cache
        .get(&report_path(s))
        .filter(|data| {
            data.str_nonempty("id").is_some()
                && selected.is_none_or(|id| data["id"] == id)
                && data["report"].str_nonempty("name").is_some()
        })
        .map(|data| data["report"].clone())
    else {
        return;
    };
    let quote_name = card::non_empty_or(report["name"].as_str(), "团队报表");
    let quote_text = build_report_summary(&report);
    let clean = quote_text.replace('\0', "");
    let clipped = super::selection_bar::clip(clean.trim(), 4000).to_owned();
    if !s.allow_chat_texts(&[&clipped, &quote_name]) {
        return;
    }
    s.select_bot_and_thread(&bot_id, thread_id.as_deref());
    if s.selected.as_deref() != Some(bot_id.as_str()) {
        return;
    }
    super::widget::stage_quote(s, &quote_name, &clipped);
    let end = s.composer.text.len();
    s.composer.set_selection(end, end);
    s.composer.focused = true;
    if !s.fixture && super::island_dock::detached(s, widget_id) {
        crate::desktop::return_to_window();
    }
}

fn reports(s: &State, k: &Kit, id: &str, kind: &'static str) -> (Option<El>, El) {
    let selected = s.connector_widgets.report_id.as_deref();
    let tools = selected.map(|_| {
        card::wrap_row(6.0).child(
            super::text_link(k, "report-back", &tr("全部报表"), |s| {
                open_report(s, None)
            })
            .press_on_return(),
        )
    });
    let data = match reply(s, k, &report_path(s), kind) {
        Ok(v) => v,
        Err(e) => return (tools, *e),
    };
    let identity = |entry: &Value, days: &str| {
        super::list_row::identity(
            k,
            &[
                entry["name"].as_str().unwrap_or_default(),
                entry["bot_name"].as_str().unwrap_or_default(),
                entry["customer_id"].as_str().unwrap_or_default(),
                days,
            ],
        )
    };
    // Refresh a sole report through the directory so audience changes take effect.
    if selected.is_some() || data.get("report").is_some() {
        let v = &data["report"];
        if data.str_nonempty("id").is_none()
            || selected.is_some_and(|id| data["id"] != id)
            || v.str_nonempty("name").is_none()
        {
            return (
                tools,
                error_retry(
                    k,
                    &tr("报表不可用"),
                    retry_button(s, k, "report-retry", kind),
                    None,
                ),
            );
        }
        let metric = |title: &str, value: String| {
            let face = font(k, 13., 400.);
            // Wrap the whole value below a long label before breaking a date or amount.
            let width = rune::text::measure(&value, &[], face, None).0.ceil();
            super::panels::settings_line()
                .py(6.0)
                .gaps(4.0, 10.0)
                .flex_wrap()
                .child(
                    card::label(k, title, 13., 500., k.c.text_base)
                        .wrap_anywhere()
                        .shrink(),
                )
                .child(
                    card::wrap_text(value, face, k.c.text_muted)
                        .flex_basis(width)
                        .align(rune::Align::End),
                )
        };
        let (summary, title) = identity(v, "");
        let quote_btn = preferred_bot(s, kind).map(|_| {
            let widget_id = id.to_owned();
            crate::theme::Button::new(tr("带到聊天"))
                .compact()
                .variant(rune_kit::ButtonVariant::Neutral)
                .disabled(!s.ready)
                .on_press(move |s| quote_report(s, &widget_id))
                .build_beside_chat(s, k)
                .key("report-handoff-bot")
        });
        let head = super::panels::settings_line()
            .py(3.)
            .gaps(4., 8.)
            .flex_wrap()
            .justify_end()
            .child(title.role("heading").label(summary))
            .children(quote_btn);
        let mut rows = vec![head];
        for (label, value) in report_metrics(v) {
            rows.push(metric(&label, value));
        }
        let detail = super::panels::list_rows(k, crate::theme::card(k), rows);
        return (
            tools,
            card::v(8.)
                .children((v["status"] != "available").then(|| {
                    super::notice::caution(
                        k,
                        tr(v.str_nonempty("notice")
                            .unwrap_or("数据不完整，缺失值不计为零。")),
                    )
                }))
                .child(detail)
                .children(synced_footer(s, k, kind)),
        );
    }
    let mut list = vec![];
    for entry in data.list("reports") {
        let Some(key) = entry["id"].as_str().filter(|key| {
            !key.is_empty() && key.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-')
        }) else {
            continue;
        };
        if entry.str_nonempty("name").is_none() {
            continue;
        }
        let key = key.to_owned();
        let days = entry["days"]
            .as_u64()
            .map(|n| format!("D{n}"))
            .unwrap_or_default();
        let (summary, tokens) = identity(entry, &days);
        let line = super::panels::settings_line()
            .key(format!("report-{key}"))
            .min_h(44.0)
            .py(6.0)
            .gap(8.0)
            .role("button")
            .label(summary)
            .focusable(true)
            .press_on_return()
            .child(rune::icon(&super::panels::icons::FILE_TEXT, 16.0).color(k.c.icon_base))
            .child(tokens)
            .child(rune::icon(&icons::CHEVRON_RIGHT, 14.0).color(k.c.icon_base))
            .on_press(move |s: &mut State| open_report(s, Some(key.clone())));
        list.push(super::list_row::boxed(k, line));
    }
    if list.is_empty() {
        return (None, parts(s, k, id, vec![], "暂无可查看的报表"));
    }
    (
        None,
        card::v(8.)
            .child(super::panels::list(k, list))
            .children(synced_footer(s, k, kind)),
    )
}

fn parts(s: &State, k: &Kit, id: &str, mut cards: Vec<Value>, none: &str) -> El {
    if cards.is_empty() {
        cards.push(json!({"t": "empty", "p": {"value": tr(none)}}));
    }
    super::widget::parts(s, k, id, &with_children(json!({"t": "stack"}), cards))
}

fn with_children(mut node: Value, children: Vec<Value>) -> Value {
    node["c"] = Value::Array(children);
    node
}

fn rows_card(props: Value, rows: Vec<Value>) -> Value {
    with_children(
        json!({"t": "card", "p": props}),
        vec![with_children(
            json!({"t": "rows", "p": {"lined": true}}),
            rows,
        )],
    )
}

pub(crate) fn open(s: &mut State, id: &str, row: &Value) -> bool {
    if pull::open(s, id, &row["pull"])
        || row["notion"]
            .as_str()
            .is_some_and(|u| notion::open(s, id, u))
    {
        return true;
    }
    if row["calendar_event"].is_object() {
        let cal_kind = row["calendar_kind"]
            .as_str()
            .and_then(|k| KINDS.iter().map(|(kind, ..)| *kind).find(|&kind| kind == k))
            .or_else(|| {
                s.islands
                    .iter()
                    .find(|i| i["id"] == id)
                    .and_then(kind)
                    .filter(|k| app(k) == "calendar")
            });
        if let Some(kind) = cal_kind {
            calendar::open(s, kind, &row["calendar_event"]);
            return true;
        }
    }
    false
}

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
        if match connector(s, kind) {
            Some(c) => c["policy"] == "closed" || c["status"] != "connected",
            None => item.is_none(),
        } {
            return false;
        }
    }
    pull::open_reference(
        s,
        kind,
        &format!("https://github.com/{repo}/pull/{number}"),
        shared,
    )
}

pub(super) fn open_reference(s: &mut State, card: &crate::composition::WidgetCard) -> bool {
    let Some(item) = s
        .islands
        .iter()
        .find(|i| i["kind"] == card.kind && visible(s, i))
    else {
        return false;
    };
    let (Some(kind), Some(id)) = (kind(item), item["id"].as_str().map(str::to_owned)) else {
        return false;
    };
    match app(kind) {
        "github" => pull::open_reference(s, kind, &card.target, read_only(item)),
        "notion" => {
            let valid = url::Url::parse(&card.target).is_ok_and(|u| {
                u.scheme() == "https"
                    && u.username().is_empty()
                    && u.password().is_none()
                    && u.port().is_none()
                    && u.host_str().is_some_and(|h| {
                        h == "notion.so" || h.ends_with(".notion.so") || h.ends_with(".notion.com")
                    })
            });
            valid && notion::open(s, &id, &card.target)
        }
        "calendar" => {
            let event = s
                .panel_cache
                .get(&calendar_path(s, kind))
                .and_then(|v| v["events"].as_array())
                .and_then(|events| {
                    let mut m = events.iter().filter(|e| e["url"] == card.target);
                    m.next().filter(|_| m.next().is_none())
                })
                .cloned();
            event.is_some_and(|ev| {
                calendar::open(s, kind, &ev);
                true
            })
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
    let refreshing = refresh_error(s, kind).is_some()
        && paths(s, kind)
            .iter()
            .any(|p| s.connector_widgets.reading.contains(p));
    theme::Button::new(tr("重试"))
        .compact()
        .loading(refreshing)
        .variant(rune_kit::ButtonVariant::Neutral)
        .disabled(!s.ready)
        .on_press(move |s| manual_refresh(s, kind))
        .build_beside_chat(s, k)
        .key(format!("{key}-{kind}"))
}

fn reconnect_button(s: &State, k: &Kit, value: &Value, kind: &'static str) -> Option<El> {
    use super::panels::connections;
    (kind != "team-reports" && needs_reauth(value) && connections::can_reconnect(s, team(kind)))
        .then(|| {
            theme::Button::new(tr("重新连接"))
                .compact()
                .variant(rune_kit::ButtonVariant::Neutral)
                .disabled(!s.ready || s.busy)
                .on_press(move |s| connections::reconnect(s, team(kind), Some(app(kind))))
                .build_beside_chat(s, k)
                .key(format!("connector-reconnect-{kind}"))
        })
}

fn error_retry(k: &Kit, err: &str, retry: El, reconnect: Option<El>) -> El {
    card::v(6.0)
        .child(notice::danger(k, err))
        .child(card::wrap_row(6.0).child(retry).children(reconnect))
}

fn reply<'a>(s: &'a State, k: &Kit, path: &str, kind: &'static str) -> Result<&'a Value, Box<El>> {
    match s.panel_cache.get(path) {
        None => Err(Box::new(super::loading(k).key("connector-reading"))),
        Some(v) => match v["error"].as_str() {
            Some(err) => Err(Box::new(error_retry(
                k,
                err,
                retry_button(s, k, "connector-retry", kind),
                reconnect_button(s, k, v, kind),
            ))),
            None => Ok(v),
        },
    }
}

pub(super) fn refresh_error<'a>(s: &'a State, kind: &str) -> Option<&'a Value> {
    s.connector_widgets.stale_error[app_index(kind)][slot(kind)].as_ref()
}

fn stale_banner(s: &State, k: &Kit, kind: &'static str) -> Option<El> {
    let error = refresh_error(s, kind)?;
    Some(
        card::wrap_row(6.0)
            .key(format!("connector-stale-{kind}"))
            .px(8.0)
            .py(4.0)
            .radius(radius::MD)
            .fill(crate::theme::tint(k))
            .role("status")
            .child(
                rune::icon(&icons::CIRCLE_ALERT, 14.0)
                    .color(k.c.warning.fg)
                    .a11y_hidden(),
            )
            .child(
                card::wrap_text(
                    tr("更新失败，显示缓存数据"),
                    font(k, 12.0, 400.0),
                    k.c.warning.fg,
                )
                .flex_basis(140.0),
            )
            .child(retry_button(s, k, "connector-stale-retry", kind))
            .children(reconnect_button(s, k, error, kind)),
    )
}

fn synced_footer(s: &State, k: &Kit, kind: &str) -> Option<El> {
    let (app_i, idx) = (app_index(kind), slot(kind));
    if s.connector_widgets.stale_error[app_i][idx].is_some() {
        return None;
    }
    let ts = s.connector_widgets.synced_at[app_i][idx].as_deref()?;
    Some(
        row().w_full().justify_end().child(
            row()
                .key(format!("connector-synced-{kind}"))
                .px(8.0)
                .py(2.0)
                .radius(radius::PILL)
                .fill(theme::tint(k))
                .child(card::label(k, ts.to_owned(), 12.0, 400.0, k.c.text_muted)),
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
        "github" => {
            s.repositories.chosen.iter().any(|r| r == repo)
                && repositories(s, kind)
                    .binary_search_by(|name| name.as_str().cmp(repo))
                    .is_ok()
        }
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

pub(super) fn visit_cards(
    s: &State,
    kind: &str,
    repo: Option<&str>,
    limit: usize,
    mut visit: impl FnMut(&Value) -> bool,
) {
    if kind == "team-reports" {
        // Report data must not become a suggested card for another conversation.
        return;
    }
    let idx = slot(kind);
    if app(kind) == "github" {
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
            let year = chrono::Datelike::year(&chrono::Local::now());
            for found in value.list("projects") {
                let name = found["repo"].as_str().unwrap_or_default();
                if (repo.is_empty() || name == repo)
                    && has_project(s, kind, name)
                    && let Some(c) =
                        project(found, &[name.to_owned()], PrFilter::All, "", limit, year)
                    && !visit(&c)
                {
                    break;
                }
            }
        } else {
            let _ = project_stack(s, idx, &path, &picked, value)
                .stack
                .list("c")
                .iter()
                .all(&mut visit);
        }
        return;
    }
    let is_cal = app(kind) == "calendar";
    let path = if is_cal {
        calendar_path(s, kind)
    } else {
        notion_path(s, kind)
    };
    let Some(v) = s.panel_cache.get(&path) else {
        return;
    };
    let cache = if is_cal {
        &s.connector_widgets.calendar_cards[idx]
    } else {
        &s.connector_widgets.notion_cards[idx]
    };
    let build = |n| {
        if is_cal {
            day_cards_of(v, kind, n)
        } else {
            page_cards_of(v, n)
        }
    };
    if limit == usize::MAX || cache_warm(s, cache, &path, PrFilter::All, "") {
        let _ = feed_stack(s, cache, &path, || build(usize::MAX))
            .stack
            .list("c")
            .iter()
            .all(&mut visit);
    } else {
        let _ = build(limit).iter().all(&mut visit);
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

fn widget_search<E, C, S>(
    k: &Kit,
    edit: &rune::TextEdit,
    key: String,
    (label, placeholder): (&str, &str),
    access: E,
    clear: Option<(String, C)>,
    submit: Option<S>,
) -> El
where
    E: Fn(&mut WidgetState) -> &mut rune::TextEdit + Copy + 'static,
    C: Fn(&mut State) + Copy + 'static,
    S: Fn(&mut State) + 'static,
{
    let on_esc = clear.as_ref().map(|(_, f)| *f);
    let mut input = TextInput::new(edit)
        .label(tr(label))
        .placeholder(tr(placeholder))
        .on_edit(move |s: &mut State| access(&mut s.connector_widgets))
        .on_key(move |s: &mut State, ev, _| match on_esc {
            Some(f) if ev.key == rune::Key::Escape => {
                f(s);
                true
            }
            Some(_) => false,
            None => crate::theme::escape_clears(access(&mut s.connector_widgets), ev),
        });
    if let Some(sub) = submit {
        input = input.on_submit(move |s: &mut State, _| sub(s));
    }
    if let Some((ckey, on_clear)) = clear {
        input = input.trailing(super::panels::search_clear(
            k,
            ckey,
            "清除搜索",
            false,
            on_clear,
        ));
    }
    crate::theme::search(k, input, edit.focused).key(key)
}

pub(super) fn menu(s: &State, k: &Kit) -> Option<super::menu::Menu> {
    let kind = menu_kind(s);
    if team(kind) && !s.hooks.session().is_team_admin(s) {
        return None;
    }
    let names = repositories(s, kind);
    let narrow = super::island_dock::narrow(s);
    let width = if narrow {
        (super::island_dock::window_width(s) - 16.0).max(156.0)
    } else {
        let label = names.iter().max_by_key(|n| n.len()).map_or(0.0, |n| {
            rune::text::measure(n, &[], font(k, 13.0, 500.0), None).0
        });
        (label + 48.0).ceil().clamp(208.0, 320.0)
    };
    let (row_width, inner) = (width - 8.0, width - 24.0);
    let mut list = super::menu::Menu::new(width).compact().sheet(narrow);
    if names.is_empty() {
        let (repos_path, face) = (at(kind, REPOS), font(k, 12.0, 400.0));
        let error = s
            .panel_cache
            .get(&repos_path)
            .and_then(|v| v["error"].as_str())
            .or_else(|| {
                team(kind)
                    .then(|| s.panel_cache.get(TEAM_SETTINGS)?["error"].as_str())
                    .flatten()
            });
        let raw_msg = |key, msg: String, color, retry: Option<El>| {
            let wrap = rune::text::RichLayoutOptions::new().wrap_anywhere();
            let h = rune::text::measure_with(&msg, &[], face, Some(inner), wrap).1
                + if retry.is_some() { 44.0 } else { 12.0 };
            let box_el = card::v(6.0)
                .key(key)
                .px(8.0)
                .py(6.0)
                .child(text(msg).font(face).color(color).wrap_anywhere())
                .children(retry);
            (box_el, h)
        };
        let (body, h) = match (error, s.panel_cache.get(&repos_path)) {
            (Some(err), _) => raw_msg(
                "github-repos-failed",
                t_server(err),
                theme::danger(k),
                Some(row().child(super::panels::line_action(
                    k,
                    "github-repo-menu-retry",
                    "重试",
                    !s.ready,
                    move |s| open_menu(s, kind),
                ))),
            ),
            (None, Some(cached)) => raw_msg(
                "github-repos-empty",
                tr(if cached.is_array() {
                    "还没有已授权的 GitHub 仓库。"
                } else {
                    "无法读取仓库。"
                }),
                k.c.text_muted,
                None,
            ),
            (None, None) => (super::loading(k).key("github-repos-loading"), 78.0),
        };
        return Some(list.raw(body, row_width, h));
    }
    let picked = chosen(s, kind, &names);
    let repo_label = tr("仓库");
    let picked_count = picked.len().to_string();
    let face = font(k, 12.0, 500.0);
    let shown = s
        .repositories
        .pr_preview
        .or_else(|| {
            if team(kind) {
                s.panel_cache.get(TEAM_SETTINGS)?["count"]
                    .as_u64()
                    .and_then(|c| u8::try_from(c).ok())
            } else {
                s.repositories.pr_count
            }
        })
        .unwrap_or(PULLS);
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
        |s: &mut State, c| s.repositories.pr_preview = Some(c.round() as u8),
        move |s: &mut State, c| {
            s.repositories.pr_preview = None;
            let count = c.round() as u8;
            if team(kind) {
                save_team_settings(s, json!({"count": count}));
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
            card::h(8.0)
                .key("github-repos-count")
                .px(8.0)
                .child(
                    text(repo_label)
                        .font(face)
                        .color(k.c.text_muted)
                        .max_lines(1),
                )
                .child(el().grow(1.0).h(1.0).fill(theme::separator(k)))
                .child(
                    text(picked_count)
                        .font(theme::tnum(face))
                        .color(k.c.text_muted)
                        .max_lines(1),
                ),
            row_width,
            20.0,
        );
    if names.len() > 6 {
        let search = widget_search(
            k,
            &s.connector_widgets.repo_query,
            "github-repo-menu-search".into(),
            ("搜索仓库", "搜索仓库"),
            |w| &mut w.repo_query,
            None::<(String, fn(&mut State))>,
            None::<fn(&mut State)>,
        )
        .w_full();
        list = list.raw(
            row()
                .key("github-repos-filter")
                .w_full()
                .px(4.0)
                .py(2.0)
                .child(search),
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
    let names: Arc<[String]> = if query.is_empty() {
        names
    } else {
        names
            .iter()
            .filter(|n| n.to_ascii_lowercase().contains(&query))
            .cloned()
            .collect::<Vec<_>>()
            .into()
    };
    let pending = team(kind) && (s.busy || !team_settings_ready(s));
    if names.is_empty() {
        return Some(
            list.raw(
                row()
                    .key("github-repos-no-match")
                    .px(8.0)
                    .center_y()
                    .child(text(tr("没有找到")).font(face).color(k.c.text_muted)),
                row_width,
                24.0,
            ),
        );
    }
    let (row_height, gap) = list.row_metrics();
    let height = (row_height + gap) * names.len() as f32 - gap;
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
        card::memo_env(s, k),
    );
    let rows = rune::region_with("github-repository-list", version, || {
        let (picked, kit, keys) = (picked.clone(), k.clone(), names.clone());
        super::virtual_column()
            .w_full()
            .h(height)
            .gap(gap)
            .virtual_rows(
                names.len(),
                row_height,
                move |_: &State, i| format!("repository-{}", keys[i]).into(),
                move |_: &State, i| {
                    let name = &names[i];
                    let checked = picked.contains(name);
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
                    if pending || (!checked && picked.len() >= LIMIT) {
                        super::menu::disabled_line(line)
                    } else {
                        let repo = name.clone();
                        line.on_press(move |s: &mut State| toggle(s, kind, &repo))
                    }
                },
            )
            .virtual_rows_version(keys_version)
    });
    Some(list.raw(rows, row_width, height))
}

fn choose_repos(s: &State, k: &Kit, kind: &'static str) -> El {
    theme::Button::new(tr("选择仓库"))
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
    let (slot, tail) = (slot(kind), if team(kind) { "-team" } else { "" });
    let current = s.connector_widgets.pr_filter[slot];
    let strip_key = format!("github-pr-filter{tail}");
    let iconic = width < 290.0 + (s.font_size - 14.0).max(0.0) * 10.0;
    let mut strip = choices(k, &strip_key, "筛选 PR");
    for (filter, part, glyph) in [
        (PrFilter::All, "all", &icons::GRID2_X2),
        (PrFilter::Merged, "merged", &icons::CHECK),
        (PrFilter::Open, "open", &icons::GIT_BRANCH),
        (PrFilter::Draft, "draft", &super::panels::icons::PENCIL),
        (PrFilter::Closed, "closed", &icons::X),
    ] {
        strip = strip.child(named(
            s,
            k,
            &strip_key,
            &format!("github-pr-filter-{part}{tail}"),
            &tr(filter.state().unwrap_or("全部")),
            glyph,
            iconic,
            current == filter,
            false,
            move |s| s.connector_widgets.pr_filter[slot] = filter,
        ));
    }
    row()
        .key("github-pr-filter-row")
        .w_full()
        .child(strip.shrink().min_w(0.0).scroll_x())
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

fn hash_dev_overview(bots: &[Value]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bots.len().hash(&mut h);
    for b in bots {
        (
            b["bot_id"].as_str(),
            b["name"].as_str(),
            b["status"].as_str(),
            b["thread_id"].as_str(),
        )
            .hash(&mut h);
        for pr in bot_prs(b) {
            pr.hash(&mut h);
        }
    }
    h.finish()
}

fn dev_overview_strip(s: &State, k: &Kit, id: &str, kind: &'static str) -> Option<El> {
    if !s.developer {
        return None;
    }
    let bots = s.dev_overview[slot(kind)]
        .data
        .as_ref()?
        .get("bots")?
        .as_array()
        .filter(|b| !b.is_empty())?;
    let tail = if team(kind) { "-team" } else { "" };
    let (folded, flip) = folding(s, id, "bot-status");
    let detached = !s.fixture && super::island_dock::detached(s, id);
    let reduced = s.motion.reduced_motion();
    let ver = (
        hash_dev_overview(bots),
        folded,
        detached,
        reduced,
        conversation::typing(s, super::quota::PHONE),
        card::memo_env(s, k),
    );
    Some(rune::memo(format!("dev-overview-strip{tail}"), ver, || {
        let header = card::interactive(
            conversation::goes_on_typing(s, row())
                .key(format!("dev-overview-fold{tail}"))
                .w_full()
                .min_w(0.0)
                .min_h(32.0)
                .px(10.0)
                .gap(8.0)
                .center_y(),
            k,
            "button",
            tr("Bot 状态"),
            true,
            radius::XS,
        )
        .expanded(!folded)
        .child(
            card::label(k, tr("Bot 状态"), 12.0, 600.0, k.c.text_weak)
                .max_lines(1)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(crate::view::disclosure_chevron(k, !folded))
        .on_press(flip);
        let mut strip = card::v(4.0)
            .key(format!("dev-overview-strip{tail}"))
            .min_w(0.0)
            .padding(4.0)
            .radius(radius::MD)
            .fill(theme::face_fill(k))
            .border(1.0, k.c.border_muted)
            .child(header);
        if folded {
            return strip;
        }
        let pr_chip = |bot_id: &str, repo: &str, number: u64, url: String, again: bool| {
            let caption = format!("#{number}");
            let chip = card::interactive(
                row()
                    .key(format!(
                        "dev-overview-pr-{bot_id}-{number}{}{tail}",
                        if again { "-again" } else { "" }
                    ))
                    .h(24.0)
                    .px(6.0)
                    .center_y()
                    .radius(radius::PILL)
                    .fill(k.c.text_base.alpha(0.05)),
                k,
                "button",
                format!("{repo} {caption}"),
                !again,
                radius::PILL,
            )
            .child(
                text(caption)
                    .font(crate::theme::tnum(font(k, 12.0, 500.0)))
                    .color(k.c.text_accent)
                    .max_lines(1),
            )
            .on_press(move |s: &mut State| {
                if s.connector_widgets.no_card[slot(kind)] || !pull::open_link_with(s, &url, kind) {
                    s.dispatch(Action::OpenUrl(url.clone()));
                }
            });
            if again { chip.a11y_hidden() } else { chip }
        };
        for bot in bots {
            let Some(bot_id) = bot.str_nonempty("bot_id") else {
                continue;
            };
            let (name, status) = (
                bot.str_nonempty("name").unwrap_or(bot_id),
                bot["status"].as_str().unwrap_or("idle"),
            );
            let working = status == "running";
            let (jump_id, jump_thread) = (
                bot_id.to_owned(),
                bot.str_nonempty("thread_id").map(str::to_owned),
            );
            let mark = if working {
                super::parts::activity(k, MARK).key(format!("dev-overview-working-{bot_id}{tail}"))
            } else {
                let color = match status {
                    "waiting_approval" => k.c.warning.fg,
                    "failed" => crate::theme::danger(k),
                    _ => k.c.text_muted.alpha(0.55),
                };
                el().size(MARK, MARK).center().child(
                    el().size(6.0, 6.0)
                        .radius(radius::PILL)
                        .fill(color)
                        .a11y_hidden(),
                )
            };
            let label = if working {
                format!("{name} {}", tr("工作中"))
            } else {
                name.to_owned()
            };
            let bot_btn = card::interactive(
                row()
                    .key(format!("dev-overview-bot-{bot_id}{tail}"))
                    .grow(1.0)
                    .min_w(0.0)
                    .min_h(24.0)
                    .px(10.0)
                    .gap(6.0)
                    .center_y(),
                k,
                "button",
                label,
                true,
                radius::XS,
            )
            .child(mark)
            .child(
                card::label(k, name, 12.0, 500.0, k.c.text_base)
                    .max_lines(1)
                    .truncate(),
            )
            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                s.select_bot_and_thread(&jump_id, jump_thread.as_deref());
                conversation::type_next(s, tx);
                if detached {
                    crate::desktop::return_to_window();
                }
            });
            let mut line = card::h(4.0).min_w(0.0).child(bot_btn);
            let prs = bot_prs(bot);
            let chips = prs
                .iter()
                .map(|(r, num, u)| pr_chip(bot_id, r, *num, u.clone(), false));
            if prs.len() <= 1 || reduced {
                line = line.children(chips);
            } else {
                let (n, first) = (prs.len(), &prs[0]);
                let column = col()
                    .children(chips)
                    .child(pr_chip(bot_id, first.0, first.1, first.2.clone(), true))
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
                        .clip_rounded(radius::PILL)
                        .child(column),
                );
            }
            strip = strip.child(line);
        }
        strip
    }))
}

fn pr_search_box(s: &State, k: &Kit, kind: &'static str) -> El {
    let (idx, tail) = (slot(kind), if team(kind) { "-team" } else { "" });
    let edit = &s.connector_widgets.pr_query[idx];
    let search = widget_search(
        k,
        edit,
        format!("github-pr-search{tail}"),
        ("搜索 PR", "搜索 PR 标题、编号或作者"),
        move |w| &mut w.pr_query[idx],
        (!edit.text.is_empty()).then(|| {
            (
                format!("github-pr-search-clear{tail}"),
                move |s: &mut State| card::clear_edit(&mut s.connector_widgets.pr_query[idx]),
            )
        }),
        None::<fn(&mut State)>,
    );
    row()
        .key("github-pr-search-row")
        .w_full()
        .center_y()
        .child(search.grow(1.0).min_w(0.0))
}

fn cache_warm(
    s: &State,
    cache: &std::cell::RefCell<Option<PrCards>>,
    path: &str,
    filter: PrFilter,
    query: &str,
) -> bool {
    cache.borrow().as_ref().is_some_and(|c| {
        c.revision == s.panel_cache.revision(path)
            && c.path == path
            && c.filter == filter
            && c.query == query
            && c.language == genmubot_client_core::i18n::current()
            && c.date == chrono::Local::now().date_naive()
    })
}

fn cached_stack<'a>(
    s: &'a State,
    cache: &'a std::cell::RefCell<Option<PrCards>>,
    path: &str,
    filter: PrFilter,
    query: &str,
    build: impl FnOnce() -> (usize, Vec<Value>),
) -> std::cell::Ref<'a, PrCards> {
    if !cache_warm(s, cache, path, filter, query) {
        let (received, cards) = build();
        cache.replace(Some(PrCards {
            revision: s.panel_cache.revision(path),
            path: path.to_owned(),
            filter,
            query: query.to_owned(),
            language: genmubot_client_core::i18n::current(),
            date: chrono::Local::now().date_naive(),
            received,
            stack: with_children(json!({"t": "stack"}), cards),
        }));
    }
    std::cell::Ref::map(cache.borrow(), |c| c.as_ref().unwrap())
}

fn project_stack<'a>(
    s: &'a State,
    idx: usize,
    path: &str,
    picked: &[String],
    value: &Value,
) -> std::cell::Ref<'a, PrCards> {
    let filter = s.connector_widgets.pr_filter[idx];
    let query = s.connector_widgets.pr_query[idx].text.trim();
    cached_stack(
        s,
        &s.connector_widgets.pr_cards[idx],
        path,
        filter,
        query,
        || {
            if path == TEAM_FEED {
                project_cards(&team_projects(value), value, filter, query)
            } else {
                project_cards(picked, value, filter, query)
            }
        },
    )
}

fn feed_stack<'a>(
    s: &'a State,
    cache: &'a std::cell::RefCell<Option<PrCards>>,
    path: &str,
    build: impl FnOnce() -> Vec<Value>,
) -> std::cell::Ref<'a, PrCards> {
    cached_stack(s, cache, path, PrFilter::All, "", || (0, build()))
}

fn feed_parts(s: &State, k: &Kit, id: &str, stack: &Value, none: &str) -> El {
    if stack["c"].as_array().is_some_and(Vec::is_empty) {
        parts(s, k, id, Vec::new(), none)
    } else {
        super::widget::parts(s, k, id, stack)
    }
}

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
    let Some(kind) = kind(item) else {
        return build();
    };
    let idx = slot(kind);
    let slot_cache = match app(kind) {
        "github" => &s.connector_widgets.pr_cards[idx],
        "calendar" => &s.connector_widgets.calendar_cards[idx],
        "notion" => &s.connector_widgets.notion_cards[idx],
        _ => return build(),
    };
    let cache = slot_cache.borrow();
    let Some(f) = cache
        .as_ref()
        .filter(|f| f.stack.list("c").iter().any(|c| std::ptr::eq(c, card)))
    else {
        return build();
    };
    let ver = (
        (
            f.revision,
            &f.path,
            f.filter.state(),
            &f.query,
            f.language,
            f.date,
        ),
        (
            kind,
            item["name"].as_str(),
            read_only(item),
            super::widget::parts_env(s, id),
            card::memo_env(s, k),
        ),
    );
    super::readable::readable_memo(format!("{id}-{key}"), ver, build)
}

fn github(s: &State, k: &Kit, id: &str, kind: &'static str, width: f32) -> (Option<El>, El) {
    let mut page = col()
        .gap(10.0)
        .children(stale_banner(s, k, kind))
        .children(dev_overview_strip(s, k, id, kind));
    let (path, picked) = if team(kind) {
        (TEAM_FEED.to_owned(), Vec::new())
    } else {
        match reply(s, k, REPOS, kind) {
            Err(status) => return (None, page.child(*status)),
            Ok(list) if !list.is_array() => {
                return (None, page.child(notice::danger(k, tr("无法读取仓库。"))));
            }
            Ok(_) => {}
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
        Ok(v) => v,
        Err(status) => return (None, page.child(*status)),
    };
    let feed = project_stack(s, slot(kind), &path, &picked, value);
    let count = feed.received;
    if count == 0 && team(kind) {
        return (
            None,
            if s.hooks.session().is_team_admin(s) {
                page.child(choose_repos(s, k, kind))
            } else {
                page.child(parts(s, k, id, Vec::new(), "管理员尚未选择共享仓库。"))
                    .children(synced_footer(s, k, kind))
            },
        );
    }
    if !team(kind) && count != picked.len() {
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
        card::v(6.0)
            .child(pr_search_box(s, k, kind))
            .child(pr_filter_chips(s, k, width, kind))
    });
    (
        tools,
        page.child(feed_parts(s, k, id, &feed.stack, "没有符合筛选条件的 PR"))
            .children(synced_footer(s, k, kind)),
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
    let current_year = chrono::Datelike::year(&chrono::Local::now());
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
                current_year,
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
    if ["subject", "author"].iter().any(|k| {
        pr[*k]
            .as_str()
            .is_some_and(|s| s.to_ascii_lowercase().contains(&lower))
    }) {
        return true;
    }
    pr["number"].as_u64().is_some_and(|n| {
        let q_num = lower.strip_prefix('#').unwrap_or(&lower);
        format!("#{n}").contains(&lower) || (!q_num.is_empty() && n.to_string().contains(q_num))
    })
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
    for (zh, kind) in [
        ("已合并", Mark::Merged),
        ("开放中", Mark::Open),
        ("已关闭", Mark::Closed),
        ("草稿", Mark::Draft),
        ("检查未报告", Mark::Unreported),
        ("审阅未报告", Mark::Unreported),
    ] {
        if is(label, zh) {
            return kind;
        }
    }
    if rank(label).is_some_and(|at| at < WRONG) {
        Mark::Wrong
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
#[cfg(test)]
fn pull_row(repo: &str, private: bool, pr: &Value) -> Option<Value> {
    pull_row_in_year(
        repo,
        private,
        pr,
        chrono::Datelike::year(&chrono::Local::now()),
    )
}

fn pull_row_in_year(repo: &str, private: bool, pr: &Value, current_year: i32) -> Option<Value> {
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
        (_, Some((_, label))) => (label, ""),
        _ => (state, ""),
    };
    let mut row = row_of(
        pr["subject"].as_str().unwrap_or(""),
        &pr["updated_at"]
            .as_str()
            .and_then(|at| day_in_year(at, current_year))
            .unwrap_or_default(),
        Some(&github_page(&format!("/{repo}/pull/{number}"), private)),
    );
    let mut notes = vec![json!([stands, tone]), json!([format!("#{number}"), ""])];
    if let Some(tracker) = tracked_bot(pr) {
        let bot_name = tracker["bot_name"].as_str().unwrap_or("").trim();
        let active = tracker["following"] == true || tracker["working"] == true;
        let tag = match (bot_name.is_empty(), active) {
            (true, true) => tr("Bot 跟进中"),
            (true, false) => tr("Bot 负责"),
            (false, true) => t("{0} 跟进中", &[bot_name]),
            (false, false) => bot_name.to_owned(),
        };
        notes.push(json!([tag, ""]));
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
    current_year: i32,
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
            .filter_map(|pr| pull_row_in_year(repo, private, pr, current_year))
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

/// The day something happened, the year only when it is not `current_year`.
fn day_in_year(at: &str, current_year: i32) -> Option<String> {
    use chrono::Datelike;
    let at = when(at)?;
    let form = if at.year() == current_year {
        "%m-%d"
    } else {
        "%Y-%m-%d"
    };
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
    const DAYS: [&str; 7] = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"];
    tr(DAYS[day.num_days_from_monday() as usize])
}

fn week_range_label(week_offset: i32) -> String {
    let start =
        chrono::Local::now().date_naive() + chrono::Duration::days(i64::from(week_offset) * 7);
    let end = start + chrono::Duration::days(6);
    format!("{} ~ {}", start.format("%m-%d"), end.format("%m-%d"))
}

/// One foldable card per day, its events in order.
#[cfg(test)]
fn day_cards(value: &Value, kind: &str) -> Vec<Value> {
    day_cards_of(value, kind, usize::MAX)
}

fn day_cards_of(value: &Value, kind: &str, row_limit: usize) -> Vec<Value> {
    use chrono::Datelike;
    let today = chrono::Local::now().date_naive();
    let tomorrow = today.succ_opt().unwrap_or(today);
    let mut days: Vec<(Option<chrono::NaiveDate>, Vec<Value>)> = Vec::new();
    for event in value.list("events").iter().take(row_limit) {
        let date = day_of(event);
        let time = if let Some((first, last)) = calendar::day_span(event) {
            format!("{} – {}", first.format("%m-%d"), last.format("%m-%d"))
        } else if event["all_day"] == true {
            tr("全天")
        } else {
            let clk = |k| {
                event[k]
                    .as_str()
                    .and_then(when)
                    .map(|t| t.format("%H:%M").to_string())
            };
            match (clk("start"), clk("end")) {
                (Some(s), Some(e)) => format!("{s} – {e}"),
                (Some(s), None) => s,
                _ => String::new(),
            }
        };
        let video = card::https_url(event, "meeting_url").map(|_| tr("视频会议"));
        let meta = [
            time.as_str(),
            event["place"].as_str().unwrap_or(""),
            video.as_deref().unwrap_or(""),
        ]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("\u{2003}");
        let url = card::https_url(event, "url").or_else(|| {
            event
                .str_nonempty("id")
                .map(|_| "https://calendar.google.com")
        });
        let mut row = row_of(&calendar::event_title(event), &meta, url);
        row["p"]["calendar_event"] = event.clone();
        row["p"]["calendar_kind"] = json!(kind);
        match days.last_mut() {
            Some((day, rows)) if *day == date => rows.push(row),
            _ => days.push((date, vec![row])),
        }
    }
    days.into_iter()
        .map(|(date, rows)| {
            let props = match date {
                Some(d) => {
                    let head = if d == today { tr("今天") } else if d == tomorrow { tr("明天") } else { d.format("%m-%d").to_string() };
                    json!({"title": format!("{head}\u{2003}{}", weekday_label(d.weekday())), "fold": d.format("%Y-%m-%d").to_string()})
                }
                None => json!({"title": ""}),
            };
            rows_card(props, rows)
        })
        .collect()
}

fn calendar(s: &State, k: &Kit, id: &str, kind: &'static str) -> (Option<El>, El) {
    let (idx, tail) = (slot(kind), if team(kind) { "-team" } else { "" });
    let week = s.connector_widgets.calendar_week[idx];
    let nav = |delta: i32| {
        move |s: &mut State| {
            s.connector_widgets.calendar_week[idx] = if delta == 0 {
                0
            } else {
                (s.connector_widgets.calendar_week[idx] + delta).clamp(-4, 8)
            };
            read(s);
        }
    };
    let range = week_range_label(week);
    let center = if week == 0 {
        row()
            .key(format!("calendar-today{tail}"))
            .grow(1.0)
            .min_w(0.0)
            .min_h(28.0)
            .flex_wrap()
            .gaps(0.0, 8.0)
            .center()
            .child(card::label(k, tr("今天"), 12.0, 500.0, k.c.text_base))
            .child(card::label(k, range, 12.0, 500.0, k.c.text_base))
    } else {
        row().grow(1.0).min_w(0.0).h(28.0).center().child(
            theme::Button::new(&range)
                .compact()
                .variant(rune_kit::ButtonVariant::Neutral)
                .disabled(!s.ready)
                .on_press(nav(0))
                .build_beside_chat(s, k)
                .key(format!("calendar-today{tail}"))
                .label(format!("{}, {range}", tr("回到今天")))
                .help(tr("回到今天")),
        )
    };
    let tool = |part, tip, glyph: &'static rune::Icon, off, on: fn(&mut State, &'static str)| {
        icon_button_off(
            format!("calendar-{part}{tail}"),
            tr(tip),
            glyph,
            28.0,
            k,
            off,
            move |s| on(s, kind),
        )
    };
    let toolbar = card::h(4.0)
        .child(icon_button_off(
            format!("calendar-prev{tail}"),
            tr("上一周"),
            &super::panels::icons::CHEVRON_LEFT,
            28.0,
            k,
            !s.ready || week <= -4,
            nav(-1),
        ))
        .child(center)
        .child(icon_button_off(
            format!("calendar-next{tail}"),
            tr("下一周"),
            &icons::CHEVRON_RIGHT,
            28.0,
            k,
            !s.ready || week >= 8,
            nav(1),
        ))
        .child(tool(
            "new",
            "新建日程",
            &icons::PLUS,
            !s.ready,
            calendar::create,
        ));
    let mut page = col().gap(10.0).children(stale_banner(s, k, kind));
    let path = calendar_path(s, kind);
    let current_ok = s.panel_cache.get(&path).filter(|v| v["error"].is_null());
    fn ok_cals(v: &Value) -> Option<&[Value]> {
        v["calendars"]
            .as_array()
            .filter(|c| c.len() > 1)
            .map(Vec::as_slice)
    }
    let calendars = current_ok
        .and_then(ok_cals)
        .or_else(|| {
            s.panel_cache
                .get(&at(kind, CALENDAR))
                .filter(|v| v["error"].is_null())
                .and_then(ok_cals)
        })
        .unwrap_or_else(|| s.connector_widgets.calendar_list[idx].as_slice());
    if calendars.len() > 1 {
        let active_id = s.connector_widgets.calendar_id[idx]
            .as_deref()
            .or_else(|| current_ok.and_then(|v| v["calendar_id"].as_str()))
            .unwrap_or("primary");
        let strip_key = format!("calendar-list{tail}");
        let strip = card::choice_strip(
            k,
            &strip_key,
            "选择日历",
            Some(7.0),
            calendars.iter().enumerate().filter_map(|(i, cal)| {
                let cid = cal.str_nonempty("id")?;
                let is_primary = cal["primary"] == true || cid == "primary";
                let target_id = (!is_primary).then(|| cid.to_owned());
                Some((
                    format!("calendar-select-{i}{tail}"),
                    cal.str_nonempty("name").unwrap_or(cid).to_owned(),
                    active_id == cid || (active_id == "primary" && is_primary),
                    !s.ready,
                    move |s: &mut State| {
                        s.connector_widgets.calendar_id[idx] = target_id.clone();
                        read(s);
                    },
                ))
            }),
        )
        .gap(0.0);
        page = page.child(row().w_full().child(strip.shrink().min_w(0.0).scroll_x()));
    }
    let value = match reply(s, k, &path, kind) {
        Ok(v) => v,
        Err(status) => return (Some(toolbar), page.child(*status)),
    };
    let none = if week == 0 {
        "未来 7 天没有日程。"
    } else {
        "这一周没有日程。"
    };
    let feed = feed_stack(s, &s.connector_widgets.calendar_cards[idx], &path, || {
        day_cards_of(value, kind, usize::MAX)
    });
    (
        Some(toolbar),
        page.child(feed_parts(s, k, id, &feed.stack, none))
            .children(synced_footer(s, k, kind)),
    )
}

fn search(s: &mut State, kind: &str) {
    let slot = slot(kind);
    let words = s.connector_widgets.query[slot].text.trim().to_owned();
    s.connector_widgets.searched[slot] = (!words.is_empty()).then_some(words);
    s.panel_cache.remove(&notion_path(s, kind));
    read(s);
}

#[cfg(test)]
fn page_cards(value: &Value) -> Vec<Value> {
    page_cards_of(value, usize::MAX)
}

fn page_cards_of(value: &Value, mut remaining: usize) -> Vec<Value> {
    let year = chrono::Datelike::year(&chrono::Local::now());
    let untitled = tr("未命名");
    let mut cards = Vec::new();
    for (title, pages) in value
        .list("sections")
        .iter()
        .map(|s| (s["label"].as_str(), &s["pages"]))
        .chain(std::iter::once((None, &value["pages"])))
    {
        if remaining == 0 {
            break;
        }
        let rows: Vec<Value> = pages
            .as_list()
            .iter()
            .take(remaining)
            .map(|item| {
                let name = item.str_nonempty("title").unwrap_or(&untitled);
                let name = item["icon"]
                    .as_str()
                    .filter(|i| !i.contains('/'))
                    .map_or_else(|| name.to_owned(), |i| format!("{i} {name}"));
                let edited = item["edited"]
                    .as_str()
                    .and_then(|at| day_in_year(at, year))
                    .unwrap_or_default();
                let url = card::https_url(item, "url");
                let mut row = row_of(&name, &edited, url);
                row["p"]["notion"] = json!(url);
                row
            })
            .collect();
        remaining = remaining.saturating_sub(rows.len());
        if !rows.is_empty() {
            let mut props = json!({"title": title});
            if let Some(label) = title {
                props["fold"] = json!(label);
            }
            cards.push(rows_card(props, rows));
        }
    }
    cards
}

fn notion(s: &State, k: &Kit, id: &str, kind: &'static str) -> (Option<El>, El) {
    let state = &s.connector_widgets;
    let (slot, tail) = (slot(kind), if team(kind) { "-team" } else { "" });
    let has_search = !state.query[slot].text.is_empty() || state.searched[slot].is_some();
    let clear_notion = move |s: &mut State| {
        card::clear_edit(&mut s.connector_widgets.query[slot]);
        s.connector_widgets.searched[slot] = None;
        read(s);
    };
    let search_box = widget_search(
        k,
        &state.query[slot],
        format!("notion-search{tail}"),
        ("搜索 Notion", "搜索 Notion"),
        move |w| &mut w.query[slot],
        has_search.then(|| (format!("notion-search-clear{tail}"), clear_notion)),
        Some(move |s: &mut State| search(s, kind)),
    );
    let top = card::h(6.0)
        .child(search_box.grow(1.0).min_w(0.0))
        .child(icon_button_off(
            format!("notion-new{tail}"),
            tr("新建页面"),
            &icons::PLUS,
            super::panels::KEY,
            k,
            !s.ready || state.notion_grants[slot].is_none(),
            move |s: &mut State| notion::create(s, kind),
        ));
    let page = col().gap(10.0).children(stale_banner(s, k, kind));
    let path = notion_path(s, kind);
    let value = match reply(s, k, &path, kind) {
        Ok(value) => value,
        Err(status) => return (Some(top), page.child(*status)),
    };
    let none = if state.searched[slot].is_some() {
        "没有找到"
    } else {
        "没有页面"
    };
    let feed = feed_stack(s, &s.connector_widgets.notion_cards[slot], &path, || {
        page_cards_of(value, usize::MAX)
    });
    (
        Some(top),
        page.child(feed_parts(s, k, id, &feed.stack, none))
            .children(synced_footer(s, k, kind)),
    )
}

#[cfg(test)]
mod tests;
