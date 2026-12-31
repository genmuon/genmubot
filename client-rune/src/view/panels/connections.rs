//! The owner’s connection catalog and transient authorization state.
use super::*;
use crate::view::{bot_details, compact_off, connector_widget, icons as glyphs};
use genmubot_client_core::{Api, i18n::t_server};
use rune::Tx;
use rune_kit::ButtonVariant;
use serde_json::{Map, json};
use std::{
    collections::{BTreeMap, HashMap},
    fmt,
    time::{Duration, Instant},
};
use url::Url;

mod banner;
pub(crate) mod brands;

pub(crate) const REPOSITORIES: &str = "/connectors/github/repositories";
const TEAM_REPOSITORIES: &str = "/connectors/github/repositories?shared=1";
pub const TEAM: &str = "/connectors?shared=1";
use crate::view::quota::PHONE;
const WAIT_TIME: Duration = Duration::from_secs(2);
const AUTH_TIME: Duration = Duration::from_secs(600);
const MORE: &str = "connection-more";

fn close_more_menu(s: &mut State) {
    if crate::view::select_open(s, MORE) {
        s.edits.remove(crate::view::SELECT_OPEN);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Connect,
    Save,
    Verify,
    /// The CLI a connector runs through, when the machine has none and the owner says yes.
    Install,
    Disconnect,
    Wait,
    /// A server of the owner's own, by its address or local command. Its id comes back from the server.
    Add,
    /// Import server definitions from a JSON object containing mcpServers.
    Import,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum AddMode {
    #[default]
    Https,
    Stdio,
    Json,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Scope {
    pub(crate) session: u32,
    id: String,
    serial: u64,
    kind: Kind,
    team: bool,
}

#[derive(Clone, Debug)]
pub struct RepositoryRead {
    pub(crate) session: u32,
    generation: u64,
    pub(crate) path: &'static str,
}

#[derive(Clone)]
pub struct Request {
    pub(crate) scope: Scope,
    credentials: Map<String, Value>,
    wait_state: Option<String>,
}

impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectorRequest")
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

pub(crate) struct SkippedImport {
    pub(crate) name: String,
    pub(crate) reason: String,
}

pub(crate) enum Answer {
    Connector(Value),
    Imported {
        added: Vec<Value>,
        skipped: Vec<SkippedImport>,
    },
    Authorization {
        url: Url,
        state: Option<String>,
    },
    Pending,
    /// An added server is gone from the catalog altogether.
    Removed,
}

impl fmt::Debug for Answer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Connector(_) => "Connector(<redacted>)",
            Self::Imported { .. } => "Imported(<redacted>)",
            Self::Authorization { .. } => "Authorization(<redacted>)",
            Self::Pending => "Pending",
            Self::Removed => "Removed",
        })
    }
}

struct Authorization {
    url: Url,
    state: Option<String>,
    baseline: Value,
    deadline: Instant,
    next_wait: Instant,
}

#[derive(Default)]
pub(crate) struct ConnectionState {
    // A Bot's settings can be open over a different chat. Never infer the target from selection.
    source_bot: Option<(Option<u32>, String)>,
    category: Option<String>,
    selected: Option<String>,
    /// The form for a server of the owner's own is open in place of the list.
    adding: bool,
    add_mode: AddMode,
    edits: HashMap<String, TextEdit>,
    disclosure: bool,
    confirm: bool,
    invite: bool,
    error: Option<String>,
    notice: Option<String>,
    pending: Option<Scope>,
    authorization: Option<Authorization>,
    serial: u64,
    /// The newest repository read; an older one that lands later is dropped.
    repositories: u64,
    team: bool,
    /// The kind of widget the app is being connected for; see [`connect_widget`].
    widget: Option<&'static str>,
}

fn team_loading(s: &State) -> bool {
    s.connections.team && team_tab(s) && !s.panel_cache.contains_key(TEAM)
}

fn catalog(s: &State) -> &[Value] {
    let list = if s.connections.team {
        s.panel_cache
            .get(TEAM)
            .filter(|_| team_tab(s))
            .map(|team| &team["connectors"])
    } else {
        Some(&s.boot["connectors"])
    };
    list.and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

fn rows(s: &mut State, team: bool) -> Option<&mut Vec<Value>> {
    if team {
        s.panel_cache.get_mut(TEAM)?["connectors"].as_array_mut()
    } else {
        s.boot["connectors"].as_array_mut()
    }
}

fn team_tab(s: &State) -> bool {
    s.hooks.session().is_team_admin(s)
}

fn show_team(s: &mut State, team: bool) {
    s.connections.source_bot = None;
    select(s, None);
    s.connections.team = team;
    s.connections.category = None;
    if team {
        s.dispatch(Action::ReadPanel(TEAM.into()));
    }
}

pub(in crate::view) fn can_reconnect(s: &State, team: bool) -> bool {
    (!team || team_tab(s))
        && s.connections.pending.is_none()
        && s.connections.authorization.is_none()
        && !(active(s) && has_detail(s))
}

pub(in crate::view) fn reconnect(s: &mut State, team: bool, id: Option<&str>) {
    open_catalog(s, team, id, None);
}

fn open_catalog(s: &mut State, team: bool, id: Option<&str>, bot: Option<&str>) {
    if !s.ready || s.busy || !can_reconnect(s, team) {
        return;
    }
    crate::view::market::sheet::open(s, crate::view::market::sheet::APPS);
    show_team(s, team);
    if let Some(bot) = bot {
        s.connections.source_bot = Some((s.backend_session, bot.to_owned()));
        s.edits.remove(SEARCH);
    }
    if let Some(id) = id {
        select(s, Some(id.to_owned()));
    }
}

/// Opens the service a Bot asked for, over another one's page too. Something typed there, a
/// question or a sign-in under way stays, and only comes to the front.
pub(in crate::view) fn open_asked(s: &mut State, id: &str) {
    crate::view::market::sheet::open(s, crate::view::market::sheet::APPS);
    let state = &s.connections;
    let there = state.selected.as_deref() == Some(id) && !state.team;
    let busy = state.pending.is_some()
        || state.authorization.is_some()
        || state.confirm
        || state.edits.values().any(|edit| !edit.text.is_empty());
    if !there && !busy {
        show_team(s, false);
        select(s, Some(id.to_owned()));
    }
}

/// Opens the page of an app that "New widget" needs connected first. Its widget follows.
pub(in crate::view) fn connect_widget(s: &mut State, kind: &'static str) {
    crate::view::market::sheet::open(s, crate::view::market::sheet::APPS);
    show_team(s, connector_widget::team(kind));
    select(s, Some(connector_widget::app(kind).to_owned()));
    s.connections.widget = Some(kind);
}

/// Adds that widget once its app is connected, whether from the page or in the browser, and no
/// other change is queued or being saved. A page left or a sign-in failed before that drops it.
pub(crate) fn add_widget(s: &mut State) {
    let Some(kind) = s.connections.widget else {
        return;
    };
    let waits = if connector_widget::addable(s, kind) {
        !s.ready || s.busy || !s.actions.is_empty()
    } else {
        (s.connections.error.is_none() || s.connections.authorization.is_some())
            && item(s).is_some_and(|item| {
                item["id"] == connector_widget::app(kind) && item["status"] == "disconnected"
            })
    };
    if !waits {
        s.connections.widget = None;
        connector_widget::add(s, kind);
    }
}

pub(in crate::view) fn editable_bot<'a>(s: &'a State, id: &str, team: bool) -> Option<&'a Value> {
    s.bots.iter().find(|bot| {
        bot["id"] == id
            && bot["team"].is_object() == team
            && bot_details::has_side_settings(bot)
            && bot["special"].is_null()
            && bot["provider"] != "room"
    })
}

pub(in crate::view) fn open_for_bot(s: &mut State, bot: &str, team: bool, id: Option<&str>) {
    if s.bot_details.bot.as_deref() == Some(bot) && editable_bot(s, bot, team).is_some() {
        open_catalog(s, team, id, Some(bot));
    }
}

fn source_bot(s: &State) -> Option<&Value> {
    let (session, bot) = s.connections.source_bot.as_ref()?;
    if *session != s.backend_session || (s.connections.team && !team_tab(s)) {
        return None;
    }
    editable_bot(s, bot, s.connections.team)
}

fn refresh_bot_catalog(s: &mut State) {
    if let Some(path) = source_bot(s).and_then(crate::model::team_connectors_for) {
        s.dispatch(Action::ReadPanel(path));
    }
}

fn refresh_catalog(s: &mut State) {
    s.dispatch(if s.connections.team {
        Action::ReadPanel(TEAM.into())
    } else {
        Action::Refresh
    });
}

fn item(s: &State) -> Option<&Value> {
    let id = s.connections.selected.as_deref()?;
    catalog(s).iter().find(|item| item["id"] == id)
}

fn active(s: &State) -> bool {
    crate::view::stage::shows(s, crate::view::stage::MARKET)
        && s.stage.market == crate::view::market::sheet::APPS
        && (s.connections.source_bot.is_none() || source_bot(s).is_some())
}

pub(super) fn put_away_questions(s: &mut State) -> bool {
    if s.connections.confirm && s.connections.pending.is_some() {
        return true;
    }
    std::mem::take(&mut s.connections.confirm) | std::mem::take(&mut s.connections.invite)
}

pub(crate) fn leave_page(s: &mut State) {
    if !locked(s) {
        reset(s);
    }
}

fn reset(s: &mut State) {
    close_more_menu(s);
    s.connections = ConnectionState {
        serial: s.connections.serial,
        pending: s.connections.pending.clone(),
        repositories: s.connections.repositories,
        widget: s.connections.widget,
        ..Default::default()
    };
}

pub(crate) fn reset_session(s: &mut State) {
    s.connections.pending = None;
    s.connections.widget = None;
    reset(s);
}

pub(crate) fn select(s: &mut State, id: Option<String>) {
    close_more_menu(s);
    let state = &mut s.connections;
    state.selected = id;
    state.adding = false;
    state.add_mode = AddMode::Https;
    state.edits.clear();
    state.authorization = None;
    state.disclosure = false;
    state.confirm = false;
    state.invite = false;
    state.error = None;
    state.notice = None;
    read_repositories(s);
}

/// Reads GitHub's reachable repositories while its connected detail is open: on opening it and
/// on coming back from the browser, where they are chosen.
pub fn read_repositories(s: &mut State) -> bool {
    let Some(session) = s.backend_session else {
        return false;
    };
    let path = repository_path(s.connections.team);
    let queued = s.actions.iter().any(|action| {
        let action = match action {
            Action::Scoped { action, .. } => action.as_ref(),
            action => action,
        };
        matches!(action, Action::ReadConnectorRepositories(read)
            if read.session == session && read.path == path
                && read.generation == s.connections.repositories)
    });
    if !repositories_open(s) || queued {
        return false;
    }
    s.connections.repositories = s.connections.repositories.wrapping_add(1);
    s.dispatch(Action::ReadConnectorRepositories(RepositoryRead {
        session,
        generation: s.connections.repositories,
        path,
    }));
    true
}

