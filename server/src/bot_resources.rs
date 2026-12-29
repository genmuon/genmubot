//! The administrator chooses targets, never a second set of credentials. No row means the
//! original behavior. An empty selection deliberately stays empty.
use crate::*;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const FILES: &str = "files";
pub const DELIVERY: &str = "delivery";
pub const LINKS: &str = "links";
pub const CHANGE: &str = "RESOURCE_CHANGE";
pub const COMPANY: &str = "company";
pub const ADS: &str = "google_ads";
pub const META: &str = "meta_ads";
pub const X: &str = "x_ads";
pub const PLATFORMS: [&str; 3] = [ADS, META, X];
pub fn ads(source: &str) -> bool {
    PLATFORMS.contains(&source)
}
pub const PRIVATE: &str =
    "请在这个团队 Bot 的私密对话中使用资料和报表。没有私密对话时，请联系管理员开启。";
pub const UNAVAILABLE: &str = "无法核对可用资料，请刷新后重试。";
const CHANGED: &str = "可用资料已更改，请刷新后重试。";

pub(crate) fn init(c: &Connection) -> rusqlite::Result<()> {
    // task_access is replaced each time a turn starts. Capture the sparse selections with the
    // task, like task_context, so queued turns and retries cannot acquire a later grant.
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS bot_resource_limits(
            bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
            source TEXT NOT NULL,targets_json TEXT NOT NULL,revision INTEGER NOT NULL,
            PRIMARY KEY(bot_id,source));
         CREATE TABLE IF NOT EXISTS task_resource_limits(
            task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
            source TEXT NOT NULL,targets_json TEXT NOT NULL,
            PRIMARY KEY(task_id,source));
         CREATE TRIGGER IF NOT EXISTS snapshot_task_resources AFTER INSERT ON tasks BEGIN
            INSERT INTO task_resource_limits SELECT NEW.id,source,targets_json
            FROM bot_resource_limits WHERE bot_id=NEW.bot_id;
         END;",
    )
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(untagged, deny_unknown_fields)]
pub enum Target {
    Folder {
        path: String,
        identity: String,
    },
    Service {
        name: String,
        address: String,
    },
    Account {
        customer_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        login_customer_id: Option<String>,
    },
}

impl Target {
    pub fn path(&self) -> Option<&str> {
        match self {
            Self::Folder { path, .. } => Some(path),
            _ => None,
        }
    }

    fn valid(&self, source: &str) -> bool {
        match self {
            Self::Folder { path, identity } => {
                matches!(source, FILES | COMPANY | DELIVERY)
                    && space::segment(path)
                    && !identity.is_empty()
                    && identity.len() <= 128
            }
            Self::Service { name, address } => {
                source == LINKS
                    && !name.is_empty()
                    && name.trim() == name
                    && name.chars().count() <= 64
                    && !name.chars().any(char::is_control)
                    && address.starts_with("https://")
                    && address.len() <= 320
                    && address.bytes().all(|b| b.is_ascii_graphic())
            }
            Self::Account {
                customer_id,
                login_customer_id,
            } => {
                connectors::ads::account_id(source, customer_id)
                    && login_customer_id
                        .as_ref()
                        .is_none_or(|id| source == ADS && customer(id) && id != customer_id)
            }
        }
    }
}

pub(crate) fn customer(id: &str) -> bool {
    id.len() == 10 && id.bytes().all(|b| b.is_ascii_digit())
}

#[derive(Serialize)]
pub struct Choice {
    pub target: Target,
    pub name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Change {
    source: String,
    targets: Vec<Target>,
    base_revision: i64,
}

fn parse(source: &str, raw: &str) -> rusqlite::Result<Vec<Target>> {
    let items: Vec<Target> =
        serde_json::from_str(raw).map_err(|_| rusqlite::Error::InvalidQuery)?;
    if !items.iter().all(|t| t.valid(source)) {
        return Err(rusqlite::Error::InvalidQuery);
    }
    Ok(items)
}

pub fn saved(c: &Connection, bot: &str, source: &str) -> rusqlite::Result<(i64, Vec<Target>)> {
    c.query_row(
        "SELECT revision,targets_json FROM bot_resource_limits WHERE bot_id=?1 AND source=?2",
        [bot, source],
        |r| Ok((r.get(0)?, parse(source, &r.get::<_, String>(1)?)?)),
    )
    .optional()
    .map(Option::unwrap_or_default)
}

pub fn limited(c: &Connection, bot: &str, source: &str) -> rusqlite::Result<bool> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM bot_resource_limits WHERE bot_id=?1 AND source=?2)",
        [bot, source],
        |r| r.get(0),
    )
}

