//! A PR result can be enriched only in the turn where Genmubot recorded its creation.
use crate::connectors::Request;
use crate::{bot_tools, bot_workbench, unknown, ApiError, App};
use axum::http::{HeaderMap, StatusCode};
use rusqlite::OptionalExtension;
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;

#[derive(Debug, PartialEq, Eq)]
pub struct VerifiedPull {
    pub repo: String,
    pub number: u64,
    pub head_sha: String,
    pub repository_id: u64,
    pub public: bool,
}

impl VerifiedPull {
    pub fn url(&self) -> String {
        format!("https://github.com/{}/pull/{}", self.repo, self.number)
    }
}

fn unavailable() -> ApiError {
    unknown("找不到这轮任务已验证的 GitHub PR")
}

fn not_readable(message: String) -> ApiError {
    ApiError(StatusCode::FORBIDDEN, message)
}

fn get(repo: &str, endpoint: &str, query: BTreeMap<String, Value>) -> Request {
    let root = format!("/repos/{repo}");
    Request {
        connector: "github".into(),
        method: "GET".into(),
        path: if endpoint.is_empty() {
            root
        } else {
            format!("{root}/{endpoint}")
        },
        query,
        body: None,
    }
}

// Use the connector for every read so current installation/repository access is checked
// again. The API response can contain arbitrary text, which callers must project.
pub(super) async fn github_get(
    a: &App,
    repo: &str,
    endpoint: &str,
    query: BTreeMap<String, Value>,
) -> Result<Value, String> {
    a.connectors
        .request_with_rest_timeout(a, &get(repo, endpoint, query), Some(Duration::from_secs(7)))
        .await
}