fn repository_path(team: bool) -> &'static str {
    if team {
        TEAM_REPOSITORIES
    } else {
        REPOSITORIES
    }
}

fn repositories_open(s: &State) -> bool {
    active(s)
        && s.ready
        && s.developer
        && item(s).is_some_and(|item| item["id"] == "github" && item["status"] == "connected")
}

/// Off the controller worker: GitHub can take its whole timeout across installations.
pub(crate) fn repositories_read(
    s: &mut State,
    read: RepositoryRead,
    reply: Result<Value, String>,
) -> bool {
    if s.backend_session != Some(read.session)
        || read.generation != s.connections.repositories
        || read.path != repository_path(s.connections.team)
        || !repositories_open(s)
    {
        return false;
    }
    match reply {
        Ok(value) => {
            s.panel_cache.insert(read.path.into(), value);
        }
        Err(error) => {
            s.panel_cache.remove(read.path);
            s.connections.error = Some(error);
        }
    }
    true
}

fn form_available(s: &State) -> bool {
    active(s)
        && s.ready
        && !s.busy
        && s.backend_session.is_some()
        && s.connections.pending.is_none()
        && s.connections.authorization.is_none()
}

fn available(s: &State) -> bool {
    form_available(s) && !s.fixture
}

fn allowed_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}

fn keyed(s: &State, item: &Value) -> bool {
    matches!(item["auth"].as_str(), Some("apple" | "token"))
        || item["needs_setup"] == true
        || s.connections.team && item["custom"].is_string()
}