/// None is legacy access. Once a Bot is limited, both the queued and current selections must
/// authorize the same object. An old task without a snapshot then has no targets.
pub fn allowed(c: &Connection, task: &str, source: &str) -> rusqlite::Result<Option<Vec<Target>>> {
    let mut allowed: Option<Vec<Target>> = None;
    let mut query = c.prepare_cached(
        "SELECT b.targets_json, t.targets_json FROM bot_resource_limits b
         LEFT JOIN task_resource_limits t ON t.task_id=?1 AND t.source=b.source
         WHERE b.bot_id=?2 AND b.source=?3",
    )?;
    let lineage = fleet::lineage(c, task)?;
    if lineage.is_empty() {
        return Err(rusqlite::Error::QueryReturnedNoRows);
    }
    for (id, bot) in lineage {
        let pair = query
            .query_row([&id, &bot, source], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
            })
            .optional()?;
        let Some((current, initial)) = pair else {
            continue;
        };
        let current: HashSet<_> = parse(source, &current)?.into_iter().collect();
        let mut initial = parse(source, initial.as_deref().unwrap_or("[]"))?;
        initial.retain(|t| current.contains(t));
        if let Some(targets) = &mut allowed {
            let initial: HashSet<_> = initial.into_iter().collect();
            targets.retain(|t| initial.contains(t));
        } else {
            allowed = Some(initial);
        }
    }
    Ok(allowed)
}

