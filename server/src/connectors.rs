//! Bots reach the owner's accounts only through this table: fixed hosts, credentials kept here.
use crate::credentials::Store;
use serde_json::{json, Map, Value};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub mod ads;
mod catalog;
pub(crate) mod google_ads;
mod oauth;
mod requests;
#[cfg(test)]
mod tests;

pub(crate) use catalog::retired_name;
pub use catalog::{added, known};
use catalog::{builtin, register, steps, Auth, Connector, ADDED, CONNECTORS};
#[cfg(any(unix, test))]
pub use oauth::TEAM_BOTS_STATE;
pub(crate) use oauth::{api_oauth_redirect, DesktopScope, TimedStateMap, OAUTH_FLOW_TTL};
use oauth::{github_scope_error, Flow, EXPIRED, GITHUB_TEAM_APP_FIELD};
pub use oauth::{s256, MCP_CALLBACK};
use requests::preview;
pub(crate) use requests::GitHubDirectory;
pub use requests::GitHubGrant;
pub use requests::{capped, Request};

// The installation list, concurrent installation pages, and concurrent PR queries
// have up to three of these HTTP time budgets before the clients time out at 15s.
pub const PROJECT_UPDATES_TIMEOUT: Duration = Duration::from_secs(4);

const FIELD_LIMIT: usize = 16 * 1024;
/// How many servers an owner may add by address.
pub const ADDED_LIMIT: usize = 50;
/// The vault field that marks an added server as the company's, not the member's own.
const COMPANY: &str = "company";