fn credential_fields(item: &Value) -> &[Value] {
    item["fields"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
}

// A token may be optional for browser sign-in, but the token form cannot save an empty draft.
fn optional_credential(item: &Value, field: &Value) -> bool {
    field["optional"] == true && credential_fields(item).len() > 1
}

fn oauth_client(item: &Value) -> bool {
    item["auth"] == "google"
        || (item["auth"] == "mcp"
            && credential_fields(item)
                .iter()
                .any(|field| field["key"] == "client_id"))
}

fn typed(s: &State) -> bool {
    s.connections
        .edits
        .values()
        .any(|edit| !edit.text.trim().is_empty())
}

/// Escape and a phone's Back, easily pressed by accident, leave a form with something typed in it
/// to its own keys; a question over it goes first. Whether one is open.
pub(crate) fn holds_form(s: &mut State) -> bool {
    if !active(s) || !typed(s) {
        return false;
    }
    if !put_away_questions(s) && s.connections.pending.is_none() {
        s.connections.error = Some(tr("请先保存更改"));
    }
    true
}

fn can_request(s: &State, item: &Value, kind: Kind) -> bool {
    if !available(s) {
        return false;
    }
    // An app the company has not opened can still be disconnected, never connected: Enter in a
    // field reaches here without the disabled button.
    let open = item["policy"] != "closed";
    match kind {
        // Authorization returns through the client's loopback callback, which a phone lacks.
        Kind::Connect => open && !PHONE && !keyed(s, item) && !typed(s) && !is_stdio(item),
        Kind::Save => open && typed(s),
        Kind::Verify => open && item["status"] == "configured_unverified" && !typed(s),
        Kind::Install => open && item["cli_missing"] == true,
        // An added server can be removed whether or not it ever connected.
        Kind::Disconnect => {
            s.connections.confirm && (item["status"] != "disconnected" || own(item))
        }
        Kind::Wait | Kind::Add | Kind::Import => false,
    }
}

fn request(s: &mut State, kind: Kind) {
    let Some(item) = item(s).filter(|item| can_request(s, item, kind)) else {
        return;
    };
    let Some(id) = item["id"].as_str().filter(|id| allowed_id(id)) else {
        return;
    };
    let credentials: Map<String, Value> = if kind == Kind::Save {
        credential_fields(item)
            .iter()
            .filter_map(|field| {
                let key = field["key"].as_str()?;
                let text = s.connections.edits.get(key)?.text.trim();
                (!text.is_empty()).then(|| (key.to_owned(), Value::String(text.to_owned())))
            })
            .collect()
    } else {
        Map::new()
    };
    if kind == Kind::Save && credentials.is_empty() {
        return;
    }
    if kind == Kind::Save && item["auth"] == "apple" {
        if credentials
            .get("private_key")
            .and_then(Value::as_str)
            .is_some_and(|key| !valid_apple_key(key))
        {
            s.connections.error = Some(tr("这不是密钥文件"));
            return;
        }
        if ["key_id", "private_key"].iter().any(|required| {
            !credentials.contains_key(*required)
                && !credential_fields(item).iter().any(|field| {
                    field["key"].as_str() == Some(*required) && field["filled"] == true
                })
        }) {
            s.connections.error = Some(tr("请一起填写密钥 ID 和 .p8 密钥"));
            return;
        }
    }
    submit(s, id.to_owned(), kind, credentials);
}

fn submit(s: &mut State, id: String, kind: Kind, credentials: Map<String, Value>) {
    let Some(session) = s.backend_session else {
        return;
    };
    let state = &mut s.connections;
    state.serial = state.serial.wrapping_add(1);
    let scope = Scope {
        session,
        id,
        serial: state.serial,
        kind,
        team: state.team,
    };
    state.pending = Some(scope.clone());
    state.error = None;
    state.notice = None;
    s.dispatch(Action::Connector(Request {
        scope,
        credentials,
        wait_state: None,
    }));
}

/// What the add form holds for `key`, trimmed.
fn typed_in(s: &State, key: &str) -> String {
    s.connections
        .edits
        .get(key)
        .map(|edit| edit.text.trim().to_owned())
        .unwrap_or_default()
}

fn may_add(s: &State) -> bool {
    if !crate::capabilities::custom_mcp(s) {
        return false;
    }
    if s.connections.team {
        team_tab(s)
    } else {
        !s.boot["team"].is_object()
    }
}

fn set_add_mode(s: &mut State, mode: AddMode) {
    if (s.connections.team && mode != AddMode::Https) || (PHONE && mode == AddMode::Stdio) {
        return;
    }
    s.connections.add_mode = mode;
    s.connections.error = None;
    s.connections.notice = None;
}

fn is_stdio(item: &Value) -> bool {
    item["custom"].is_object()
        && item["custom"]["transport"] == "stdio"
        && item["custom"]["command"]
            .as_str()
            .is_some_and(|command| !command.is_empty())
}

fn is_custom(item: &Value) -> bool {
    item["custom"].is_string() || is_stdio(item)
}

/// Splits whitespace-separated CLI arguments, preserving single- and double-quoted segments. The
/// program runs on the host, whose paths are full of backslashes on Windows: there one escapes only
/// a quote inside a word, as in `"{\"a\":1}"`, and not the one that ends `"C:\My Files\"`.
fn parse_cli_args(raw: &str, windows: bool) -> Result<Vec<String>, String> {
    let escapes = |rest: &std::iter::Peekable<std::str::Chars>| {
        let mut rest = rest.clone();
        !windows || (rest.next() == Some('"') && rest.next().is_some_and(|c| !c.is_whitespace()))
    };
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut quote: Option<char> = None;
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        match quote {
            Some('\'') => {
                if ch == '\'' {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            Some('"') => {
                if ch == '"' {
                    quote = None;
                } else if ch == '\\' && escapes(&chars) && matches!(chars.peek(), Some('"' | '\\'))
                {
                    current.push(chars.next().expect("peeked"));
                } else {
                    current.push(ch);
                }
            }
            Some(_) => unreachable!(),
            None => {
                if ch.is_whitespace() {
                    if in_token {
                        args.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                } else if matches!(ch, '\'' | '"') {
                    quote = Some(ch);
                    in_token = true;
                } else if ch == '\\'
                    && escapes(&chars)
                    && chars.peek().is_some_and(|next| {
                        matches!(next, '\\' | '"' | '\'') || next.is_whitespace()
                    })
                {
                    current.push(chars.next().expect("peeked"));
                    in_token = true;
                } else {
                    current.push(ch);
                    in_token = true;
                }
            }
        }
    }
    if let Some(unclosed) = quote {
        return Err(format!("{}: {unclosed}", tr("启动参数")));
    }
    if in_token {
        args.push(current);
    }
    Ok(args)
}

fn format_cli_args(args: &[&str], windows: bool) -> String {
    let backslash = if windows { "\\" } else { "\\\\" };
    args.iter()
        .map(|arg| {
            if arg.is_empty() || arg.chars().any(char::is_whitespace) {
                format!("\"{}\"", arg.replace('\\', backslash).replace('"', "\\\""))
            } else {
                (*arg).to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn valid_env_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    key.len() <= 128
        && (first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Parses `KEY=VALUE` lines for a local Stdio MCP server; blank lines and `#` comments are ignored.
/// Error messages never include the raw line or value so secrets are never leaked.
fn parse_env_lines(raw: &str) -> Result<BTreeMap<String, String>, String> {
    let mut env = BTreeMap::new();
    for (index, line) in raw.lines().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let line_no = (index + 1).to_string();
        let Some((raw_key, raw_value)) = trimmed.split_once('=') else {
            return Err(t("环境变量第 {0} 行格式应为 KEY=VALUE", &[&line_no]));
        };
        let key = raw_key.trim();
        if !valid_env_key(key) {
            return Err(t("环境变量第 {0} 行的变量名无效", &[&line_no]));
        }
        env.insert(key.to_owned(), raw_value.trim().to_owned());
    }
    Ok(env)
}

fn active_add_mode(s: &State) -> AddMode {
    if s.connections.team || (PHONE && s.connections.add_mode == AddMode::Stdio) {
        AddMode::Https
    } else {
        s.connections.add_mode
    }
}

fn add_or_ask(s: &mut State) {
    if !available(s) || !s.connections.adding || !may_add(s) {
        return;
    }
    let needed: &'static [&'static str] = match active_add_mode(s) {
        AddMode::Https => &["name", "url"],
        AddMode::Stdio => &["name", "command"],
        AddMode::Json => &["json"],
    };
    match needed.iter().find(|key| typed_in(s, key).is_empty()) {
        Some(key) => super::super::field::ask_for(s, key, |s| {
            s.connections.edits.entry((*key).to_owned()).or_default()
        }),
        None => add(s),
    }
}

/// Sends the add form according to the active mode (HTTPS, local Stdio, or batch JSON import).
fn add(s: &mut State) {
    if !available(s) || !s.connections.adding || !may_add(s) {
        return;
    }
    let mode = active_add_mode(s);
    let (id, kind, credentials) = match mode {
        AddMode::Https => {
            let (name, url, key) = (
                typed_in(s, "name"),
                typed_in(s, "url"),
                typed_in(s, "api_token"),
            );
            if name.is_empty() {
                return;
            }
            if name.chars().count() > 40 || name.chars().any(char::is_control) {
                s.connections.error = Some(t_server("名字要 1 到 40 个字"));
                return;
            }
            if https(&url).is_none() || url.len() > 2000 {
                s.connections.error = Some(tr("地址要以 https:// 开头"));
                return;
            }
            let mut credentials = Map::new();
            credentials.insert("name".into(), name.into());
            credentials.insert("url".into(), url.into());
            if !key.is_empty() {
                credentials.insert("key".into(), key.into());
            }
            ("new", Kind::Add, credentials)
        }
        AddMode::Stdio => {
            let name = typed_in(s, "name");
            let command = typed_in(s, "command");
            if name.is_empty() || command.is_empty() {
                return;
            }
            if name.chars().count() > 60 || name.chars().any(char::is_control) {
                s.connections.error = Some(tr("名称不能超过 60 个字符"));
                return;
            }
            if command.chars().count() > 512 || command.chars().any(char::is_control) {
                s.connections.error = Some(t_server("命令里不能有换行"));
                return;
            }
            let windows = s.boot["platform"] == "windows";
            let args = match parse_cli_args(&typed_in(s, "args"), windows) {
                Ok(args) => args,
                Err(error) => {
                    s.connections.error = Some(error);
                    return;
                }
            };
            let env = match parse_env_lines(&typed_in(s, "env")) {
                Ok(env) => env,
                Err(error) => {
                    s.connections.error = Some(error);
                    return;
                }
            };
            let mut credentials = Map::new();
            credentials.insert("transport".into(), "stdio".into());
            credentials.insert("name".into(), name.into());
            credentials.insert("command".into(), command.into());
            credentials.insert("args".into(), json!(args));
            credentials.insert("env".into(), json!(env));
            ("new", Kind::Add, credentials)
        }
        AddMode::Json => {
            let raw = typed_in(s, "json");
            let valid = !raw.is_empty()
                && serde_json::from_str::<Value>(&raw)
                    .ok()
                    .is_some_and(|value| value.is_object());
            if !valid {
                s.connections.error = Some(tr("请输入有效的 JSON 配置"));
                return;
            }
            let mut credentials = Map::new();
            credentials.insert("json".into(), raw.into());
            ("import", Kind::Import, credentials)
        }
    };
    submit(s, id.to_owned(), kind, credentials);
}

fn https(raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    (url.scheme() == "https"
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none())
    .then_some(url)
}

fn github_url(raw: &str) -> Option<Url> {
    https(raw).filter(|url| url.host_str() == Some("github.com") && url.port().is_none())
}

fn github_state(state: &str) -> bool {
    state.len() == 32 && state.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn github_authorization(raw: &str, state: &str, team: bool) -> Option<Url> {
    if team {
        let url = Url::parse(raw).ok()?;
        return (url.scheme() == "http"
            && url.host_str() == Some("127.0.0.1")
            && url.port_or_known_default().is_some_and(|port| port != 0)
            && url.username().is_empty()
            && url.password().is_none()
            && url.path().strip_prefix("/api/oauth/github/team/") == Some(state)
            && url.query().is_none()
            && url.fragment().is_none())
        .then_some(url);
    }
    let url = github_url(raw)
        .filter(|url| url.path() == "/login/oauth/authorize" && url.fragment().is_none())?;
    {
        let mut parameters = url.query_pairs().filter(|(key, _)| key == "state");
        let (_, token) = parameters.next()?;
        let (nonce, challenge) = token.split_once('.')?;
        if nonce != state
            || parameters.next().is_some()
            || challenge.len() != 64
            || !challenge.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return None;
        }
    }
    Some(url)
}

impl Request {
    pub(crate) fn execute(&self, api: &Api) -> Result<Answer, String> {
        let Scope {
            session,
            id,
            kind,
            team,
            ..
        } = &self.scope;
        if api.session() != Some(*session) || !api.is_current() || !allowed_id(id) {
            return Err(tr("后台已经重启，请检查当前状态后手动重试。"));
        }
        let path = format!("/connectors/{id}");
        // The entry takes these to the team Bots' workbench.
        let shared = if *team { "?shared=1" } else { "" };
        let empty = || json!({});
        let result = match kind {
            Kind::Connect => api.post_slow(&format!("{path}/connect{shared}"), empty(), 60),
            Kind::Save => api.post_slow(
                &format!("{path}/credentials{shared}"),
                Value::Object(self.credentials.clone()),
                30,
            ),
            Kind::Verify => api.post_slow(&format!("{path}/verify{shared}"), empty(), 60),
            Kind::Install => api.post_slow(&format!("{path}/install{shared}"), empty(), 180),
            Kind::Disconnect => api.delete(&format!("{path}/credentials{shared}"), None),
            Kind::Add => api.post_slow(
                &format!("/connectors{shared}"),
                Value::Object(self.credentials.clone()),
                60,
            ),
            Kind::Import => {
                if *team {
                    return Err(tr("无法导入配置。"));
                }
                api.post_slow(
                    "/connectors/import",
                    Value::Object(self.credentials.clone()),
                    60,
                )
            }
            Kind::Wait => {
                let state = self
                    .wait_state
                    .as_deref()
                    .filter(|value| github_state(value))
                    .filter(|_| id == "github")
                    .ok_or_else(|| tr("授权会话已经改变。"))?;
                api.post_slow(&format!("{path}/wait/{state}{shared}"), empty(), 30)
            }
        };
        let answer = self.decode(result)?;
        if *team
            && id == "github"
            && let Answer::Authorization { url, .. } = &answer
            && url.port_or_known_default() != Some(api.port)
        {
            return Err(tr("无法读取授权地址。"));
        }
        Ok(answer)
    }

    fn redact(&self, mut text: String) -> String {
        // An added server's name is how its errors name it; its address, key, and env stay out.
        // Longest first, so an address that carries the key goes as a whole.
        let stdio = self.scope.kind == Kind::Add
            && self.credentials.get("transport").and_then(Value::as_str) == Some("stdio");
        let mut secrets: Vec<String> = self
            .credentials
            .iter()
            .filter(|(key, _)| {
                let key = key.as_str();
                key != "name" && !(stdio && matches!(key, "transport" | "command"))
            })
            .filter_map(|(_, value)| value.as_str())
            .filter(|secret| !secret.is_empty())
            .map(str::to_owned)
            .chain(
                self.wait_state
                    .as_deref()
                    .filter(|secret| !secret.is_empty())
                    .map(str::to_owned),
            )
            .collect();
        if let Some(env) = self.credentials.get("env").and_then(Value::as_object) {
            secrets.extend(
                env.values()
                    .filter_map(Value::as_str)
                    .filter(|secret| secret.len() >= 4)
                    .map(str::to_owned),
            );
        }
        if self.scope.kind == Kind::Import
            && let Some(raw) = self.credentials.get("json").and_then(Value::as_str)
            && let Ok(parsed) = serde_json::from_str::<Value>(raw)
        {
            collect_json_secrets(&parsed, &mut secrets);
        }
        secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
        for secret in secrets {
            text = text.replace(&secret, "[REDACTED]");
        }
        text
    }

    fn decode(&self, result: Result<Value, String>) -> Result<Answer, String> {
        let Scope { id, kind, team, .. } = &self.scope;
        let mut value = result.map_err(|error| self.redact(error))?;
        if *kind == Kind::Wait && value["pending"] == true {
            return Ok(Answer::Pending);
        }
        if *kind == Kind::Import {
            let Some(rows) = value["added"].as_array() else {
                return Err(tr("无法读取连接状态。"));
            };
            let mut added = Vec::with_capacity(rows.len());
            for row in rows {
                if !(is_custom(row) && row["id"].as_str().is_some_and(allowed_id)) {
                    return Err(tr("无法读取连接状态。"));
                }
                let mut row = row.clone();
                for key in ["account", "error"] {
                    if let Some(text) = row[key].as_str().map(str::to_owned) {
                        row[key] = self.redact(text).into();
                    }
                }
                added.push(row);
            }
            let skipped = value
                .list("skipped")
                .iter()
                .map(|entry| SkippedImport {
                    name: self.redact(entry["name"].as_str().unwrap_or_default().to_owned()),
                    reason: self.redact(entry["reason"].as_str().unwrap_or_default().to_owned()),
                })
                .collect();
            return Ok(Answer::Imported { added, skipped });
        }
        if *kind == Kind::Connect && id == "github" {
            let state = value["github"]["state"]
                .as_str()
                .filter(|state| github_state(state))
                .ok_or_else(|| tr("无法读取授权地址。"))?;
            let url = value["github"]["url"]
                .as_str()
                .and_then(|url| github_authorization(url, state, *team))
                .ok_or_else(|| tr("无法读取授权地址。"))?;
            return Ok(Answer::Authorization {
                url,
                state: Some(state.to_owned()),
            });
        }
        if *kind == Kind::Connect
            && let Some(raw) = value["url"].as_str()
        {
            let url = https(raw)
                .filter(|url| match id.as_str() {
                    "gmail" | "drive" | "calendar" | "google_play" | "google_ads" => {
                        url.host_str() == Some("accounts.google.com")
                            && url.port().is_none()
                            && url.path() == "/o/oauth2/v2/auth"
                    }
                    "x_ads" => {
                        url.host_str() == Some("x.com")
                            && url.port().is_none()
                            && url.path() == "/i/oauth2/authorize"
                    }
                    _ => true,
                })
                .ok_or_else(|| tr("无法读取授权地址。"))?;
            return Ok(Answer::Authorization { url, state: None });
        }
        if *kind == Kind::Disconnect && value["removed"] == true && value["id"] == id.as_str() {
            return Ok(Answer::Removed);
        }
        if matches!(kind, Kind::Connect | Kind::Wait) {
            value = value["connector"].take();
        }
        let known = if *kind == Kind::Add {
            // The server names an added app itself; nothing typed here chooses its id.
            is_custom(&value) && value["id"].as_str().is_some_and(allowed_id)
        } else {
            value["id"] == id.as_str()
        };
        if !known {
            return Err(tr("无法读取连接状态。"));
        }
        for key in ["account", "error"] {
            if let Some(text) = value[key].as_str().map(str::to_owned) {
                value[key] = self.redact(text).into();
            }
        }
        Ok(Answer::Connector(value))
    }
}

fn collect_json_secrets(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                let lower = key.to_ascii_lowercase();
                if matches!(lower.as_str(), "env" | "headers") {
                    if let Some(entries) = child.as_object() {
                        for secret in entries.values().filter_map(Value::as_str) {
                            if secret.len() >= 4 {
                                out.push(secret.to_owned());
                            }
                        }
                    }
                } else if matches!(
                    lower.as_str(),
                    "key"
                        | "api_key"
                        | "apikey"
                        | "api_token"
                        | "token"
                        | "authorization"
                        | "secret"
                        | "password"
                ) {
                    if let Some(secret) = child.as_str().filter(|secret| secret.len() >= 4) {
                        out.push(secret.to_owned());
                    }
                } else {
                    collect_json_secrets(child, out);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_json_secrets(item, out);
            }
        }
        _ => {}
    }
}

fn proof(item: &Value) -> Value {
    json!([
        item["status"],
        item["verified_at"],
        item["grant_id"],
        item["account"],
        item["error"]
    ])
}

pub(crate) fn finish(
    s: &mut State,
    scope: &Scope,
    reply: Result<Answer, String>,
    now: Instant,
) -> bool {
    if s.backend_session != Some(scope.session) || s.connections.pending.as_ref() != Some(scope) {
        return false;
    }
    s.connections.pending = None;
    if scope.id == "github"
        && matches!(scope.kind, Kind::Wait | Kind::Disconnect)
        && matches!(&reply, Ok(Answer::Connector(_)))
    {
        s.panel_cache.remove(repository_path(scope.team));
    }
    // A write can change other connectors, such as the Google apps sharing one account.
    // Refresh the team catalog even if the admin has already returned to its list.
    if scope.team
        && s.connections.team
        && team_tab(s)
        && matches!(&reply, Ok(Answer::Connector(_) | Answer::Removed))
    {
        refresh_catalog(s);
        refresh_bot_catalog(s);
    }
    let shown = active(s) && s.connections.team == scope.team && s.connections.adding;
    if scope.kind == Kind::Import {
        match reply {
            Ok(Answer::Imported { added, skipped }) => {
                let first_id = added
                    .first()
                    .and_then(|row| row["id"].as_str())
                    .map(str::to_owned);
                let added_count = added.len();
                if let Some(rows) = rows(s, scope.team) {
                    for connector in added {
                        if let Some(existing) = connector["id"]
                            .as_str()
                            .and_then(|id| rows.iter_mut().find(|row| row["id"] == id))
                        {
                            *existing = connector;
                        } else {
                            rows.push(connector);
                        }
                    }
                }
                if added_count > 0 {
                    if shown {
                        select(s, first_id);
                        let count = added_count.to_string();
                        s.connections.notice = Some(if skipped.is_empty() {
                            t("已导入 {0} 个 MCP", &[&count])
                        } else {
                            t(
                                "已导入 {0} 个，跳过 {1} 个",
                                &[&count, &skipped.len().to_string()],
                            )
                        });
                    }
                    if !scope.team {
                        s.dispatch(Action::Refresh);
                    }
                } else if shown {
                    s.connections.error = Some(if skipped.is_empty() {
                        tr("未找到可导入的 MCP 配置")
                    } else {
                        let details = skipped
                            .iter()
                            .map(|item| {
                                let reason = t_server(&item.reason);
                                if item.name.is_empty() {
                                    reason
                                } else if reason.is_empty() {
                                    item.name.clone()
                                } else {
                                    format!("{}: {reason}", item.name)
                                }
                            })
                            .collect::<Vec<_>>()
                            .join("；");
                        t("未导入任何 MCP（{0}）", &[&details])
                    });
                }
            }
            Err(error) if shown => s.connections.error = Some(error),
            _ => {}
        }
        return true;
    }
    if scope.kind == Kind::Add {
        // The server has it either way; only the form's own answer waits on the form being open.
        match reply {
            Ok(Answer::Connector(connector)) => {
                let id = connector["id"].as_str().map(str::to_owned);
                if let Some(rows) = rows(s, scope.team) {
                    rows.push(connector);
                }
                if shown {
                    select(s, id);
                }
                if !scope.team {
                    s.dispatch(Action::Refresh);
                }
            }
            Err(error) if shown => s.connections.error = Some(error),
            _ => {}
        }
        return true;
    }
    // Account ownership and catalog entries change even if the detail view closed in the meantime.
    match &reply {
        Ok(Answer::Connector(next)) => {
            super::super::connector_widget::account_changed(s, scope.team, &scope.id, Some(next));
            if let Some(entry) = rows(s, scope.team)
                .and_then(|rows| rows.iter_mut().find(|row| row["id"] == scope.id))
            {
                *entry = next.clone();
            }
            if !scope.team {
                s.dispatch(Action::Refresh);
            }
        }
        Ok(Answer::Removed) => {
            super::super::connector_widget::account_changed(s, scope.team, &scope.id, None);
            if let Some(rows) = rows(s, scope.team) {
                rows.retain(|row| row["id"] != scope.id.as_str());
            }
            if !scope.team {
                s.dispatch(Action::Refresh);
            }
        }
        _ => {}
    }
    if !active(s)
        || s.connections.team != scope.team
        || s.connections.selected.as_deref() != Some(scope.id.as_str())
        || (scope.kind == Kind::Wait && s.connections.authorization.is_none())
    {
        return true;
    }
    let baseline = item(s).map(proof).unwrap_or(Value::Null);
    let state = &mut s.connections;
    state.confirm = false;
    match reply {
        Ok(Answer::Pending) => {
            if let Some(auth) = state.authorization.as_mut() {
                auth.next_wait = now + WAIT_TIME;
            }
        }
        Ok(Answer::Authorization {
            url,
            state: wait_state,
        }) => {
            state.error = crate::desktop::open_private_url(&url).err();
            state.edits.clear();
            state.authorization = Some(Authorization {
                url,
                state: wait_state,
                baseline,
                deadline: now + AUTH_TIME,
                next_wait: now + WAIT_TIME,
            });
        }
        Ok(Answer::Connector(connector)) => {
            state.authorization = None;
            state.edits.clear();
            state.error = None;
            if scope.kind == Kind::Save {
                state.disclosure = false;
            }
            if scope.id == "github"
                && connector["status"] == "connected"
                && !s.developer
                && state.source_bot.is_none()
            {
                state.invite = true;
            }
            read_repositories(s);
        }
        Ok(Answer::Removed) => {
            select(s, None);
        }
        Ok(Answer::Imported { .. }) => {}
        Err(error) => {
            state.error = Some(error);
            if scope.kind == Kind::Wait {
                state.authorization = None;
            }
        }
    }
    true
}

fn cancel_wait(s: &mut State) {
    let state = &mut s.connections;
    state.authorization = None;
    state.error = None;
}

pub(crate) fn fail_scope(s: &mut State, scope: &Scope, message: &str) -> bool {
    if s.connections.pending.as_ref() != Some(scope) {
        return false;
    }
    s.connections.pending = None;
    if scope.kind == Kind::Wait {
        cancel_wait(s);
    } else {
        s.connections.confirm = false;
    }
    s.connections.error = Some(message.into());
    true
}

pub(crate) fn poll(s: &mut State, now: Instant, tx: &mut Tx) -> bool {
    if !team_tab(s) {
        s.panel_cache.remove(TEAM);
        s.panel_cache.remove(TEAM_REPOSITORIES);
        if s.connections.team {
            show_team(s, false);
            return true;
        }
    }
    if !active(s) {
        let changed = s.connections.selected.is_some()
            || s.connections.adding
            || s.connections.source_bot.is_some();
        if changed {
            reset(s);
        }
        return changed;
    }
    let Some(auth) = s.connections.authorization.as_ref() else {
        return false;
    };
    // The vendor sent the owner back refused or failed: say so now.
    if auth.state.is_none()
        && item(s).is_some_and(|item| {
            auth.url.query_pairs().any(|(key, state)| {
                key == "state"
                    && item["authorization_failed"]
                        .as_array()
                        .is_some_and(|failures| {
                            failures
                                .iter()
                                .any(|failed| failed.as_str() == Some(state.as_ref()))
                        })
            })
        })
    {
        cancel_wait(s);
        s.connections.error = Some(tr("授权没有完成，请再试一次。"));
        return true;
    }
    if auth.state.is_none() && item(s).is_some_and(|item| proof(item) != auth.baseline) {
        cancel_wait(s);
        refresh_bot_catalog(s);
        return true;
    }
    if now >= auth.deadline {
        cancel_wait(s);
        s.connections.error = Some(tr("授权等待超时，请重新连接。"));
        return true;
    }
    let Some(wait_state) = auth.state.as_ref() else {
        // The owner's own come back with the next refresh; the team Bots' are read again here.
        if s.connections.team && auth.next_wait <= now {
            s.connections
                .authorization
                .as_mut()
                .expect("waiting")
                .next_wait = now + WAIT_TIME;
            s.dispatch(Action::ReadPanel(TEAM.into()));
            tx.wake_after(WAIT_TIME);
            return true;
        }
        let wake = if s.connections.team {
            auth.next_wait
        } else {
            auth.deadline
        };
        tx.wake_after(wake - now);
        return false;
    };
    if !s.ready || s.connections.pending.is_some() || s.backend_session.is_none() {
        tx.wake_after(auth.deadline - now);
        return false;
    }
    if auth.next_wait > now {
        tx.wake_after(auth.next_wait - now);
        return false;
    }
    let wait_state = wait_state.clone();
    let state = &mut s.connections;
    state.serial = state.serial.wrapping_add(1);
    let scope = Scope {
        session: s.backend_session.expect("checked session"),
        id: "github".into(),
        serial: state.serial,
        kind: Kind::Wait,
        team: state.team,
    };
    state.pending = Some(scope.clone());
    s.dispatch(Action::ConnectorWait(Request {
        scope,
        credentials: Map::new(),
        wait_state: Some(wait_state),
    }));
    true
}

fn status(item: &Value) -> String {
    match item["status"].as_str() {
        Some("connected") => item.str_nonempty("account").map_or_else(
            || tr("已连接"),
            |account| format!("{}\u{2003}{account}", tr("已连接")),
        ),
        Some("retired") => tr("已停用"),
        Some("configured_unverified") => tr("已保存，未通过验证"),
        _ => tr("未连接"),
    }
}

/// A connector's own mark, for an approval card's AppMark.
pub(crate) fn brand_mark(id: &str, k: &Kit) -> El {
    brands::mark(id, k)
}

/// A brand's mark at `size`, such as a mail provider's 16pt logo.
pub(crate) fn brand_mark_sized(id: &str, size: f32, k: &Kit) -> El {
    brands::mark_sized(id, size, k)
}

fn mark(item: &Value, k: &Kit) -> El {
    el().size(40.0, 40.0)
        .radius(crate::theme::radius::MD)
        .fill(k.c.layer_02)
        .center()
        .child(brands::mark(item["id"].as_str().unwrap_or_default(), k))
}

fn app_card(item: &Value, key: String, k: &Kit) -> El {
    let id = item["id"].as_str().unwrap_or_default().to_owned();
    let name = t_server(item["name"].as_str().unwrap_or_default());
    let connected = item["status"] == "connected";
    // The section named for it already says it is connected; what stands there is the account.
    let under_connected = key.starts_with("connection-on-");
    let caption = if connected {
        under_connected
            .then(|| item.str_nonempty("account").map(str::to_owned))
            .flatten()
    } else {
        // Most apps are not connected yet: only one that needs a look says how it stands.
        (item["status"] == "configured_unverified" || item["status"] == "retired")
            .then(|| status(item))
    };
    let title = copy(name.clone(), k).max_lines(1);
    let words = match &caption {
        Some(line) => crate::view::titled(k, title, line, k.c.text_muted),
        None => title.grow(1.0).min_w(0.0),
    };
    let card = crate::theme::card(k)
        .key(key)
        .role("button")
        .label(format!("{name}，{}", status(item)))
        .focusable(true)
        .grow(1.0)
        // Every cell of a line as wide as the others, an empty one too.
        .w(0.0)
        .min_w(0.0)
        .padding(8.0)
        .hover_group()
        .press(crate::view::menu::sunken(k))
        .press_scale(0.985)
        // Under the pointer: a 1pt accent ring inside the edge, as a market listing has.
        .child(
            el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .radius(crate::theme::radius::MD)
                .border(1.0, crate::theme::accent_line(k, k.c.bg_accent.alpha(0.4)))
                .group_opacity(0.0, 1.0)
                .a11y_hidden(),
        )
        .child(
            row()
                .w_full()
                .gap(10.0)
                .center_y()
                .child(mark(item, k))
                .child(words)
                .children((connected && !under_connected).then(|| note("已连接", k)))
                .children(policy(item, k)),
        );
    crate::theme::focus_ring(k, card, crate::theme::radius::MD).on_press(
        move |s: &mut State, tx: &mut rune::Tx| {
            select(s, Some(id.clone()));
            tx.instant();
        },
    )
}

/// What the member's company holds this app to (Teams permissions), said where the app is listed:
/// a Bot never gets one the company has not opened, and asks every time for one set so.
fn policy(item: &Value, k: &Kit) -> Option<El> {
    use crate::view::badge::{Tone, badge};
    if item["status"] == "retired" {
        return None;
    }
    let words = match item["policy"].as_str()? {
        "closed" => "公司未开放",
        "ask" => "每次都问",
        _ => return None,
    };
    Some(badge(tr(words), Tone::Plain, k))
}

/// The narrowest an app card gets before a line takes one fewer.
const CARD_MIN: f32 = 230.0;
const CARD_GAP: f32 = 8.0;
pub(crate) const SEARCH: &str = "connection-search";

/// Cards to a line at `width`: four on a wide page, down to one on a phone.
fn per_line(width: f32) -> usize {
    (((width + CARD_GAP) / (CARD_MIN + CARD_GAP)) as usize).clamp(1, 4)
}

fn query(s: &State) -> String {
    s.edits
        .get(SEARCH)
        .map(|edit| edit.text.trim().to_lowercase())
        .unwrap_or_default()
}

fn categories<'a>(s: &State, all: &'a [Value]) -> Vec<&'a str> {
    let mut seen = Vec::new();
    for category in all.iter().filter_map(|item| item["category"].as_str()) {
        if !seen.contains(&category) {
            seen.push(category);
        }
    }
    if !crate::capabilities::connector_dev_categories_first(s) {
        let is_dev = |cat: &&str| matches!(*cat, "代码" | "发布" | "自定义");
        let (dev, everyday): (Vec<_>, Vec<_>) = seen.into_iter().partition(is_dev);
        seen = everyday.into_iter().chain(dev).collect();
    }
    seen
}

/// Apps as cards, `per` to a line; `prefix` keeps each card's key apart from its other copy.
fn grid<'a>(items: impl IntoIterator<Item = &'a Value>, k: &Kit, per: usize, prefix: &str) -> El {
    let items: Vec<_> = items.into_iter().collect();
    col()
        .w_full()
        .gap(CARD_GAP)
        .children(items.chunks(per).map(|chunk| {
            let mut line = row()
                .w_full()
                .gap(CARD_GAP)
                .children(chunk.iter().map(|item| {
                    let id = item["id"].as_str().unwrap_or_default();
                    app_card(item, format!("{prefix}{id}"), k)
                }));
            for _ in chunk.len()..per {
                // Padded as a card is, which flex counts in its width.
                line = line.child(el().grow(1.0).w(0.0).min_w(0.0).px(8.0));
            }
            line
        }))
}

fn section_head(k: &Kit, title: String, more: Option<(&str, String)>) -> El {
    row()
        .w_full()
        .min_h(32.0)
        .gap(6.0)
        .center_y()
        .child(
            text(title)
                .role("heading")
                .font(crate::theme::font(k, 13.0, 600.0))
                .color(k.c.text_base),
        )
        .child(el().grow(1.0))
        .children(more.map(|(category, owned)| {
            crate::view::link_capsule(
                k,
                &format!("connection-more-{category}"),
                &tr("查看全部"),
                k.c.text_accent,
                None,
            )
            .on_press(move |s: &mut State| s.connections.category = Some(owned.clone()))
        }))
}

/// Apps: what is connected, then every category's first two lines with See all; one
/// category's all; or what a search found.
pub(crate) fn body(s: &State, k: &Kit, width: f32) -> El {
    let content = connection_body(s, k, width);
    crate::view::notice::repair::with_bar(
        s,
        k,
        crate::view::notice::repair::Page::Connector,
        content,
    )
}

/// Whether the app's own page is open and says it is connected, with nothing typed, asked for or
/// waited on there.
pub(in crate::view) fn reconnected(s: &State, team: bool, id: &str) -> bool {
    s.connections.team == team
        && s.connections.pending.is_none()
        && s.connections.authorization.is_none()
        && !typed(s)
        && item(s).is_some_and(|a| a["id"] == id && a["status"] == "connected")
}

fn connection_body(s: &State, k: &Kit, width: f32) -> El {
    if let Some(body) = detail_body(s, k, width) {
        return body
            .transition(crate::view::motion::page_enter(12.0, 0.0))
            .enter_in_instant();
    }
    if team_loading(s) {
        return crate::view::loading(k).key("connection-loading");
    }
    let all = catalog(s);
    let per = per_line(width);
    let query = query(s);
    // Known limit: every match is built at once; about 220 apps. Virtual rows if that grows.
    if !query.is_empty() {
        let found: Vec<_> = all
            .iter()
            .filter(|item| {
                item["name"].as_str().is_some_and(|name| {
                    // The card shows the translated name, so that is what a search types.
                    name.to_lowercase().contains(&query)
                        || t_server(name).to_lowercase().contains(&query)
                })
            })
            .collect();
        return if found.is_empty() {
            crate::view::empty_note(k, "没有找到").key("connection-none")
        } else {
            grid(found, k, per, "connection-").key("connection-found")
        };
    }
    if let Some(chosen) = s.connections.category.as_deref() {
        return grid(
            all.iter().filter(|item| item["category"] == chosen),
            k,
            per,
            "connection-",
        )
        .key(format!("connection-category-{chosen}"));
    }
    // The catalogue is never empty once read.
    if all.is_empty() {
        return crate::view::loading(k).key("connection-none");
    }
    // Two lines a category, never fewer than four apps.
    let shown = (per * 2).max(4);
    let connected: Vec<_> = all
        .iter()
        .filter(|item| item["status"] == "connected")
        .collect();
    col()
        .key("connection-categories")
        .w_full()
        .gap(20.0)
        .children(banner::view(all, k, width))
        .children((!connected.is_empty()).then(|| {
            col()
                .key("connection-connected")
                .w_full()
                .gap(6.0)
                .child(section_head(k, tr("已连接"), None))
                .child(grid(connected.iter().copied(), k, per, "connection-on-"))
        }))
        .children(categories(s, all).into_iter().filter_map(|category| {
            // What is connected already stands in the section above.
            let items: Vec<_> = all
                .iter()
                .filter(|item| item["category"] == category && item["status"] != "connected")
                .collect();
            if items.is_empty() {
                return None;
            }
            let more = (items.len() > shown).then(|| (category, category.to_owned()));
            Some(
                col()
                    .w_full()
                    .gap(6.0)
                    .child(section_head(k, t_server(category), more))
                    .child(grid(items.into_iter().take(shown), k, per, "connection-")),
            )
        }))
}

pub(crate) fn crumb(s: &State) -> Option<String> {
    if s.connections.adding {
        return Some(tr("添加 MCP"));
    }
    if let Some(item) = item(s) {
        return Some(t_server(item["name"].as_str().unwrap_or_default()));
    }
    if !query(s).is_empty() {
        return None;
    }
    s.connections.category.as_deref().map(t_server)
}

pub(crate) fn locked(s: &State) -> bool {
    s.connections.confirm && s.connections.pending.is_some()
}

/// One step back: from an app or the add form to the list, from a category to them all.
pub(crate) fn back(s: &mut State) -> bool {
    if locked(s) {
        return true;
    }
    if has_detail(s) {
        select(s, None);
        true
    } else {
        s.connections.category.take().is_some()
    }
}

pub(crate) fn tabs(s: &State, k: &Kit, iconic: bool) -> Option<El> {
    if !team_tab(s) || has_detail(s) {
        return None;
    }
    let strip = "connection-owners";
    let team = s.connections.team;
    Some(
        crate::view::tabs::choices(k, strip, "连接器归属")
            .child(crate::view::tabs::scope(
                k,
                strip,
                "connection-own",
                ("个人", "个人连接器"),
                &crate::view::icons::USER,
                iconic,
                !team,
                false,
                |s| show_team(s, false),
            ))
            .child(crate::view::tabs::scope(
                k,
                strip,
                "connection-team",
                ("团队", "团队连接器"),
                &crate::view::panels::icons::USERS_GROUP,
                iconic,
                team,
                false,
                |s| show_team(s, true),
            )),
    )
}

pub(crate) fn tools(s: &State, k: &Kit) -> Option<El> {
    if has_detail(s) {
        return None;
    }
    Some(
        row()
            .w_full()
            .gap(6.0)
            .center_y()
            .child(row().grow(1.0).min_w(0.0).child(super::search_width(
                s,
                super::search_well(s, k, SEARCH, "搜索应用", Vec::new()),
            )))
            .children(may_add(s).then(|| {
                super::primary_key(
                    k,
                    "connection-add",
                    "添加 MCP",
                    &glyphs::PLUS,
                    false,
                    |s| {
                        select(s, None);
                        s.connections.adding = true;
                        s.connections.add_mode = AddMode::Https;
                    },
                )
            })),
    )
}

fn vendor_steps(item: &Value) -> impl Iterator<Item = &str> {
    item.list("steps").iter().filter_map(Value::as_str)
}

/// What has to be done on the vendor's own pages: the scopes to tick, the switch to turn on. An app
/// that only needs a sign-in or a pasted key has none; its button and its form say that already.
fn step_list(item: &Value) -> Vec<String> {
    if item["needs_setup"] == true && item["auth"] == "google" {
        return [
            "在 Google Cloud 新建「网页应用」OAuth 客户端",
            match item["id"].as_str() {
                Some("google_ads") => "启用 Google Ads API",
                Some("google_play") => "启用 Android Publisher 接口",
                _ => "启用 Gmail、Drive 和 Calendar 接口",
            },
            "把下面的重定向地址加进客户端",
            "发布状态设为正式",
        ]
        .into_iter()
        .map(tr)
        .collect();
    }
    match item["auth"].as_str() {
        Some("apple") => vec![
            tr("打开 App Store Connect，生成一个 API 密钥"),
            tr("团队密钥填 Issuer ID，个人密钥留空"),
        ],
        Some("1password") => vec![
            tr("在 1Password 设置 → 开发者里打开「与 1Password CLI 集成」"),
            tr("在这台 Mac 上批准"),
        ],
        _ => vendor_steps(item).map(t_server).collect(),
    }
}

fn editor<'a>(s: &'a mut State, key: &str) -> &'a mut TextEdit {
    let public = item(s).is_some_and(|item| {
        credential_fields(item)
            .iter()
            .any(|field| field["key"].as_str() == Some(key) && field["public"] == true)
    });
    s.connections
        .edits
        .entry(key.to_owned())
        .or_insert_with(|| credential_edit(public))
}