pub(crate) fn continue_in(c: &Connection, previous: &str, next: &str) -> rusqlite::Result<()> {
    // Take the intersection with the *new* task as well. A client-supplied retry id
    // must never be able to grant access to something the new task did not start with.
    for source in [FILES, COMPANY, DELIVERY, LINKS, ADS, META, X] {
        let Some(initial) = c
            .query_row(
                "SELECT targets_json FROM task_resource_limits WHERE task_id=?1 AND source=?2",
                [next, source],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        else {
            continue;
        };
        let mut targets = parse(source, &initial)?;
        let old: HashSet<_> = allowed(c, previous, source)?
            .unwrap_or_default()
            .into_iter()
            .collect();
        targets.retain(|t| old.contains(t));
        c.execute(
            "UPDATE task_resource_limits SET targets_json=?3 WHERE task_id=?1 AND source=?2",
            params![next, source, json!(targets).to_string()],
        )?;
    }
    Ok(())
}

fn check_source(a: &App, source: &str) -> Result<(), ApiError> {
    if !a.shared() || !matches!(source, FILES | COMPANY | DELIVERY | LINKS | ADS | META | X) {
        return Err(unknown("找不到这个接口"));
    }
    Ok(())
}

async fn choices(a: &App, source: &str) -> Result<Vec<Choice>, String> {
    if ads(source) {
        return crate::connectors::ads::accounts(a, &a.connectors, source).await;
    }
    let company = a.company.ok_or(UNAVAILABLE)?;
    let a = a.clone();
    let source = source.to_owned();
    tokio::task::spawn_blocking(move || company.resource_folders(&a, &source))
        .await
        .map_err(|_| UNAVAILABLE)?
}

#[derive(Deserialize)]
pub(crate) struct Options {
    source: String,
}

/// Only the settings route receives the selected and available targets. Shared Bot lists and
/// chat responses carry a capability flag, never the choices or even a count.
pub(crate) async fn options(
    State(a): State<App>,
    Path(id): Path<String>,
    Query(q): Query<Options>,
) -> ApiResult {
    let source = q.source.as_str();
    check_source(&a, source)?;
    let (revision, targets) = {
        let c = a.read_db();
        bot_workbench::require_live_bot(&a, &c, &id)?;
        saved(&c, &id, source)?
    };
    let options = if source == LINKS {
        Ok(targets
            .iter()
            .filter_map(|target| match target {
                Target::Service { name, .. } => Some(Choice {
                    target: target.clone(),
                    name: name.clone(),
                }),
                _ => None,
            })
            .collect())
    } else {
        choices(&a, source).await
    };
    Ok(Json(
        json!({"source":source,"revision":revision,"targets":targets,
        "available":options.is_ok(),"options":options.unwrap_or_default()}),
    ))
}

pub(crate) async fn prepare(a: &App, bot: &str, v: &Value) -> Result<Change, ApiError> {
    let change: Change = serde_json::from_value(v.clone()).map_err(|_| bad(UNAVAILABLE))?;
    let Change {
        source,
        targets,
        base_revision,
    } = &change;
    check_source(a, source)?;
    if targets.len() > 1000
        || targets.iter().any(|t| !t.valid(source))
        || targets.iter().collect::<HashSet<_>>().len() != targets.len()
    {
        return Err(bad(UNAVAILABLE));
    }
    let (revision, old) = saved(&a.read_db(), bot, source)?;
    if *base_revision != revision {
        return Err(conflict(CHANGED));
    }
    if source == LINKS
        && a.company
            .is_none_or(|company| company.resource_formats().is_empty())
    {
        let mut saved = old.iter();
        if targets.len() >= old.len()
            || targets
                .iter()
                .any(|target| !saved.any(|link| link == target))
        {
            return Err(unknown("找不到这个接口"));
        }
        return Ok(change);
    }
    let old: HashSet<_> = old.into_iter().collect();
    if source == LINKS {
        let mut names = HashSet::new();
        let mut addresses = HashSet::new();
        for target in targets {
            let Target::Service { name, address } = target else {
                return Err(bad(UNAVAILABLE));
            };
            if !names.insert(name.to_lowercase())
                || !addresses.insert(address)
                || (!old.contains(target)
                    && !a
                        .company
                        .is_some_and(|company| company.valid_resource(address)))
            {
                return Err(bad("请检查链接格式，名称和地址不能重复。"));
            }
        }
        return Ok(change);
    }
    // Revocation always works offline. No workbench transaction is held over discovery.
    if targets.iter().any(|t| !old.contains(t)) {
        if source == ADS {
            let mut customers = HashSet::new();
            if targets.iter().any(|target| matches!(target, Target::Account {customer_id,..} if !customers.insert(customer_id))) {
                return Err(bad("同一广告账户只能选择一种登录方式。"));
            }
        }
        let available: HashSet<_> = choices(a, source)
            .await
            .map_err(|_| bad(UNAVAILABLE))?
            .into_iter()
            .map(|option| option.target)
            .collect();
        if targets
            .iter()
            .any(|t| !old.contains(t) && !available.contains(t))
        {
            return Err(bad(UNAVAILABLE));
        }
    }
    Ok(change)
}

pub(crate) fn save(a: &App, c: &Connection, bot: &str, change: Change) -> Result<(), ApiError> {
    let Change {
        source,
        targets,
        base_revision,
    } = change;
    if saved(c, bot, &source)?.0 != base_revision {
        return Err(conflict(CHANGED));
    }
    // Existing direct mounts live until their container exits.
    if source == FILES && base_revision == 0 && task_context::running(a, c, bot)? {
        return Err(conflict(
            "请先停止这个 Bot 正在运行的任务，再设置资料目录。",
        ));
    }
    c.execute("INSERT INTO bot_resource_limits(bot_id,source,targets_json,revision) VALUES(?1,?2,?3,1)
        ON CONFLICT(bot_id,source) DO UPDATE SET targets_json=excluded.targets_json,revision=revision+1",
        params![bot,source,json!(targets).to_string()])?;
    Ok(())
}

pub(crate) fn newly_enabled(
    c: &Connection,
    bot: &str,
    before: &Value,
    after: &Value,
) -> rusqlite::Result<()> {
    for source in PLATFORMS {
        let enabled = |v: &Value| {
            v.as_array()
                .is_some_and(|ids| ids.iter().any(|id| id == source))
        };
        if !enabled(before) && enabled(after) {
            c.execute(
                "INSERT OR IGNORE INTO bot_resource_limits VALUES(?1,?2,'[]',1)",
                [bot, source],
            )?;
        }
    }
    Ok(())
}

/// A limited connection can only use the typed tools. This includes downloads and edits.
pub fn generic(c: &Connection, task: &str, connector: &str) -> Result<(), String> {
    if ads(connector)
        && allowed(c, task, connector)
            .map_err(|_| UNAVAILABLE)?
            .is_some()
    {
        return Err(format!(
            "这个账户受限。报表请用 {connector}_report，活动操作请用当前会话提供的 ads_campaign。"
        ));
    }
    Ok(())
}

pub fn write_targets<'a>(
    request: &'a connectors::Request,
    targets: &'a [Target],
) -> Result<Vec<&'a Target>, String> {
    let body = request.body.as_ref().ok_or(UNAVAILABLE)?;
    let path = match request.path.as_str() {
        "/space/table" => &body["edit"]["path"],
        "/space/move" | "/space/delete" | "/space/write" => &body["path"],
        _ => return Err(UNAVAILABLE.into()),
    };
    let mut paths = vec![path];
    if request.path == "/space/move" && !body["to"].is_null() {
        paths.push(&body["to"]);
    }
    paths
        .into_iter()
        .map(|value| {
            let parts =
                space::parts(value.as_str().ok_or(UNAVAILABLE)?).map_err(|_| UNAVAILABLE)?;
            let top = parts.first().ok_or(UNAVAILABLE)?;
            targets
                .iter()
                .find(|t| t.path() == Some(*top))
                .ok_or_else(|| UNAVAILABLE.to_owned())
        })
        .collect()
}

