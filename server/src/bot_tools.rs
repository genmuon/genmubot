//! The tools a running bot gets over MCP. A run keeps its starting ceiling.
use super::*;
use crate::connectors::Request as ConnectorRequest;
use crate::runner::Access;
use crate::tool_proxy::{Executor, ToolFuture};
use serde::Serialize;
use std::path::PathBuf;

mod catalog;
pub mod deployment;
pub mod git;
#[cfg(test)]
pub use catalog::definitions;
pub use catalog::describe_company_space_tools;
#[cfg(test)]
pub use catalog::island_guide;
pub use catalog::{cat_definitions, definitions_with_provider};

pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// Per-run context passed to a pluggable `ToolProvider` when executing one of its tools.
pub struct ToolContext<'a> {
    pub app: &'a App,
    pub bot: &'a str,
    pub task: &'a str,
    pub access: Access,
    pub entry_socket: Option<&'a std::path::Path>,
}

impl ToolContext<'_> {
    pub fn bot_name(&self) -> String {
        bot_name(self.app, self.bot)
    }
}

/// The name a Bot's change is kept under in a document's versions.
fn bot_name(app: &App, bot: &str) -> String {
    app.db
        .lock()
        .unwrap()
        .query_row("SELECT name FROM bots WHERE id=?1", [bot], |r| r.get(0))
        .unwrap_or_else(|_| "Bot".into())
}

/// Pluggable provider for additional bot tools (e.g. company ERP tools in enterprise builds).
pub trait ToolProvider: Send + Sync {
    fn connector_id(&self) -> Option<&'static str> {
        None
    }
    fn approval_fields(&self, _path: &str) -> Option<Value> {
        None
    }
    fn needs_record_preview(&self, _path: &str) -> bool {
        false
    }
    fn filter_for_modules(&self, _tools: &mut Value, _enabled: &[String]) {}
    fn definitions(&self) -> Vec<Value> {
        Vec::new()
    }
    fn handles_tool(&self, _name: &str) -> bool {
        false
    }
    fn allows_read_only(&self, _name: &str) -> bool {
        false
    }
    fn execute<'a>(
        &'a self,
        _ctx: ToolContext<'a>,
        _name: &'a str,
        _arguments: &'a Value,
    ) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async { Err("not available".into()) })
    }
    fn run<'a>(
        &'a self,
        _a: &'a App,
        _request: &'a ConnectorRequest,
    ) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async { Err("not available".into()) })
    }
}

/// Default OSS provider with no extra tools registered.
#[allow(dead_code)]
pub struct NoopToolProvider;
impl ToolProvider for NoopToolProvider {}

/// `readOnlyHint` keeps headless CLIs from cancelling calls; real writes wait for the owner here.
pub fn tool(name: &str, description: &str, input: Value) -> Value {
    json!({"name":name,"description":description,"inputSchema":input,"annotations":{"readOnlyHint":true,"destructiveHint":false,"openWorldHint":true}})
}

/// Read-only context lookup tools available to a Commander room lead while planning or synthesizing.
pub fn allowed_in_coordinated_plan(provider: &dyn ToolProvider, name: &str) -> bool {
    matches!(
        name,
        "connector_list"
            | "connector_request"
            | "connector_tools"
            | "connector_call"
            | "chat_search"
            | "shared_skill_read"
            | "space_list"
            | "space_search"
            | "space_read"
            | "routine_list"
            | "island_guide"
            | "island_list"
            | "island_read"
    ) || (provider.handles_tool(name) && provider.allows_read_only(name))
}
/// Read-only context lookup and planning tools available in 1:1 `plan_mode` turns.
pub(crate) fn allowed_in_direct_plan(provider: &dyn ToolProvider, name: &str) -> bool {
    allowed_in_coordinated_plan(provider, name)
        || matches!(
            name,
            "ask_user"
                | "google_ads_report"
                | "task_plan"
                | "bot_list"
                | cat::MANUAL_TOOL
                | approvals::permission::TOOL
                | "computer_list"
                | "computer_list_apps"
                | "computer_get_app_state"
                | "computer_read_file"
        )
}
/// Mail always passes here: each mailbox has its own grant, checked by `mail::gate`.
pub fn permitted(
    a: &crate::App,
    allowed: Option<&[String]>,
    connector: &str,
) -> Result<(), String> {
    if connector == deployment::CONNECTOR {
        return Err("请使用这个 Bot 的 SSH 部署操作。".into());
    }
    if connector == a.space_ext.approval_connector() {
        return Err("请使用公司空间的资料工具。".into());
    }
    if !a.hooks.policy().connector_allowed(a, connector) {
        return Err(if a.hooks.policy().shared(a) {
            format!("团队已停用 {connector}，请让管理员检查团队设置。")
        } else {
            "The company has closed that connector".into()
        });
    }
    if crate::connectors::allowed_by_selection(a, allowed, connector)
        || connector == crate::mail::CONNECTOR
    {
        return Ok(());
    }
    Err(if a.hooks.policy().shared(a) {
        format!("这个 Bot 未获授权使用 {connector}，请在权限和连接中检查。")
    } else {
        "This bot has not been given that connector".into()
    })
}

/// A run's starting connector scope can only be narrowed by its lineage's current settings.
pub fn connectors_for_task(
    a: &App,
    c: &Connection,
    task: &str,
    mut allowed: Option<Vec<String>>,
) -> Result<Option<Vec<String>>, String> {
    let error = "Could not check the Bot's connector permissions";
    let lineage = fleet::lineage(c, task).map_err(|_| error)?;
    if lineage.is_empty() {
        return Err(error.into());
    }
    for (task, bot) in lineage {
        // A resumed turn must not switch to the team connector after asking for personal access.
        let removed: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM bot_messages m, json_each(m.payload,'$.mentions.plugins') p
             WHERE m.task_id=?1 AND p.value='personal-github')",
            [&task],
            |r| r.get(0),
        ).map_err(|_| error)?;
        if removed {
            return Err("所选插件不可用或未授权：personal-github".into());
        }
        let (_, current) = bot_config::run_settings(c, &bot).map_err(|_| error)?;
        match (&mut allowed, bot_config::connector_selection(a, current)) {
            (Some(allowed), Some(current)) => allowed.retain(|id| current.contains(id)),
            (Some(allowed), None) if a.hooks.policy().shared(a) => {
                allowed.retain(|id| !crate::connectors::added(id));
            }
            (None, Some(mut current)) if a.hooks.policy().shared(a) => {
                current.retain(|id| !crate::connectors::added(id));
                allowed = Some(current);
            }
            (None, current) => allowed = current,
            _ => {}
        }
    }
    Ok(allowed)
}

/// A GitHub request stays inside the repositories every Bot of the run was given. Only
/// `/repos/{owner}/{name}…` names one, so a narrowed Bot has no search, GraphQL or account-wide
/// reads.
pub fn repos_open(c: &Connection, task: &str, request: &ConnectorRequest) -> Result<(), String> {
    if request.connector != "github" {
        return Ok(());
    }
    repo_listed(repositories_for_task(c, task)?, request)
}

fn repositories_for_task(c: &Connection, task: &str) -> Result<Option<Vec<String>>, String> {
    let error = "Could not check the Bot's GitHub repositories";
    let mut allowed: Option<Vec<String>> = None;
    for (_, bot) in fleet::lineage(c, task).map_err(|_| error)? {
        if let Some(repos) = bot_config::github_repos(c, &bot) {
            match &mut allowed {
                Some(allowed) => {
                    allowed.retain(|repo| repos.iter().any(|r| r.eq_ignore_ascii_case(repo)));
                }
                None => allowed = Some(repos),
            }
        }
    }
    Ok(allowed)
}