fn credential_edit(public: bool) -> TextEdit {
    let edit = TextEdit::new("");
    if public { edit } else { edit.secure() }
}

/// The system's file picker, or Rune's own in fixtures.
fn pick_key(s: &mut State, tx: &mut Tx, key: String) {
    if s.file_picker.is_some() {
        return;
    }
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        let _ = tx;
        return crate::view::composer_attachments::native_files(s, false, move |s, files| {
            if let Some(file) = files.into_iter().next() {
                take_key(s, &key, &file);
            }
        });
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    let title = tr("选择密钥文件");
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    if !s.fixture {
        let future = crate::view::file_dialog(s, tx, |picker| picker.set_title(&title).pick_file());
        crate::view::composer_attachments::native_picker(
            s,
            tx,
            async move { future.await.map(|file| vec![file.path().to_path_buf()]) },
            move |s, files| {
                if let Some(file) = files.into_iter().next() {
                    take_key(s, &key, &file);
                }
            },
        );
        return;
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    tx.open_file(
        rune::FileDialogOptions {
            title,
            ..Default::default()
        },
        move |s: &mut State, result, _| match result {
            Ok(Some(file)) => take_key(s, &key, &file),
            Ok(None) => {}
            Err(_) => s.connections.error = Some(tr("无法打开文件选择器，请重试。")),
        },
    );
}

/// Accept one complete, unencrypted PKCS#8 P-256 key, as downloaded from Apple.
fn valid_apple_key(text: &str) -> bool {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use ring::{rand::SystemRandom, signature};

    let mut lines = text.trim().lines();
    if lines.next() != Some("-----BEGIN PRIVATE KEY-----")
        || lines.next_back() != Some("-----END PRIVATE KEY-----")
    {
        return false;
    }
    let body: String = lines
        .flat_map(str::chars)
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    let Ok(der) = STANDARD.decode(body) else {
        return false;
    };
    signature::EcdsaKeyPair::from_pkcs8(
        &signature::ECDSA_P256_SHA256_FIXED_SIGNING,
        &der,
        &SystemRandom::new(),
    )
    .is_ok()
}

/// A key file is a few hundred bytes of PEM; anything else is the wrong file.
fn take_key(s: &mut State, key: &str, file: &std::path::Path) {
    let small = std::fs::metadata(file).is_ok_and(|file| file.len() < 16 * 1024);
    let text = small.then(|| std::fs::read_to_string(file).ok()).flatten();
    match text.filter(|text| valid_apple_key(text)) {
        Some(text) => {
            *editor(s, key) = TextEdit::new(text.trim()).secure();
            s.connections.error = None;
        }
        None => s.connections.error = Some(tr("这不是密钥文件")),
    }
}

fn credential_form(s: &State, k: &Kit, item: &Value, phone: bool) -> El {
    let mut rows = Vec::new();
    let disabled = !available(s) || item["policy"] == "closed";
    let locked = !form_available(s) || item["policy"] == "closed";
    for field in credential_fields(item) {
        let Some(key) = field["key"].as_str() else {
            continue;
        };
        let public = field["public"] == true;
        let value = s
            .connections
            .edits
            .get(key)
            .cloned()
            .unwrap_or_else(|| credential_edit(public));
        let label = t_server(field["label"].as_str().unwrap_or(key));
        let replaces_apple_key = item["auth"] == "apple"
            && key == "issuer_id"
            && ["key_id", "private_key"].iter().all(|key| {
                s.connections
                    .edits
                    .get(*key)
                    .is_some_and(|edit| !edit.text.trim().is_empty())
            });
        let placeholder = if field["filled"] == true && !replaces_apple_key {
            tr("已保存，留空不改")
        } else {
            String::new()
        };
        let name = format!("connection-field-{key}");
        let field_key = key.to_owned();
        let key = key.to_owned();
        let input = if field["multiline"] == true && phone {
            crate::view::parts::Textarea::new(&value)
                .label(label.clone())
                .placeholder(placeholder)
                .secure()
                .rows(3)
                .asked(s, &format!("connection-{field_key}"))
                .disabled(locked)
                .on_edit(move |s: &mut State| editor(s, &key))
                .build(k)
        } else if field["multiline"] == true {
            // The one credential of many lines is a key the vendor hands over as a file.
            use crate::view::badge::{Tone, badge};
            let standing = if !value.text.is_empty() {
                Some(badge(tr("已选择"), Tone::Success, k))
            } else if field["filled"] == true {
                Some(badge(tr("已保存"), Tone::Plain, k))
            } else {
                None
            };
            let choose = format!("connection-file-{key}");
            row()
                .gap(8.0)
                .center_y()
                .child(
                    crate::theme::Button::new(tr("选择文件"))
                        .disabled(locked)
                        .on_press_tx(move |s: &mut State, tx| pick_key(s, tx, key.clone()))
                        .build(k)
                        .key(choose),
                )
                .children(standing)
        } else {
            let input = TextInput::new(&value)
                .label(label.clone())
                .placeholder(placeholder)
                .width(None)
                .disabled(locked)
                .on_edit(move |s: &mut State| editor(s, &key))
                .on_submit(|s: &mut State, _| save_or_ask(s))
                .plain();
            let input = if public { input } else { input.secure() };
            crate::theme::well_state(
                k,
                input.build(k),
                super::super::field::state(s, &format!("connection-{field_key}"), &value),
            )
        };
        rows.push(super::super::field::field(
            k,
            label,
            optional_credential(item, field),
            input.key(name),
        ));
    }
    let label = if oauth_client(item) {
        "保存"
    } else {
        "保存并验证"
    };
    let saving = s
        .connections
        .pending
        .as_ref()
        .is_some_and(|pending| pending.kind == Kind::Save);
    rows.push(
        row().w_full().justify_end().child(
            crate::theme::Button::new(tr(label))
                .variant(ButtonVariant::Submit)
                .disabled(disabled)
                .loading(saving)
                .on_press(save_or_ask)
                .build(k)
                .key("connection-form-save"),
        ),
    );
    crate::theme::card(k)
        .padding(10.0)
        .child(crate::view::divided(k, rows).gap(4.5))
}

/// Saves the form, or stops at the first box that still has to be filled in.
fn save_or_ask(s: &mut State) {
    if !available(s) || item(s).is_some_and(|item| item["policy"] == "closed") {
        return;
    }
    let missing = item(s).and_then(|item| {
        credential_fields(item).iter().find_map(|field| {
            let key = field["key"].as_str()?;
            let blank = s
                .connections
                .edits
                .get(key)
                .is_none_or(|edit| edit.text.trim().is_empty());
            let needed =
                !optional_credential(item, field) && (field["filled"] != true || !typed(s));
            (blank && needed).then(|| (key.to_owned(), field["multiline"] == true))
        })
    });
    match missing {
        // A key file is chosen, not typed.
        Some((_, true)) if !PHONE => s.connections.error = Some(tr("选择密钥文件")),
        Some((key, _)) => {
            super::super::field::ask_for(s, &format!("connection-{key}"), |s| editor(s, &key));
        }
        None => request(s, Kind::Save),
    }
}

/// A row of the app's card that opens its page in the browser.
fn browser_link(k: &Kit, key: &str, label: &str, url: Url) -> El {
    super::open_row(k, key, label, false, move |s: &mut State| {
        s.dispatch(Action::OpenUrl(url.to_string()))
    })
    .role("link")
}

fn bot_permission(s: &State, k: &Kit, connector: &Value) -> Option<El> {
    let bot = source_bot(s)?;
    let target = bot["id"].as_str()?.to_owned();
    let team = s.connections.team;
    let id = connector["id"].as_str()?.to_owned();
    let active = bot_details::connector_grant(s, bot, &id)?;
    let label = t(
        "允许 {0} 使用此应用",
        &[bot["name"].as_str().unwrap_or(&target)],
    );
    let disabled =
        !available(s) || bot_details::operations_locked(s) || s.computer_move_pending(&target);
    Some(crate::view::list_row::switch_row(
        k,
        "connection-bot-grant",
        label,
        active,
        disabled,
        move |s: &mut State| {
            if available(s)
                && source_bot(s).is_some_and(|bot| bot["id"] == target)
                && item(s).is_some_and(|app| {
                    app["id"] == id && app["status"] == "connected" && app["policy"] != "closed"
                })
            {
                bot_details::change_connector(s, &target, team, &id, active);
            }
        },
    ))
}

/// Whether the … menu offers to sign in again: not over credentials being typed, nor to an added
/// server that answers or a local one, which have nothing to sign in to.
fn menu_reconnect(s: &State, item: &Value) -> bool {
    let editing = keyed(s, item) || typed(s) || (oauth_client(item) && s.connections.disclosure);
    let settled = is_stdio(item) || (item["status"] == "connected" && item["custom"].is_string());
    item["status"] != "disconnected" && item["status"] != "retired" && !editing && !settled
}

fn detail(s: &State, k: &Kit, item: &Value) -> El {
    let state = &s.connections;
    let name = t_server(item["name"].as_str().unwrap_or_default());
    let google = item["auth"] == "google";
    let oauth = oauth_client(item);
    let editing_oauth = oauth && state.disclosure;
    let keyed = keyed(s, item);
    let typed = typed(s);
    let disconnected = item["status"] == "disconnected";
    let connected = item["status"] == "connected";
    let custom = item["custom"].as_str();
    let stdio = is_stdio(item);
    let (operation, label) = if keyed || typed || editing_oauth {
        (Kind::Save, if oauth { "保存" } else { "保存并验证" })
    } else {
        (
            Kind::Connect,
            if PHONE {
                "在电脑上连接"
            } else if disconnected {
                "连接"
            } else {
                "重新连接"
            },
        )
    };
    let pending_kind = state
        .authorization
        .is_none()
        .then(|| state.pending.as_ref().map(|pending| pending.kind))
        .flatten();
    // An added server that answers has nothing to sign in to again, nor a key app a form to save.
    // A local Stdio MCP server never uses URL/OAuth sign-in.
    let settled =
        stdio || (connected && (custom.is_some() || (operation == Kind::Save && !editing_oauth)));
    // An app that can also take typed credentials folds them behind a disclosure.
    let advanced = !stdio && (!connected || oauth) && !credential_fields(item).is_empty();
    // An open credential form ends in its own save button, so the card does not repeat it
    // or compete with it via a second solid Submit button.
    let form_shown = (keyed && !connected) || (advanced && state.disclosure);
    let saved_below = operation == Kind::Save && form_shown;
    let primary = crate::theme::Button::new(tr(label))
        .variant(if form_shown {
            ButtonVariant::Neutral
        } else {
            ButtonVariant::Submit
        })
        .disabled(!can_request(s, item, operation))
        .loading(pending_kind == Some(operation))
        .on_press(move |s| request(s, operation))
        .build(k)
        .key("connection-primary");
    use crate::view::badge::{Tone, badge};
    let standing = match item["status"].as_str() {
        Some("connected") => note("已连接", k),
        Some("retired") => badge(status(item), Tone::Plain, k),
        Some("configured_unverified") => badge(tr("已保存，未通过验证"), Tone::Warning, k),
        _ => note("未连接", k),
    };
    let account = item["account"]
        .as_str()
        .filter(|account| !account.is_empty() && item["status"] == "connected");
    let mut actions = Vec::new();
    let unverified_verify = item["status"] == "configured_unverified" && !typed;
    if unverified_verify {
        actions.push(
            crate::theme::Button::new(tr("重新验证"))
                .variant(if form_shown {
                    ButtonVariant::Neutral
                } else {
                    ButtonVariant::Submit
                })
                .disabled(!can_request(s, item, Kind::Verify))
                .loading(pending_kind == Some(Kind::Verify))
                .on_press(|s| request(s, Kind::Verify))
                .build(k)
                .key("connection-verify"),
        );
    } else if (disconnected || operation == Kind::Save) && !settled && !saved_below {
        actions.push(primary);
    }
    if menu_reconnect(s, item) || !disconnected || own(item) {
        actions.push(more_trigger(k));
    }
    // The app's own card: who it is and how it stands, then what the server last knew of it.
    let mut facts = vec![
        row()
            .center_y()
            .flex_wrap()
            .gap(10.0)
            .padding(10.0)
            .child(
                row()
                    .grow(1.0)
                    .flex_basis(180.0)
                    .min_w(0.0)
                    .gap(10.0)
                    .center_y()
                    .child(mark(item, k))
                    .child(
                        // A long name keeps its line and what stands beside it takes the next one.
                        row()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(6.0)
                            .center_y()
                            .flex_wrap()
                            .child(copy(name.clone(), k).max_lines(1).shrink().min_w(0.0))
                            .child(standing)
                            .children(policy(item, k))
                            .children(account.map(|account| note(account, k).shrink().min_w(0.0))),
                    ),
            )
            .children((!actions.is_empty()).then(|| {
                row()
                    .gap(6.0)
                    .center_y()
                    .flex_wrap()
                    .justify_end()
                    .children(actions)
            })),
    ];
    if connected
        && item["policy"] != "closed"
        && let Some(grant) = bot_permission(s, k, item)
    {
        facts.push(grant);
    }
    if !disconnected
        && let Some(url) = item["repositories"]
            .as_str()
            .and_then(github_url)
            .filter(|url| {
                url.path().starts_with("/apps/") && url.path().ends_with("/installations/new")
            })
    {
        facts.push(browser_link(k, "connection-repositories", "选择仓库", url));
    }
    if let Some(verified) = item["verified_at"].as_str() {
        // The server's RFC 3339 instant, in this computer's time.
        let local = chrono::DateTime::parse_from_rfc3339(verified)
            .map(|at| {
                at.with_timezone(&chrono::Local)
                    .format("%Y-%m-%d %H:%M")
                    .to_string()
            })
            .unwrap_or_else(|_| verified.to_owned());
        facts.push(settings_row(
            "上次验证",
            text(local)
                .font(crate::theme::font(k, 13.0, 400.0))
                .color(k.c.text_muted),
            k,
        ));
    }
    if let Some(host) = custom {
        facts.push(settings_row(
            "地址",
            text(host)
                .font(crate::theme::font(k, 13.0, 400.0))
                .color(k.c.text_muted)
                .wrap_anywhere(),
            k,
        ));
    } else if stdio {
        if let Some(command) = item["custom"]["command"].as_str() {
            facts.push(settings_row(
                "命令",
                text(command)
                    .font(crate::theme::font(k, 13.0, 400.0))
                    .color(k.c.text_muted)
                    .wrap_anywhere(),
                k,
            ));
        }
        let args: Vec<&str> = item["custom"]
            .list("args")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        if !args.is_empty() {
            facts.push(settings_row(
                "启动参数",
                text(format_cli_args(&args, s.boot["platform"] == "windows"))
                    .font(crate::theme::font(k, 13.0, 400.0))
                    .color(k.c.text_muted)
                    .wrap_anywhere(),
                k,
            ));
        }
        let env_keys: Vec<&str> = item["custom"]
            .list("env_keys")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        if !env_keys.is_empty() {
            facts.push(settings_row(
                "环境变量",
                text(env_keys.join(", "))
                    .font(crate::theme::font(k, 13.0, 400.0))
                    .color(k.c.text_muted)
                    .wrap_anywhere(),
                k,
            ));
        }
    }
    if item["cli_missing"] == true && item["policy"] != "closed" {
        let install = compact_off(
            "connection-install",
            tr("安装"),
            k,
            !can_request(s, item, Kind::Install),
            |s| request(s, Kind::Install),
        );
        facts.push(settings_row("1Password CLI", install, k));
    }
    let mut body = col()
        .w_full()
        .gap(12.0)
        .child(list(k, facts).key("connection-card"));
    if let Some(notice) = state.notice.as_deref() {
        body = body.child(crate::view::notice::success(k, notice).key("connection-notice"));
    }
    let latest = state.error.as_deref();
    let saved = item
        .str_nonempty("error")
        .filter(|error| Some(*error) != latest);
    for error in [saved, latest].into_iter().flatten() {
        body = body.child(crate::view::notice::danger(k, error));
    }
    let mut help = ((keyed && !connected) || editing_oauth)
        .then(|| item["help"].as_str().and_then(https))
        .flatten();
    if let Some(auth) = &state.authorization {
        let github = auth.state.is_some();
        body = body.child(
            super::card(k).child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .flex_wrap()
                    .child(crate::view::parts::spinner(k, 14.0))
                    .child(
                        note("等待授权…", k)
                            .role("status")
                            .grow(1.0)
                            .flex_basis(180.0)
                            .min_w(0.0),
                    )
                    .child(
                        row()
                            .gap(8.0)
                            .center_y()
                            .flex_wrap()
                            .child(
                                crate::theme::Button::new(tr("取消"))
                                    .compact()
                                    .variant(ButtonVariant::Ghost)
                                    .on_press(|s: &mut State| {
                                        cancel_wait(s);
                                        s.connections.widget = None;
                                    })
                                    .build(k)
                                    .key("connection-auth-cancel"),
                            )
                            .child(crate::view::icon_button_corner(
                                "connection-auth-refresh",
                                tr("刷新"),
                                &crate::view::icons::REFRESH,
                                24.0,
                                crate::theme::radius::XS,
                                k,
                                refresh_catalog,
                            ))
                            .child(
                                crate::theme::Button::new(tr(if github {
                                    "打开 GitHub"
                                } else {
                                    "打开浏览器"
                                }))
                                .compact()
                                .on_press(|s: &mut State| {
                                    if let Some(auth) = &s.connections.authorization {
                                        s.connections.error =
                                            crate::desktop::open_private_url(&auth.url).err();
                                    }
                                })
                                .build(k)
                                .key("connection-auth-open"),
                            ),
                    ),
            ),
        );
    } else if !stdio
        && item["status"] != "connected"
        && (keyed || !PHONE)
        && let steps = step_list(item)
        && !steps.is_empty()
    {
        // A phone cannot start a sign-in and its button says so; steps to press it would not.
        let ink = |line: String, color| {
            text(line)
                .font(crate::theme::font(k, 13.0, 400.0).lh(crate::theme::line(k, 18.2)))
                .color(color)
        };
        let mut help = help.take();
        let steps = steps.into_iter().enumerate().map(|(index, step)| {
            let line = row()
                .w_full()
                .min_h(32.0)
                .px(10.0)
                .py(6.0)
                .gap(8.0)
                .child(ink((index + 1).to_string(), k.c.text_muted).w(10.0))
                .child(
                    ink(step.clone(), k.c.text_base)
                        .wrap_anywhere()
                        .grow(1.0)
                        .min_w(0.0),
                );
            // The steps begin at the vendor's page, so the first one opens it.
            let Some(url) = help.take() else { return line };
            let line = line
                .key("connection-help")
                .role("link")
                .label(step)
                .focusable(true)
                .child(
                    rune::icon(&crate::view::icons::CHEVRON_RIGHT, 14.0)
                        .color(k.c.icon_base)
                        .a11y_hidden(),
                );
            crate::view::list_row::states(k, line, false)
                .on_press(move |s: &mut State| s.dispatch(Action::OpenUrl(url.to_string())))
        });
        body = body.child(
            list(k, steps.collect())
                .key("connection-steps")
                .role("list"),
        );
    }
    // No steps to carry it: the page the credentials come from is a row of its own.
    if let Some(url) = help {
        let label = if google {
            "打开 Google Cloud 凭据页".to_owned()
        } else {
            t("打开 {0} 的令牌页", &[&name])
        };
        body = body.child(list(
            k,
            vec![browser_link(k, "connection-help", &label, url)],
        ));
    }
    // A sign-in for the team comes back to this computer too, unless the team's answer says where.
    let redirects = s
        .panel_cache
        .get(TEAM)
        .filter(|_| s.connections.team)
        .and_then(|value| value["redirect_uris"].as_array())
        .or_else(|| s.boot["redirect_uris"].as_array());
    if (item["needs_setup"] == true || editing_oauth)
        && let Some(redirects) = redirects
    {
        for (index, redirect) in redirects.iter().filter_map(Value::as_str).enumerate() {
            let copy_key = format!("connection-redirect-{index}");
            body = body.child(super::card(k).child(super::super::field::field(
                k,
                tr("重定向地址"),
                false,
                crate::view::copy_field::copy_field(s, k, &copy_key, "重定向地址", redirect),
            )));
        }
    }
    if keyed && !connected {
        body = body.child(credential_form(s, k, item, PHONE));
    } else if advanced {
        body = body.child(list(
            k,
            vec![
                crate::view::disclosure_head(
                    k,
                    "connection-advanced",
                    tr(if oauth {
                        "更换 OAuth 客户端"
                    } else if custom.is_some() {
                        "用 API Key 连接"
                    } else {
                        "用服务账号令牌"
                    }),
                    state.disclosure,
                )
                .min_h(32.0)
                .on_press(|s: &mut State| {
                    s.connections.disclosure = !s.connections.disclosure;
                }),
            ],
        ));
        if state.disclosure {
            body = body.child(credential_form(s, k, item, PHONE));
        }
    }
    if !disconnected && repositories_open(s) {
        body = body.child(repositories(s, k));
    }
    body
}