pub(crate) fn write_allowed(
    a: &App,
    c: &Connection,
    task: &str,
    request: &connectors::Request,
) -> Result<(), String> {
    if request.method == connectors::ads::campaign::METHOD {
        return connectors::ads::campaign::authorize(c, task, request);
    }
    if request.method == CHANGE {
        let (bot,access):(String,String)=c.query_row(
            "SELECT t.bot_id,x.access FROM tasks t JOIN task_access x ON x.task_id=t.id WHERE t.id=?1",
            [task],|r|Ok((r.get(0)?,r.get(1)?))).map_err(|_|UNAVAILABLE)?;
        if !a.shared()
            || !matches!(access.as_str(), "workspace" | "full")
            || a.hooks.policy().capped(
                a,
                bot_config::run_settings(c, &bot)
                    .map_err(|_| UNAVAILABLE)?
                    .0,
            ) == runner::Access::ReadOnly
        {
            return Err(UNAVAILABLE.into());
        }
        let body = request.body.as_ref().ok_or(UNAVAILABLE)?;
        let source = match request.path.as_str() {
            "/service/draft" | "/service/publish" => LINKS,
            "/files/select" => FILES,
            "/files/deliver" => DELIVERY,
            "/reports/daily" | "/reports/widget" => body["source"]
                .as_str()
                .filter(|v| *v == LINKS || ads(v))
                .ok_or(UNAVAILABLE)?,
            _ => return Err(UNAVAILABLE.into()),
        };
        if ads(source) {
            bot_tools::task_permitted(a, c, task, source)?;
        }
        if request.connector != bot_tools::COMPANY_SPACE
            || !allowed(c, task, source)
                .map_err(|_| UNAVAILABLE)?
                .unwrap_or_default()
                .iter()
                .any(|t| json!(t) == body["target"])
        {
            return Err(UNAVAILABLE.into());
        }
        return Ok(());
    }
    generic(c, task, &request.connector)?;
    if request.connector == bot_tools::COMPANY_SPACE {
        if let Some(targets) = allowed(c, task, COMPANY).map_err(|_| UNAVAILABLE)? {
            write_targets(request, &targets)?;
        }
    }
    Ok(())
}

/// Refuses a turn that may not use what was selected for its Bot.
pub(crate) fn reader(a: &App, bot: &str, task: &str) -> Result<(), String> {
    a.company.ok_or(PRIVATE)?.resource_reader(a, bot, task)
}

pub(crate) fn private_data(c: &Connection, task: &str) -> rusqlite::Result<bool> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM task_resource_limits WHERE task_id=?1 AND targets_json<>'[]')",
        [task],
        |r| r.get(0),
    )
}

pub(crate) fn shares_data(name: &str) -> bool {
    matches!(
        name,
        "memory_share"
            | "bot_ask"
            | "routine_create"
            | "background_start"
            | "background_add"
            | "island_save"
            | "island_patch_data"
    )
}