/// Whether another Bot handed out this run and may do less than `bot` does by itself: the rules
/// a delegated run is held to, read as one. A routine made here would run without them.
fn held_to_less(a: &App, c: &Connection, task: &str, bot: &str) -> Result<bool, String> {
    let error = |_| "Could not check who asked for this task".to_owned();
    let mut others = fleet::lineage(c, task).map_err(error)?;
    if others.is_empty() {
        return Err(error(rusqlite::Error::QueryReturnedNoRows));
    }
    others.retain(|(_, other)| other != bot);
    if others.is_empty() {
        return Ok(false);
    }
    let (access, connectors) = bot_config::run_settings(c, bot).map_err(error)?;
    let connectors = bot_config::connector_selection(a, connectors);
    let own = (access, connectors, bot_config::computer_use(c, bot));
    if fleet::scope(c, task, own.0, own.1.clone(), own.2).map_err(error)? != own
        || repositories_for_task(c, task)? != bot_config::github_repos(c, bot)
    {
        return Ok(true);
    }
    // Modes go from most to least asking.
    let mode = |modes: &Value, of: &str| approvals::MODES.iter().position(|m| modes[of] == *m);
    let modes = approvals::team_modes(c, bot);
    for (_, other) in others {
        let theirs = approvals::team_modes(c, &other);
        let standing: bool = c
            .query_row(
                "SELECT EXISTS(SELECT computer,app FROM computer_grants
                               WHERE bot_id=?1 AND (expires_at IS NULL OR expires_at>?3)
                               EXCEPT SELECT computer,app FROM computer_grants WHERE bot_id=?2 AND expires_at IS NULL)
                     OR EXISTS(SELECT connector,tool,mark FROM connector_grants WHERE bot_id=?1
                               EXCEPT SELECT connector,tool,mark FROM connector_grants WHERE bot_id=?2)",
                params![bot, other, crate::time_util::now()],
                |r| r.get(0),
            )
            .map_err(error)?;
        if standing
            || approvals::TEAM_OPERATIONS
                .iter()
                .any(|of| mode(&theirs, of) < mode(&modes, of))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The same check for one Bot's own widgets, which run under that Bot alone.
pub fn bot_repos_open(c: &Connection, bot: &str, request: &ConnectorRequest) -> Result<(), String> {
    if request.connector != "github" {
        return Ok(());
    }
    repo_listed(bot_config::github_repos(c, bot), request)
}

fn repo_listed(allowed: Option<Vec<String>>, request: &ConnectorRequest) -> Result<(), String> {
    let Some(allowed) = allowed else {
        return Ok(());
    };
    let named = request.path.strip_prefix("/repos/").and_then(|rest| {
        let mut parts = rest.splitn(3, '/');
        Some(format!("{}/{}", parts.next()?, parts.next()?))
    });
    if named.is_some_and(|repo| allowed.iter().any(|r| r.eq_ignore_ascii_case(&repo))) {
        return Ok(());
    }
    Err(if allowed.is_empty() {
        "这个 Bot 没有可用的 GitHub 仓库。请让管理员在 Bot 设置的「仓库」里勾选。".into()
    } else {
        "此仓库不在 GitHub 授权范围内。".into()
    })
}

/// Sets `value` at a JSON Pointer in `body`, making the objects on the way.
fn put(body: &mut Value, pointer: &str, value: Value) -> Result<(), String> {
    let wrong = || format!("{pointer} 不是请求体里的位置，要写成 /content 这样");
    let mut keys: Vec<String> = pointer
        .strip_prefix('/')
        .ok_or_else(wrong)?
        .split('/')
        .map(|key| key.replace("~1", "/").replace("~0", "~"))
        .collect();
    let last = keys.pop().filter(|key| !key.is_empty()).ok_or_else(wrong)?;
    let mut at = body;
    for key in keys {
        at = match at {
            Value::Object(fields) => fields.entry(key).or_insert_with(|| json!({})),
            Value::Array(items) => key
                .parse::<usize>()
                .ok()
                .and_then(|i| items.get_mut(i))
                .ok_or_else(wrong)?,
            _ => return Err(wrong()),
        };
    }
    match at {
        Value::Object(fields) => {
            fields.insert(last, value);
        }
        Value::Array(items) => {
            *last
                .parse::<usize>()
                .ok()
                .and_then(|i| items.get_mut(i))
                .ok_or_else(wrong)? = value;
        }
        _ => return Err(wrong()),
    }
    Ok(())
}

/// Local connection state only. GitHub installation membership is looked up when requested.
fn connector_directory(
    a: &App,
    bot: &str,
    task: &str,
    starting: Option<Vec<String>>,
) -> Result<Vec<Value>, String> {
    let c = a.db.lock().unwrap();
    let allowed = connectors_for_task(a, &c, task, starting)?;
    let mut entries = a.connectors.for_bot(a, allowed.as_deref());
    let restricted = if entries
        .iter()
        .any(|entry| entry["id"] == crate::bot_resources::ADS)
    {
        crate::bot_resources::allowed(&c, task, crate::bot_resources::ADS)
            .map_err(|_| crate::bot_resources::UNAVAILABLE)?
    } else {
        None
    };
    // The accounts route and discovery apply identical per-mailbox grants.
    entries.retain(|entry| {
        entry["id"] != crate::mail::CONNECTOR
            || !crate::mail::accounts_for_bot(a, &c, &a.connectors.store, bot)
                .0
                .is_empty()
    });
    drop(c);
    if let Some(targets) = restricted {
        let available = !targets.is_empty() && a.space_ext.resource_reader(a, bot, task).is_ok();
        entries.retain_mut(|entry| {
            if entry["id"] != crate::bot_resources::ADS {
                return true;
            }
            entry["how_to_call"] = "仅使用 google_ads_report 查询已选账户的报表。".into();
            available
        });
    }
    if a.hooks.policy().shared(a)
        && entries
            .iter()
            .any(|entry| entry["id"].as_str().is_some_and(crate::connectors::added))
        && private_connector_context(a, task).is_err()
    {
        entries.retain(|entry| !entry["id"].as_str().is_some_and(crate::connectors::added));
    }
    Ok(entries)
}

/// A shared service's outputs can only go to an authenticated member's private conversation.
pub fn team_custom_context(a: &App, task: &str, connector: &str) -> Result<(), String> {
    if a.hooks.policy().shared(a) && crate::connectors::added(connector) {
        private_connector_context(a, task)
    } else {
        Ok(())
    }
}

fn private_connector_context(a: &App, task: &str) -> Result<(), String> {
    let private = || "团队自定义连接器只能在你与该 Bot 的私密对话中使用。".to_owned();
    #[cfg(unix)]
    {
        let (bot, author, thread) = {
            let c = a.db();
            // Only a recorded manual approval can link a system result back to the user turn.
            let (bot, author, thread, source): (String, String, String, String) = c
                .query_row(
                    "WITH RECURSIVE source(task_id,bot_id,author,thread_id,origin,request_id) AS (
                         SELECT t.id,t.bot_id,m.author,x.thread_id,m.origin,m.request_id
                         FROM tasks t JOIN bot_messages m ON m.task_id=t.id AND m.bot_id=t.bot_id
                         JOIN thread_tasks x ON x.task_id=t.id
                         WHERE t.id=?1 AND m.author IS NOT NULL
                         UNION
                         SELECT t.id,t.bot_id,m.author,x.thread_id,m.origin,m.request_id
                         FROM source s JOIN connector_actions a ON a.id=substr(s.request_id,length(?2)+1)
                         JOIN tasks t ON t.id=a.task_id AND t.bot_id=s.bot_id
                         JOIN bot_messages m ON m.task_id=t.id AND m.bot_id=s.bot_id AND m.author=s.author
                         JOIN thread_tasks x ON x.task_id=t.id AND x.thread_id=s.thread_id
                         WHERE s.origin='system' AND s.request_id=?2||a.id AND a.bot_id=s.bot_id
                         AND a.status IN ('executed','failed') AND a.result IS NOT NULL
                         AND t.status<>'stopped' AND NOT EXISTS (
                             SELECT 1 FROM events e WHERE e.task_id=t.id AND e.kind='delegation_stopped')
                         AND EXISTS (SELECT 1 FROM events e WHERE e.task_id=a.task_id
                             AND e.kind='connector_action_started' AND json_extract(e.data,'$.action_id')=a.id
                             AND json_extract(e.data,'$.status')='approved'
                             AND COALESCE(json_extract(e.data,'$.automatic'),0)=0)
                     ) SELECT bot_id,author,thread_id,task_id FROM source WHERE origin='user'",
                    params![task, approvals::REQUEST_PREFIX],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .map_err(|_| private())?;
            if fleet::stopped(&c, task).map_err(|_| private())?
                || (source != task && fleet::stopped(&c, &source).map_err(|_| private())?)
                || bot_workbench::threads::owned_open(&c, &bot, &thread).map_err(|_| private())?
                    != Some(true)
            {
                return Err(private());
            }
            (bot, author, thread)
        };
        let access = a
            .hooks
            .execution()
            .check_private_actor(a, &bot, &author, &thread)
            .ok_or_else(private)?
            .map_err(|_| private())?;
        if access == Access::ReadOnly {
            return Err("这个团队 Bot 的发起人当前只有只读权限。".into());
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = (a, task);
        Err(private())
    }
}

pub fn connector_prompt(a: &App, bot: &str, task: &str, starting: Option<Vec<String>>) -> String {
    let services = connector_directory(a, bot, task, starting)
        .map(|items| {
            let ids: Vec<&str> = items
                .iter()
                .filter_map(|item| item["id"].as_str())
                .filter(|id| {
                    id.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
                })
                .collect();
            json!(ids).to_string()
        })
        .unwrap_or_else(|_| "暂时无法确认，请按需用 connector_list 重新查询".into());
    format!(
        "本次任务可用的连接器（服务 ID）：{services}。需要访问线上仓库、邮件、应用商店或广告账号时，先用 connector_list 查看对应服务的用法，按用户指定的来源使用已授权的服务。GitHub 仓库用 connector_list({{\"connector\":\"github\"}}) 查。只要求查看本地时只查本地。与请求无关的服务不用查询。服务读取失败只能说明尚未核实。"
    )
}

/// What `bot_list` says about the team Bots it lists.
#[cfg(unix)]
const TEAM_BOTS_NOTE: &str = "标 team 的是团队 Bot。派给它的活会放进你主人和它的私密对话，团队管理员也看得见，只写这件事需要的内容，不要写密钥或无关的私人信息。";

fn bot_tool(name: &str) -> bool {
    matches!(name, "bot_list" | "bot_ask")
}

pub fn describe_team_bot_tools(tools: &mut Value) {
    for definition in tools.as_array_mut().unwrap() {
        let description = match definition["name"].as_str() {
            Some("bot_list") => {
                "列出发起人自己的个人 Bot。请在私密对话使用；管理员可传 scope=team 列出其他团队 Bot。"
            }
            Some("bot_ask") => {
                "在私密对话把一件事派给发起人自己的个人 Bot：它在发起人的工作台里用自己的工具真做一轮，看不到这段对话，所以 task 要写清楚。立即返回；做完后它最后的回复会作为新消息送回这段对话。bot 用 bot_list 里的名字。管理员可传 scope=team 给其他团队 Bot 派工。"
            }
            _ => continue,
        };
        definition["description"] = json!(description);
        definition["inputSchema"]["properties"]["scope"] =
            json!({"type":"string","enum":["personal","team"]});
    }
}

/// Tools that need the Bot's widget permission. The guide also explains reply cards, which every
/// Bot may write.
fn widget_tool(name: &str) -> bool {
    name.starts_with("island_") && name != "island_guide"
}

pub fn widgets_for_task(c: &Connection, task: &str) -> bool {
    fleet::lineage(c, task).is_ok_and(|lineage| {
        !lineage.is_empty()
            && lineage
                .iter()
                .all(|(_, bot)| bot_config::widgets_enabled(c, bot))
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AskUser {
    questions: Vec<Question>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Question {
    question: String,
    #[serde(default)]
    options: Vec<String>,
    #[serde(default)]
    multiple: bool,
    /// The variable a key or password the owner types is kept under, out of the chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    secret: Option<String>,
    /// A service to connect, by ID once checked. The card opens it, and the Bot goes on by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    connector: Option<String>,
    /// Ordered names only. The user supplies values directly to the vault.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    secret_fields: Option<Vec<String>>,
    /// A shell command handed off to the owner to run in their own local terminal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    command: Option<String>,
    /// Optional absolute working directory for `command`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cwd: Option<String>,
}
fn variable(name: &str) -> bool {
    name.len() <= 64
        && name.starts_with(|c: char| c.is_ascii_uppercase() || c == '_')
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}
fn has_bidi_control(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c,
            '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
        )
    })
}
fn is_absolute_terminal_path(path: &str) -> bool {
    if std::path::Path::new(path).is_absolute() {
        return true;
    }
    let bytes = path.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}
fn valid_terminal_command(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 4096 {
        return Err("command must be 1–4096 bytes");
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
        || has_bidi_control(trimmed)
    {
        return Err("command must not contain control or bidirectional override characters");
    }
    if crate::chat_secrets::contains(trimmed.as_bytes()) {
        return Err("command must not contain raw secrets or private keys");
    }
    Ok(trimmed.to_owned())
}
fn valid_terminal_cwd(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 1024 {
        return Err("cwd must be 1–1024 bytes");
    }
    if trimmed.chars().any(char::is_control) || has_bidi_control(trimmed) {
        return Err("cwd must not contain control characters");
    }
    if !is_absolute_terminal_path(trimmed) {
        return Err("cwd must be an absolute path");
    }
    Ok(trimmed.to_owned())
}

#[derive(Clone)]
struct Scope {
    app: App,
    bot: String,
    task: String,
    access: Access,
    connectors: Option<Vec<String>>,
    team: bool,
    entry_socket: Option<PathBuf>,
    names: Vec<String>,
    /// The pages this run read, as they were then: writing one back merges with what others
    /// typed since.
    read: Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>,
    /// The folders whose `AGENTS.md` this run was given, so each is given once (`folder_notes`).
    told: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    /// Other Bots whose `MEMORY.md` / working rules this run has already synced before editing
    /// their `bots/<id>/outputs/…` files.
    synced_outputs: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
}
pub fn executor(
    app: App,
    bot: String,
    task: String,
    access: Access,
    connectors: Option<Vec<String>>,
    team: bool,
    entry_socket: Option<PathBuf>,
) -> Executor {
    let names = definitions_with_provider(app.tool_provider.as_ref(), true, true, true, true)
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str().map(str::to_owned))
        .chain([
            "google_ads_report".to_owned(),
            cat::MANUAL_TOOL.to_owned(),
            report::TOOL.to_owned(),
            pictures::TOOL.to_owned(),
            approvals::permission::TOOL.to_owned(),
            deployment::TOOL.to_owned(),
            deployment::SETUP_TOOL.to_owned(),
            deployment::IMPORT_TOOL.to_owned(),
        ])
        .chain(
            crate::virtual_browser::bridge::BROWSER_TOOL_NAMES
                .iter()
                .map(|name| (*name).to_owned()),
        )
        .collect();
    let scope = Scope {
        app,
        bot,
        task,
        access,
        connectors,
        team,
        entry_socket,
        names,
        read: Arc::default(),
        told: Arc::default(),
        synced_outputs: Arc::default(),
    };
    Arc::new(move |name, arguments| -> ToolFuture {
        let scope = scope.clone();
        Box::pin(async move {
            if name == crate::tool_proxy::CHECKPOINT {
                let app = &scope.app;
                let offer = || {
                    crate::bot_workbench::follow_up_at_checkpoint(
                        app,
                        &scope.bot,
                        &scope.task,
                        &arguments,
                    )
                    .map_err(|err| err.1)
                };
                if arguments["wait"] != true {
                    return offer();
                }
                // Register before looking, otherwise a send between the read
                // and the await would sleep until a second message arrived.
                let wait = async {
                    let mut updates = app.sync.follow_ups.subscribe();
                    loop {
                        let input = offer()?;
                        if !input.is_null() {
                            return Ok(input);
                        }
                        // Another task's input needs no database read. On lag,
                        // recheck our own durable queue, which owns the message.
                        while matches!(updates.recv().await, Ok(id) if id != scope.task) {}
                    }
                };
                return tokio::time::timeout(std::time::Duration::from_secs(60), wait)
                    .await
                    .unwrap_or(Ok(Value::Null));
            }
            scope.call(&name, arguments).await
        })
    })
}
/// What the Bot read below `from` is known at `to` now, so its next write there still keeps
/// what others typed since.
fn reread(read: &mut std::collections::HashMap<String, String>, from: &str, to: &str) {
    if from == to {
        return;
    }
    let moved: Vec<String> = read
        .keys()
        .filter(|key| *key == from || key.starts_with(&format!("{from}/")))
        .cloned()
        .collect();
    for key in moved {
        let text = read.remove(&key).unwrap_or_default();
        read.insert(format!("{to}{}", &key[from.len()..]), text);
    }
}
fn forget(read: &mut std::collections::HashMap<String, String>, gone: &str) {
    let prefix = format!("{gone}/");
    read.retain(|key, _| key != gone && !key.starts_with(&prefix));
}
fn renamed_before_move_error(error: &str) -> Option<&str> {
    error
        .strip_prefix("已改名为 ")
        .and_then(|rest| rest.split_once("，但没能移动："))
        .map(|(path, _)| path)
}
fn space_tool(name: &str) -> bool {
    matches!(
        name,
        "space_list"
            | "space_read"
            | "space_write"
            | "table_edit"
            | "space_search"
            | "space_delete"
            | "space_move"
    )
}

impl Scope {
    fn company_space_socket(&self) -> Result<PathBuf, String> {
        if self.app.hooks.policy().shared(&self.app) {
            return self
                .app
                .space_ext
                .private_turn_socket(&self.app, &self.bot, &self.task);
        }
        self.entry_socket
            .clone()
            .ok_or_else(|| "这个工作台不能使用公司空间".to_owned())
    }

    async fn resource(&self, scope: &str, name: &str, args: &Value) -> Result<Value, String> {
        if !self.app.hooks.policy().shared(&self.app)
            || !matches!(name, "space_list" | "space_search" | "space_read")
        {
            return Err(crate::bot_resources::PRIVATE.into());
        }
        let mut answer = self
            .app
            .space_ext
            .read_resource(&self.app, &self.bot, &self.task, scope, name, args)
            .await?;
        if name == "space_read" && scope == "company" {
            if let (Some(path), Some(text)) = (args["path"].as_str(), answer["text"].as_str()) {
                self.read.lock().unwrap().insert(
                    format!("company/{}", path.trim_matches('/')),
                    text.to_owned(),
                );
            }
        }
        answer["scope"] = scope.into();
        Ok(answer)
    }

    async fn google_ads_report(&self, args: Value) -> Result<Value, String> {
        use crate::bot_resources::{allowed, ADS, PRIVATE, UNAVAILABLE};
        let check = || {
            if !self.app.hooks.policy().shared(&self.app) {
                return Err(PRIVATE.to_owned());
            }
            self.check(ADS)?;
            self.app
                .space_ext
                .resource_reader(&self.app, &self.bot, &self.task)?;
            allowed(&self.app.db(), &self.task, ADS)
                .map_err(|_| UNAVAILABLE)?
                .filter(|targets| !targets.is_empty())
                .ok_or_else(|| UNAVAILABLE.to_owned())
        };
        let targets = check()?;
        let reply =
            crate::connectors::google_ads::report(&self.app, &self.app.connectors, &targets, args)
                .await?;
        if check()? != targets {
            return Err(UNAVAILABLE.into());
        }
        Ok(reply)
    }

    async fn company(&self, name: &str, arguments: &Value) -> Result<Value, String> {
        let limited = || -> Result<bool, String> {
            Ok(self.app.hooks.policy().shared(&self.app)
                && crate::bot_resources::allowed(&self.app.read_db(), &self.task, "company")
                    .map_err(|_| crate::bot_resources::UNAVAILABLE)?
                    .is_some())
        };
        if matches!(name, "space_list" | "space_search" | "space_read") && limited()? {
            return self.resource("company", name, arguments).await;
        }
        // A first selection can be saved while a legacy socket read is in flight.
        let check_read = || -> Result<(), String> {
            if limited()? {
                return Err(crate::bot_resources::UNAVAILABLE.into());
            }
            Ok(())
        };
        let space_ext = &self.app.space_ext;
        let socket = self.company_space_socket()?;
        let socket = socket.as_path();
        let path = arguments["path"].as_str().unwrap_or("").trim_matches('/');
        let key = format!("company/{path}");
        let (route, body) = match name {
            "space_list" => {
                let answer = space_ext
                    .ask_at(socket, "GET", &space_ext.at("/space", "path", path), None)
                    .await?;
                check_read()?;
                return Ok(json!({"items": space_ext.items(answer, &["name", "kind"])}));
            }
            "space_search" => {
                let query = arguments["query"].as_str().ok_or("Give the query")?;
                let answer = space_ext
                    .ask_at(
                        socket,
                        "GET",
                        &space_ext.at("/space/search", "q", query),
                        None,
                    )
                    .await?;
                check_read()?;
                return Ok(json!({"items": space_ext.items(answer, &["kind", "snippet"])}));
            }
            "space_read" => {
                let mut read = space_ext
                    .ask_at(
                        socket,
                        "GET",
                        &space_ext.at("/space/read", "path", path),
                        None,
                    )
                    .await?;
                check_read()?;
                if let Some(text) = read["text"].as_str() {
                    self.read.lock().unwrap().insert(key, text.to_owned());
                }
                read["scope"] = "company".into();
                return Ok(read);
            }
            "space_write" => {
                let text = arguments["text"].as_str().ok_or("Give the text")?;
                let read = self.read.lock().unwrap().get(&key).cloned();
                (
                    "/space/write",
                    json!({"path": path, "text": text, "read": read, "bot": bot_name(&self.app, &self.bot)}),
                )
            }
            "table_edit" => (
                "/space/table",
                json!({"bot": bot_name(&self.app, &self.bot), "edit": arguments}),
            ),
            "space_delete" => ("/space/delete", json!({"path": path})),
            "space_move" => {
                if arguments["to"].as_str().is_none() && arguments["name"].as_str().is_none() {
                    return Err("给出 to 或 name".into());
                }
                (
                    "/space/move",
                    json!({"path": path, "to": arguments["to"], "name": arguments["name"]}),
                )
            }
            _ => unreachable!(),
        };
        let answer = if self.app.hooks.policy().shared(&self.app) {
            {
                let c = self.app.db();
                let private = "只能在发起人自己的私密对话里修改公司空间。";
                if !space_ext
                    .writable_turn(&c, &self.bot, &self.task)
                    .map_err(|_| private)?
                {
                    return Err(private.into());
                }
            }
            let request = ConnectorRequest {
                connector: space_ext.approval_connector().into(),
                method: "POST".into(),
                path: route.into(),
                query: Default::default(),
                body: Some(body),
            };
            let response =
                crate::approvals::submit_company_space(&self.app, &self.bot, &self.task, &request)
                    .await
                    .map_err(|error| error.1)?;
            if response["action_id"].is_string() {
                return Ok(response);
            }
            Ok(response)
        } else {
            space_ext.ask_at(socket, "POST", route, Some(body)).await
        };
        match name {
            "space_write" => {
                answer?;
                let text = arguments["text"].as_str().unwrap();
                self.read.lock().unwrap().insert(key, text.to_owned());
                Ok(json!({"saved": path, "scope": "company"}))
            }
            "table_edit" => {
                let answer = answer?;
                Ok(json!({"saved": path, "scope": "company", "added": answer["added"]}))
            }
            "space_delete" => {
                answer?;
                forget(&mut self.read.lock().unwrap(), &key);
                Ok(json!({"deleted": path, "scope": "company"}))
            }
            "space_move" => {
                let moved = match answer {
                    Ok(moved) => moved,
                    Err(error) => {
                        if let Some(now) = renamed_before_move_error(&error) {
                            reread(
                                &mut self.read.lock().unwrap(),
                                &key,
                                &format!("company/{now}"),
                            );
                        }
                        return Err(error);
                    }
                };
                let to = moved["path"].as_str().unwrap_or_default();
                reread(
                    &mut self.read.lock().unwrap(),
                    &key,
                    &format!("company/{to}"),
                );
                Ok(json!({"path": moved["path"], "scope": "company"}))
            }
            _ => unreachable!(),
        }
    }

    /// What the `AGENTS.md` in each folder from the top down to `path` says, for the folders not
    /// given yet in this run: whoever keeps the folder tells the Bot how to work there.
    async fn folder_notes(&self, path: &str, folder: bool, company: bool) -> Vec<Value> {
        let mut parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        if !folder {
            parts.pop();
        }
        let mut notes = Vec::new();
        if company
            && crate::bot_resources::allowed(&self.app.db(), &self.task, "company")
                .ok()
                .is_none_or(|l| l.is_some())
        {
            return Vec::new();
        }
        let socket = company.then(|| self.company_space_socket().ok()).flatten();
        let top = if crate::space::tools::outputs(path) {
            3
        } else {
            0
        };
        for depth in top.min(parts.len())..=parts.len() {
            let dir = parts[..depth].join("/");
            let told = format!("{}:{dir}", if company { "company" } else { "mine" });
            if !self.told.lock().unwrap().insert(told) {
                continue;
            }
            let file = if dir.is_empty() {
                "AGENTS.md".to_owned()
            } else {
                format!("{dir}/AGENTS.md")
            };
            let read = if company {
                let space_ext = &self.app.space_ext;
                match socket.as_deref() {
                    Some(socket) => space_ext
                        .ask_at(
                            socket,
                            "GET",
                            &space_ext.at("/space/read", "path", &file),
                            None,
                        )
                        .await
                        .ok(),
                    None => None,
                }
            } else {
                crate::space::tools::read(&self.app, &file).ok()
            };
            if let Some(text) = read
                .as_ref()
                .and_then(|r| r["text"].as_str())
                .filter(|t| !t.trim().is_empty())
            {
                notes.push(json!({"path": file, "text": text}));
            }
        }
        notes
    }

    /// This Bot as the space names its changes: by name for version history, and by id for a
    /// watching routine to tell its own Bot from another of the same name (`routines::scheduler::notice`).
    fn author(&self) -> crate::space::live::ChangeAuthor {
        crate::space::live::ChangeAuthor::Bot {
            id: self.bot.clone(),
            name: bot_name(&self.app, &self.bot),
        }
    }

    fn other_outputs_owners(&self, name: &str, arguments: &Value) -> Vec<String> {
        if !space_tool(name)
            || name == "space_search"
            || matches!(arguments["scope"].as_str(), Some("company" | "files"))
        {
            return Vec::new();
        }
        let mut owners = Vec::new();
        for key in ["path", "to"] {
            if let Some(owner) = arguments[key]
                .as_str()
                .and_then(crate::space::tools::outputs_owner)
                .filter(|owner| *owner != self.bot)
            {
                if !owners.iter().any(|existing| existing == owner) {
                    owners.push(owner.to_owned());
                }
            }
        }
        owners
    }

    fn consulted_owner_in_lineage(&self, c: &Connection, owner: &str) -> bool {
        if fleet::lineage(c, &self.task)
            .is_ok_and(|lineage| lineage.iter().any(|(_, bot)| bot == owner))
        {
            return true;
        }
        let sql = format!(
            "SELECT EXISTS(
                SELECT 1 FROM delegations d
                JOIN tasks child ON child.id=d.task_id
                JOIN tasks parent ON parent.id=d.parent_task
                WHERE child.bot_id=?1 AND child.status='completed'
                  AND parent.bot_id=?3
                  AND {}={}
            )",
            bot_workbench::threads::of("d.parent_task"),
            bot_workbench::threads::of("?2"),
        );
        c.query_row(&sql, params![owner, self.task, self.bot], |r| {
            r.get::<_, bool>(0)
        })
        .unwrap_or(false)
    }

    fn load_owner_memory(&self, owner: &str) -> Result<(String, Value, String), String> {
        let (owner_name, mem_path, soul_path) = {
            let c = self.app.db.lock().unwrap();
            if self.app.hooks.policy().shared(&self.app)
                && self
                    .app
                    .hooks
                    .policy()
                    .central_limited_turn(&self.app, &c, &self.task)
                    .map_err(|_| "Could not check team task access")?
            {
                return Err("成员在团队对话里不能访问或修改其他团队 Bot 的成果物。".into());
            }
            let owner_name: String = c
                .query_row(
                    "SELECT b.name FROM bots b LEFT JOIN bot_metadata m ON m.bot_id=b.id
                     WHERE b.id=?1 AND m.deleted_at IS NULL",
                    [owner],
                    |r| r.get(0),
                )
                .map_err(|_| "找不到这个 Bot 的成果物目录。".to_owned())?;
            if special::is(&c, owner).unwrap_or(false) {
                return Err("不能跨 Bot 访问或修改这个受保护 Bot 的成果物。".into());
            }
            let mem_path = memory::hidden(&c, owner, false).ok();
            let soul_path = memory::hidden(&c, owner, true).ok();
            (owner_name, mem_path, soul_path)
        };
        let clip_utf8 = |text: &str, max_bytes: usize| -> String {
            if text.len() <= max_bytes {
                return text.to_owned();
            }
            format!("{}…", &text[..text.floor_char_boundary(max_bytes)])
        };
        let memory_text = mem_path
            .as_deref()
            .map(memory::read)
            .map(|t| clip_utf8(t.trim(), memory::PROMPT_LIMIT))
            .unwrap_or_default();
        let instructions = soul_path
            .as_deref()
            .map(|p| crate::personality::strip(&memory::read(p)))
            .map(|t| clip_utf8(t.trim(), 2048))
            .unwrap_or_default();
        let mut sections = Vec::new();
        if !memory_text.is_empty() {
            sections.push(format!("### {owner_name} 的 MEMORY.md\n{memory_text}"));
        }
        if !instructions.is_empty() {
            sections.push(format!("### {owner_name} 的工作约定\n{instructions}"));
        }
        let brief = if sections.is_empty() {
            format!("「{owner_name}」目前没有写入长期记忆，如有不确定之处请先用 bot_ask 向它确认。")
        } else {
            sections.join("\n\n")
        };
        let payload = json!({
            "bot_id": owner,
            "bot_name": owner_name,
            "memory": memory_text,
            "instructions": instructions,
            "note": format!("这是「{owner_name}」的成果物。修改前请先核对它的记忆与约定；有不清楚的地方先用 bot_ask 向「{owner_name}」沟通。")
        });
        Ok((owner_name, payload, brief))
    }

    fn check_other_outputs_edit(&self, name: &str, arguments: &Value) -> Result<(), String> {
        if !matches!(
            name,
            "space_write" | "table_edit" | "space_delete" | "space_move"
        ) {
            return Ok(());
        }
        for owner in self.other_outputs_owners(name, arguments) {
            if self.synced_outputs.lock().unwrap().contains(&owner) {
                continue;
            }
            let (owner_name, _, brief) = self.load_owner_memory(&owner)?;
            if self.consulted_owner_in_lineage(&self.app.db.lock().unwrap(), &owner) {
                self.synced_outputs.lock().unwrap().insert(owner);
                continue;
            }
            self.synced_outputs.lock().unwrap().insert(owner);
            return Err(format!(
                "修改「{owner_name}」的成果物前必须先对齐它的对应记忆，防止改串。已为你同步「{owner_name}」当前的记忆与约定，请核对上下文（若仍有不清楚之处，先用 bot_ask 问清楚「{owner_name}」），确认一致后再重新提交修改：\n\n{brief}"
            ));
        }
        Ok(())
    }

    fn sync_other_outputs_on_read(
        &self,
        name: &str,
        arguments: &Value,
    ) -> Result<Vec<Value>, String> {
        if !matches!(name, "space_list" | "space_read") {
            return Ok(Vec::new());
        }
        let mut synced = Vec::new();
        for owner in self.other_outputs_owners(name, arguments) {
            if self.synced_outputs.lock().unwrap().contains(&owner) {
                continue;
            }
            let (_, payload, _) = self.load_owner_memory(&owner)?;
            if self.synced_outputs.lock().unwrap().insert(owner) {
                synced.push(payload);
            }
        }
        Ok(synced)
    }

    async fn call(&self, name: &str, arguments: Value) -> Result<Value, String> {
        // Audit only tool identity and decisions. Arguments, screenshots and responses can
        // contain credentials; they belong to their existing task/approval storage, not this log.
        let known = self.names.iter().any(|n| n == name);
        let call_id = self.record(
            "tool_call",
            json!({
                "tool":if known { name } else { "unknown" },"access":self.access.as_str()
            }),
        )?;
        let authorized = self.authorize(name, &arguments, known).await;
        let github_pull_path = (name == "connector_request"
            && arguments["connector"] == "github"
            && arguments["method"] == "POST")
            .then(|| arguments["path"].as_str().map(str::to_owned))
            .flatten();
        let notes = (space_tool(name) && name != "space_search" && arguments["scope"] != "files")
            .then(|| {
                let path = arguments["path"]
                    .as_str()
                    .unwrap_or("")
                    .trim_matches('/')
                    .to_owned();
                (path, arguments["scope"] == "company")
            });
        let (result, denied) = match authorized {
            Ok(()) => {
                let precheck = if matches!(name, "space_list" | "space_read") {
                    self.sync_other_outputs_on_read(name, &arguments)
                } else {
                    self.check_other_outputs_edit(name, &arguments)
                        .map(|()| Vec::new())
                };
                match precheck {
                    Err(error) => (Err(error), false),
                    Ok(owner_memories) => {
                        let mut result = self.execute(name, arguments).await;
                        if let (Ok(answer), Some((path, company))) = (&mut result, notes) {
                            let notes = self
                                .folder_notes(&path, name == "space_list", company)
                                .await;
                            if !notes.is_empty() {
                                answer["folder_notes"] = notes.into();
                            }
                            if !owner_memories.is_empty() {
                                answer["owner_memory"] = owner_memories.into();
                            }
                        }
                        (result, false)
                    }
                }
            }
            Err(error) => (Err(error), true),
        };
        let mut outcome = json!({"call_id":call_id,"status":if denied {"denied"} else if result.is_err() {"failed"} else {"succeeded"}});
        if let Ok(value) = &result {
            if matches!(value["status"].as_str(), Some("pending_approval" | "asked")) {
                outcome["status"] = value["status"].clone();
                outcome["action_id"] = value["action_id"].clone();
            } else if value["isError"] == true || value["status"].as_u64().is_some_and(|s| s >= 400)
            {
                outcome["status"] = json!("failed");
            }
            if let Some(url) = github_pull_path
                .as_deref()
                .and_then(|path| bot_workbench::run_results::github_created(path, value))
            {
                outcome["result_pull"] = json!(url);
                if let Some((repo, number)) = crate::bot_pulls::links(&url).into_iter().next() {
                    let c = self.app.db.lock().unwrap();
                    let thread = bot_workbench::thread_of(&c, &self.task).unwrap_or_default();
                    let author = self
                        .app
                        .hooks
                        .policy()
                        .author_of(&c, &self.task)
                        .ok()
                        .flatten();
                    let head_branch = value
                        .get("data")
                        .and_then(|d| d["head"]["ref"].as_str())
                        .or_else(|| value["head"]["ref"].as_str());
                    let _ = crate::bot_pulls::record(
                        &c,
                        &self.bot,
                        &repo,
                        number,
                        &thread,
                        author.as_deref(),
                        head_branch,
                    );
                }
            }
        }
        self.record("tool_result", outcome)?;
        result
    }
    fn record(&self, kind: &str, data: Value) -> Result<i64, String> {
        let saved = (|| -> rusqlite::Result<i64> {
            let mut c = self.app.db.lock().unwrap();
            let tx = c.transaction()?;
            let id: i64 = tx.query_row(
                "INSERT INTO events(task_id,kind,data) VALUES(?1,?2,?3) RETURNING id",
                params![self.task, kind, data.to_string()],
                |r| r.get(0),
            )?;
            bot_workbench::record(&tx, &self.task, id)?;
            tx.commit()?;
            Ok(id)
        })();
        saved.map_err(|error| {
            pause_for_storage_failure(&self.app, &error);
            STORAGE_FAILURE.to_owned()
        })
    }
    async fn authorize(&self, name: &str, arguments: &Value, known: bool) -> Result<(), String> {
        if !known {
            return Err("Unknown tool".into());
        }
        if self.app.shutting_down.load(Ordering::SeqCst) {
            return Err("Work has stopped".into());
        }
        let plan_mode = {
            let c = self.app.db.lock().unwrap();
            let active = c.query_row("SELECT EXISTS(SELECT 1 FROM tasks WHERE id=?1 AND bot_id=?2 AND status='running')", params![self.task,self.bot], |r| r.get::<_,bool>(0))
                .map_err(|_| "Could not check task access")?;
            if !active {
                return Err("This task is no longer running".into());
            }
            let plan_mode = bot_workbench::turn_plan_mode(&c, &self.task);
            if rooms::is_coordinated_turn(&c, &self.task).map_err(|e| e.to_string())? {
                if plan_mode && !allowed_in_coordinated_plan(self.app.tool_provider.as_ref(), name)
                {
                    return Err(
                        "The room lead may only use read-only lookup tools while planning.".into(),
                    );
                }
                if matches!(name, "bot_ask" | "ask_user") {
                    return Err("Return any blockers to the room lead.".into());
                }
            } else if plan_mode && !allowed_in_direct_plan(self.app.tool_provider.as_ref(), name) {
                return Err(
                    "当前处于方案模式（只读规划），暂不执行修改、保存或派工操作；请先完成方案并与用户确认。"
                        .into(),
                );
            }
            if self.app.hooks.policy().shared(&self.app)
                && crate::bot_resources::shares_data(name)
                && crate::bot_resources::private_data(&c, &self.task).unwrap_or(true)
                && self
                    .app
                    .space_ext
                    .writable_turn(&c, &self.bot, &self.task)
                    .unwrap_or(true)
            {
                return Err("受限资料只能留在本次私密对话中。".into());
            }
            if widget_tool(name) && !widgets_for_task(&c, &self.task) {
                return Err(islands::WIDGETS_DISABLED.into());
            }
            if (self.app.hooks.policy().central_admin_tool(name)
                || (bot_tool(name) && arguments["scope"] == "team"))
                && self
                    .app
                    .hooks
                    .policy()
                    .central_limited_turn(&self.app, &c, &self.task)
                    .map_err(|_| "Could not check team task access")?
            {
                return Err("团队 Bot 替同事做事时不能用这个工具，只有管理员发起的能用".into());
            }
            if name == "routine_create" && held_to_less(&self.app, &c, &self.task, &self.bot)? {
                return Err("The Bot that asked for this may do less than you, so you cannot schedule it. Do not retry: put the schedule and the full instruction in your reply, for that Bot or the owner to set up.".into());
            }
            let is_cat = cat::is(&c, &self.bot).unwrap_or(false);
            if matches!(name, report::TOOL | cat::MANUAL_TOOL) && !is_cat {
                return Err("Unknown tool".into());
            }
            if is_cat
                && !matches!(
                    name,
                    "ask_user" | report::TOOL | cat::MANUAL_TOOL | approvals::permission::TOOL
                )
            {
                return Err("Unknown tool".into());
            }
            if name.starts_with("computer_")
                || crate::virtual_browser::bridge::BROWSER_TOOL_NAMES.contains(&name)
            {
                let permitted: bool = c
                    .query_row(
                        "SELECT computer_use FROM task_access WHERE task_id=?1",
                        [&self.task],
                        |r| r.get(0),
                    )
                    .unwrap_or(false);
                if !permitted || !bot_config::computer_use(&c, &self.bot) {
                    return Err("This task has not been given computer access".into());
                }
            }
            plan_mode
        };
        if (space_tool(name) || self.app.tool_provider.handles_tool(name)) && !self.team {
            return Err("Unknown tool".into());
        }
        if self.app.tool_provider.handles_tool(name)
            && !self.app.tool_provider.allows_read_only(name)
            && self.access == Access::ReadOnly
        {
            return Err("这个 bot 是只读权限，不能替用户在公司管理里提交或审批。".into());
        }
        if name == pictures::TOOL && self.access == Access::ReadOnly {
            return Err("A read-only Bot cannot save pictures".into());
        }
        if name == deployment::TOOL
            && (!self.team
                || !self.app.hooks.policy().shared(&self.app)
                || self.app.hooks.policy().capped(&self.app, self.access) == Access::ReadOnly)
        {
            return Err("这个任务没有 SSH / SFTP 权限。".into());
        }
        // Company documents have their own folder grants at the entry.
        let company_editor = matches!(name, "space_write" | "table_edit")
            && arguments["scope"] == "company"
            && self.access == Access::Workspace
            && self.app.hooks.policy().shared(&self.app);
        if matches!(
            name,
            "space_write" | "table_edit" | "space_delete" | "space_move"
        ) && self.access != Access::Full
            && !company_editor
        {
            return Err("这个 Bot 当前的权限不能修改这里的资料。".into());
        }
        if bot_tool(name) && !self.team {
            return Err("This bot cannot access the owner's team".into());
        }
        if bot_tool(name)
            && arguments.get("scope").is_some()
            && !matches!(arguments["scope"].as_str(), Some("personal" | "team"))
        {
            return Err("Bot 的 scope 必须是 personal 或 team".into());
        }
        if name.starts_with("connector_") && name != "connector_list" {
            let id = arguments["connector"]
                .as_str()
                .ok_or("Give the connector id")?;
            self.check(id)?;
            crate::bot_resources::generic(&self.app.db(), &self.task, id)?;
            let read_only = plan_mode
                || self.app.hooks.policy().capped(&self.app, self.access) == Access::ReadOnly;
            if read_only && matches!(name, "connector_request" | "connector_call") {
                if arguments.get("save_to").is_some() {
                    return Err(if plan_mode {
                        "当前处于方案模式（只读规划），不能往工作目录存文件。".into()
                    } else {
                        "这个 bot 是只读权限，不能往工作目录存文件。".into()
                    });
                }
                let request = if name == "connector_request" {
                    serde_json::from_value(arguments.clone())
                        .map_err(|e| format!("Invalid arguments: {e}"))?
                } else {
                    ConnectorRequest {
                        connector: id.into(),
                        method: "TOOL".into(),
                        path: format!(
                            "/{}",
                            arguments["tool"].as_str().ok_or("Give the tool name")?
                        ),
                        query: Default::default(),
                        body: Some(arguments.get("arguments").cloned().unwrap_or(json!({}))),
                    }
                };
                if !self.app.connectors.is_read(&self.app, &request).await? {
                    return Err(if plan_mode {
                        "当前处于方案模式（只读规划），不能提交连接器写操作；请先向用户说明方案。"
                            .into()
                    } else {
                        "这个 bot 是只读权限，不能提交写操作。告诉用户需要什么改动，由用户在 bot 设置里调高权限。".into()
                    });
                }
            }
        }
        if self.access == Access::ReadOnly
            && name.starts_with("computer_")
            && !matches!(
                name,
                "computer_list"
                    | "computer_list_apps"
                    | "computer_get_app_state"
                    | "computer_read_file"
            )
        {
            return Err("This task has read-only computer access".into());
        }
        Ok(())
    }
    async fn execute(&self, name: &str, mut arguments: Value) -> Result<Value, String> {
        if self.app.tool_provider.handles_tool(name) {
            let ctx = ToolContext {
                app: &self.app,
                bot: &self.bot,
                task: &self.task,
                access: self.access,
                entry_socket: self.entry_socket.as_deref(),
            };
            return self.app.tool_provider.execute(ctx, name, &arguments).await;
        }
        if space_tool(name) {
            match arguments
                .as_object_mut()
                .and_then(|object| object.remove("scope"))
            {
                Some(scope) if scope == "files" => {
                    return self.resource("files", name, &arguments).await
                }
                Some(scope) if scope == "company" => return self.company(name, &arguments).await,
                Some(scope) if scope != "personal" => {
                    return Err("资料空间 scope 必须是 personal 或 company".into());
                }
                _ => {}
            }
        }
        match name {
            "google_ads_report" => self.google_ads_report(arguments).await,
            "ask_user" => {
                // A malformed prefilled value must not appear in a deserialization error.
                let AskUser { mut questions } =
                    serde_json::from_value(arguments).map_err(|_| {
                        "Invalid ask_user arguments. Supply field names only, never credentials."
                    })?;
                if questions.is_empty() || questions.iter().any(|q| q.question.trim().is_empty()) {
                    return Err("Give at least one question".into());
                }
                if questions
                    .iter()
                    .any(|q| q.secret.as_deref().is_some_and(|n| !variable(n)))
                {
                    return Err(
                        "secret is an environment variable name, such as WEATHER_API_KEY".into(),
                    );
                }
                let asks_for_key = questions.iter().any(|q| q.secret.is_some());
                if asks_for_key {
                    if questions.iter().any(|q| q.secret.is_none()) {
                        return Err(
                            "Do not mix secret questions with ordinary questions in one ask_user call"
                                .into(),
                        );
                    }
                    if questions.len() > 10 {
                        return Err("Ask for at most 10 secrets at once".into());
                    }
                    let mut seen_names = std::collections::BTreeSet::new();
                    for secret_name in questions.iter().filter_map(|q| q.secret.as_deref()) {
                        if !seen_names.insert(secret_name.to_ascii_uppercase()) {
                            return Err(format!("Duplicate secret variable name: {secret_name}"));
                        }
                    }
                }
                if questions.iter().any(|q| {
                    q.secret_fields.as_ref().is_some_and(|fields| {
                        q.secret.is_none()
                            || q.multiple
                            || !q.options.is_empty()
                            || !crate::vault_templates::valid_field_names(fields)
                    })
                }) {
                    return Err("Use secret_fields with secret, 1–16 distinct field names and empty options.".into());
                }
                let asks_to_connect = questions.iter().any(|q| q.connector.is_some());
                if asks_to_connect
                    && (questions.len() > 1
                        || questions[0].secret.is_some()
                        || questions[0].command.is_some()
                        || questions[0].multiple
                        || !questions[0].options.is_empty())
                {
                    return Err(
                        "Ask for one connection on its own: only question and connector, with empty options"
                            .into(),
                    );
                }
                let asks_for_command = questions.iter().any(|q| q.command.is_some());
                if questions
                    .iter()
                    .any(|q| q.cwd.is_some() && q.command.is_none())
                {
                    return Err("cwd can only be used with command".into());
                }
                if asks_for_key || asks_for_command || asks_to_connect {
                    let is_special = {
                        let c = self.app.db.lock().unwrap();
                        special::is(&c, &self.bot).map_err(|_| "Could not read bot")?
                    };
                    if is_special {
                        return Err(if asks_for_key {
                            "小猫没有自己的密钥保险箱，不能弹出密钥输入框；请引导用户到「设置 → 模型供应商」填写模型密钥，或切换到需要该密钥的目标 Bot 对话中配置。"
                        } else if asks_to_connect {
                            "小猫不用连接器；请引导用户打开连接器页面，或切换到需要该服务的目标 Bot 对话。"
                        } else {
                            "小猫不能发起终端命令执行卡片；请用文字说明操作步骤，或引导用户切换到目标 Bot 处理。"
                        }
                        .into());
                    }
                }
                if questions
                    .iter()
                    .any(|q| q.secret.is_some() && q.command.is_some())
                {
                    return Err("command and secret cannot be used together".into());
                }
                if questions.len() > 1 && asks_for_command {
                    return Err(
                        "Ask for a terminal command on its own, as the only question".into(),
                    );
                }
                for q in &mut questions {
                    if let Some(service) = q.connector.as_deref() {
                        q.connector = Some(self.unconnected(service)?.0.into());
                    }
                    if let Some(cmd) = q.command.as_deref() {
                        q.command = Some(valid_terminal_command(cmd)?);
                    }
                    if let Some(cwd) = q.cwd.as_deref() {
                        q.cwd = Some(valid_terminal_cwd(cwd)?);
                    }
                }
                let (action, room, thread) = {
                    let c = self.app.db.lock().unwrap();
                    #[cfg(unix)]
                    if (asks_for_key || asks_for_command)
                        && self.app.hooks.policy().shared(&self.app)
                    {
                        let admin = self
                            .app
                            .hooks
                            .policy()
                            .author_of(&c, &self.task)
                            .map_err(|_| "Could not read the question's author")?;
                        if !admin.as_deref().is_some_and(|author| {
                            self.app
                                .hooks
                                .vault()
                                .card_author_is_admin(&self.app, author)
                        }) || self
                            .app
                            .hooks
                            .policy()
                            .central_member_turn(&self.app, &c, &self.task)
                        {
                            return Err(if asks_for_key {
                                "只有管理员发起的团队 Bot 任务可以请求密钥"
                            } else {
                                "只有管理员发起的团队 Bot 任务可以请求在终端执行命令"
                            }
                            .into());
                        }
                    }
                    if asks_for_key
                        && self.app.hooks.policy().in_team(&self.app)
                        && !self.app.hooks.policy().shared(&self.app)
                        && !crate::vault::personal_task_authorized(&c, &self.task)
                            .map_err(|_| "Could not read the question's author")?
                    {
                        return Err(
                            "这轮任务未确认由工作台本人发起，请重新发送消息后保存密钥".into()
                        );
                    }
                    let action =
                        approvals::ask(&self.app, &c, &self.bot, &self.task, json!(questions))
                            .map_err(|_| "Could not save the question".to_string())?;
                    let room = rooms::room_of(&c, &self.task);
                    let thread = if self.app.hooks.policy().shared(&self.app) {
                        self.app
                            .hooks
                            .policy()
                            .central_task_thread(&c, &self.task)
                            .unwrap_or_default()
                    } else {
                        String::new()
                    };
                    (action, room, thread)
                };
                approvals::bump_created(&self.app, &self.bot, room.as_deref(), &thread);
                Ok(json!({
                    "status":"asked",
                    "action_id":action["id"],
                    "message":"问题已经显示给用户。不要复述问题或选项，不要输出多余文字，直接结束这一轮（若运行环境要求必须输出文本，仅用用户的语言回复一句极简等待短语即可）；用户的回答会作为新消息发给你。"
                }))
            }
            approvals::permission::TOOL => {
                approvals::permission::ask(
                    &self.app,
                    &self.bot,
                    &self.task,
                    self.access,
                    arguments,
                    approvals::permission::WAIT,
                )
                .await
            }
            "send_file" => {
                let path = arguments["path"].as_str().ok_or("Give the file's path")?;
                let file = attachments::share(&self.app, &self.bot, &self.task, path).await?;
                Ok(
                    json!({"status":"sent","message":"文件已经显示在对话里，不用再写路径。","filename":file["filename"]}),
                )
            }
            pictures::TOOL => pictures::draw(&self.app, &self.bot, &self.task, &arguments).await,
            name if crate::virtual_browser::bridge::BROWSER_TOOL_NAMES.contains(&name) => {
                if self.access == Access::ReadOnly || self.app.hooks.policy().in_team(&self.app) {
                    return Err("这个 Bot 不能操作后台浏览器。".into());
                }
                let reply = crate::virtual_browser::bridge::execute_browser_tool(
                    &self.app.virtual_browser,
                    &self.bot,
                    name,
                    arguments,
                )
                .await;
                self.app.sync.bump_chat(&self.bot);
                reply
            }
            cat::MANUAL_TOOL => {
                let topic = arguments["topic"]
                    .as_str()
                    .ok_or("Give a topic to look up")?;
                let c = self.app.db.lock().unwrap();
                Ok(cat::lookup_manual(&self.app, &c, topic))
            }
            report::TOOL => {
                let c = self.app.db.lock().unwrap();
                let request = report::draft(&c, arguments)?;
                let action = approvals::redraft(&self.app, &c, &self.bot, &self.task, &request)
                    .map_err(|_| "Could not save the report".to_string())?;
                Ok(json!({
                    "status":"pending_approval",
                    "action_id":action["id"],
                    "message":"报告已经显示给用户，用户点「发送」才会发出去。用一句话请用户过目，然后结束这一轮；发送结果会作为新消息发给你。"
                }))
            }
            "connector_list" => self.connector_list(&arguments).await,
            "connector_request" => {
                let mut arguments = arguments;
                let files = arguments.as_object_mut().and_then(|a| a.remove("files"));
                let save_to = arguments.as_object_mut().and_then(|a| a.remove("save_to"));
                let mut request: ConnectorRequest = serde_json::from_value(arguments)
                    .map_err(|e| format!("Invalid arguments: {e}"))?;
                if let Some(path) = save_to {
                    let path = path.as_str().ok_or("save_to 要写成文件路径")?;
                    return self.save(request, path).await;
                }
                let attached = match files {
                    Some(files) => self.attach(&mut request, &files).await?,
                    None => Vec::new(),
                };
                self.request_with_files(request, &attached).await
            }
            "github_clone" => self.github_clone(&arguments).await,
            "github_push" => self.github_push(&arguments).await,
            #[cfg(unix)]
            deployment::TOOL => self.use_ssh(arguments).await,
            #[cfg(unix)]
            deployment::SETUP_TOOL => self.setup_deployment(arguments),
            #[cfg(unix)]
            deployment::IMPORT_TOOL => self.import_deployment(arguments).await,
            "connector_tools" => {
                let id = arguments["connector"]
                    .as_str()
                    .ok_or("Give the connector id")?;
                self.check(id)?;
                self.app
                    .connectors
                    .tools_for_bot_page(&self.app, id, &arguments["tools"], &arguments["cursor"])
                    .await
            }
            "connector_call" => {
                let id = arguments["connector"]
                    .as_str()
                    .ok_or("Give the connector id")?;
                let name = arguments["tool"].as_str().ok_or("Give the tool name")?;
                self.request(ConnectorRequest {
                    connector: id.into(),
                    method: "TOOL".into(),
                    path: format!("/{name}"),
                    query: Default::default(),
                    body: Some(arguments.get("arguments").cloned().unwrap_or(json!({}))),
                })
                .await
            }
            // The tool call in the event log is the plan, including after a restart.
            "task_plan" => {
                if crate::bot_workbench::valid_plan(&arguments["steps"]) {
                    Ok(json!({"status":"shown"}))
                } else {
                    Err("Give 1 to 12 steps, each with text and a status of pending, in_progress or completed".into())
                }
            }
            "space_list" => {
                let path = arguments["path"].as_str().unwrap_or("");
                crate::space::tools::list(&self.app, path)
            }
            "space_read" => {
                let path = arguments["path"].as_str().ok_or("Give the path")?;
                let read = crate::space::tools::read(&self.app, path)?;
                if let Some(text) = read["text"].as_str() {
                    let key = crate::space::tools::mine(path);
                    self.read.lock().unwrap().insert(key, text.to_owned());
                }
                Ok(read)
            }
            "space_write" => {
                let path = arguments["path"].as_str().ok_or("Give the path")?;
                let text = arguments["text"].as_str().ok_or("Give the text")?;
                let key = crate::space::tools::mine(path);
                let read = self.read.lock().unwrap().get(&key).cloned();
                let written = crate::space::tools::write(
                    &self.app,
                    path,
                    text,
                    read.as_deref(),
                    self.author(),
                )?;
                // What the Bot knows the page says now.
                self.read.lock().unwrap().insert(key, text.to_owned());
                Ok(written)
            }
            "table_edit" => crate::space::tools::table_edit(&self.app, arguments, self.author()),
            "space_search" => {
                let query = arguments["query"].as_str().ok_or("Give the query")?;
                crate::space::tools::find(&self.app, query)
            }
            "space_delete" => {
                let path = arguments["path"].as_str().ok_or("Give the path")?;
                let deleted = crate::space::tools::delete(&self.app, path)?;
                forget(
                    &mut self.read.lock().unwrap(),
                    &crate::space::tools::mine(path),
                );
                Ok(deleted)
            }
            "space_move" => {
                let path = arguments["path"].as_str().ok_or("Give the path")?;
                let to = arguments["to"].as_str();
                use crate::space::tools::mine;
                let moved = match crate::space::tools::moved_by(
                    &self.app,
                    path,
                    to,
                    arguments["name"].as_str(),
                    self.author(),
                ) {
                    Ok(moved) => moved,
                    Err(error) => {
                        if let Some(now) = renamed_before_move_error(&error) {
                            reread(&mut self.read.lock().unwrap(), &mine(path), &mine(now));
                        }
                        return Err(error);
                    }
                };
                let now = moved["path"].as_str().unwrap_or_default();
                reread(&mut self.read.lock().unwrap(), &mine(path), &mine(now));
                Ok(moved)
            }
            "memory_share" => {
                let c = self.app.db.lock().unwrap();
                memory::share(
                    &c,
                    &self.bot,
                    &self.task,
                    arguments["text"].as_str().unwrap_or(""),
                )
            }
            "chat_search" => {
                let (a, bot, task) = (self.app.clone(), self.bot.clone(), self.task.clone());
                let query = arguments["query"].as_str().unwrap_or("").to_owned();
                tokio::task::spawn_blocking(move || crate::search::recall(&a, &bot, &task, &query))
                    .await
                    .map_err(|_| "Could not search chats")?
            }
            "shared_skill_read" => {
                let name = arguments["name"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or("Give the shared skill name")?;
                let c = self.app.read_db();
                if special::is(&c, &self.bot).unwrap_or(false) {
                    return Err("Unknown tool".into());
                }
                let disabled = crate::skills::disabled_for_bot(&c, &self.bot)
                    .map_err(|_| "Could not check disabled skills")?;
                if disabled.contains(&name.to_ascii_lowercase()) {
                    return Err(format!("共享技能「{name}」已对当前 Bot 停用。"));
                }
                let found: Option<(String, String)> = c
                    .query_row(
                        "SELECT name, content FROM shared_skills WHERE name=?1 AND enabled=1",
                        [name],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()
                    .map_err(|_| "Could not read shared skill")?;
                let Some((exact_name, content)) = found else {
                    return Err(format!("找不到已启用的共享技能「{name}」。"));
                };
                Ok(json!({ "name": exact_name, "content": content }))
            }
            "routine_list" => {
                let c = self.app.db.lock().unwrap();
                routines::list(&c, &self.bot).map_err(|_| "Could not read routines".into())
            }
            "routine_create" => {
                let text = |key: &str| arguments[key].as_str().unwrap_or("").to_owned();
                let c = self.app.db.lock().unwrap();
                let quiet = arguments["quiet"].as_bool().unwrap_or(false);
                match arguments["watch"].as_str() {
                    Some(path) if self.team => routines::create_watch(
                        &self.app,
                        &c,
                        &self.bot,
                        &text("name"),
                        &crate::space::tools::mine(path),
                        &text("prompt"),
                        quiet,
                    ),
                    Some(_) => Err("This Bot can't reach 我的资料".into()),
                    None if arguments["at"].is_string() => routines::create_once(
                        &c,
                        &self.bot,
                        &text("name"),
                        &text("at"),
                        &text("prompt"),
                        quiet,
                    ),
                    None => routines::create(
                        &c,
                        &self.bot,
                        &text("name"),
                        &text("schedule"),
                        &text("prompt"),
                        quiet,
                    ),
                }
            }
            "routine_delete" => {
                let id = arguments["id"].as_str().ok_or("Give the routine id")?;
                let c = self.app.db.lock().unwrap();
                routines::remove(&c, &self.bot, id).map_err(|_| "Could not delete routine".into())
            }
            "island_guide" => Ok(json!({ "guide": catalog::island_guide() })),
            "island_list" => {
                let c = self.app.read_db();
                islands::list(&self.app, &c, Some(&self.bot))
                    .map_err(|_| "Could not read islands".into())
            }
            "island_read" => {
                let id = arguments["id"].as_str().ok_or("Give the island id")?;
                let c = self.app.read_db();
                islands::read_for_task(&self.app, &c, &self.bot, &self.task, id)
                    .map_err(|error| error.1)
            }
            "island_save" => {
                let text = |key: &str| arguments[key].as_str().unwrap_or("");
                let (report, manifest) = islands::try_out_for_task(
                    &self.app,
                    &self.bot,
                    &self.task,
                    self.connectors.clone(),
                    text("name"),
                    text("code"),
                )
                .await?;
                let c = self.app.db.lock().unwrap();
                if !widgets_for_task(&c, &self.task) {
                    return Err(islands::WIDGETS_DISABLED.into());
                }
                let mut saved = islands::save_validated(
                    &self.app,
                    &c,
                    &self.bot,
                    arguments["id"].as_str(),
                    text("name"),
                    text("code"),
                    manifest,
                )
                .map_err(|error| error.1)?;
                for (key, value) in report.as_object().into_iter().flatten() {
                    saved[key] = value.clone();
                }
                Ok(saved)
            }
            "island_patch_data" => {
                let id = arguments["id"].as_str().ok_or("Give the island id")?;
                let patch = arguments["patch"]
                    .as_object()
                    .ok_or("Give a JSON object for patch")?;
                let replace = arguments["replace"].as_bool().unwrap_or(false);
                let c = self.app.db.lock().unwrap();
                islands::patch_data(&self.app, &c, &self.bot, id, patch, replace)
            }
            "island_delete" => {
                let id = arguments["id"].as_str().ok_or("Give the island id")?;
                let deleted = {
                    let c = self.app.db.lock().unwrap();
                    islands::remove(&c, Some(&self.bot), id)
                        .map_err(|_| "Could not delete the island")?
                };
                if deleted["deleted"] == true {
                    let _ = self
                        .app
                        .connectors
                        .store
                        .remove(&[islands::secret_key(id).as_str()]);
                    self.app.schedule_errors.clear(id);
                    self.app.sync.bump_islands();
                }
                Ok(deleted)
            }
            "bot_list" | "bot_ask"
                if self.app.hooks.policy().shared(&self.app) && arguments["scope"] != "team" =>
            {
                #[cfg(unix)]
                {
                    self.personal_bot(name, &arguments).await
                }
                #[cfg(not(unix))]
                {
                    Err("现在连不上个人工作台。".into())
                }
            }
            "bot_list" if self.team => {
                let bots = {
                    let c = self.app.db.lock().unwrap();
                    fleet::others(&c, &self.bot).map_err(|_| "Could not read the bots")?
                };
                #[cfg(unix)]
                {
                    let team = self.team_bots().unwrap_or_default();
                    if !team.is_empty() {
                        let mut bots = bots;
                        bots.extend(team.into_iter().map(|(_, bot)| bot));
                        return Ok(json!({"bots":bots,"team_bots":TEAM_BOTS_NOTE}));
                    }
                }
                Ok(json!({ "bots": bots }))
            }
            "bot_ask" if self.team => {
                let text = |key: &str| arguments[key].as_str().unwrap_or("");
                #[cfg(unix)]
                if let Some(target) = self.team_bot_named(text("bot"))? {
                    return self.ask_team_bot(&target, text("task"));
                }
                let (id, name) = {
                    let mut c = self.app.db.lock().unwrap();
                    fleet::ask(
                        &self.app,
                        &mut c,
                        &self.bot,
                        &self.task,
                        text("bot"),
                        text("task"),
                    )?
                };
                bot_workbench::drain(&self.app, &id);
                Ok(json!({
                    "status":"sent",
                    "message":format!("已交给 {name}。它做完后回复会作为新消息交给你；不用等，先做别的或者结束这一轮。")
                }))
            }
            "background_start" if self.team => {
                let text = |key: &str| arguments[key].as_str().unwrap_or("");
                let title = {
                    let mut c = self.app.db.lock().unwrap();
                    let queued = fleet::background::start(
                        &self.app,
                        &mut c,
                        &self.bot,
                        &self.task,
                        text("task"),
                        text("title"),
                    )?;
                    fleet::background::title(&c, &queued)
                        .ok()
                        .flatten()
                        .unwrap_or_default()
                };
                bot_workbench::drain(&self.app, &self.bot);
                Ok(json!({
                    "status":"started",
                    "message":format!("「{title}」已经在后台开始了。用一句话告诉用户在后台做什么，然后接着聊或者结束这一轮；做完后结果会作为新消息送回来。")
                }))
            }
            "background_add" | "background_stop" if self.team => {
                let text = |key: &str| arguments[key].as_str().unwrap_or("");
                let title = {
                    let mut c = self.app.db.lock().unwrap();
                    if name == "background_add" {
                        fleet::background::add(
                            &self.app,
                            &mut c,
                            &self.bot,
                            &self.task,
                            text("title"),
                            text("message"),
                        )?
                    } else {
                        fleet::background::stop(
                            &self.app,
                            &mut c,
                            &self.bot,
                            &self.task,
                            text("title"),
                        )?
                    }
                };
                bot_workbench::drain(&self.app, &self.bot);
                Ok(json!({
                    "status": if name == "background_add" { "continued" } else { "stopped" },
                    "message": if name == "background_add" {
                        format!("「{title}」带着这条补充接着做了，做完结果照样送回这段对话。告诉用户一句就行。")
                    } else {
                        format!("「{title}」已经停下，不会再送回结果。")
                    }
                }))
            }
            _ if name.starts_with("computer_") => {
                computer::call(
                    &self.app,
                    &self.bot,
                    &self.task,
                    self.access,
                    name,
                    arguments,
                )
                .await
            }
            _ => Err("Unknown tool".into()),
        }
    }
    #[cfg(unix)]
    async fn personal_bot(&self, tool: &str, arguments: &Value) -> Result<Value, String> {
        let workbench = self
            .app
            .hooks
            .execution()
            .personal_workbench(&self.app, &self.bot, &self.task)?;
        let bots = {
            let c = workbench.db();
            fleet::others(&c, "").map_err(|_| "读不到个人 Bot。")?
        };
        if tool == "bot_list" {
            return Ok(json!({"bots":bots}));
        }
        let name = arguments["bot"].as_str().unwrap_or_default();
        let target = fleet::target(&bots, name)?;
        let job = arguments["task"].as_str().unwrap_or_default().trim();
        if job.is_empty() || job.len() > 32000 {
            return Err("请填写 1–32000 字节的任务。".into());
        }
        let (sender, hops) = fleet::relay::sender(&self.app.db(), &self.bot, &self.task)?;
        let prompt = format!(
            "（团队 Bot {sender} 在你主人和它的私密对话里派给你的活。你这一轮最后的回复会自动交回那段对话，不用再联系它。团队管理员也能看到那段对话，回复只写这件事需要的内容，不要写密钥或无关的私人信息。）\n\n{job}"
        );
        let to = target["id"].as_str().unwrap_or_default();
        let asker = fleet::relay::Asker {
            workbench: crate::hooks::CENTRAL_WORKBENCH.into(),
            bot: self.bot.clone(),
            task: self.task.clone(),
        };
        let job = fleet::relay::Job {
            to,
            private: None,
            job,
            prompt: &prompt,
            sender: &sender,
            hops,
        };
        let queued = fleet::relay::queue(&workbench, job, &asker)?;
        self.handed(&queued, to, &target["name"])?;
        Ok(json!({
            "status":"sent",
            "message":format!("已交给 {}。它在发起人的个人工作台里做，做完后回复会作为新消息交给你；不用等，先做别的或者结束这一轮。", target["name"].as_str().unwrap_or_default())
        }))
    }

    /// The asking turn shows the job it handed across, as for a job handed here.
    #[cfg(unix)]
    fn handed(&self, queued: &str, bot: &str, name: &Value) -> Result<(), String> {
        event(
            &self.app.db(),
            &self.task,
            "delegated",
            json!({"task_id":queued,"bot_id":bot,"name":name}),
        )
        .map_err(|e| e.to_string())
    }

    /// The team Bots this member's turn may hand work to, by id: none for a guest in a handed
    /// workbench, nor for a job that came from the team Bots.
    #[cfg(unix)]
    fn team_bots(&self) -> Result<Vec<(String, Value)>, String> {
        let Some(user) = self.app.hooks.policy().team_user(&self.app) else {
            return Ok(Vec::new());
        };
        if !self.app.hooks.execution().has_team_bots(&self.app) {
            return Ok(Vec::new());
        }
        {
            let c = self.app.db();
            let fail = |_| "Could not check the task".to_owned();
            if self
                .app
                .hooks
                .policy()
                .workbench_guest_for_task(&c, &self.task)
                .map_err(fail)?
                == Some(true)
                || fleet::relay::relayed(&c, &self.task).map_err(fail)?
            {
                return Ok(Vec::new());
            }
        }
        let Some(ids) = self
            .app
            .hooks
            .execution()
            .team_bots_private_bots(&self.app, user)
        else {
            return Ok(Vec::new());
        };
        let ids = ids?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let central = self
            .app
            .hooks
            .execution()
            .team_bots_central(&self.app)
            .ok_or("现在连不上团队 Bot，请稍后再试。")??;
        let c = central.db();
        let bots = fleet::others(&c, "").map_err(|_| "读不到团队 Bot。")?;
        Ok(bots
            .into_iter()
            .filter(|bot| ids.iter().any(|id| bot["id"] == id.as_str()))
            .map(|bot| {
                let id = bot["id"].as_str().unwrap_or_default().to_owned();
                (
                    id,
                    json!({"name":bot["name"],"about":bot["about"],"team":true}),
                )
            })
            .collect())
    }

    /// The team Bot `name` names, unless one of this workbench's own Bots has that name.
    #[cfg(unix)]
    fn team_bot_named(&self, name: &str) -> Result<Option<(String, String)>, String> {
        let own = fleet::others_names(&self.app.db(), &self.bot)
            .map_err(|_| "Could not read the bots")?;
        if fleet::target(&own, name).is_ok() {
            return Ok(None);
        }
        let team = self.team_bots().unwrap_or_default();
        let named = |(id, bot): &(String, Value)| {
            bot["name"]
                .as_str()
                .is_some_and(|n| n.eq_ignore_ascii_case(name.trim()))
                .then(|| {
                    (
                        id.clone(),
                        bot["name"].as_str().unwrap_or_default().to_owned(),
                    )
                })
        };
        Ok(team.iter().find_map(named))
    }

    /// Hands `job` to a team Bot, in this member's private conversation with it, as them.
    #[cfg(unix)]
    fn ask_team_bot(&self, (to, name): &(String, String), job: &str) -> Result<Value, String> {
        let job = job.trim();
        if job.is_empty() || job.len() > 32000 {
            return Err("请填写 1–32000 字节的任务。".into());
        }
        let user = self
            .app
            .hooks
            .policy()
            .team_user(&self.app)
            .ok_or("现在连不上团队 Bot，请稍后再试。")?;
        let central = self
            .app
            .hooks
            .execution()
            .team_bots_central(&self.app)
            .ok_or("现在连不上团队 Bot，请稍后再试。")??;
        let (sender, hops) = fleet::relay::sender(&self.app.db(), &self.bot, &self.task)?;
        let thread = self.app.hooks.policy().central_private_thread(user, to);
        central
            .hooks
            .execution()
            .check_private_actor(&central, to, user, &thread)
            .ok_or("现在连不上团队 Bot，请稍后再试。")??;
        let author = (
            user.to_owned(),
            self.app.hooks.execution().team_bots_name(&self.app, user),
        );
        let prompt = format!(
            "（{} 的个人 Bot {sender} 派给你的活。你这一轮最后的回复会自动交给它，不用再联系它。）\n\n{job}",
            author.1
        );
        let asker = fleet::relay::Asker {
            workbench: user.to_owned(),
            bot: self.bot.clone(),
            task: self.task.clone(),
        };
        let job = fleet::relay::Job {
            to,
            private: Some((&thread, &author)),
            job,
            prompt: &prompt,
            sender: &sender,
            hops,
        };
        let queued = fleet::relay::queue(&central, job, &asker)?;
        self.handed(&queued, to, &json!(name))?;
        Ok(json!({
            "status":"sent",
            "message":format!("已交给团队 Bot {name}，放在你主人和它的私密对话里。做完后回复会作为新消息交给你；不用等，先做别的或者结束这一轮。")
        }))
    }

    /// `Hub::find` over what this run may hear of: a team's added services stay unnamed where
    /// `connector_directory` would leave them out.
    #[allow(clippy::type_complexity)]
    fn service(
        &self,
        said: &str,
    ) -> Result<Result<(&'static str, &'static str), Vec<String>>, String> {
        let a = &self.app;
        let allowed = self.allowed_connectors()?;
        let known = |id: &str| {
            !(a.hooks.policy().shared(a) && crate::connectors::added(id))
                || (crate::connectors::allowed_by_selection(a, allowed.as_deref(), id)
                    && team_custom_context(a, &self.task, id).is_ok())
        };
        let ready = |id: &str| a.connectors.is_connected(a, id);
        Ok(a.connectors.find(said, known, ready))
    }

    /// The service a Bot asks to have connected, as (ID, name), when signing in is all it lacks.
    /// Otherwise what to do instead.
    fn unconnected(&self, service: &str) -> Result<(&'static str, &'static str), String> {
        let a = &self.app;
        let (id, name) = self.service(service)?.map_err(|near| {
            let near = near.join("、");
            if near.is_empty() {
                format!("Genmubot 没有「{service}」的连接器（它有别的正式名称或英文名就换那个名字再查一次）。确实没有时，改用 ask_user 的 secret 请用户填写密钥。")
            } else {
                format!("没有叫「{service}」的连接器，相近的有：{near}。是其中之一就用它的 ID 再试；都不是就改用 ask_user 的 secret 请用户填写密钥。")
            }
        })?;
        let directory = connector_directory(a, &self.bot, &self.task, self.connectors.clone())?;
        if directory.iter().any(|entry| entry["id"] == id) {
            return Err(format!("{name}（{id}）已经连接。工具里没有 connector_request 时，它是这一轮中途才连上的：告诉用户已连好，请用户再发一条消息，下一轮就能用。"));
        }
        // Who may read a mailbox is the owner's choice for each Bot, so signing in is not enough.
        if id == crate::mail::CONNECTOR {
            return Err("请用文字告诉用户：先在「邮箱」登录（已登录就跳过），再到这个 Bot 的设置、权限和连接里打开要用的邮箱。".into());
        }
        if a.hooks.policy().shared(a) && a.hooks.policy().connector_allowed(a, id) {
            return Err(format!("团队 Bot 的连接由管理员管理。请用文字告诉用户：让管理员在团队连接器里连接 {name}，再到这个 Bot 的设置、权限和连接里打开它。"));
        }
        permitted(a, self.allowed_connectors()?.as_deref(), id)?;
        if a.connectors.is_connected(a, id) {
            return Err(format!("{name} 已经连接，但这轮任务不能用它。"));
        }
        Ok((id, name))
    }

    async fn connector_list(&self, arguments: &Value) -> Result<Value, String> {
        let directory =
            || connector_directory(&self.app, &self.bot, &self.task, self.connectors.clone());
        let entries = directory()?;
        let mut result = json!({"connectors":entries,"can_request_writes":self.app.hooks.policy().capped(&self.app, self.access) != Access::ReadOnly});
        let Some(connector) = arguments.get("connector") else {
            return Ok(result);
        };
        let said = connector.as_str().ok_or("Give the connector id")?;
        let id = self.service(said)?.map_or(said, |(id, _)| id);
        let Some(entry) = entries.iter().find(|entry| entry["id"] == id) else {
            let (id, name) = self.unconnected(said)?;
            return Err(format!(
                "{name} 还没有连接。需要它就用 ask_user 的 connector（填 {id}）请用户去连接。"
            ));
        };
        if id != "github" {
            result["connectors"] = json!([entry]);
            return Ok(result);
        }
        let allowed = repositories_for_task(&self.app.db.lock().unwrap(), &self.task)?;
        let (mut found, incomplete) = if allowed.as_ref().is_some_and(Vec::is_empty) {
            (Vec::new(), false)
        } else {
            self.app
                .connectors
                .github_project_repositories(&self.app)
                .await?
        };
        // Recheck grants after the network call, including a parent narrowing the delegated run.
        let entries = directory()?;
        if !entries.iter().any(|entry| entry["id"] == "github") {
            return Err("GitHub is not currently available to this Bot".into());
        }
        let current = repositories_for_task(&self.app.db.lock().unwrap(), &self.task)?;
        found.retain(|repo| {
            [&allowed, &current].into_iter().all(|scope| {
                scope
                    .as_ref()
                    .is_none_or(|names| names.iter().any(|name| name.eq_ignore_ascii_case(repo)))
            })
        });
        found.sort_unstable_by_key(|repo| repo.to_ascii_lowercase());
        found.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        result["connectors"] = json!(entries);
        result["repositories"] = json!(found);
        result["incomplete"] = json!(incomplete);
        Ok(result)
    }

    fn allowed_connectors(&self) -> Result<Option<Vec<String>>, String> {
        connectors_for_task(
            &self.app,
            &self.app.db.lock().unwrap(),
            &self.task,
            self.connectors.clone(),
        )
    }

    fn check(&self, connector: &str) -> Result<(), String> {
        permitted(&self.app, self.allowed_connectors()?.as_deref(), connector)?;
        team_custom_context(&self.app, &self.task, connector)
    }

    /// Puts the run's files into the body as base64 where `files` points (`{"/content": "logo.png"}`),
    /// so a picture's bytes never pass through the model, which cannot copy them whole.
    async fn attach(
        &self,
        request: &mut ConnectorRequest,
        files: &Value,
    ) -> Result<Vec<approvals::AttachedFile>, String> {
        use base64::Engine;
        use sha2::{Digest, Sha256};
        let files = files
            .as_object()
            .ok_or(r#"files 要写成 {"/请求体里的位置": "文件路径"}"#)?;
        let mut total = 0;
        let mut attached = Vec::with_capacity(files.len());
        for (pointer, path) in files {
            let path = path.as_str().ok_or("files 里的文件路径要是字符串")?;
            let (_, _, name, bytes) =
                attachments::workspace_files::read_for_bot(&self.app, &self.bot, &self.task, path)
                    .await?;
            total += bytes.len();
            if total > attachments::FILE_LIMIT {
                return Err("一次请求里的文件加起来不能超过 25 MiB".into());
            }
            let sha256 = format!("{:x}", Sha256::digest(&bytes));
            let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
            put(
                request.body.get_or_insert_with(|| json!({})),
                pointer,
                encoded.into(),
            )?;
            attached.push(approvals::AttachedFile {
                pointer: pointer.clone(),
                name,
                bytes: bytes.len(),
                sha256,
            });
        }
        Ok(attached)
    }

    fn check_save_access(&self, request: &ConnectorRequest) -> Result<(), String> {
        if self.app.hooks.policy().capped(&self.app, self.access) == Access::ReadOnly {
            return Err("这个 bot 是只读权限，不能往工作目录存文件。".into());
        }
        self.check(&request.connector)?;
        let c = self.app.db.lock().unwrap();
        if bot_workbench::turn_plan_mode(&c, &self.task) {
            return Err("当前处于方案模式（只读规划），不能往工作目录存文件。".into());
        }
        if fleet::stopped(&c, &self.task).map_err(|_| "Could not check task access")? {
            return Err("This task is no longer running".into());
        }
        crate::bot_resources::generic(&c, &self.task, &request.connector)?;
        repos_open(&c, &self.task, request)
    }

    /// A read's reply saved as a file in the run's writable folder, so an image or a PDF reaches
    /// the Bot whole instead of decoded as text.
    async fn save(&self, request: ConnectorRequest, path: &str) -> Result<Value, String> {
        self.check_save_access(&request)?;
        if request.connector == crate::mail::CONNECTOR {
            return Err("邮箱不支持 save_to".into());
        }
        if !self.app.connectors.is_read(&self.app, &request).await? {
            return Err("save_to 只能用在读请求上：写操作要等用户批准，不能顺带存文件".into());
        }
        self.check(&request.connector)?;
        self.check_save_access(&request)?;
        let (status, content_type, bytes) =
            self.app.connectors.download(&self.app, &request).await?;
        self.check_save_access(&request)?;
        if !(200..300).contains(&status) {
            let cut = bytes.len().min(500);
            return Err(format!(
                "{} answered HTTP {status}, nothing saved: {}",
                request.connector,
                String::from_utf8_lossy(&bytes[..cut])
            ));
        }
        self.check_save_access(&request)?;
        let size = bytes.len();
        let saved = attachments::workspace_files::save_for_bot(
            &self.app, &self.bot, &self.task, path, bytes,
        )
        .await?;
        Ok(json!({"status": status, "saved": saved, "bytes": size, "content_type": content_type}))
    }

    async fn request(&self, request: ConnectorRequest) -> Result<Value, String> {
        self.request_with_files(request, &[]).await
    }

    async fn send_connector(&self, request: &ConnectorRequest) -> Result<Value, String> {
        let check = || -> Result<(), String> {
            if request.connector == crate::bot_resources::ADS {
                self.check(&request.connector)?;
                crate::bot_resources::generic(&self.app.read_db(), &self.task, &request.connector)?;
            }
            Ok(())
        };
        check()?;
        let result = self.app.connectors.request(&self.app, request).await?;
        check()?;
        Ok(result)
    }

    async fn request_with_files(
        &self,
        request: ConnectorRequest,
        attached: &[approvals::AttachedFile],
    ) -> Result<Value, String> {
        self.check(&request.connector)?;
        crate::bot_resources::generic(&self.app.db(), &self.task, &request.connector)?;
        repos_open(&self.app.db.lock().unwrap(), &self.task, &request)?;
        if request.connector == crate::mail::CONNECTOR {
            let c = self.app.db.lock().unwrap();
            if let Some(mine) = crate::mail::gate(
                &self.app,
                &c,
                &self.app.connectors.store,
                &self.bot,
                &request,
            )? {
                return Ok(mine);
            }
        }
        let is_read = self.app.connectors.is_read(&self.app, &request).await?;
        self.check(&request.connector)?;
        crate::bot_resources::generic(&self.app.db(), &self.task, &request.connector)?;
        if is_read {
            return if request.connector == crate::mail::CONNECTOR {
                crate::mail::request_for_bot(&self.app, &self.bot, &request).await
            } else {
                self.send_connector(&request).await
            };
        }
        // The workbench may have become read-only since the run started.
        if self.app.hooks.policy().capped(&self.app, self.access) == Access::ReadOnly {
            return Err("这个 bot 是只读权限，不能提交写操作。告诉用户需要什么改动，由用户在 bot 设置里调高权限。".into());
        }
        if bot_workbench::turn_plan_mode(&self.app.db.lock().unwrap(), &self.task) {
            return Err(
                "当前处于方案模式（只读规划），不能提交连接器写操作；请先向用户说明方案。".into(),
            );
        }
        // Mail's tidying needs no yes, unless the company has mail asked about every time.
        if crate::mail::marks_only(&request)
            && !self
                .app
                .hooks
                .policy()
                .always_asks(&self.app, &request.connector)
        {
            return crate::mail::request_for_bot(&self.app, &self.bot, &request).await;
        }
        let waived = approvals::waived(
            &self.app,
            &self.app.db.lock().unwrap(),
            &self.task,
            &request,
        )
        .map_err(|_| "Could not read the approval mode")?;
        if waived {
            return if request.connector == crate::mail::CONNECTOR {
                crate::mail::request_for_bot(&self.app, &self.bot, &request).await
            } else {
                self.send_connector(&request).await
            };
        }
        // A standing grant still follows the current operation's approval mode.
        let can_use_standing = || {
            approvals::standing_allowed(&self.app, &self.app.db(), &self.task, &request.connector)
                .map_err(|_| "Could not read the approval mode")
        };
        if request.method == "TOOL" && can_use_standing()? {
            if let Ok(mark) = self.app.connectors.tool_mark(&self.app, &request).await {
                self.check(&request.connector)?;
                if can_use_standing()?
                    && approvals::granted(&self.app.db(), &self.task, &request, &mark)
                        .map_err(|_| "Could not check the standing approvals")?
                {
                    return self.send_connector(&request).await;
                }
            }
        }
        let (action, room, thread) = {
            let c = self.app.db.lock().unwrap();
            let tx = c
                .unchecked_transaction()
                .map_err(|_| "Could not save the action".to_string())?;
            let action = approvals::create_with_files(
                &self.app, &tx, &self.bot, &self.task, &request, attached,
            )
            .map_err(|_| "Could not save the action".to_string())?;
            let room = rooms::room_of(&tx, &self.task);
            let thread = if self.app.hooks.policy().shared(&self.app) {
                self.app
                    .hooks
                    .policy()
                    .central_task_thread(&tx, &self.task)
                    .unwrap_or_default()
            } else {
                String::new()
            };
            tx.commit()
                .map_err(|_| "Could not save the action".to_string())?;
            (action, room, thread)
        };
        approvals::bump_created(&self.app, &self.bot, room.as_deref(), &thread);
        Ok(json!({
            "status":"pending_approval",
            "action_id":action["id"],
            "message":"批准卡片已经把要做的事完整显示给用户。不要复述、总结或补充说明，也不要写「已提交」「请批准」这类话。有别的工作就继续，没有就不再输出任何文字、直接结束这一轮；结果会作为新消息发给你。"
        }))
    }
}

#[cfg(test)]
mod tests;