/// A server this owner added. One the company added is signed out of like a built-in app, and
/// only an admin takes it away, on the Permissions page.
fn own(item: &Value) -> bool {
    is_custom(item) && item["company"] != true
}

fn more_trigger(k: &Kit) -> El {
    let label = tr("更多操作");
    crate::view::icon_key::icon_key(
        format!("{MORE}-trigger"),
        label.clone(),
        &crate::view::icons::DOTS,
        super::KEY,
        k,
        crate::view::icon_key::Look::default(),
        |s: &mut State| crate::view::toggle_select(s, MORE),
    )
    .help(label)
}

pub(super) fn overlays(s: &State, k: &Kit) -> Vec<El> {
    if !active(s)
        || s.connections.adding
        || s.connections.confirm
        || s.connections.invite
        || !crate::view::select_open(s, MORE)
    {
        return Vec::new();
    }
    let Some(item) = item(s) else {
        return Vec::new();
    };
    let reconnect = menu_reconnect(s, item);
    let leave = item["status"] != "disconnected" || own(item);
    if !reconnect && !leave {
        return Vec::new();
    }
    let mut list = crate::view::menu::Menu::new(220.0);
    if reconnect {
        list = list
            .item(
                "connection-primary",
                tr(if PHONE {
                    "在电脑上连接"
                } else {
                    "重新连接"
                }),
                |s: &mut State| {
                    close_more_menu(s);
                    request(s, Kind::Connect);
                },
            )
            .disabled(!can_request(s, item, Kind::Connect));
    }
    if leave {
        list = list
            .item(
                "connection-disconnect",
                tr(if own(item) { "移除" } else { "断开" }),
                |s: &mut State| {
                    close_more_menu(s);
                    s.connections.confirm = true;
                },
            )
            .danger()
            .disabled(!available(s));
    }
    crate::view::hung_menu(s, k, MORE, &tr("更多操作"), list, 160.0).into()
}

