//! The administrator chooses targets, never a second set of credentials. No row means the
//! original behavior. An empty selection deliberately stays empty.
use crate::*;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const FILES: &str = "files";
pub const COMPANY: &str = "company";
pub const ADS: &str = "google_ads";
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
                matches!(source, FILES | COMPANY)
                    && space::segment(path)
                    && !identity.is_empty()
                    && identity.len() <= 128
            }
            Self::Account {
                customer_id,
                login_customer_id,
            } => {
                source == ADS
                    && customer(customer_id)
                    && login_customer_id
                        .as_ref()
                        .is_none_or(|id| customer(id) && id != customer_id)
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

fn saved(c: &Connection, bot: &str, source: &str) -> rusqlite::Result<(i64, Vec<Target>)> {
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
    for source in [FILES, COMPANY, ADS] {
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
    if !a.hooks.policy().shared(a) || !matches!(source, FILES | COMPANY | ADS) {
        return Err(unknown("找不到这个接口"));
    }
    Ok(())
}

async fn choices(a: &App, source: &str) -> Result<Vec<Choice>, String> {
    if source == ADS {
        return crate::connectors::google_ads::accounts(a, &a.connectors).await;
    }
    let a = a.clone();
    let source = source.to_owned();
    tokio::task::spawn_blocking(move || a.space_ext.resource_folders(&a, &source))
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
        bot_workbench::bot(&a, &c, &id)?;
        saved(&c, &id, source)?
    };
    let options = choices(&a, source).await;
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
    let old: HashSet<_> = old.into_iter().collect();
    // Revocation always works offline. No workbench transaction is held over discovery.
    if targets.iter().any(|t| !old.contains(t)) {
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
    let enabled = |v: &Value| {
        v.as_array()
            .is_some_and(|ids| ids.iter().any(|id| id == ADS))
    };
    if !enabled(before) && enabled(after) {
        c.execute(
            "INSERT OR IGNORE INTO bot_resource_limits VALUES(?1,?2,'[]',1)",
            [bot, ADS],
        )?;
    }
    Ok(())
}

/// A limited connection has one typed report tool. Generic calls, downloads, approval edits
/// and widgets have no right to use its credentials, even if they look like a read.
pub fn generic(c: &Connection, task: &str, connector: &str) -> Result<(), String> {
    if connector == ADS && allowed(c, task, ADS).map_err(|_| UNAVAILABLE)?.is_some() {
        return Err("这个 Bot 只能用 google_ads_report 查看已选账户的报表。".into());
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
    generic(c, task, &request.connector)?;
    if request.connector == a.space_ext.approval_connector() {
        if let Some(targets) = allowed(c, task, COMPANY).map_err(|_| UNAVAILABLE)? {
            write_targets(request, &targets)?;
        }
    }
    Ok(())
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
    let private = a.space_ext.resource_reader(a, bot, task).is_ok();
    let c = a.read_db();
    let available = |source| {
        allowed(&c, task, source)
            .ok()
            .flatten()
            .is_some_and(|targets| !targets.is_empty())
    };
    let files = private && available(FILES);
    let company = private && available(COMPANY);
    let ads = private
        && available(ADS)
        && a.connectors.is_connected(a, ADS)
        && bot_tools::permitted(a, connectors, ADS).is_ok();
    let tools = tools.as_array_mut().unwrap();
    if private {
        tools.retain(|tool| !shares_data(tool["name"].as_str().unwrap_or_default()));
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
    } else if !private && (available(FILES) || available(COMPANY) || available(ADS)) {
        if let Some(tool) = tools.iter_mut().find(|tool| tool["name"] == "space_list") {
            tool["description"] = format!(
                "{} 需要团队资料或广告报表时，{PRIVATE}",
                tool["description"].as_str().unwrap_or_default()
            )
            .into();
        }
    }
    if ads {
        tools.push(bot_tools::tool("google_ads_report",
            "查询 Google Ads 每日只读报表。默认昨天，比较前天用 LAST_7_DAYS。返回 choose_customer 时用 ask_user 按名称选账户，incomplete 表示部分账户不可用。金额 cost_micros 除以 1000000，注明币种、账户时区和日期。缺行或出错不表示消耗为零。结果只在当前私聊使用。",
            json!({"type":"object","additionalProperties":false,"properties":{
                "customer_id":{"type":"string"},"campaigns":{"type":"boolean","description":"按广告系列展开"},
                "period":{"type":"string","enum":["TODAY","YESTERDAY","LAST_7_DAYS","LAST_30_DAYS","THIS_MONTH","LAST_MONTH"]}
            }})));
    }
}