pub(crate) fn describe(
    a: &App,
    bot: &str,
    task: &str,
    tools: &mut Value,
    connectors: Option<&[String]>,
) {
    // Keep ordinary turns on their original path without looking up an entry user or
    // walking delegation chains for every source.
    if !private_data(&a.read_db(), task).unwrap_or(true) {
        return;
    }
    let private = reader(a, bot, task).is_ok();
    let c = a.read_db();
    let available = |source| {
        allowed(&c, task, source)
            .ok()
            .flatten()
            .is_some_and(|targets| !targets.is_empty())
    };
    let files = private && available(FILES);
    let company = private && available(COMPANY);
    let platforms = PLATFORMS.into_iter().filter(|source| {
        private
            && available(source)
            && a.connectors.is_connected(a, source)
            && bot_tools::permitted(a, connectors, source).is_ok()
    });
    let tools = tools.as_array_mut().unwrap();
    if private {
        tools.retain(|tool| !shares_data(tool["name"].as_str().unwrap_or_default()));
    }
    if let Some(company) = a.company.filter(|_| private) {
        let links = allowed(&c, task, LINKS).ok().flatten().unwrap_or_default();
        tools.extend(company.resource_tools(
            &links,
            files,
            available(DELIVERY),
            platforms.clone().next().is_some(),
        ));
    }
    if company {
        for tool in tools
            .iter_mut()
            .filter(|tool| matches!(tool["name"].as_str(), Some("space_write" | "table_edit")))
        {
            if let Some(description) = tool.pointer_mut("/inputSchema/properties/scope/description")
            {
                if let Some(scope) = description.as_str() {
                    *description = format!("{scope} 保存前说明目标和修改摘要，成功后用 space_read 回读并在本私聊给出原件链接。").into();
                }
            }
        }
    }
    if files || company {
        if let Some(search) = tools.iter_mut().find(|tool| tool["name"] == "space_search") {
            search["inputSchema"]["properties"]["path"] = json!({
                "type":"string","description":"可选。只在已选的团队资料目录中使用，按相对目录缩小检索范围。"
            });
        }
    }
    if files {
        for tool in &mut *tools {
            if matches!(
                tool["name"].as_str(),
                Some("space_list" | "space_read" | "space_search")
            ) {
                let scope = &mut tool["inputSchema"]["properties"]["scope"];
                let mut scopes = vec!["personal", "files"];
                if scope["enum"]
                    .as_array()
                    .is_some_and(|values| values.iter().any(|v| v == "company"))
                {
                    scopes.push("company");
                }
                let description=format!("{} files 为公司资料，只按名称查找并返回元数据。按 [文件名](<link>) 使用返回的 link 给出原件链接，large 文件请打开目录。truncated 时请缩小目录或关键词。",scope["description"].as_str().unwrap_or_default());
                *scope = json!({"type":"string","enum":scopes,"default":"personal","description":description});
            }
        }
    } else if !private
        && ([FILES, COMPANY, DELIVERY, LINKS].into_iter().any(available)
            || PLATFORMS.into_iter().any(available))
    {
        if let Some(tool) = tools.iter_mut().find(|tool| tool["name"] == "space_list") {
            tool["description"] = format!(
                "{} 需要团队资料或广告报表时，{PRIVATE}",
                tool["description"].as_str().unwrap_or_default()
            )
            .into();
        }
    }
    let platforms: Vec<_> = platforms.collect();
    if !platforms.is_empty() {
        tools.push(connectors::ads::campaign::tool(platforms.clone()));
    }
    for source in platforms {
        tools.push(bot_tools::tool(&format!("{source}_report"),
            &format!("查询 {source} 每日只读报表。默认昨天，比较前天用 LAST_7_DAYS。返回 choose_customer 时用 ask_user 按名称选账户。金额 cost_micros 除以 1000000，注明币种、账户时区、日期和版位。X 按活动返回 ALL_ON_TWITTER 版位，请注明范围。incomplete、缺行或出错不表示消耗为零，分别说明缺失平台或数据。结果只在当前私聊使用。"),
            json!({"type":"object","additionalProperties":false,"properties":{
                "customer_id":{"type":"string"},"campaigns":{"type":"boolean","description":"按广告系列展开"},
                "period":{"type":"string","enum":["TODAY","YESTERDAY","LAST_7_DAYS","LAST_30_DAYS","THIS_MONTH","LAST_MONTH"]}
            }})));
    }
}