struct AddField<'a> {
    key: &'static str,
    label: &'a str,
    placeholder: String,
    optional: bool,
    secure: bool,
}

fn add_text_field(s: &State, k: &Kit, spec: AddField<'_>, locked: bool) -> El {
    let key = spec.key;
    let secure = spec.secure;
    let blank = move || {
        let edit = TextEdit::new("");
        if secure { edit.secure() } else { edit }
    };
    let value = s.connections.edits.get(key).cloned().unwrap_or_else(blank);
    let mut input = TextInput::new(&value)
        .label(tr(spec.label))
        .placeholder(spec.placeholder)
        .width(None)
        .disabled(locked)
        .on_edit(move |s: &mut State| {
            s.connections
                .edits
                .entry(key.to_owned())
                .or_insert_with(blank)
        })
        .on_submit(|s: &mut State, _| add_or_ask(s))
        .plain();
    if secure {
        input = input.secure();
    }
    super::super::field::field(
        k,
        tr(spec.label),
        spec.optional,
        crate::theme::well_state(
            k,
            input.build(k),
            super::super::field::state(s, key, &value),
        )
        .key(format!("connection-add-{key}")),
    )
}

fn add_textarea_field(s: &State, k: &Kit, spec: AddField<'_>, rows: usize, locked: bool) -> El {
    let key = spec.key;
    let value = s
        .connections
        .edits
        .get(key)
        .cloned()
        .unwrap_or_else(|| TextEdit::new(""));
    let input = crate::view::parts::Textarea::new(&value)
        .label(tr(spec.label))
        .placeholder(spec.placeholder)
        .rows(rows)
        .asked(s, key)
        .disabled(locked)
        .on_edit(move |s: &mut State| {
            s.connections
                .edits
                .entry(key.to_owned())
                .or_insert_with(|| TextEdit::new(""))
        })
        .build(k)
        .key(format!("connection-add-{key}"));
    super::super::field::field(k, tr(spec.label), spec.optional, input)
}