const STDIO_MAX_NAME_CHARS: usize = 60;
const STDIO_MAX_COMMAND_CHARS: usize = 512;
const STDIO_MAX_ARGS: usize = 32;
const STDIO_MAX_ARG_CHARS: usize = 1024;
const STDIO_MAX_ENV_ENTRIES: usize = 32;
const STDIO_MAX_ENV_VALUE_CHARS: usize = 4096;
const MCP_IMPORT_MAX_RAW_BYTES: usize = 256 * 1024;
const MCP_IMPORT_MAX_ENTRIES: usize = 20;
const MCP_IMPORT_ENTRY_TIMEOUT: Duration = Duration::from_secs(12);
const MCP_IMPORT_BATCH_TIMEOUT: Duration = Duration::from_secs(45);
const MCP_IMPORT_CONCURRENCY: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportedMcpTransport {
    Stdio {
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
    },
    Http {
        url: String,
        api_key: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportedMcpSpec {
    pub name: String,
    pub transport: ImportedMcpTransport,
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

pub fn validate_stdio(
    name: &str,
    command: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
) -> Result<(String, String), String> {
    let name = name.trim();
    if name.is_empty()
        || name.chars().count() > STDIO_MAX_NAME_CHARS
        || name.chars().any(char::is_control)
    {
        return Err("Name must be 1 to 60 characters without control characters".into());
    }
    let command = command.trim();
    if command.is_empty()
        || command.chars().count() > STDIO_MAX_COMMAND_CHARS
        || command.chars().any(char::is_control)
    {
        return Err("Command must be 1 to 512 characters without control characters".into());
    }
    if args.len() > STDIO_MAX_ARGS {
        return Err(format!("At most {STDIO_MAX_ARGS} arguments are allowed"));
    }
    for arg in args {
        if arg.chars().count() > STDIO_MAX_ARG_CHARS || arg.chars().any(char::is_control) {
            return Err(
                "Each argument must be at most 1024 characters without control characters".into(),
            );
        }
    }
    if env.len() > STDIO_MAX_ENV_ENTRIES {
        return Err(format!(
            "At most {STDIO_MAX_ENV_ENTRIES} environment variables are allowed"
        ));
    }
    for (k, v) in env {
        if !valid_env_key(k) {
            return Err(format!("Invalid environment variable name: {k}"));
        }
        if v.chars().count() > STDIO_MAX_ENV_VALUE_CHARS || v.chars().any(char::is_control) {
            return Err(format!(
                "Environment variable {k} value must be at most 4096 characters without control characters"
            ));
        }
    }
    Ok((name.to_owned(), command.to_owned()))
}

fn extract_bearer_from_headers(entry: &Map<String, Value>) -> Option<String> {
    let headers = entry.get("headers")?.as_object()?;
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("authorization") {
            if let Some((scheme, token)) = v.as_str()?.trim().split_once(' ') {
                if scheme.eq_ignore_ascii_case("bearer") {
                    return Some(token.trim().to_owned());
                }
            }
        }
    }
    None
}

fn parse_mcp_json_entry(name: &str, value: &Value) -> Result<ImportedMcpSpec, String> {
    let obj = value
        .as_object()
        .ok_or_else(|| "这段配置的写法不对".to_owned())?;
    let trimmed_name = name.trim();
    let url = obj
        .get("url")
        .or_else(|| obj.get("serverUrl"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let command = obj
        .get("command")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let transport = obj
        .get("transport")
        .or_else(|| obj.get("type"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let is_stdio = transport == Some("stdio")
        || (transport.is_none() && !command.is_empty() && url.is_empty());
    if is_stdio {
        let args = match obj.get("args") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(items)) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    let s = item
                        .as_str()
                        .ok_or_else(|| "这段配置的写法不对".to_owned())?;
                    out.push(s.to_owned());
                }
                out
            }
            Some(_) => return Err("这段配置的写法不对".into()),
        };
        let env = match obj.get("env") {
            None | Some(Value::Null) => BTreeMap::new(),
            Some(Value::Object(map)) => {
                let mut out = BTreeMap::new();
                for (k, v) in map {
                    let s = v.as_str().ok_or_else(|| "这段配置的写法不对".to_owned())?;
                    out.insert(k.clone(), s.to_owned());
                }
                out
            }
            Some(_) => return Err("这段配置的写法不对".into()),
        };
        let (clean_name, clean_cmd) = validate_stdio(trimmed_name, command, &args, &env)?;
        return Ok(ImportedMcpSpec {
            name: clean_name,
            transport: ImportedMcpTransport::Stdio {
                command: clean_cmd,
                args,
                env,
            },
        });
    }

    if url.is_empty() {
        return Err("要填命令或 https:// 开头的地址".into());
    }
    named(trimmed_name, url)?;
    let api_key = obj
        .get("api_key")
        .or_else(|| obj.get("apiKey"))
        .or_else(|| obj.get("key"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| extract_bearer_from_headers(obj))
        .unwrap_or_default();
    if api_key.len() > FIELD_LIMIT || api_key.chars().any(char::is_control) {
        return Err("Unknown or oversized credential field".into());
    }
    Ok(ImportedMcpSpec {
        name: trimmed_name.to_owned(),
        transport: ImportedMcpTransport::Http {
            url: url.to_owned(),
            api_key,
        },
    })
}

struct ParsedMcpImport {
    specs: Vec<ImportedMcpSpec>,
    skipped: Vec<(String, String)>,
}

fn parse_mcp_json_config_with_skips(raw: &str) -> Result<ParsedMcpImport, String> {
    if raw.len() > MCP_IMPORT_MAX_RAW_BYTES {
        return Err("配置太长，最多 256 KB".into());
    }
    let root: Value =
        serde_json::from_str(raw.trim()).map_err(|_| "Invalid MCP JSON config".to_owned())?;
    let root_obj = root
        .as_object()
        .ok_or_else(|| "MCP config must be a JSON object".to_owned())?;
    let servers = if let Some(wrapped) = root_obj.get("mcpServers") {
        wrapped
            .as_object()
            .ok_or_else(|| "这段配置的写法不对".to_owned())?
    } else {
        root_obj
    };
    if servers.is_empty() {
        return Err("配置里没有 MCP".into());
    }
    if servers.len() > MCP_IMPORT_MAX_ENTRIES {
        return Err(format!("一次最多导入 {MCP_IMPORT_MAX_ENTRIES} 个 MCP"));
    }
    let mut specs = Vec::new();
    let mut skipped = Vec::new();
    for (name, value) in servers {
        match parse_mcp_json_entry(name, value) {
            Ok(spec) => specs.push(spec),
            Err(reason) => skipped.push((name.clone(), reason)),
        }
    }
    Ok(ParsedMcpImport { specs, skipped })
}

#[cfg(test)]
pub fn parse_mcp_json_config(raw: &str) -> Result<Vec<ImportedMcpSpec>, String> {
    let ParsedMcpImport { specs, skipped } = parse_mcp_json_config_with_skips(raw)?;
    if specs.is_empty() {
        if let Some((_, reason)) = skipped.into_iter().next() {
            return Err(reason);
        }
    }
    Ok(specs)
}

/// Only explicit selections grant custom services to a shared Team Bot.
pub fn allowed_by_selection(a: &crate::App, allowed: Option<&[String]>, id: &str) -> bool {
    allowed.map_or_else(
        || !(a.shared() && added(id)),
        |ids| ids.iter().any(|selected| selected == id),
    )
}

/// What an added server's name and address must be, here and at a company's entry.
pub fn named(name: &str, url: &str) -> Result<(), String> {
    if name.is_empty() || name.chars().count() > 40 || name.chars().any(char::is_control) {
        return Err("名字要 1 到 40 个字".into());
    }
    let address = reqwest::Url::parse(url).ok().filter(|address| {
        address.scheme() == "https"
            && address.host_str().is_some()
            && address.username().is_empty()
            && address.password().is_none()
            && address.fragment().is_none()
    });
    if address.is_none() || url.len() > 2000 {
        return Err("地址要以 https:// 开头".into());
    }
    Ok(())
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
/// Whether a saved sign-in exists. `connected` still needs a real answer from `verify`.
fn linked(c: &Connector, saved: &crate::credentials::Entry) -> bool {
    let filled = |key: &str| saved.fields.get(key).is_some_and(|v| !v.is_empty());
    match c.auth {
        // A server the owner added may run on a pasted key, or ask for nothing at all.
        Auth::Mcp => mcp_linked(saved),
        Auth::GitHub | Auth::Google => filled("access_token"),
        Auth::Apple | Auth::Token => c.fields.iter().all(|f| f.optional || filled(f.key)),
        // The desktop app holds that session, so only this mark is saved here.
        Auth::OnePassword => filled("service_account_token") || filled("desktop"),
    }
}

fn isolated_google(c: &Connector) -> bool {
    c.auth == Auth::Google && c.id == c.vault
}

fn google_scope_error(c: &Connector, saved: &crate::credentials::Entry) -> Option<String> {
    if c.auth != Auth::Google {
        return None;
    }
    let granted = saved
        .fields
        .get("scope")
        .map_or(!isolated_google(c), |scope| {
            scope.split_ascii_whitespace().any(|value| value == c.scope)
        });
    (!granted).then(|| format!("授权时没有勾选 {} 的权限，重新连接时勾上。", c.name))
}

fn android_package(name: &str) -> bool {
    name.contains('.')
        && name.split('.').all(|part| {
            let mut bytes = part.bytes();
            bytes
                .next()
                .is_some_and(|first| first.is_ascii_alphabetic())
                && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
}

fn connector_scope_error(
    team: bool,
    c: &Connector,
    saved: &crate::credentials::Entry,
) -> Option<String> {
    github_scope_error(team, c, saved)
        .map(str::to_owned)
        .or_else(|| {
            if isolated_google(c) {
                google_scope_error(c, saved)
            } else {
                None
            }
        })
}

/// Whether the request failed on the way: no answer, or one that broke off.
pub(crate) fn unreachable(error: &str) -> bool {
    error.starts_with("Connector request failed (")
        || error.starts_with("Could not reach ")
        || error == "Connector response could not be read"
        || error.ends_with(" did not answer")
        || error.ends_with(" did not finish its answer")
}

/// What a failure says on the app page. The saved text keeps its technical words, because
/// `needs_sign_in` and the callers of a refused refresh match on them. `keyed`: it runs on a
/// pasted key.
fn plain_error(c: &Connector, keyed: bool, error: &str) -> String {
    let name = c.name;
    // What went wrong before the request itself is told by its own words.
    let error = error
        .strip_prefix(&format!("Could not reach {name}: "))
        .unwrap_or(error);
    // The name is the owner's own for an added server, so only what follows it is read.
    let said = error.strip_prefix(name).unwrap_or(error);
    let key_refused = || format!("{name} 没有接受这个密钥，检查密钥和它的权限后重新填写。");
    let expired = || "连接授权已过期，请重新连接这个应用。".to_owned();
    if error == EXPIRED {
        return "这次登录已过期，请再试一次。".into();
    }
    if unreachable(error) {
        return format!("连不上 {name}，检查网络后再试。");
    }
    if said == " did not publish where to sign in" {
        return format!("没能打开 {name} 的登录页，检查网络和地址后再试。");
    }
    if error.starts_with("the token endpoint refused the request") {
        return expired();
    }
    let refused = said.starts_with(" refused the request (");
    if refused && keyed {
        return key_refused();
    }
    if refused
        || said.starts_with(" did not publish ")
        || said == " did not register this app"
        || error.starts_with("The GitHub relay ")
        || error == "Token response has no access token"
        || error == "The connection could not be verified; try again"
    {
        return format!("{name} 没有完成这次登录，请再试一次。");
    }
    let status = said
        .strip_prefix(" answered HTTP ")
        .or_else(|| error.strip_prefix("the token endpoint answered HTTP "))
        .and_then(|code| code.parse::<u16>().ok());
    match status {
        None => error.to_owned(),
        Some(401 | 403) if keyed => key_refused(),
        Some(401) => expired(),
        // The owner's own Google Cloud client: signing in again does not turn an API on.
        Some(403) if c.auth == Auth::Google => {
            "Google 拒绝了访问，检查 Google Cloud 里是否启用了这个应用的接口。".into()
        }
        Some(403) if c.id.starts_with(ADDED) => {
            format!("{name} 拒绝了访问，检查地址和你的权限。")
        }
        Some(400 | 404 | 405) if c.id.starts_with(ADDED) => {
            format!("没能打开 {name}，检查地址后再试。")
        }
        Some(403) if c.auth == Auth::Mcp => "应用权限不足，请重新连接并授予所需权限。".into(),
        Some(429 | 500..=599) => "上游服务暂时不可用，请稍后重试。".into(),
        Some(_) => format!("{name} 暂时用不了，稍后再试。"),
    }
}

fn needs_oauth_setup(c: &Connector, saved: &crate::credentials::Entry) -> bool {
    (c.auth == Auth::Google || c.registered_mcp_client())
        && c.fields.iter().any(|field| {
            !field.optional
                && (isolated_google(c) || field.key == "client_id")
                && saved.fields.get(field.key).is_none_or(String::is_empty)
        })
}

fn notion_grant(entry: &crate::credentials::Entry) -> Option<uuid::Uuid> {
    entry.fields.get("grant_id")?.parse().ok()
}

fn mcp_linked(saved: &crate::credentials::Entry) -> bool {
    ["access_token", "api_token", "open"].iter().any(|key| {
        saved
            .fields
            .get(*key)
            .is_some_and(|value| !value.is_empty())
    })
}

fn verified(status: &crate::credentials::Entry) -> bool {
    status.verified_at.is_some() && status.error.is_none()
}

/// Shared vaults keep per-service verification separately from the sign-in.
/// Discovery needs neither a copy of the credential fields nor the settings UI.
fn connected(store: &Store, c: &Connector, team: bool) -> bool {
    let linked_here =
        |e: &crate::credentials::Entry| linked(c, e) && connector_scope_error(team, c, e).is_none();
    if c.vault == c.id {
        return store.with_entry(c.id, |e| e.is_some_and(|e| verified(e) && linked_here(e)));
    }
    store.with_entry(c.id, |e| e.is_some_and(verified))
        && store.with_entry(c.vault, |e| e.is_some_and(linked_here))
}

/// App IDs and labels for an administrator setting one person's connector limits.
#[cfg(unix)]
pub fn builtin_name(id: &str) -> Option<&'static str> {
    if id == crate::mail::CONNECTOR {
        return Some("邮箱");
    }
    builtin(id).ok().map(|c| c.name)
}

#[cfg(unix)]
pub fn member_catalog(store: &Store) -> Vec<Value> {
    let mut rows: Vec<Value> = CONNECTORS
        .iter()
        .filter(|c| connected(store, c, false))
        .map(|c| json!({"id": c.id, "name": c.name}))
        .collect();
    rows.extend(store.ids(ADDED).into_iter().filter_map(|id| {
        store.with_entry(&id, |saved| {
            let saved = saved.filter(|saved| verified(saved) && mcp_linked(saved))?;
            let name = saved.fields.get("name")?;
            saved.fields.get("url")?;
            Some(json!({"id": id, "name": name}))
        })
    }));
    if !crate::mail::accounts(store).is_empty() {
        rows.push(json!({"id": crate::mail::CONNECTOR, "name": "邮箱"}));
    }
    rows
}

type ToolCatalog = Arc<[Value]>;

const AVATAR_CACHE_MAX: usize = 256;
const AVATAR_CACHE_TTL: Duration = Duration::from_secs(600);
const CALENDAR_LIST_TTL: Duration = Duration::from_secs(600);
const CALENDAR_EVENTS_TTL: Duration = Duration::from_secs(60);
const CALENDAR_EVENTS_MAX: usize = 16;

/// What was read lately, up to `max` entries for `ttl` each. The one longest unused goes first.
#[derive(Default)]
struct Recent<K, V> {
    tick: u64,
    entries: HashMap<K, (Instant, u64, V)>,
}

impl<K: Eq + std::hash::Hash + Clone, V: Clone> Recent<K, V> {
    fn get(&mut self, key: &K, ttl: Duration) -> Option<V> {
        let entry = self.entries.get_mut(key)?;
        if entry.0.elapsed() >= ttl {
            self.entries.remove(key);
            return None;
        }
        self.tick += 1;
        entry.1 = self.tick;
        Some(entry.2.clone())
    }

    fn insert(&mut self, key: K, value: V, ttl: Duration, max: usize) {
        self.entries.retain(|_, (at, ..)| at.elapsed() < ttl);
        if self.entries.len() >= max && !self.entries.contains_key(&key) {
            let oldest = self.entries.iter().min_by_key(|(_, (_, tick, _))| *tick);
            if let Some(oldest) = oldest.map(|(key, _)| key.clone()) {
                self.entries.remove(&oldest);
            }
        }
        self.tick += 1;
        self.entries.insert(key, (Instant::now(), self.tick, value));
    }
}

#[derive(Default)]
struct CalendarCache {
    generation: u64,
    token_hash: u64,
    list: Option<(Instant, Vec<Value>)>,
    events: Recent<(String, i32), Vec<Value>>,
}

impl CalendarCache {
    fn sync_token(&mut self, token_hash: u64) {
        if self.token_hash != token_hash {
            self.token_hash = token_hash;
            self.list = None;
            self.events.entries.clear();
        }
    }
}

/// Forgets the cached weeks when a write to Google Calendar ends, however it ends: a write that
/// timed out or was dropped may still have reached Google.
struct CalendarWrite<'a>(&'a Hub);

impl Drop for CalendarWrite<'_> {
    fn drop(&mut self) {
        self.0.clear_calendar_events();
    }
}

pub struct Hub {
    /// Shared, like `refreshing`, with a refresh that outlives the call that began it.
    pub store: Arc<Store>,
    // Known limit: one lock for every vendor, per-vault locks if refreshes ever queue up.
    refreshing: Arc<tokio::sync::Mutex<()>>,
    /// Local company changes are ordered; remote probes never hold up a later removal.
    reconciling: tokio::sync::Mutex<()>,
    flows: TimedStateMap<Flow>,
    /// Failed desktop attempts, keyed by their existing OAuth state until the flow timeout.
    /// A late result must only end the desktop wait that started that exact attempt.
    failed: TimedStateMap<&'static str>,
    tools: Mutex<HashMap<&'static str, (ToolCatalog, Instant)>>,
    /// Notion's open MCP session. Held while one opens, so reads sent together share it.
    notion_session: tokio::sync::Mutex<Option<requests::McpSession>>,
    /// Concurrent widget reads may share one lookup. The hub never keeps a completed grant.
    github_listing: Mutex<std::sync::Weak<requests::GitHubListing>>,
    /// Bounded TTL/LRU cache for public GitHub avatar payloads keyed by exact avatar URL.
    github_avatars: Mutex<Recent<String, Arc<String>>>,
    /// Generation-guarded cache for Google Calendar list and recent week events.
    calendar_cache: Mutex<CalendarCache>,
    /// The servers this owner added, from this hub's vault only.
    added: std::sync::RwLock<HashMap<&'static str, &'static Connector>>,
    /// One install of the 1Password CLI at a time.
    op_install: tokio::sync::Mutex<()>,
    #[doc(hidden)]
    pub test_base: Mutex<Option<String>>,
    /// Ports on this machine standing in for Microsoft's IMAP and SMTP servers.
    test_mail: Mutex<Option<(u16, u16)>>,
    /// A folder of bare repositories standing in for github.com's git.
    #[doc(hidden)]
    pub test_git: Mutex<Option<String>>,
    /// Only `true` in this crate's unit tests (`cfg!(test)`) or when `ServerHooks::test()` opts in.
    test_mode: bool,
}
impl Hub {
    pub fn new(store: Store) -> Self {
        Self::new_for_app(store, crate::active_bundle().hooks.test())
    }

    pub(crate) fn new_for_app(store: Store, hook_test_mode: bool) -> Self {
        let added = store
            .ids(ADDED)
            .into_iter()
            .filter_map(|id| {
                store.with_entry(&id, |saved| {
                    let fields = &saved?.fields;
                    let name = fields.get("name")?;
                    let url = if fields.get("transport").map(String::as_str) == Some("stdio") {
                        fields.get("command").filter(|c| !c.is_empty())?;
                        None
                    } else {
                        Some(fields.get("url")?.as_str())
                    };
                    let c = register(&id, name, url);
                    Some((c.id, c))
                })
            })
            .collect();
        Self {
            store: Arc::new(store),
            refreshing: Default::default(),
            reconciling: Default::default(),
            flows: Default::default(),
            failed: Default::default(),
            tools: Default::default(),
            notion_session: Default::default(),
            github_listing: Default::default(),
            github_avatars: Default::default(),
            calendar_cache: Default::default(),
            added: std::sync::RwLock::new(added),
            op_install: Default::default(),
            test_base: Default::default(),
            test_mail: Default::default(),
            test_git: Default::default(),
            test_mode: cfg!(test) || hook_test_mode,
        }
    }
    fn allow_test(&self, a: &crate::App) -> bool {
        self.test_mode || a.hooks.test()
    }
    /// Shared pooled HTTPS/no-redirect client for connector calls (lazy; avoids eager TLS init).
    fn http_client(&self) -> &'static reqwest::Client {
        self.http_client_for(self.test_mode)
    }
    fn http_client_for(&self, test_mode: bool) -> &'static reqwest::Client {
        if test_mode {
            crate::http_client::no_redirect()
        } else {
            crate::http_client::https_no_redirect()
        }
    }
    fn http_for(
        &self,
        test_mode: bool,
        method: reqwest::Method,
        url: impl reqwest::IntoUrl,
    ) -> reqwest::RequestBuilder {
        self.http_client_for(test_mode)
            .request(method, url)
            .timeout(Duration::from_secs(60))
            .header(reqwest::header::USER_AGENT, "genmubot/0.1")
    }
    fn http(&self, method: reqwest::Method, url: impl reqwest::IntoUrl) -> reqwest::RequestBuilder {
        self.http_client()
            .request(method, url)
            .timeout(Duration::from_secs(60))
            .header(reqwest::header::USER_AGENT, "genmubot/0.1")
    }
    fn http_get(&self, url: impl reqwest::IntoUrl) -> reqwest::RequestBuilder {
        self.http(reqwest::Method::GET, url)
    }
    fn http_post(&self, url: impl reqwest::IntoUrl) -> reqwest::RequestBuilder {
        self.http(reqwest::Method::POST, url)
    }
    /// Where git reaches a GitHub repository.
    pub fn github_remote(&self, repo: &str) -> String {
        if self.test_mode {
            if let Some(base) = self.test_git.lock().unwrap().clone() {
                return format!("{base}/{repo}.git");
            }
        }
        format!("https://github.com/{repo}.git")
    }
    /// A built-in service or a server this owner added.
    fn connector(&self, id: &str) -> Result<&'static Connector, String> {
        if !id.starts_with(ADDED) {
            return builtin(id);
        }
        self.added
            .read()
            .unwrap()
            .get(id)
            .copied()
            .ok_or_else(|| "Unknown connector".to_string())
    }
    pub fn exists(&self, id: &str) -> bool {
        id == crate::mail::CONNECTOR || self.connector(id).is_ok()
    }
    /// The service a Bot means by an ID or a name, as (ID, name); or those with a similar name,
    /// for it to choose from, since a guess would ask the owner to sign in to the wrong one.
    /// Only those `known` to the asker are named. Of several with that very name, one that is
    /// `ready` comes first: a server the owner added and signed in to can be called "GitHub" too.
    pub fn find(
        &self,
        said: &str,
        known: impl Fn(&str) -> bool,
        ready: impl Fn(&str) -> bool,
    ) -> Result<(&'static str, &'static str), Vec<String>> {
        let plain = |words: &str| -> String {
            let letters = words.chars().filter(|c| c.is_alphanumeric());
            let plain: String = letters.flat_map(char::to_lowercase).collect();
            plain.replace("谷歌", "google").replace("邮件", "邮箱")
        };
        let said = plain(said);
        let mut near = Vec::new();
        let mut exact = None;
        let mail = (crate::mail::CONNECTOR, "邮箱");
        for (id, name) in self.all().into_iter().map(|c| (c.id, c.name)).chain([mail]) {
            let names = [plain(id), plain(name)];
            if !known(id) {
                continue;
            }
            if names.contains(&said) {
                if ready(id) {
                    return Ok((id, name));
                }
                exact = exact.or(Some((id, name)));
                continue;
            }
            let same_start = |a: &str, b: &str| {
                a.chars().zip(b.chars()).take_while(|(a, b)| a == b).count() >= 5
            };
            let close = |a: &str, b: &str| (a.len() >= 4 && b.contains(a)) || same_start(a, b);
            if names.iter().any(|k| close(k, &said) || close(&said, k)) {
                near.push(format!("{id}（{name}）"));
            }
        }
        near.truncate(8);
        exact.ok_or(near)
    }
    /// Whether it is signed in and last proved to work.
    pub fn is_connected(&self, a: &crate::App, id: &str) -> bool {
        self.connector(id)
            .is_ok_and(|c| connected(&self.store, c, a.shared()))
    }
    /// Turn setup needs only the ids, not the settings UI for every connector.
    pub(crate) fn connected_ids<'a>(
        &'a self,
        a: &crate::App,
    ) -> impl Iterator<Item = &'static str> + 'a {
        let shared = a.shared();
        self.all()
            .into_iter()
            .filter(move |c| connected(&self.store, c, shared))
            .map(|c| c.id)
    }

    pub fn display_name(&self, id: &str) -> Option<&'static str> {
        self.connector(id).ok().map(|connector| connector.name)
    }
    /// Only use a service's verified display identity. Tool and vault counts are not identities.
    pub(crate) fn approval_account(&self, id: &str) -> Option<String> {
        let service = self.connector(id).ok()?;
        if matches!(service.auth, Auth::Mcp | Auth::OnePassword) {
            return None;
        }
        self.store.with_entry(id, |entry| {
            let name = entry.filter(|e| verified(e))?.account.as_deref()?.trim();
            (!name.is_empty() && name != service.name && !name.chars().any(char::is_control))
                .then(|| name.to_owned())
        })
    }

    pub(crate) fn login_services(&self, id: &str) -> Vec<String> {
        let Ok(service) = self.connector(id) else {
            return vec![id.to_owned()];
        };
        self.all()
            .into_iter()
            .filter(|member| member.vault == service.vault)
            .map(|member| member.id.to_owned())
            .collect()
    }
    fn register(&self, id: &str, name: &str, url: Option<&str>) -> &'static Connector {
        let c = register(id, name, url);
        self.added.write().unwrap().insert(c.id, c);
        c
    }
    fn is_stdio(&self, c: &Connector) -> bool {
        c.id.starts_with(ADDED)
            && self.store.with_entry(c.vault, |e| {
                e.is_some_and(|saved| {
                    saved.fields.get("transport").map(String::as_str) == Some("stdio")
                })
            })
    }
    fn forget(&self, id: &str) {
        self.added.write().unwrap().remove(id);
    }
    fn base(&self, c: &Connector) -> String {
        self.base_for(c, self.test_mode)
    }
    fn base_for(&self, c: &Connector, test_mode: bool) -> String {
        if test_mode {
            if let Some(base) = self.test_base.lock().unwrap().clone() {
                return base;
            }
        }
        c.base.to_owned()
    }
    /// The built-in services, then the servers this owner added.
    fn all(&self) -> Vec<&'static Connector> {
        let ids = self.store.ids(ADDED);
        let added = self.added.read().unwrap();
        CONNECTORS
            .iter()
            .chain(ids.iter().filter_map(|id| added.get(id.as_str()).copied()))
            .collect()
    }
    pub(crate) fn notion_grant_id(&self) -> Option<uuid::Uuid> {
        self.store
            .with_entry("notion", |entry| entry.and_then(notion_grant))
    }
    /// Field values never leave; clients see only whether each one is filled.
    pub fn catalog(&self, a: &crate::App) -> Value {
        let active = self.all().into_iter().map(|c| self.entry(a, c));
        let retired = self.store.ids("").into_iter().filter_map(|id| {
            let name = retired_name(&id)?;
            Some(json!({
                "id": id, "name": name, "vault": id, "category": "其他",
                "status": "retired", "policy": "closed", "fields": []
            }))
        });
        Value::Array(active.chain(retired).collect())
    }
    pub fn status(&self, a: &crate::App, id: &str) -> Result<Value, String> {
        Ok(self.entry(a, self.connector(id)?))
    }
    /// Why a sign-in could not start or finish, for its page. The reason stays in the log.
    pub(crate) fn sign_in_error(&self, id: &str, error: String) -> String {
        let Ok(c) = self.connector(id) else {
            return error;
        };
        let told = plain_error(c, false, &error);
        if told != error {
            let error: String = error.chars().take(200).collect();
            eprintln!("connector {}: sign-in failed: {error:?}", c.id);
        }
        told
    }
    // Only an explicit 401 from an anonymous probe indicates a sign-in is needed.
    // Compare the suffix because the connector name is chosen by its owner.
    fn needs_sign_in(&self, id: &str) -> bool {
        self.store.with_entry(id, |e| {
            e.and_then(|e| e.error.as_deref())
                .is_some_and(|message| message.ends_with(" answered HTTP 401"))
        })
    }
    fn entry(&self, a: &crate::App, c: &Connector) -> Value {
        let saved = self.store.get(c.vault).unwrap_or_default();
        let filled = |key: &str| saved.fields.get(key).is_some_and(|v| !v.is_empty());
        let keyed = matches!(c.auth, Auth::Apple | Auth::Token) || filled("api_token");
        let mut status = self.store.get(c.id).unwrap_or_default();
        let linked = linked(c, &saved);
        let scope_error = connector_scope_error(a.shared(), c, &saved);
        if let Some(error) = scope_error.as_ref().filter(|_| linked) {
            status.account = None;
            status.verified_at = None;
            status.error = Some(error.clone());
        }
        let auth = match c.auth {
            Auth::Mcp if c.pasted_mcp_token() => "token",
            Auth::Mcp => "mcp",
            Auth::GitHub => "github",
            Auth::Google => "google",
            Auth::Apple => "apple",
            Auth::OnePassword => "1password",
            Auth::Token => "token",
        };
        let mut row = json!({
            "id": c.id,
            "name": c.name,
            "category": c.category,
            "auth": auth,
            "vault": c.vault,
            "status": if !linked || scope_error.is_some() {
                "disconnected"
            } else if verified(&status) {
                "connected"
            } else {
                "configured_unverified"
            },
            "account": status.account,
            "verified_at": status.verified_at,
            "error": status.error.as_deref().map(|error| plain_error(c, keyed, error)),
            // 1Password runs through its CLI; without one the page offers to install it.
            "cli_missing": c.auth == Auth::OnePassword && crate::credentials::op_missing(a),
            // Only the host for HTTPS servers; for stdio servers, expose transport, command, args,
            // and env key names (NEVER env values!).
            "custom": if c.id.starts_with(ADDED) {
                if saved.fields.get("transport").map(String::as_str) == Some("stdio") {
                    let command = saved.fields.get("command").cloned().unwrap_or_default();
                    let args: Vec<String> = saved
                        .fields
                        .get("args")
                        .and_then(|raw| serde_json::from_str(raw).ok())
                        .unwrap_or_default();
                    let env_keys: Vec<String> = saved
                        .fields
                        .get("env")
                        .and_then(|raw| serde_json::from_str::<BTreeMap<String, String>>(raw).ok())
                        .map(|m| m.into_keys().collect())
                        .unwrap_or_default();
                    json!({
                        "transport": "stdio",
                        "command": command,
                        "args": args,
                        "env_keys": env_keys,
                    })
                } else {
                    json!(reqwest::Url::parse(c.base)
                        .ok()
                        .and_then(|url| url.host_str().map(str::to_owned)))
                }
            } else {
                Value::Null
            },
            "company": c.id.starts_with(ADDED) && saved.fields.contains_key(COMPANY),
            // What a member's company holds this one to, so the client can say why a Bot
            // does not get it or asks every time.
            "policy": match a.hooks.policy().connector_gate(a, c.id) {
                Some(crate::hooks::Gate::Off) => Some("closed"),
                Some(crate::hooks::Gate::Ask) => Some("ask"),
                None => None,
            },
            "authorization_failed": self.failed.keys_where(|id| *id == c.id),
            "help": c.help,
            "steps": steps(c.id),
            "needs_setup": needs_oauth_setup(c, &saved),
            "repositories": saved.fields.get("slug").filter(|_| c.auth == Auth::GitHub && scope_error.is_none())
                .map(|slug| format!("https://github.com/apps/{slug}/installations/new")),
            "fields": c.fields.iter().map(|f| {
                let mut field = json!({
                    "key": f.key,
                    "label": f.label,
                    "multiline": f.multiline,
                    "optional": f.optional,
                    "filled": filled(f.key)
                });
                if f.public {
                    field["public"] = true.into();
                }
                field
            }).collect::<Vec<_>>()
        });
        if c.id == "notion" {
            row["grant_id"] = json!(notion_grant(&saved));
        }
        row
    }
    pub fn save(&self, id: &str, values: &Map<String, Value>) -> Result<(), String> {
        let c = self.connector(id)?;
        let mut clean = Vec::new();
        for (key, value) in values {
            let value = value
                .as_str()
                .ok_or("Credential fields must be text")?
                .trim();
            if !c.fields.iter().any(|f| f.key == key) || value.len() > FIELD_LIMIT {
                return Err("Unknown or oversized credential field".into());
            }
            if !value.is_empty() {
                if c.id == "google_play" && key == "package_name" && !android_package(value) {
                    return Err("Android 应用包名格式无效，例如 com.example.app。".into());
                }
                clean.push((key.clone(), value.to_owned()));
            }
        }
        let replace_apple_key = c.auth == Auth::Apple
            && ["key_id", "private_key"]
                .iter()
                .all(|required| clean.iter().any(|(key, _)| key == required));
        let keep_play_session =
            c.id == "google_play" && clean.iter().all(|(key, _)| key == "package_name");
        // A new client or key invalidates whatever came from the old one.
        self.store.update(c.vault, |e| {
            if replace_apple_key {
                // A full Apple key replacement with no issuer switches to an individual key.
                e.fields.remove("issuer_id");
            }
            e.fields.extend(clean);
            if !keep_play_session {
                e.fields.remove("access_token");
                e.fields.remove("refresh_token");
            }
        })?;
        self.forget_proof(c)
    }
    pub(crate) fn cached_avatar(&self, url: &str) -> Option<Arc<String>> {
        self.github_avatars
            .lock()
            .unwrap()
            .get(&url.to_owned(), AVATAR_CACHE_TTL)
    }

    pub(crate) fn store_avatar(&self, url: String, data: String) {
        self.github_avatars.lock().unwrap().insert(
            url,
            Arc::new(data),
            AVATAR_CACHE_TTL,
            AVATAR_CACHE_MAX,
        );
    }

    fn calendar_token_hash(&self) -> Option<u64> {
        use std::hash::{Hash, Hasher};
        let c = self.connector("calendar").ok()?;
        self.store.with_entry(c.vault, |entry| {
            let entry = entry?;
            let token = entry.fields.get("access_token").filter(|s| !s.is_empty())?;
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            token.hash(&mut hasher);
            entry.fields.get("refresh_token").hash(&mut hasher);
            entry.account.hash(&mut hasher);
            Some(hasher.finish())
        })
    }

    pub(crate) fn calendar_cache_key(&self) -> Option<(u64, u64)> {
        let token_hash = self.calendar_token_hash()?;
        let mut cache = self.calendar_cache.lock().unwrap();
        cache.sync_token(token_hash);
        Some((cache.generation, token_hash))
    }

    pub(crate) fn cached_calendar_list(&self, token_hash: u64) -> Option<Vec<Value>> {
        let mut cache = self.calendar_cache.lock().unwrap();
        cache.sync_token(token_hash);
        let (at, list) = cache.list.as_ref()?;
        if at.elapsed() >= CALENDAR_LIST_TTL {
            cache.list = None;
            return None;
        }
        Some(list.clone())
    }

    pub(crate) fn cached_calendar_events(
        &self,
        token_hash: u64,
        cal_id: &str,
        week_offset: i32,
    ) -> Option<Vec<Value>> {
        let mut cache = self.calendar_cache.lock().unwrap();
        cache.sync_token(token_hash);
        cache
            .events
            .get(&(cal_id.to_owned(), week_offset), CALENDAR_EVENTS_TTL)
    }

    pub(crate) fn store_calendar_list(&self, expected_gen: u64, token_hash: u64, list: Vec<Value>) {
        let mut cache = self.calendar_cache.lock().unwrap();
        if cache.generation != expected_gen {
            return;
        }
        cache.sync_token(token_hash);
        cache.list = Some((Instant::now(), list));
    }

    pub(crate) fn store_calendar_events(
        &self,
        expected_gen: u64,
        token_hash: u64,
        cal_id: String,
        week_offset: i32,
        events: Vec<Value>,
    ) {
        let mut cache = self.calendar_cache.lock().unwrap();
        if cache.generation != expected_gen {
            return;
        }
        cache.sync_token(token_hash);
        cache.events.insert(
            (cal_id, week_offset),
            events,
            CALENDAR_EVENTS_TTL,
            CALENDAR_EVENTS_MAX,
        );
    }

    pub(crate) fn clear_calendar_cache(&self) {
        let mut cache = self.calendar_cache.lock().unwrap();
        cache.generation = cache.generation.wrapping_add(1);
        cache.list = None;
        cache.events.entries.clear();
    }

    fn clear_calendar_events(&self) {
        let mut cache = self.calendar_cache.lock().unwrap();
        cache.generation = cache.generation.wrapping_add(1);
        cache.events.entries.clear();
    }

    fn forget_proof(&self, c: &Connector) -> Result<(), String> {
        let members = self.all();
        self.store.update_entries(c.vault, |entries| {
            for member in members.iter().filter(|m| m.vault == c.vault) {
                let e = entries.entry(member.id.to_owned()).or_default();
                e.account = None;
                e.verified_at = None;
                e.error = None;
            }
            Ok(true)
        })?;
        self.tools.lock().unwrap().remove(c.id);
        if c.auth == Auth::Google {
            self.clear_calendar_cache();
        }
        Ok(())
    }
    /// The service turned the saved sign-in away: stop showing it as connected. Verify again or
    /// signing in again clears this, and only on a fresh answer: tools listed while the sign-in
    /// still worked prove nothing now.
    fn lost(&self, c: &Connector, error: &str, expected: Option<&BTreeMap<String, String>>) {
        let members: Vec<_> = self
            .all()
            .into_iter()
            .filter(|m| m.vault == c.vault)
            .collect();
        let mut tools = self.tools.lock().unwrap();
        let changed = self.store.update_entries(c.vault, |entries| {
            if expected
                .is_some_and(|fields| !entries.get(c.vault).is_some_and(|e| e.fields == *fields))
            {
                return Ok(false);
            }
            for member in &members {
                if let Some(e) = entries.get_mut(member.id) {
                    e.verified_at = None;
                    e.error = Some(error.to_owned());
                }
            }
            Ok(true)
        });
        if matches!(changed, Ok(true)) {
            for member in members {
                tools.remove(member.id);
            }
            if c.auth == Auth::Google {
                self.clear_calendar_cache();
            }
        }
    }
    /// Makes the next `token` trade the refresh token, where there is one to trade.
    fn expire(&self, c: &Connector, expected_token: Option<&str>) -> bool {
        self.store
            .update_existing(c.vault, |e| {
                if !e
                    .fields
                    .get("refresh_token")
                    .is_some_and(|token| !token.is_empty())
                    || expected_token.is_some_and(|token| {
                        e.fields
                            .get("access_token")
                            .is_none_or(|saved| saved != token)
                    })
                {
                    return Ok(false);
                }
                e.fields.insert("expires_at".into(), "1".into());
                Ok(true)
            })
            .is_ok_and(|updated| updated)
    }
    /// An MCP server by its address. One that asks for nothing is connected at once, one with a
    /// key as soon as the key works; any other waits for a sign-in, as the built-in ones do.
    pub async fn add(
        &self,
        a: &crate::App,
        name: &str,
        url: &str,
        key: &str,
    ) -> Result<Value, String> {
        let (name, url, key) = (name.trim(), url.trim(), key.trim());
        named(name, url)?;
        if key.len() > FIELD_LIMIT || key.chars().any(char::is_control) {
            return Err("Unknown or oversized credential field".into());
        }
        if self.store.ids(ADDED).len() >= ADDED_LIMIT {
            return Err("最多添加 50 个".into());
        }
        let id = format!(
            "{ADDED}{}",
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        );
        let c = self.keep(&id, name, url, key, false)?;
        let tried = self.verify(a, &id).await?;
        if key.is_empty() && self.needs_sign_in(&id) {
            self.clear_anonymous(c)?;
            return Ok(self.entry(a, c));
        }
        Ok(tried)
    }
    /// Both direct entry and JSON import validate the stdio spec before saving it.
    fn keep_stdio(
        &self,
        id: &str,
        name: &str,
        command: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
    ) -> Result<&'static Connector, String> {
        let args_json =
            serde_json::to_string(args).map_err(|_| "Failed to serialize args".to_owned())?;
        let env_json =
            serde_json::to_string(env).map_err(|_| "Failed to serialize env".to_owned())?;
        self.store.update(id, |e| {
            e.fields.insert("transport".into(), "stdio".into());
            e.fields.insert("name".into(), name.into());
            e.fields.insert("command".into(), command.into());
            e.fields.insert("args".into(), args_json);
            e.fields.insert("env".into(), env_json);
            e.fields.insert("open".into(), "1".into());
        })?;
        Ok(self.register(id, name, None))
    }
    fn mark_import_timeout(&self, a: &crate::App, id: &str) -> Result<Value, String> {
        let c = self.connector(id)?;
        let message = format!("{} 没有回应，稍后再试。", c.name);
        self.store.update_existing(c.id, |e| {
            e.account = None;
            e.verified_at = None;
            e.error = Some(message);
            Ok(true)
        })?;
        Ok(self.entry(a, c))
    }
    /// A local stdio MCP server (personal mode only).
    pub async fn add_stdio(
        &self,
        a: &crate::App,
        name: &str,
        command: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
    ) -> Result<Value, String> {
        if a.in_team() {
            return Err("团队里的连接器由管理员在权限页添加".into());
        }
        let (name, command) = validate_stdio(name, command, args, env)?;
        if self.store.ids(ADDED).len() >= ADDED_LIMIT {
            return Err("最多添加 50 个".into());
        }
        let id = format!(
            "{ADDED}{}",
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        );
        self.keep_stdio(&id, &name, &command, args, env)?;
        self.verify(a, &id).await
    }
    /// Batch-imports MCP servers from a Claude Desktop-style JSON config (personal mode only).
    pub async fn import_mcp_json(&self, a: &crate::App, raw: &str) -> Result<Value, String> {
        use futures_util::stream::{self, StreamExt};

        if a.in_team() {
            return Err("团队里的连接器由管理员在权限页添加".into());
        }
        let ParsedMcpImport {
            specs,
            skipped: skipped_parse,
        } = parse_mcp_json_config_with_skips(raw)?;
        let existing = self.store.ids(ADDED);
        let mut remaining_slots = ADDED_LIMIT.saturating_sub(existing.len());
        let mut existing_names: std::collections::HashSet<_> = existing
            .into_iter()
            .filter_map(|id| {
                self.store.with_entry(&id, |e| {
                    Some(e?.fields.get("name")?.trim().to_ascii_lowercase())
                })
            })
            .collect();
        let mut added = Vec::new();
        let mut skipped: Vec<Value> = skipped_parse
            .into_iter()
            .map(|(name, reason)| json!({"name": name, "reason": reason}))
            .collect();

        let mut prepared = Vec::new();
        for spec in specs {
            let norm = spec.name.trim().to_ascii_lowercase();
            if existing_names.contains(&norm) {
                skipped.push(json!({
                    "name": spec.name,
                    "reason": "已有同名的 MCP",
                }));
                continue;
            }
            if remaining_slots == 0 {
                skipped.push(json!({
                    "name": spec.name,
                    "reason": "最多添加 50 个",
                }));
                continue;
            }
            let id = format!(
                "{ADDED}{}",
                &uuid::Uuid::new_v4().simple().to_string()[..12]
            );
            let save_result = match &spec.transport {
                ImportedMcpTransport::Stdio { command, args, env } => self
                    .keep_stdio(&id, &spec.name, command, args, env)
                    .map(|_| false),
                ImportedMcpTransport::Http { url, api_key } => self
                    .keep(&id, &spec.name, url, api_key, false)
                    .map(|_| api_key.is_empty()),
            };
            match save_result {
                Ok(is_http_open) => {
                    existing_names.insert(norm);
                    remaining_slots -= 1;
                    prepared.push((id, spec.name, is_http_open));
                }
                Err(reason) => {
                    skipped.push(json!({
                        "name": spec.name,
                        "reason": reason,
                    }));
                }
            }
        }

        let batch_deadline = tokio::time::Instant::now() + MCP_IMPORT_BATCH_TIMEOUT;
        let jobs = stream::iter(prepared).enumerate().map(
            |(index, (id, name, is_http_open))| async move {
                let remaining =
                    batch_deadline.saturating_duration_since(tokio::time::Instant::now());
                let budget = remaining.min(MCP_IMPORT_ENTRY_TIMEOUT);
                if budget.is_zero() {
                    return (index, name, self.mark_import_timeout(a, &id));
                }
                let row = match tokio::time::timeout(budget, self.verify(a, &id)).await {
                    Ok(Ok(entry)) => {
                        if is_http_open && self.needs_sign_in(&id) {
                            if let Ok(c) = self.connector(&id) {
                                let _ = self.clear_anonymous(c);
                                return (index, name, Ok(self.entry(a, c)));
                            }
                        }
                        Ok(entry)
                    }
                    Ok(Err(err)) => Err(err),
                    Err(_) => self.mark_import_timeout(a, &id),
                };
                (index, name, row)
            },
        );
        // Complete whichever probe is ready, then restore the order of the config.
        let mut results: Vec<_> = jobs
            .buffer_unordered(MCP_IMPORT_CONCURRENCY)
            .collect()
            .await;
        results.sort_by_key(|(index, _, _)| *index);
        for (_, name, outcome) in results {
            match outcome {
                Ok(row) => added.push(row),
                Err(reason) => skipped.push(json!({
                    "name": name,
                    "reason": reason,
                })),
            }
        }

        Ok(json!({
            "added": added,
            "skipped": skipped,
        }))
    }
    /// Saves and registers an added server before any network request.
    fn keep(
        &self,
        id: &str,
        name: &str,
        url: &str,
        key: &str,
        company: bool,
    ) -> Result<&'static Connector, String> {
        // Without a key it is tried bare first: plenty of public servers ask for nothing.
        let (held, value) = if key.is_empty() {
            ("open", "1")
        } else {
            ("api_token", key)
        };
        self.store.update(id, |e| {
            e.fields.insert("name".into(), name.into());
            e.fields.insert("url".into(), url.into());
            e.fields.insert(held.into(), value.into());
            if company {
                e.fields.insert(COMPANY.into(), "1".into());
            }
        })?;
        Ok(self.register(id, name, Some(url)))
    }
    fn clear_anonymous(&self, c: &Connector) -> Result<(), String> {
        self.store.update_existing(c.id, |e| {
            e.fields.remove("open");
            e.account = None;
            e.verified_at = None;
            e.error = None;
            Ok(true)
        })?;
        self.tools.lock().unwrap().remove(c.id);
        Ok(())
    }
    /// Tests: `company` waits for as long as this is held. Only the team entry's tests (Unix) use it.
    #[cfg(all(unix, any(test, feature = "test-support")))]
    #[doc(hidden)]
    pub async fn hold_company(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.reconciling.lock().await
    }
    /// The servers the company added, as its entry lists them now (`id`, name, address). A new
    /// one arrives like one added without a key, for this member to sign in to; one the entry
    /// no longer lists goes with whatever was kept for it. Answers the ids that went.
    pub async fn company(
        self: &Arc<Self>,
        a: &crate::App,
        listed: &[(String, String, String)],
        mut cleanup: impl FnMut(&str) -> Result<(), String>,
    ) -> Result<Vec<String>, String> {
        let _turn = self.reconciling.lock().await;
        let mut gone = Vec::new();
        for id in self.store.ids(ADDED) {
            let ours = self
                .store
                .get(&id)
                .is_some_and(|saved| saved.fields.contains_key(COMPANY));
            if ours && !listed.iter().any(|(kept, ..)| *kept == id) {
                // Keep the company marker until every local cleanup succeeds, so a failed
                // push can retry the same removal, including partially completed cleanup.
                cleanup(&id)?;
                self.store.remove(&[&id])?;
                self.tools.lock().unwrap().remove(id.as_str());
                self.forget(&id);
                gone.push(id);
            }
        }
        for (id, name, url) in listed {
            if self.store.get(id).is_none() {
                let c = self.keep(id, name, url, "", true)?;
                let saved = self.store.get(id).unwrap();
                let hub = self.clone();
                let a = a.clone();
                tokio::spawn(async move {
                    if hub.probe_company(&a, c, saved).await.is_err() {
                        eprintln!("could not save company connector probe");
                    }
                });
            }
        }
        Ok(gone)
    }
    async fn probe_company(
        &self,
        a: &crate::App,
        c: &'static Connector,
        saved: crate::credentials::Entry,
    ) -> Result<(), String> {
        // A first probe is anonymous and has no credential/cache side effects. A member may
        // sign in, verify, or remove this server while the remote endpoint is still answering.
        let outcome = self.fetch_tools(a, c, true).await;
        let _turn = self.reconciling.lock().await;
        if !self
            .connector(c.id)
            .is_ok_and(|current| std::ptr::eq(current, c))
        {
            return Ok(());
        }
        self.store.update_existing(c.id, |current| {
            if current.fields != saved.fields
                || current.account != saved.account
                || current.verified_at != saved.verified_at
                || current.error != saved.error
            {
                return Ok(false);
            }
            match outcome {
                Ok(tools) => {
                    current.account = Some(format!("{} 个工具", tools.len()));
                    current.verified_at = Some(crate::time_util::rfc3339(crate::time_util::now()));
                    current.error = None;
                }
                Err(error) if error.ends_with(" answered HTTP 401") => {
                    current.fields.remove("open");
                }
                Err(error) => current.error = Some(error),
            }
            Ok(true)
        })?;
        Ok(())
    }
    pub fn disconnect(&self, id: &str) -> Result<(), String> {
        if retired_name(id).is_some() {
            return self.store.remove(&[id]);
        }
        let c = self.connector(id)?;
        let saved = self.store.get(c.vault).unwrap_or_default();
        if c.id.starts_with(ADDED) && saved.fields.contains_key(COMPANY) {
            // The company's server stays listed: only this member's sign-in or key goes. One
            // that asks for nothing keeps working that way, and Verify again tries it again.
            self.store.update(c.vault, |e| {
                e.fields
                    .retain(|key, _| ["name", "url", "open", COMPANY].contains(&key.as_str()))
            })?;
            return self.forget_proof(c);
        }
        if c.id.starts_with(ADDED) {
            // Nothing of an added server outlives it: its address goes with its sign-in.
            self.store.remove(&[c.vault])?;
            self.tools.lock().unwrap().remove(c.id);
            self.forget(c.id);
            return Ok(());
        }
        match c.auth {
            // The app registration outlives a sign-in, so connecting again is one click.
            Auth::Mcp if c.registered_mcp_client() => self.store.update(c.vault, |entry| {
                entry.fields.retain(|key, _| key == "client_id");
            })?,
            Auth::Google | Auth::GitHub => self.store.update(c.vault, |e| {
                e.fields.retain(|key, _| {
                    ["client_id", "client_secret", "slug", GITHUB_TEAM_APP_FIELD]
                        .contains(&key.as_str())
                        || c.id == "google_play" && key == "package_name"
                })
            })?,
            _ => self.store.remove(&[c.vault])?,
        }
        self.forget_proof(c)
    }
    pub async fn install_cli(&self, a: &crate::App, id: &str) -> Result<Value, String> {
        let c = self.connector(id)?;
        if !a.hooks.policy().connector_allowed(a, c.id) {
            return Err(format!("{} is disabled by team policy", c.name));
        }
        if c.auth != Auth::OnePassword {
            return Err(format!("{} has nothing to install", c.name));
        }
        crate::credentials::install_op(a, &self.op_install).await?;
        // What the last try said about the missing CLI no longer holds.
        self.store.update(c.id, |e| e.error = None)?;
        Ok(self.entry(a, c))
    }
    /// Saving proves nothing: `connected` is set only here, after a real API answer.
    pub async fn verify(&self, a: &crate::App, id: &str) -> Result<Value, String> {
        let c = self.connector(id)?;
        for member in self.all().into_iter().filter(|m| m.vault == c.vault) {
            // Tools listed earlier prove nothing about now.
            self.tools.lock().unwrap().remove(member.id);
            let outcome = self.probe(a, member).await;
            self.store.update_entries(member.id, |entries| {
                // Removed while it was still answering: nothing of it comes back.
                if member.id.starts_with(ADDED) && !entries.contains_key(member.id) {
                    return Ok(false);
                }
                let e = entries.entry(member.id.to_owned()).or_default();
                match outcome {
                    Ok(account) => {
                        e.account = Some(account).filter(|a| !a.is_empty());
                        e.verified_at = Some(crate::time_util::rfc3339(crate::time_util::now()));
                        e.error = None;
                    }
                    Err(message) => {
                        e.account = None;
                        e.verified_at = None;
                        e.error = Some(message);
                    }
                }
                Ok(true)
            })?;
        }
        Ok(self.entry(a, c))
    }
    async fn probe(&self, a: &crate::App, c: &'static Connector) -> Result<String, String> {
        if c.auth == Auth::OnePassword {
            let vaults = self
                .request(
                    a,
                    &Request {
                        connector: c.id.into(),
                        method: "GET".into(),
                        path: "/vaults".into(),
                        query: BTreeMap::new(),
                        body: None,
                    },
                )
                .await?;
            let count = vaults["data"].as_array().map_or(0, Vec::len);
            return Ok(format!("{count} 个保险库"));
        }
        if c.auth == Auth::Mcp {
            let tools = self.list_tools(a, c).await?;
            let account_tool = match c.id {
                "x_ads" => Some("list_ads_accounts"),
                "meta_ads" => Some("ads_get_ad_accounts"),
                _ => None,
            };
            if let Some(name) = account_tool {
                let denied = "无法读取广告账户，请检查广告账户和应用权限。";
                if !tools.iter().any(|tool| tool["name"] == name) {
                    return Err(denied.into());
                }
                let accounts = self
                    .mcp(a, c, "tools/call", json!({"name": name, "arguments": {}}))
                    .await?;
                if accounts["isError"] == true
                    || !(accounts["content"].is_array()
                        || accounts["structuredContent"].is_object())
                {
                    return Err(denied.into());
                }
            }
            return Ok(format!("{} 个工具", tools.len()));
        }
        if c.auth == Auth::Google {
            let saved = self.store.get(c.vault).unwrap_or_default();
            if let Some(error) = google_scope_error(c, &saved) {
                return Err(error);
            }
            if c.id == "google_play" {
                return self.probe_play(a, c, &saved).await;
            }
        }
        let query = c
            .probe_query
            .iter()
            .map(|(k, v)| (k.to_string(), json!(v)))
            .collect();
        let result = self
            .request(
                a,
                &Request {
                    connector: c.id.into(),
                    method: "GET".into(),
                    path: c.probe.to_owned(),
                    query,
                    body: None,
                },
            )
            .await?;
        let status = &result["status"];
        let answered = status.as_u64().is_some_and(|s| (200..300).contains(&s));
        // Slack answers every call with HTTP 200 and says no in the body.
        let refused = answered && result["data"]["ok"] == false;
        if !answered {
            return Err(format!("{} answered HTTP {status}", c.name));
        }
        if refused {
            let why = preview(&result["data"]["error"]);
            return Err(format!("{} refused the request ({why})", c.name));
        }
        if c.id == "google_ads"
            && !result["data"]["resourceNames"]
                .as_array()
                .is_some_and(|accounts| !accounts.is_empty())
        {
            return Err(
                "Google Ads 未返回可访问的账号，请在 Google Ads 中授予登录账号访问权限。".into(),
            );
        }
        Ok(result["data"]
            .pointer(c.account)
            .and_then(Value::as_str)
            .unwrap_or(c.name)
            .to_owned())
    }
    /// Checking a real package catches a valid Google sign-in without Play Console access.
    /// Read-only probes leave release edits and reviews untouched.
    async fn probe_play(
        &self,
        a: &crate::App,
        c: &Connector,
        saved: &crate::credentials::Entry,
    ) -> Result<String, String> {
        let package = saved
            .fields
            .get("package_name")
            .filter(|name| android_package(name))
            .ok_or("请在 Google Play 连接器里填写 Android 应用包名。")?;
        let mut request = Request {
            connector: c.id.into(),
            method: "GET".into(),
            path: format!("/applications/{package}/tracks/production/releases"),
            query: BTreeMap::new(),
            body: None,
        };
        let mut answer = self.request(a, &request).await?;
        // A support account can have review access without access to the release track.
        if matches!(answer["status"].as_u64(), Some(403 | 404)) {
            request.path = format!("/applications/{package}/reviews");
            request.query.insert("maxResults".into(), json!(1));
            answer = self.request(a, &request).await?;
        }
        match answer["status"].as_u64() {
            Some(200..300) if answer["data"].is_object() => Ok(package.clone()),
            Some(200..300) => Err("Google Play 返回了无法验证的响应。".into()),
            Some(status) => Err(format!(
                "Google Play 无法读取应用 {package}（HTTP {status}）。请检查应用包名、Google Play Console 权限和 Google Play Developer API 是否已启用。"
            )),
            _ => Err("Google Play 返回了无法验证的响应。".into()),
        }
    }

    /// What a bot is told it can reach. Hints only, never credentials.
    pub fn for_bot(&self, a: &crate::App, allowed: Option<&[String]>) -> Vec<Value> {
        let mut all: Vec<Value> = self
            .all()
            .into_iter()
            .filter(|c| allowed_by_selection(a, allowed, c.id))
            .filter(|c| a.hooks.policy().connector_allowed(a, c.id))
            .filter(|c| connected(&self.store, c, a.shared()))
            .map(|c| {
                let hint = if c.auth == Auth::GitHub {
                    r#"用 connector_list({"connector":"github"}) 查看本任务可访问的仓库，再用 connector_request 读取对应仓库。"#
                } else {
                    c.hint
                };
                let mut entry = json!({"id": c.id, "name": c.name, "how_to_call": hint});
                if c.id == "google_play" {
                    entry["verified_package"] = self.store.with_entry(c.id, |e| {
                        json!(e.and_then(|e| e.account.as_deref()))
                    });
                }
                entry
            })
            .collect();
        // The owner's mailboxes come with the islands, not with each bot's list.
        if !crate::mail::accounts(&self.store).is_empty()
            && a.hooks
                .policy()
                .connector_allowed(a, crate::mail::CONNECTOR)
        {
            all.push(json!({"id": crate::mail::CONNECTOR, "name": "邮箱", "how_to_call": crate::mail::HINT}));
        }
        all
    }
}