pub fn check_source(
    a: &App,
    headers: &HeaderMap,
    bot: &str,
    task: &str,
    url: &str,
) -> Result<(), ApiError> {
    let (repo, number) = bot_workbench::run_results::github_pull(url).ok_or_else(unavailable)?;
    let c = a.read_db();
    let policy = a.hooks.policy();
    let shared = a.shared();
    let caller = if shared {
        policy.central_same_bot(&c, headers, task)?;
        let (caller, _) = policy.author(a, headers).ok_or_else(unavailable)?;
        Some(caller)
    } else {
        if policy.guest(a, headers) {
            return Err(unavailable());
        }
        None
    };
    if !c.query_row(
        "SELECT EXISTS(SELECT 1 FROM tasks t
           LEFT JOIN bot_metadata m ON m.bot_id=t.bot_id
           WHERE t.id=?1 AND t.bot_id=?2 AND m.deleted_at IS NULL
              AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id=t.id))",
        [task, bot],
        |row| row.get::<_, bool>(0),
    )? {
        return Err(unavailable());
    }
    let thread = bot_workbench::thread_of(&c, task)?;
    let private_tab = shared && thread.starts_with("u-");
    if private_tab && bot_workbench::author_of(&c, task)?.as_ref() != caller.as_ref() {
        return Err(not_readable("这条 PR 结果属于发起人的对话".into()));
    }
    if !policy.central_can_see_thread(a, headers, &thread)
        || (!thread.is_empty()
            && bot_workbench::threads::owned_open(&c, bot, &thread)? != Some(true))
    {
        return Err(unavailable());
    }
    let producer = c
        .query_row(
            "SELECT CASE WHEN e.kind='tool_result' THEN e.task_id ELSE ca.task_id END
         FROM events e LEFT JOIN connector_actions ca
           ON e.kind='connector_action_finished' AND ca.id=json_extract(e.data,'$.action_id')
         WHERE e.task_id=?1 AND json_extract(e.data,'$.result_pull')=?2 COLLATE NOCASE
           AND ((e.kind='tool_result' AND json_extract(e.data,'$.status')='succeeded')
                OR (e.kind='connector_action_finished' AND ca.connector='github'
                    AND ca.status='executed' AND json_extract(e.data,'$.status')='executed'))
         ORDER BY e.id DESC LIMIT 1",
            [task, url],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .ok_or_else(unavailable)?;
    if private_tab {
        if bot_workbench::author_of(&c, &producer)?.as_ref() != caller.as_ref() {
            return Err(unavailable());
        }
    } else if shared {
        let producer_thread = bot_workbench::thread_of(&c, &producer)?;
        if producer_thread.starts_with("u-") {
            return Err(unavailable());
        }
    }
    let request = get(repo, &format!("pulls/{number}"), BTreeMap::new());
    let starting: Option<String> = c.query_row(
        "SELECT connectors FROM task_access WHERE task_id=?1",
        [&producer],
        |row| row.get(0),
    )?;
    let starting = starting
        .map(|scope| serde_json::from_str(&scope))
        .transpose()
        .map_err(|_| unavailable())?;
    let allowed =
        bot_tools::connectors_for_task(a, &c, &producer, starting).map_err(not_readable)?;
    bot_tools::permitted(a, allowed.as_deref(), "github").map_err(not_readable)?;
    bot_tools::repos_open(&c, &producer, &request).map_err(not_readable)?;
    bot_tools::repos_open(&c, task, &request).map_err(not_readable)
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum PullState {
    Open,
    Closed,
    Merged(String),
}

pub(super) async fn verified_pull(
    a: &App,
    headers: &HeaderMap,
    bot: &str,
    task: &str,
    url: &str,
) -> Result<(VerifiedPull, PullState), ApiError> {
    let (repo, number) = bot_workbench::run_results::github_pull(url).ok_or_else(unavailable)?;
    check_source(a, headers, bot, task, url)?;
    let response = github_get(a, repo, &format!("pulls/{number}"), BTreeMap::new()).await;
    check_source(a, headers, bot, task, url)?;
    let response = response
        .map_err(|_| not_readable("GitHub 未连接、暂时不可用或已失去仓库访问权限".into()))?;
    let pull = &response["data"];
    match response["status"].as_u64() {
        Some(200) if response["truncated"] == false => {}
        Some(401 | 403) => return Err(not_readable("GitHub 拒绝了读取这个 PR".into())),
        Some(404) => return Err(unavailable()),
        _ => {
            return Err(ApiError(
                StatusCode::BAD_GATEWAY,
                "暂时无法读取 GitHub PR".into(),
            ))
        }
    }
    let name = pull["base"]["repo"]["full_name"]
        .as_str()
        .ok_or_else(unavailable)?;
    let head = pull["head"]["repo"]["full_name"]
        .as_str()
        .ok_or_else(unavailable)?;
    let repository_id = pull["base"]["repo"]["id"]
        .as_u64()
        .filter(|id| *id > 0)
        .ok_or_else(unavailable)?;
    let private = pull["base"]["repo"]["private"]
        .as_bool()
        .ok_or_else(unavailable)?;
    if pull["number"].as_u64() != Some(number)
        || !name.eq_ignore_ascii_case(repo)
        || !head.eq_ignore_ascii_case(repo)
        || pull["head"]["repo"]["id"].as_u64() != Some(repository_id)
        || pull["html_url"]
            .as_str()
            .is_none_or(|href| !href.eq_ignore_ascii_case(url))
    {
        return Err(unavailable());
    }
    let head_sha = pull["head"]["sha"]
        .as_str()
        .filter(|sha| sha.len() == 40 && sha.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or_else(unavailable)?;
    let state = match (pull["state"].as_str(), pull["merged"].as_bool()) {
        (Some("open"), None | Some(false)) => PullState::Open,
        (Some("closed"), Some(false)) => PullState::Closed,
        (Some("closed"), Some(true)) => {
            let sha = pull["merge_commit_sha"]
                .as_str()
                .filter(|sha| sha.len() == 40 && sha.bytes().all(|byte| byte.is_ascii_hexdigit()))
                .ok_or_else(unavailable)?;
            PullState::Merged(sha.to_ascii_lowercase())
        }
        _ => return Err(unavailable()),
    };
    Ok((
        VerifiedPull {
            repo: name.to_owned(),
            number,
            head_sha: head_sha.to_ascii_lowercase(),
            repository_id,
            public: !private,
        },
        state,
    ))
}