/// A server of the owner's own: remote HTTPS, local Stdio command, or batch JSON import.
fn add_form(s: &State, k: &Kit, width: f32) -> El {
    let locked = !form_available(s) || !may_add(s);
    let submit_disabled = !available(s) || !may_add(s);
    let mode = active_add_mode(s);
    let mut form = crate::theme::card(k)
        .padding(10.0)
        .gap(4.5)
        .key("connection-add-form");
    if !s.connections.team {
        const STRIP: &str = "connection-add-mode";
        let iconic = width < 260.0 + (s.font_size - 14.0).max(0.0) * 12.0;
        let mut modes = crate::view::tabs::choices(k, STRIP, "添加方式").self_start();
        for (key, label, glyph, target) in [
            (
                "connection-add-mode-https",
                "远程 HTTPS",
                &crate::view::icons::GLOBE,
                AddMode::Https,
            ),
            (
                "connection-add-mode-stdio",
                "本地命令 (Stdio)",
                &crate::view::icons::TERMINAL,
                AddMode::Stdio,
            ),
            (
                "connection-add-mode-json",
                "导入 JSON",
                &crate::view::icons::UPLOAD,
                AddMode::Json,
            ),
        ] {
            if !(PHONE && target == AddMode::Stdio) {
                modes = modes.child(crate::view::tabs::named(
                    s,
                    k,
                    STRIP,
                    key,
                    &tr(label),
                    glyph,
                    iconic,
                    mode == target,
                    locked,
                    move |s| set_add_mode(s, target),
                ));
            }
        }
        form = form.child(modes).child(crate::theme::hairline(k));
    }
    let field_spec = |key, label, placeholder: String, optional, secure| AddField {
        key,
        label,
        placeholder,
        optional,
        secure,
    };
    let mut fields = Vec::new();
    match mode {
        AddMode::Https => {
            // The key is the one field that is hidden as it is typed, and the one that may stay empty.
            for (key, label, ph, sec) in [
                ("name", "名字", "", false),
                ("url", "地址", "https://", false),
                ("api_token", "API Key", "", true),
            ] {
                fields.push(add_text_field(
                    s,
                    k,
                    field_spec(key, label, ph.into(), sec, sec),
                    locked,
                ));
            }
        }
        AddMode::Stdio => {
            for (key, label, ph, opt) in [
                ("name", "名字", "例如 Playwright", false),
                ("command", "命令", "例如 npx / uvx / node", false),
                ("args", "启动参数", "例如 -y @playwright/mcp@latest", true),
            ] {
                fields.push(add_text_field(
                    s,
                    k,
                    field_spec(key, label, tr(ph), opt, false),
                    locked,
                ));
            }
            fields.push(add_textarea_field(
                s,
                k,
                field_spec(
                    "env",
                    "环境变量",
                    tr("每行一项，格式 KEY=VALUE（仅本地保存，不上传云端）"),
                    true,
                    false,
                ),
                3,
                locked,
            ));
        }
        AddMode::Json => {
            let example = r#"{"mcpServers": {"playwright": {"command": "npx", "args": ["-y", "@playwright/mcp@latest"]}}}"#;
            let placeholder = format!("{}\n{example}", tr("粘贴包含 mcpServers 的 JSON"));
            fields.push(
                add_textarea_field(
                    s,
                    k,
                    field_spec("json", "JSON 配置", placeholder, false, false),
                    6,
                    locked,
                )
                .help(example),
            );
        }
    }
    if let Some(error) = s.connections.error.as_deref() {
        fields.push(crate::view::notice::danger(k, error));
    }
    let submit_label = match mode {
        AddMode::Https | AddMode::Stdio => "添加",
        AddMode::Json => "导入",
    };
    form.child(crate::view::divided(k, fields).gap(4.5).instant_changes())
        .child(crate::theme::hairline(k))
        .child(
            row().w_full().justify_end().child(
                crate::theme::Button::new(tr(submit_label))
                    .variant(ButtonVariant::Submit)
                    .disabled(submit_disabled)
                    .loading(s.connections.pending.is_some())
                    .on_press(add_or_ask)
                    .build(k)
                    .key("connection-add-submit"),
            ),
        )
}

/// What the GitHub app can reach, under the button that chooses it.
fn repositories(s: &State, k: &Kit) -> El {
    let list = col().key("connection-repository-list").w_full().gap(2.0);
    let Some(rows) = s.panel_cache.get(repository_path(s.connections.team)) else {
        return if s.connections.error.is_some() {
            list
        } else {
            list.child(crate::view::loading(k))
        };
    };
    let names: Vec<&str> = rows
        .as_list()
        .iter()
        .filter_map(|row| row["name"].as_str())
        .collect();
    if names.is_empty() {
        return list.child(crate::view::empty_note(k, "还没有选择仓库"));
    }
    crate::view::parts::list_box(
        k,
        "connection-repository-list",
        5.5,
        names.into_iter().map(|name| {
            row()
                .key(format!("connection-repository-{name}"))
                .gap(8.0)
                .center_y()
                .child(rune::icon(&glyphs::GITHUB, 14.0).color(k.c.icon_base))
                .child(copy(name, k).grow(1.0).min_w(0.0).max_lines(1))
        }),
    )
}

fn confirm(s: &State, k: &Kit, item: &Value) -> El {
    let working = s.connections.pending.is_some();
    let name = t_server(item["name"].as_str().unwrap_or_default());
    let custom = own(item);
    let title = t(
        if custom {
            "移除 {0}？"
        } else {
            "断开 {0}？"
        },
        &[&name],
    );
    let words = tr(if item["vault"] == "google" {
        "Gmail、云端硬盘和日历会一起断开，主服务器上的授权会删除。"
    } else {
        "主服务器上的授权会删除，Bot 不能再用它。"
    });
    use crate::view::confirm_dialog::{Confirm, consequence};
    let account = item
        .str_nonempty("account")
        .filter(|_| item["status"] == "connected");
    let body = col()
        .w_full()
        .gap(8.0)
        .children(account.map(|account| consequence(k, account.to_owned())))
        .child(consequence(k, words));
    Confirm::body(
        (&title, body, &tr(if custom { "移除" } else { "断开" })),
        (
            "connection-disconnect-cancel",
            "connection-disconnect-confirm",
        ),
        (true, working, !can_request(s, item, Kind::Disconnect)),
    )
    .card(
        s,
        k,
        |s| s.connections.confirm = false,
        |s| request(s, Kind::Disconnect),
    )
}

fn invite(s: &State, k: &Kit) -> El {
    crate::view::confirm_dialog::Confirm::ask(
        k,
        (
            &tr("开启开发者模式？"),
            &tr("GitHub 已连接。开启后可使用项目短更新、PR 审核和代码工具。"),
            &tr("开启"),
        ),
        ("connection-invite-no", "connection-invite-yes"),
        (false, false, false),
    )
    .card(
        s,
        k,
        |s| s.connections.invite = false,
        |s: &mut State| {
            s.developer = true;
            s.connections.invite = false;
            read_repositories(s);
        },
    )
}

pub(crate) fn has_detail(s: &State) -> bool {
    item(s).is_some() || s.connections.adding
}

fn detail_body(s: &State, k: &Kit, width: f32) -> Option<El> {
    if s.connections.adding {
        return Some(add_form(s, k, width));
    }
    let item = item(s)?;
    Some(
        if s.connections.invite {
            invite(s, k)
        } else if s.connections.confirm {
            confirm(s, k, item)
        } else {
            detail(s, k, item)
        }
        .instant_changes(),
    )
}

#[cfg(test)]
mod tests;
