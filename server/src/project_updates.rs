//! Project PR updates, detail cards, diff files, and PR review/comment/merge actions.
use crate::{
    bad,
    connector_widgets::{change_error, connector_error},
    connectors, ApiError, ApiResult, App,
};
use axum::{
    extract::{Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::Duration;

pub const MAX_PROJECTS: usize = 8;
/// The PRs a repository shows, newest first: as many as the owner asks, up to one page of GitHub's.
pub const MAX_UPDATES: usize = 100;
const PULLS: &str = r#"query ProjectUpdates($owner: String!, $name: String!, $count: Int!) {
    repository(owner: $owner, name: $name) {
        isPrivate
        pullRequests(first: $count, orderBy: {field: UPDATED_AT, direction: DESC}) {
            pageInfo { hasNextPage }
            nodes {
                number title updatedAt state isDraft reviewDecision mergeStateStatus mergeable
                author { login }
                statusCheckRollup { state }
            }
        }
    }
}"#;

const MAX_COMMENTS: usize = 10;
/// The most of a description or a comment the card is given, in characters.
const MAX_WORDS: usize = 20_000;
const MAX_FACES: usize = 24;
const PULL_FILES_PER_PAGE: usize = 30;
const MAX_PATCH_BYTES: usize = 64 * 1024;
const REST_TIMEOUT: Duration = Duration::from_secs(15);
const PULL: &str = r#"query ProjectPull($owner: String!, $name: String!, $number: Int!, $count: Int!) {
    repository(owner: $owner, name: $name) {
        isPrivate
        pullRequest(number: $number) {
            number title updatedAt state isDraft reviewDecision mergeStateStatus mergeable
            headRefOid
            statusCheckRollup {
                state
                contexts(first: 30) {
                    nodes {
                        __typename
                        ... on CheckRun { name status conclusion detailsUrl }
                        ... on StatusContext { context state targetUrl }
                    }
                }
            }
            author { login avatarUrl(size: 64) }
            baseRefName headRefName additions deletions changedFiles body
            comments(last: $count) {
                totalCount nodes { author { login avatarUrl(size: 64) } createdAt body }
            }
            reviews(last: 20) {
                nodes { databaseId author { login avatarUrl(size: 64) } state body submittedAt }
            }
            reviewThreads(last: 30) {
                nodes {
                    id isResolved isOutdated path line originalLine diffSide
                    comments(last: 20) {
                        nodes { databaseId author { login avatarUrl(size: 64) } body createdAt path line }
                    }
                }
            }
        }
    }
}"#;

const PULL_HEAD: &str = r#"query ProjectPullHead($owner: String!, $name: String!, $number: Int!) {
    repository(owner: $owner, name: $name) {
        isPrivate
        pullRequest(number: $number) {
            number state headRefOid
            baseRepository { databaseId nameWithOwner isPrivate }
            headRepository { databaseId nameWithOwner }
        }
    }
}"#;

#[derive(Deserialize)]
pub struct Selection {
    repos: String,
    /// How many PRs each repository shows, 1 to 100; all 100 when left out.
    count: Option<usize>,
}

#[derive(Deserialize)]
pub struct One {
    pub repo: String,
    pub number: u32,
}

#[derive(Deserialize)]
pub struct PullFilesQuery {
    pub repo: String,
    pub number: u32,
    #[serde(default)]
    pub page: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewRequest {
    pub repo: String,
    pub number: u32,
    pub event: String,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub commit_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommentRequest {
    pub repo: String,
    pub number: u32,
    pub body: String,
    #[serde(default)]
    pub commit_id: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub line: Option<u32>,
    #[serde(default)]
    pub side: Option<String>,
    #[serde(default)]
    pub in_reply_to: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeRequest {
    pub repo: String,
    pub number: u32,
    pub head_sha: String,
    #[serde(default)]
    pub method: Option<String>,
}

fn names(selection: &str) -> Option<Vec<&str>> {
    let mut selected = Vec::<&str>::new();
    for repo in selection.split(',') {
        if selected.len() == MAX_PROJECTS
            || !crate::bot_config::valid_repo(repo)
            || selected.iter().any(|seen| seen.eq_ignore_ascii_case(repo))
        {
            return None;
        }
        selected.push(repo);
    }
    Some(selected)
}

fn update(repo: &str, pull: &Value) -> Option<Value> {
    let updated = pull["updatedAt"].as_str()?;
    let number = pull["number"].as_u64().filter(|&n| n > 0)?;
    let subject = pull["title"].as_str()?;
    let state = match (pull["state"].as_str()?, pull["isDraft"].as_bool()) {
        ("OPEN", Some(true)) => "draft",
        ("OPEN", _) => "open",
        ("MERGED", _) => "merged",
        ("CLOSED", _) => "closed",
        _ => return None,
    };
    let mut labels = vec![
        match state {
            "draft" => "草稿",
            "merged" => "已合并",
            "closed" => "已关闭",
            _ => "开放中",
        },
        match pull["statusCheckRollup"]["state"].as_str() {
            Some("SUCCESS") => "检查通过",
            Some("PENDING" | "EXPECTED") => "检查中",
            Some("FAILURE" | "ERROR") => "检查失败",
            _ => "检查未报告",
        },
        match pull["reviewDecision"].as_str() {
            Some("APPROVED") => "审阅通过",
            Some("REVIEW_REQUIRED") => "待审阅",
            Some("CHANGES_REQUESTED") => "要求修改",
            _ => "审阅未报告",
        },
    ];
    if matches!(state, "open" | "draft") {
        if pull["mergeable"] == "CONFLICTING" || pull["mergeStateStatus"] == "DIRTY" {
            labels.push("有合并冲突");
        } else if pull["mergeStateStatus"] == "BEHIND" {
            labels.push("分支落后");
        } else if pull["mergeStateStatus"] == "BLOCKED" {
            labels.push("合并受限");
        }
    }
    Some(json!({
        "number": number, "subject": subject, "updated_at": updated,
        "author": pull["author"]["login"],
        "url": format!("https://github.com/{repo}/pull/{number}"),
        "labels": labels.into_iter().map(|label| json!({"label": label})).collect::<Vec<_>>(),
    }))
}

fn words(value: &Value) -> String {
    value
        .as_str()
        .unwrap_or("")
        .chars()
        .take(MAX_WORDS)
        .collect()
}

fn clean_label(value: &Value) -> String {
    value
        .as_str()
        .unwrap_or_default()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(120)
        .collect()
}

use crate::connector_widgets::safe_https_url;

fn project_checks(pull: &Value) -> Vec<Value> {
    pull["statusCheckRollup"]["contexts"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|node| {
            let is_check_run = match node["__typename"].as_str() {
                Some("CheckRun") => true,
                Some("StatusContext") => false,
                None if node.get("name").is_some() => true,
                None if node.get("context").is_some() => false,
                _ => return None,
            };
            let (name, status, url) = if is_check_run {
                (
                    clean_label(&node["name"]),
                    crate::bot_pulls::ci::check_run_status(
                        node["status"].as_str(),
                        node["conclusion"].as_str(),
                    ),
                    safe_https_url(&node["detailsUrl"]),
                )
            } else {
                (
                    clean_label(&node["context"]),
                    crate::bot_pulls::ci::status_context_status(node["state"].as_str()),
                    safe_https_url(&node["targetUrl"]),
                )
            };
            let mut item = json!({ "name": name, "status": status });
            if let Some(url) = url {
                item["url"] = json!(url);
            }
            Some(item)
        })
        .collect()
}

fn project_reviews(pull: &Value) -> Vec<Value> {
    pull["reviews"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|review| {
            let state = review["state"].as_str()?;
            let body = words(&review["body"]);
            if state == "COMMENTED" && body.trim().is_empty() {
                return None;
            }
            Some(json!({
                "id": review["databaseId"],
                "author": review["author"]["login"],
                "state": state,
                "body": body,
                "at": review["submittedAt"],
            }))
        })
        .collect()
}

fn project_review_threads(pull: &Value) -> Vec<Value> {
    pull["reviewThreads"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|thread| {
            let id = thread["id"].as_str()?;
            let comments: Vec<_> = thread["comments"]["nodes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|comment| comment.is_object())
                .map(|comment| {
                    json!({
                        "id": comment["databaseId"],
                        "author": comment["author"]["login"],
                        "body": words(&comment["body"]),
                        "at": comment["createdAt"],
                        "path": comment["path"],
                        "line": comment["line"],
                    })
                })
                .collect();
            let line = thread["line"]
                .as_u64()
                .or_else(|| thread["originalLine"].as_u64());
            Some(json!({
                "id": id,
                "resolved": thread["isResolved"].as_bool().unwrap_or(false),
                "outdated": thread["isOutdated"].as_bool().unwrap_or(false),
                "path": thread["path"],
                "line": line,
                "side": thread["diffSide"],
                "comments": comments,
            }))
        })
        .collect()
}

/// One PR as its card shows it: the brief's own labels, then who, where, how much, checks,
/// reviews, inline threads, and what was said.
fn detail(repo: &str, pull: &Value, private: Option<bool>) -> Option<Value> {
    let mut card = update(repo, pull)?;
    let comments = &pull["comments"];
    let said: Vec<_> = comments["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|comment| {
            json!({
                "author": comment["author"]["login"], "at": comment["createdAt"],
                "body": words(&comment["body"]),
            })
        })
        .collect();
    let more = comments["totalCount"].as_u64().unwrap_or(0) > said.len() as u64;
    for (key, value) in [
        ("private", json!(private)),
        ("author", pull["author"]["login"].clone()),
        ("base", pull["baseRefName"].clone()),
        ("head", pull["headRefName"].clone()),
        ("head_sha", pull["headRefOid"].clone()),
        ("additions", pull["additions"].clone()),
        ("deletions", pull["deletions"].clone()),
        ("files", pull["changedFiles"].clone()),
        ("body", json!(words(&pull["body"]))),
        ("comments", json!(said)),
        ("more_comments", json!(more)),
        ("reviews", json!(project_reviews(pull))),
        ("review_threads", json!(project_review_threads(pull))),
        ("checks", json!(project_checks(pull))),
    ] {
        card[key] = value;
    }
    Some(card)
}

/// Whose faces the card shows and where GitHub keeps them: the PR's author, commenters,
/// reviewers, and review thread commenters, once each (up to `MAX_FACES`), and only addresses
/// on GitHub's own avatar host.
fn faces_wanted(pull: &Value) -> BTreeMap<String, String> {
    let said = pull["comments"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|comment| &comment["author"]);
    let reviews = pull["reviews"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|review| &review["author"]);
    let thread_comments = pull["reviewThreads"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|thread| thread["comments"]["nodes"].as_array().into_iter().flatten())
        .map(|comment| &comment["author"]);
    let mut wanted = BTreeMap::new();
    for actor in std::iter::once(&pull["author"])
        .chain(said)
        .chain(reviews)
        .chain(thread_comments)
    {
        if wanted.len() >= MAX_FACES {
            break;
        }
        let Some(login) = actor["login"].as_str() else {
            continue;
        };
        if wanted.contains_key(login) {
            continue;
        }
        let Some(address) = actor["avatarUrl"].as_str() else {
            continue;
        };
        let on_github = reqwest::Url::parse(address).is_ok_and(|url| {
            url.scheme() == "https" && url.host_str() == Some("avatars.githubusercontent.com")
        });
        if on_github {
            wanted.insert(login.to_owned(), address.to_owned());
        }
    }
    wanted
}

async fn fetch_avatars(
    hub: &connectors::Hub,
    client: &reqwest::Client,
    wanted: BTreeMap<String, String>,
) -> Value {
    let mut cached = serde_json::Map::new();
    let mut misses = Vec::new();
    for (login, address) in wanted {
        if let Some(face) = hub.cached_avatar(&address) {
            cached.insert(login, Value::String((*face).clone()));
        } else {
            misses.push((login, address));
        }
    }
    if !misses.is_empty() {
        let fetched = misses.into_iter().map(|(login, address)| async move {
            let response = client
                .get(&address)
                .timeout(std::time::Duration::from_secs(3))
                .send()
                .await
                .ok()?;
            if !response.status().is_success() {
                return None;
            }
            let (bytes, cut) = connectors::capped(response, 64 << 10).await.ok()?;
            if cut {
                return None;
            }
            use base64::Engine;
            let face = base64::engine::general_purpose::STANDARD.encode(bytes);
            hub.store_avatar(address, face.clone());
            Some((login, Value::String(face)))
        });
        for (login, face) in futures_util::future::join_all(fetched)
            .await
            .into_iter()
            .flatten()
        {
            cached.insert(login, face);
        }
    }
    Value::Object(cached)
}

/// The faces, fetched here so the client asks GitHub for nothing: base64 by login. A face that
/// is slow, large or missing is left out, and the card draws an initial in its place.
async fn faces(a: &App, pull: &Value) -> Value {
    fetch_avatars(
        &a.connectors,
        crate::http_client::https_no_redirect(),
        faces_wanted(pull),
    )
    .await
}

fn tracked_by(
    a: &App,
    headers: &HeaderMap,
    repo: &str,
    numbers: &[u64],
) -> BTreeMap<u64, Vec<Value>> {
    let rows = crate::bot_pulls::tracked_for_pulls(&a.read_db(), repo, numbers).unwrap_or_default();
    let mut by_number = BTreeMap::<u64, Vec<Value>>::new();
    for row in rows {
        if crate::bot_pulls::thread_visible_for_pulls(a, headers, &row.bot_id, &row.thread_id) {
            by_number.entry(row.number).or_default().push(json!({
                "bot_id": row.bot_id,
                "bot_name": row.bot_name,
                "thread_id": row.thread_id,
                "following": row.following,
                "working": row.working,
            }));
        }
    }
    by_number
}

fn require_team_admin(a: &App, headers: &HeaderMap) -> Result<(), ApiError> {
    if a.shared() && !a.hooks.policy().admin(headers) {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "只有团队管理员可以操作此 PR。".into(),
        ));
    }
    Ok(())
}

fn validate_single_pull(repo: &str, number: u32) -> Result<&str, ApiError> {
    names(repo)
        .filter(|names| names.len() == 1 && number > 0)
        .map(|names| names[0])
        .ok_or_else(|| bad("请选择一个仓库里的 PR。"))
}

/// The connection's directory, then the repository's full name, owner and name.
type AuthorizedPull = (
    std::sync::Arc<connectors::GitHubDirectory>,
    String,
    String,
    String,
);

/// For reads: reads sent together share one directory.
async fn authorize_single_pull(
    a: &App,
    repo: &str,
    number: u32,
) -> Result<AuthorizedPull, ApiError> {
    let selected = validate_single_pull(repo, number)?;
    authorized_pull(a.connectors.github_widget_directory(a).await, selected)
}

/// For writes and for the check after a preview: access as it is now, not as an earlier read
/// that is still going found it.
async fn authorize_pull_now(a: &App, repo: &str, number: u32) -> Result<AuthorizedPull, ApiError> {
    let selected = validate_single_pull(repo, number)?;
    authorized_pull(a.connectors.github_current_directory(a).await, selected)
}

fn authorized_pull(
    directory: Result<std::sync::Arc<connectors::GitHubDirectory>, String>,
    selected: &str,
) -> Result<AuthorizedPull, ApiError> {
    let directory = directory
        .map_err(directory_error)
        .inspect_err(crate::connector_widgets::failed("github", "repositories"))?;
    let authorized = directory
        .names
        .iter()
        .find(|repo| repo.eq_ignore_ascii_case(selected))
        .cloned()
        .ok_or_else(|| bad("此仓库不在 GitHub 授权范围内。"))?;
    let (owner, name) = authorized
        .split_once('/')
        .ok_or_else(|| bad("请选择一个仓库里的 PR。"))?;
    let (owner, name) = (owner.to_owned(), name.to_owned());
    Ok((directory, authorized, owner, name))
}

async fn github_rest(
    a: &App,
    method: &str,
    path: String,
    query: BTreeMap<String, Value>,
    body: Option<Value>,
    fallback_error: &str,
) -> Result<Value, ApiError> {
    let reply = a
        .connectors
        .request_with_rest_timeout(
            a,
            &connectors::Request {
                connector: "github".into(),
                method: method.into(),
                path,
                query,
                body,
            },
            Some(REST_TIMEOUT),
        )
        .await
        .map_err(if method == "GET" {
            connector_error
        } else {
            change_error
        })?;
    let status = reply["status"].as_u64();
    let ok = if method == "GET" {
        status == Some(200)
    } else {
        status.is_some_and(|code| (200..300).contains(&code))
    };
    // A gateway that lost the answer.
    if method != "GET" && matches!(status, Some(502 | 504)) {
        return Err(crate::connector_widgets::maybe_made());
    }
    if !ok {
        return Err(github_api_error(status, &reply["data"], fallback_error));
    }
    Ok(reply)
}

fn validate_sha(sha: &str, err: &str) -> Result<(), ApiError> {
    if (7..=64).contains(&sha.len()) && sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(bad(err))
    }
}

fn validate_side(side: Option<&str>) -> Result<&str, ApiError> {
    let side = side.unwrap_or("RIGHT");
    if matches!(side, "LEFT" | "RIGHT") {
        Ok(side)
    } else {
        Err(bad("行内评论 side 只能是 LEFT 或 RIGHT。"))
    }
}

fn validate_diff_location(path: &str, line: u32) -> Result<(), ApiError> {
    let valid_path = !path.is_empty()
        && path.len() <= 500
        && !path.starts_with('/')
        && !path.chars().any(char::is_control)
        && !path.split('/').any(|seg| matches!(seg, "." | ".."));
    if !valid_path {
        return Err(bad("行内评论文件路径无效。"));
    }
    if line == 0 {
        return Err(bad("行内评论行号必须大于 0。"));
    }
    Ok(())
}

fn validate_non_empty_body(body: &str, err: &str) -> Result<(), ApiError> {
    if body.trim().is_empty() || body.chars().count() > MAX_WORDS {
        return Err(bad(err));
    }
    Ok(())
}

fn github_error_detail(data: &Value) -> Option<String> {
    let message = data["message"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let first_error = data["errors"].as_array().and_then(|errors| {
        errors.iter().find_map(|item| {
            item.as_str()
                .or_else(|| item["message"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
    });
    let combined = match (message, first_error) {
        (Some(msg), Some(detail)) if !msg.eq_ignore_ascii_case(detail) => {
            format!("{msg}: {detail}")
        }
        (Some(msg), _) => msg.to_owned(),
        (None, Some(detail)) => detail.to_owned(),
        (None, None) => return None,
    };
    let clean: String = combined
        .chars()
        .filter(|ch| !ch.is_control())
        .take(300)
        .collect();
    (!clean.is_empty()).then_some(clean)
}

fn github_api_error(status: Option<u64>, data: &Value, fallback: &str) -> ApiError {
    let detail = github_error_detail(data);
    let msg = |prefix: &str| match &detail {
        Some(detail) => format!("{prefix}：{detail}"),
        None => prefix.to_owned(),
    };
    match status {
        Some(401 | 403) => ApiError(StatusCode::FORBIDDEN, msg("GitHub 拒绝了此操作")),
        Some(404) => ApiError(StatusCode::NOT_FOUND, msg("找不到对应的 GitHub PR 或资源")),
        Some(405) => ApiError(
            StatusCode::METHOD_NOT_ALLOWED,
            msg("当前 PR 无法执行此操作"),
        ),
        Some(409) => ApiError(StatusCode::CONFLICT, msg("PR 状态已变更，请刷新后重试")),
        Some(422) => ApiError(
            StatusCode::UNPROCESSABLE_ENTITY,
            msg("GitHub 没有接受这次操作"),
        ),
        _ => ApiError(
            StatusCode::BAD_GATEWAY,
            detail.unwrap_or_else(|| fallback.to_owned()),
        ),
    }
}

fn parse_truncated_json_array(raw: &str) -> Vec<Value> {
    let Some(mut rest) = raw.trim_start().strip_prefix('[') else {
        return Vec::new();
    };
    let mut items = Vec::new();
    loop {
        rest = rest.trim_start_matches(|ch: char| ch.is_ascii_whitespace() || ch == ',');
        if !rest.starts_with('{') {
            break;
        }
        let mut de = serde_json::Deserializer::from_str(rest).into_iter::<Value>();
        match de.next() {
            Some(Ok(value)) if de.byte_offset() > 0 => {
                items.push(value);
                rest = &rest[de.byte_offset()..];
            }
            _ => break,
        }
    }
    items
}

fn project_pull_files(items: &[Value], connector_truncated: bool) -> (Vec<Value>, bool) {
    let mut truncated = connector_truncated;
    let mut files = Vec::with_capacity(items.len());
    for item in items {
        let Some(path) = item["filename"].as_str() else {
            continue;
        };
        let status = item["status"].as_str().unwrap_or("modified");
        let additions = item["additions"].as_u64().unwrap_or(0);
        let deletions = item["deletions"].as_u64().unwrap_or(0);
        let raw_patch = item["patch"].as_str();
        let binary = raw_patch.is_none()
            && additions == 0
            && deletions == 0
            && !matches!(status, "renamed" | "unchanged");
        if raw_patch.is_none() && (additions > 0 || deletions > 0) {
            truncated = true;
        }
        let mut entry = json!({
            "path": path,
            "status": status,
            "additions": additions,
            "deletions": deletions,
            "binary": binary,
        });
        if let Some(prev) = item["previous_filename"].as_str().filter(|p| !p.is_empty()) {
            entry["previous_path"] = json!(prev);
        }
        if let Some(patch) = raw_patch {
            if patch.len() > MAX_PATCH_BYTES {
                let cut = patch.floor_char_boundary(MAX_PATCH_BYTES);
                entry["patch"] = json!(&patch[..cut]);
                truncated = true;
            } else {
                entry["patch"] = json!(patch);
            }
        }
        files.push(entry);
    }
    (files, truncated)
}

fn validate_review(req: &ReviewRequest) -> Result<Value, ApiError> {
    if !matches!(
        req.event.as_str(),
        "APPROVE" | "REQUEST_CHANGES" | "COMMENT"
    ) {
        return Err(bad("审阅类型只能是 APPROVE、REQUEST_CHANGES 或 COMMENT。"));
    }
    if req
        .body
        .as_deref()
        .is_some_and(|b| b.chars().count() > MAX_WORDS)
    {
        return Err(bad("审阅内容过长。"));
    }
    if let Some(ref sha) = req.commit_id {
        validate_sha(sha, "无效的 commit_id。")?;
    }
    let has_body = req
        .body
        .as_deref()
        .is_some_and(|body| !body.trim().is_empty());
    if !has_body {
        match req.event.as_str() {
            "REQUEST_CHANGES" => return Err(bad("要求修改时请填写审阅说明或行内评论。")),
            "COMMENT" => return Err(bad("请填写审阅评论内容。")),
            _ => {}
        }
    }
    let mut payload = json!({ "event": req.event });
    if let Some(body) = req.body.as_deref().filter(|b| !b.is_empty()) {
        payload["body"] = json!(body);
    }
    if let Some(ref sha) = req.commit_id {
        payload["commit_id"] = json!(sha);
    }
    Ok(payload)
}

/// Where under the repository the comment goes, and what is posted there.
fn validate_comment(req: &CommentRequest) -> Result<(String, Value), ApiError> {
    let number = req.number;
    validate_non_empty_body(&req.body, "评论内容不能为空且不能超过 20000 字。")?;
    let side = validate_side(req.side.as_deref())?;
    if let Some(reply_id) = req.in_reply_to {
        if reply_id == 0 {
            return Err(bad("无效的回复评论 ID。"));
        }
        return Ok((
            format!("pulls/{number}/comments/{reply_id}/replies"),
            json!({ "body": req.body }),
        ));
    }
    if req.path.is_some() || req.line.is_some() || req.commit_id.is_some() {
        let (Some(path), Some(line), Some(commit_id)) =
            (req.path.as_deref(), req.line, req.commit_id.as_deref())
        else {
            return Err(bad("行内评论需要同时提供 commit_id、path 和 line。"));
        };
        validate_diff_location(path, line)?;
        validate_sha(commit_id, "无效的 commit_id。")?;
        return Ok((
            format!("pulls/{number}/comments"),
            json!({
                "body": req.body,
                "commit_id": commit_id,
                "path": path,
                "line": line,
                "side": side,
            }),
        ));
    }
    Ok((
        format!("issues/{number}/comments"),
        json!({ "body": req.body }),
    ))
}

fn validate_merge(req: &MergeRequest) -> Result<Value, ApiError> {
    validate_sha(&req.head_sha, "无效的 head_sha。")?;
    let method = req.method.as_deref().unwrap_or("squash");
    if !matches!(method, "merge" | "squash" | "rebase") {
        return Err(bad("合并方式只能是 merge、squash 或 rebase。"));
    }
    Ok(json!({
        "sha": req.head_sha,
        "merge_method": method,
    }))
}

/// One PR of a repository the owner's GitHub grant covers, for the card a widget's row opens.
pub async fn pull(State(a): State<App>, headers: HeaderMap, Query(one): Query<One>) -> ApiResult {
    let unreadable = || bad("无法读取这个 PR，请在 GitHub 查看。");
    let (directory, repo, owner, name) = authorize_single_pull(&a, &one.repo, one.number).await?;
    let reply = a
        .connectors
        .github_graphql(
            &a,
            &[repo.as_str()],
            json!({
                "query": PULL,
                "variables": {"owner": owner, "name": name, "number": one.number, "count": MAX_COMMENTS},
            }),
            Some(&directory),
        )
        .await
        .map_err(|_| unreadable())?;
    if reply["status"] != 200 || reply["truncated"] != false {
        return Err(unreadable());
    }
    let repository = &reply["data"]["data"]["repository"];
    let pull = &repository["pullRequest"];
    let mut card = detail(&repo, pull, repository["isPrivate"].as_bool()).ok_or_else(unreadable)?;
    let number = u64::from(one.number);
    card["tracked_by"] = Value::Array(
        tracked_by(&a, &headers, &repo, &[number])
            .remove(&number)
            .unwrap_or_default(),
    );
    card["avatars"] = faces(&a, pull).await;
    Ok(Json(card))
}

#[derive(Debug, PartialEq, Eq)]
struct PullHead {
    repo: String,
    number: u64,
    state: String,
    head_sha: String,
    verified: Option<crate::bot_pulls::source::VerifiedPull>,
}

async fn fetch_pull_head(
    a: &App,
    directory: &connectors::GitHubDirectory,
    repo: &str,
    owner: &str,
    name: &str,
    number: u32,
) -> Result<PullHead, ApiError> {
    let unreadable = || bad("无法读取这个 PR，请在 GitHub 查看。");
    let reply = a
        .connectors
        .github_graphql(
            a,
            &[repo],
            json!({
                "query": PULL_HEAD,
                "variables": {"owner": owner, "name": name, "number": number},
            }),
            Some(directory),
        )
        .await
        .map_err(|_| unreadable())?;
    if reply["status"] != 200 || reply["truncated"] != false {
        return Err(unreadable());
    }
    let repository = &reply["data"]["data"]["repository"];
    let pull = &repository["pullRequest"];
    if !pull.is_object() || pull["number"].as_u64() != Some(number as u64) {
        return Err(unreadable());
    }
    let state = pull["state"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(unreadable)?
        .to_owned();
    let head_sha = pull["headRefOid"]
        .as_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let base_repo = &pull["baseRepository"];
    let head_repo = &pull["headRepository"];
    let base_id = base_repo["databaseId"].as_u64().filter(|id| *id > 0);
    let head_id = head_repo["databaseId"].as_u64().filter(|id| *id > 0);
    let base_name = base_repo["nameWithOwner"].as_str();
    let head_name = head_repo["nameWithOwner"].as_str();
    let private = base_repo["isPrivate"]
        .as_bool()
        .or_else(|| repository["isPrivate"].as_bool());
    let valid_sha = head_sha.len() == 40
        && head_sha
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
    let same_repo = base_id.is_some()
        && base_id == head_id
        && base_name.is_some_and(|b| b.eq_ignore_ascii_case(repo))
        && head_name.is_some_and(|h| h.eq_ignore_ascii_case(repo));
    let verified = if state == "OPEN" && same_repo && valid_sha {
        private.map(|private| crate::bot_pulls::source::VerifiedPull {
            repo: base_name.unwrap().to_owned(),
            number: number as u64,
            head_sha: head_sha.clone(),
            repository_id: base_id.unwrap(),
            public: !private,
        })
    } else {
        None
    };
    Ok(PullHead {
        repo: base_name
            .filter(|b| b.eq_ignore_ascii_case(repo))
            .unwrap_or(repo)
            .to_owned(),
        number: number as u64,
        state,
        head_sha,
        verified,
    })
}

fn no_store_json(value: Value) -> Response {
    let mut reply = Json(value).into_response();
    reply.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    reply
}

/// Preview deployment status for a single PR card, using the configured preview provider.
pub async fn pull_preview(
    State(a): State<App>,
    headers: HeaderMap,
    Query(one): Query<One>,
) -> Result<Response, ApiError> {
    let result = tokio::time::timeout(Duration::from_secs(24), async {
        let (directory, repo, owner, name) =
            authorize_single_pull(&a, &one.repo, one.number).await?;
        let head = fetch_pull_head(&a, &directory, &repo, &owner, &name, one.number).await?;
        if head.state != "OPEN" {
            return Ok(json!({
                "repo": head.repo,
                "number": head.number,
                "state": head.state,
                "head_sha": head.head_sha,
                "preview": {"status": "closed"},
            }));
        }
        let Some(verified) = head.verified else {
            return Ok(json!({
                "repo": head.repo,
                "number": head.number,
                "state": head.state,
                "head_sha": head.head_sha,
                "preview": {"status": "disabled"},
            }));
        };
        let (preview, environment) = tokio::time::timeout(
            Duration::from_secs(8),
            crate::bot_pulls::preview::read_with_environment(&a, &headers, &verified),
        )
        .await
        .unwrap_or((crate::bot_pulls::preview::Preview::Unavailable, None));
        if preview != crate::bot_pulls::preview::Preview::Disabled {
            let (rechecked_dir, rechecked_repo, rechecked_owner, rechecked_name) =
                authorize_pull_now(&a, &one.repo, one.number).await?;
            let rechecked = fetch_pull_head(
                &a,
                &rechecked_dir,
                &rechecked_repo,
                &rechecked_owner,
                &rechecked_name,
                one.number,
            )
            .await?;
            if rechecked.state != "OPEN" || rechecked.verified.as_ref() != Some(&verified) {
                return Err(crate::conflict("PR 的提交已更新，请重新查看检查结果"));
            }
        }
        let mut preview_value = json!(preview);
        if let Some(environment) = environment {
            if preview != crate::bot_pulls::preview::Preview::Disabled {
                preview_value["environment"] = json!(environment);
            }
        }
        Ok(json!({
            "repo": verified.repo,
            "number": verified.number,
            "state": "OPEN",
            "head_sha": verified.head_sha,
            "preview": preview_value,
        }))
    })
    .await
    .map_err(|_| {
        ApiError(
            StatusCode::GATEWAY_TIMEOUT,
            "读取 GitHub 检查超时，请刷新重试".into(),
        )
    })??;
    Ok(no_store_json(result))
}

/// Paginated changed files and diffs for a single PR.
pub async fn pull_files(State(a): State<App>, Query(query): Query<PullFilesQuery>) -> ApiResult {
    let page = query.page.unwrap_or(1);
    if !(1..=100).contains(&page) {
        return Err(bad("页码必须在 1 至 100 之间。"));
    }
    let (_, repo, owner, name) = authorize_single_pull(&a, &query.repo, query.number).await?;
    let reply = github_rest(
        &a,
        "GET",
        format!("/repos/{owner}/{name}/pulls/{}/files", query.number),
        BTreeMap::from([
            ("per_page".into(), json!(PULL_FILES_PER_PAGE)),
            ("page".into(), json!(page)),
        ]),
        None,
        "无法读取 PR 的文件变更。",
    )
    .await?;
    let connector_truncated = reply["truncated"] == true;
    let parsed_partial;
    let items: &[Value] = if let Some(arr) = reply["data"].as_array() {
        arr.as_slice()
    } else if connector_truncated {
        parsed_partial = parse_truncated_json_array(reply["data"].as_str().unwrap_or(""));
        parsed_partial.as_slice()
    } else {
        return Err(bad("无法解析 GitHub 返回的文件列表。"));
    };
    let has_more = items.len() >= PULL_FILES_PER_PAGE || connector_truncated;
    let (files, truncated) = project_pull_files(items, connector_truncated);
    Ok(Json(json!({
        "repo": repo,
        "number": query.number,
        "page": page,
        "head_sha": files_head(items),
        "has_more": has_more,
        "truncated": truncated,
        "files": files,
    })))
}

/// The commit these changes end at. GitHub names it only in the link to each file, and the link
/// of a removed file leads to an older commit.
fn files_head(items: &[Value]) -> Option<&str> {
    items
        .iter()
        .filter(|item| {
            matches!(
                item["status"].as_str(),
                Some("added" | "modified" | "renamed")
            )
        })
        .find_map(|item| Some(item["contents_url"].as_str()?.rsplit_once("?ref=")?.1))
}

/// Submit a GitHub PR review (APPROVE, REQUEST_CHANGES, or COMMENT).
pub async fn pull_review(
    State(a): State<App>,
    headers: HeaderMap,
    Json(body): Json<ReviewRequest>,
) -> ApiResult {
    require_team_admin(&a, &headers)?;
    let payload = validate_review(&body)?;
    let (directory, repo, owner, name) = authorize_pull_now(&a, &body.repo, body.number).await?;
    // GitHub refuses to merge a commit that is no longer the head, but takes an approval of it.
    if body.event == "APPROVE" {
        let head = fetch_pull_head(&a, &directory, &repo, &owner, &name, body.number).await?;
        let shown = body.commit_id.as_deref().unwrap_or_default();
        if !head.head_sha.eq_ignore_ascii_case(shown) {
            return Err(crate::conflict("PR 状态已变更，请刷新后重试"));
        }
    }
    let reply = github_rest(
        &a,
        "POST",
        format!("/repos/{owner}/{name}/pulls/{}/reviews", body.number),
        BTreeMap::new(),
        Some(payload),
        "提交 PR 审阅失败。",
    )
    .await?;
    Ok(Json(json!({
        "ok": true,
        "id": reply["data"]["id"],
        "state": reply["data"]["state"],
    })))
}

/// Post a PR issue comment, inline diff comment, or reply to a review comment thread.
pub async fn pull_comment(
    State(a): State<App>,
    headers: HeaderMap,
    Json(body): Json<CommentRequest>,
) -> ApiResult {
    require_team_admin(&a, &headers)?;
    let (path, payload) = validate_comment(&body)?;
    let (_, _, owner, name) = authorize_pull_now(&a, &body.repo, body.number).await?;
    let reply = github_rest(
        &a,
        "POST",
        format!("/repos/{owner}/{name}/{path}"),
        BTreeMap::new(),
        Some(payload),
        "发布 PR 评论失败。",
    )
    .await?;
    Ok(Json(json!({
        "ok": true,
        "id": reply["data"]["id"],
    })))
}

/// Merge a GitHub PR with mandatory `head_sha` TOCTOU protection.
pub async fn pull_merge(
    State(a): State<App>,
    headers: HeaderMap,
    Json(body): Json<MergeRequest>,
) -> ApiResult {
    require_team_admin(&a, &headers)?;
    let payload = validate_merge(&body)?;
    let (_, _, owner, name) = authorize_pull_now(&a, &body.repo, body.number).await?;
    let reply = github_rest(
        &a,
        "PUT",
        format!("/repos/{owner}/{name}/pulls/{}/merge", body.number),
        BTreeMap::new(),
        Some(payload),
        "合并 PR 失败。",
    )
    .await?;
    if reply["data"]["merged"] != true {
        return Err(github_api_error(
            Some(409),
            &reply["data"],
            "GitHub 未确认合并完成。",
        ));
    }
    Ok(Json(json!({
        "ok": true,
        "merged": true,
        "sha": reply["data"]["sha"],
        "message": reply["data"]["message"],
    })))
}

async fn project(
    a: &crate::App,
    headers: &HeaderMap,
    directory: &connectors::GitHubDirectory,
    repo: &str,
    count: usize,
) -> Value {
    let (owner, name) = repo.split_once('/').expect("validated repository name");
    let url = format!("https://github.com/{repo}/pulls");
    let reply = a
        .connectors
        .github_graphql(
            a,
            &[repo],
            json!({
                "query": PULLS,
                "variables": {"owner": owner, "name": name, "count": count},
            }),
            Some(directory),
        )
        .await;
    let status = reply
        .as_ref()
        .map_or(0, |r| r["status"].as_u64().unwrap_or(0));
    if let Ok(reply) = reply {
        if reply["status"] == 200 && reply["truncated"] == false {
            let data = &reply["data"];
            let repository = &data["data"]["repository"];
            if let Some(pulls) = repository["pullRequests"]["nodes"].as_array() {
                let mut updates: Vec<_> =
                    pulls.iter().filter_map(|pull| update(repo, pull)).collect();
                if !updates.is_empty() {
                    let numbers: Vec<_> = updates
                        .iter()
                        .filter_map(|row| row["number"].as_u64())
                        .collect();
                    let mut tracked = tracked_by(a, headers, repo, &numbers);
                    for row in &mut updates {
                        if let Some(bots) = row["number"].as_u64().and_then(|n| tracked.remove(&n))
                        {
                            row["tracked_by"] = Value::Array(bots);
                        }
                    }
                }
                let more = repository["pullRequests"]["pageInfo"]["hasNextPage"] == true;
                let partial = data["errors"]
                    .as_array()
                    .is_some_and(|errors| !errors.is_empty());
                let mut project = json!({
                    "repo": repo, "url": url, "more": more,
                    "private": repository["isPrivate"].as_bool(),
                    "status": if partial { "partial" } else { "ok" },
                });
                project["updates"] = Value::Array(updates);
                return project;
            }
        }
    }
    eprintln!("widget github: pull requests failed ({status})");
    json!({"repo": repo, "url": url, "updates": [], "more": false, "status": "unavailable"})
}

const DIRECTORY_UNREAD: &str = "没能读取 GitHub 仓库，请重试。";

/// Why the repositories could not be read. What is still in English after the mapping says
/// nothing to the owner.
fn directory_error(error: String) -> ApiError {
    let error = connector_error(error);
    if error.1.is_ascii() {
        return bad(DIRECTORY_UNREAD);
    }
    error
}

pub async fn repositories(State(a): State<App>) -> ApiResult {
    let directory = a
        .connectors
        .github_widget_directory(&a)
        .await
        .map_err(directory_error)
        .inspect_err(crate::connector_widgets::failed("github", "repositories"))?;
    if directory.incomplete && directory.names.is_empty() {
        return Err(bad(DIRECTORY_UNREAD));
    }
    let choices = directory
        .names
        .iter()
        .map(|name| json!({"name": name}))
        .collect();
    Ok(Json(Value::Array(choices)))
}

pub async fn get(
    State(a): State<App>,
    headers: HeaderMap,
    Query(selection): Query<Selection>,
) -> ApiResult {
    let selected = names(&selection.repos).ok_or_else(|| bad("请选择 1 至 8 个不同的仓库。"))?;
    let count = selection.count.unwrap_or(MAX_UPDATES);
    if !(1..=MAX_UPDATES).contains(&count) {
        return Err(bad("每个仓库的 PR 数只能是 1 至 100。"));
    }
    let directory = a
        .connectors
        .github_widget_directory(&a)
        .await
        .map_err(directory_error)
        .inspect_err(crate::connector_widgets::failed("github", "repositories"))?;
    let missing = if directory.incomplete {
        "unavailable"
    } else {
        "unauthorized"
    };
    let a = &a;
    let headers = &headers;
    let projects = futures_util::future::join_all(selected.into_iter().map(|selected| {
        let directory = &directory;
        let repo = directory
            .names
            .iter()
            .find(|repo| repo.eq_ignore_ascii_case(selected));
        async move {
            match repo {
                Some(repo) => project(a, headers, directory, repo, count).await,
                None => json!({
                    "repo": selected, "updates": [], "more": false, "status": missing,
                }),
            }
        }
    }))
    .await;
    let mut feed = json!({});
    feed["projects"] = Value::Array(projects);
    Ok(Json(feed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hooks::{PolicyHooks, ServerHooks};

    #[tokio::test]
    async fn a_late_widget_401_only_invalidates_the_connection_that_was_read() {
        use axum::{http::StatusCode, routing, Router};

        for (replace, refreshable) in [(false, false), (true, false), (true, true)] {
            let a = crate::solo_app();
            let hub = a.connectors.clone();
            hub.store
                .update("github", |entry| {
                    entry
                        .fields
                        .insert("access_token".into(), "original".into());
                    entry.fields.insert("expires_at".into(), "0".into());
                    entry.verified_at = Some("verified".into());
                })
                .unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            *hub.test_base.lock().unwrap() =
                Some(format!("http://{}", listener.local_addr().unwrap()));
            let upstream = Router::new()
                .route(
                    "/user/installations",
                    routing::get(|| async {
                        Json(json!({"total_count":1, "installations":[{"id":7}]}))
                    }),
                )
                .route(
                    "/user/installations/7/repositories",
                    routing::get(|| async {
                        Json(json!({"total_count":1, "repositories":[{"full_name":"org/app"}]}))
                    }),
                )
                .route(
                    "/graphql",
                    routing::post(move || async move {
                        if replace {
                            hub.store
                                .update("github", |entry| {
                                    entry
                                        .fields
                                        .insert("access_token".into(), "replacement".into());
                                    if refreshable {
                                        entry
                                            .fields
                                            .insert("refresh_token".into(), "fixture".into());
                                    }
                                })
                                .unwrap();
                        }
                        StatusCode::UNAUTHORIZED
                    }),
                );
            let server =
                tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
            let Json(feed) = get(
                State(a.clone()),
                HeaderMap::new(),
                Query(Selection {
                    repos: "org/app".into(),
                    count: None,
                }),
            )
            .await
            .unwrap();
            server.abort();
            assert_eq!(feed["projects"][0]["status"], "unavailable");
            let saved = a.connectors.store.get("github").unwrap();
            assert_eq!(
                saved.fields["access_token"],
                if replace { "replacement" } else { "original" }
            );
            assert_eq!(saved.fields["expires_at"], "0");
            assert_eq!(saved.verified_at.is_some(), replace);
            assert_eq!(saved.error.is_none(), replace);
        }
    }

    /// A team workbench with its administrator marked in the headers.
    struct Shared;
    impl PolicyHooks for Shared {
        fn caps(&self, _: &App) -> Option<std::sync::Arc<crate::hooks::Caps>> {
            Some(Default::default())
        }

        fn admin(&self, headers: &HeaderMap) -> bool {
            headers.contains_key("x-test-admin")
        }
    }
    impl ServerHooks for Shared {
        fn policy(&self) -> &dyn PolicyHooks {
            self
        }
    }

    /// GitHub may have made a change whose answer its gateway lost, and has made one that it
    /// answered while the team's sign-in was renewed.
    #[tokio::test]
    async fn a_comment_whose_answer_was_lost_is_not_said_to_have_failed() {
        use axum::{http::StatusCode, routing, Router};

        for team in [false, true] {
            let mut a = crate::solo_app();
            let mut headers = HeaderMap::new();
            if team {
                a.hooks = std::sync::Arc::new(Shared);
                a.team_user = Some(crate::hooks::CENTRAL_WORKBENCH.into());
                headers.insert("x-test-admin", "1".parse().unwrap());
            }
            a.connectors
                .store
                .update("github", |entry| {
                    entry.fields.insert("access_token".into(), "fixture".into());
                    entry.fields.insert("expires_at".into(), "0".into());
                    if team {
                        entry.fields.insert("github_team_app".into(), "1".into());
                        entry
                            .fields
                            .insert("github_installation_id".into(), "7".into());
                    }
                })
                .unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            a.connectors
                .oauth_test_base(format!("http://{}", listener.local_addr().unwrap()));
            let renewed = a.clone();
            let upstream = Router::new()
                .route(
                    "/user/installations",
                    routing::get(|| async {
                        Json(json!({"total_count":1, "installations":[{"id":7}]}))
                    }),
                )
                .route(
                    "/user/installations/7/repositories",
                    routing::get(|| async {
                        Json(json!({"total_count":1, "repositories":[{"full_name":"org/app"}]}))
                    }),
                )
                .route(
                    "/repos/org/app/issues/7/comments",
                    routing::post(move || async move {
                        if !team {
                            return (
                                StatusCode::BAD_GATEWAY,
                                Json(json!({"message":"Server Error"})),
                            );
                        }
                        renewed
                            .connectors
                            .store
                            .update("github", |entry| {
                                entry.fields.insert("access_token".into(), "next".into());
                            })
                            .unwrap();
                        (StatusCode::CREATED, Json(json!({"id":1})))
                    }),
                );
            let server =
                tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
            let comment = json!({"repo":"org/app", "number":7, "body":"Looks good"});
            let error = pull_comment(
                State(a),
                headers,
                Json(serde_json::from_value(comment).unwrap()),
            )
            .await
            .unwrap_err();
            server.abort();
            assert!(error.1.contains("可能已经生效"), "{}", error.1);
        }
    }

    #[test]
    fn an_expired_sign_in_is_told_apart_from_a_directory_that_was_not_read() {
        // The client offers to reconnect by this 401.
        let expired = directory_error("GitHub answered HTTP 401".into());
        assert_eq!(expired.0, StatusCode::UNAUTHORIZED);
        let unread = directory_error("GitHub installation list is unavailable".into());
        assert_eq!(unread.1, DIRECTORY_UNREAD);
    }

    #[tokio::test]
    async fn github_widget_picker_and_feed_share_one_live_directory_per_refresh() {
        use std::io::Write;
        use std::sync::{Arc, Mutex};

        for team in [false, true] {
            let mut a = crate::solo_app();
            {
                let c = a.db();
                crate::init_db(&c).unwrap();
                crate::bot_pulls::init(&c).unwrap();
                c.execute("INSERT INTO bots(id,name,provider,project) VALUES('b','Example','claude','/tmp')", []).unwrap();
                crate::bot_pulls::record(&c, "b", "ORG/App1", 42, "", None, None).unwrap();
                crate::bot_pulls::record(&c, "b", "org/app1", 43, "u-private", None, None).unwrap();
            }
            if team {
                a.hooks = Arc::new(Shared);
                a.team_user = Some(crate::hooks::CENTRAL_WORKBENCH.into());
            }
            a.connectors
                .store
                .update("github", |entry| {
                    entry.fields.insert("access_token".into(), "fixture".into());
                    entry.fields.insert("expires_at".into(), "0".into());
                    if team {
                        entry.fields.insert("github_team_app".into(), "1".into());
                        entry
                            .fields
                            .insert("github_installation_id".into(), "7".into());
                    }
                })
                .unwrap();
            let calls = Arc::new(Mutex::new(Vec::new()));
            let upstream = axum::Router::new().fallback({
                let calls = calls.clone();
                move |req: axum::extract::Request| {
                    let calls = calls.clone();
                    async move {
                        let path = req.uri().path();
                        let mut paths = calls.lock().unwrap();
                        let repeated = paths.iter().any(|p| p == path);
                        paths.push(path.to_owned());
                        let data = match path {
                            "/user/installations" => json!({"total_count":1,"installations":[{"id":7}]}),
                            "/user/installations/7/repositories" if repeated => json!({"total_count":0,"repositories":[]}),
                            "/user/installations/7/repositories" => json!({
                                "total_count":8,
                                "repositories":(1..=8).map(|n| json!({"full_name":format!("org/app{n}")})).collect::<Vec<_>>()
                            }),
                            "/graphql" => json!({"data":{"repository":{"isPrivate":true,"pullRequests":{
                                "nodes":(1..=100).map(|n| json!({"number":n,"title":"Test","state":"OPEN","updatedAt":"2026-01-01T00:00:00Z"})).collect::<Vec<_>>()
                            }}}}),
                            _ => panic!("unexpected route {path}"),
                        };
                        if path.ends_with("/repositories") && !repeated {
                            assert_eq!(req.headers()[header::ACCEPT_ENCODING], "gzip");
                            let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
                            gz.write_all(data.to_string().as_bytes()).unwrap();
                            return ([(header::CONTENT_ENCODING, "gzip")], gz.finish().unwrap()).into_response();
                        }
                        Json(data).into_response()
                    }
                }
            });
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            *a.connectors.test_base.lock().unwrap() =
                Some(format!("http://{}", listener.local_addr().unwrap()));
            let server =
                tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
            let selected = (1..=8)
                .map(|n| format!("org/app{n}"))
                .collect::<Vec<_>>()
                .join(",");
            let (picker, feed) = tokio::join!(
                repositories(State(a.clone())),
                get(
                    State(a.clone()),
                    HeaderMap::new(),
                    Query(Selection {
                        repos: selected,
                        count: None
                    })
                ),
            );
            assert_eq!(picker.unwrap().0.as_array().unwrap().len(), 8);
            let Json(feed) = feed.unwrap();
            let projects = feed["projects"].as_array().unwrap();
            assert_eq!(projects.len(), 8);
            assert!(projects
                .iter()
                .all(|p| p["updates"].as_array().unwrap().len() == 100));
            assert_eq!(projects[0]["updates"][41]["tracked_by"][0]["bot_id"], "b");
            assert_eq!(projects[0]["updates"][42]["tracked_by"].is_null(), team);
            assert!(projects[1]["updates"][41]["tracked_by"].is_null());
            let paths = calls.lock().unwrap().clone();
            let directories = paths
                .iter()
                .filter(|p| p.ends_with("/repositories"))
                .count();
            let installs = paths.iter().filter(|p| *p == "/user/installations").count();
            assert_eq!(paths.iter().filter(|p| *p == "/graphql").count(), 8);
            assert_eq!(directories, 1);
            assert_eq!(installs, usize::from(!team));
            // A revocation on GitHub takes effect on the next read without changing tokens.
            let Json(revoked) = get(
                State(a),
                HeaderMap::new(),
                Query(Selection {
                    repos: "org/app1".into(),
                    count: None,
                }),
            )
            .await
            .unwrap();
            assert_eq!(revoked["projects"][0]["status"], "unauthorized");
            assert_eq!(
                calls
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|p| *p == "/graphql")
                    .count(),
                8
            );
            server.abort();
        }
    }

    #[test]
    fn bounded_selection_cannot_address_any_other_github_path() {
        assert_eq!(names("org/demo,a/b.c"), Some(vec!["org/demo", "a/b.c"]));
        assert_eq!(
            names("a/r1,a/r2,a/r3,a/r4,a/r5,a/r6,a/r7,a/r8").map(|v| v.len()),
            Some(8)
        );
        for invalid in [
            "a/b,A/B",
            "",
            "org/%2f",
            "org/..",
            "a/b/c",
            "a/r1,a/r2,a/r3,a/r4,a/r5,a/r6,a/r7,a/r8,a/r9",
        ] {
            assert_eq!(names(invalid), None, "{invalid}");
        }
        assert_eq!(validate_single_pull("org/demo", 12).unwrap(), "org/demo");
        for (repo, number) in [("org/demo", 0), ("org/..", 12), ("a/b,c/d", 9)] {
            assert!(
                validate_single_pull(repo, number).is_err(),
                "{repo} {number}"
            );
        }
    }

    #[test]
    fn brief_keeps_current_checks() {
        let pull = json!({
            "number": 17, "title": "Retain the original PR title", "updatedAt": "2026-11-01T12:00:00Z",
            "state": "OPEN", "isDraft": false, "author": {"login": "octocat"},
            "statusCheckRollup": {"state": "FAILURE"},
            "reviewDecision": "CHANGES_REQUESTED", "mergeable": "CONFLICTING",
            "url": "https://example.invalid/",
        });
        let brief = update("org/demo", &pull).unwrap();
        assert_eq!(brief["url"], "https://github.com/org/demo/pull/17");
        assert_eq!(brief["author"], "octocat");
        assert_eq!(
            brief["labels"],
            json!([
                {"label": "开放中"}, {"label": "检查失败"}, {"label": "要求修改"}, {"label": "有合并冲突"},
            ])
        );
    }

    #[test]
    fn a_card_gets_the_whole_pr_with_long_words_cut() {
        let long = "字".repeat(MAX_WORDS + 5);
        let pull = json!({
            "number": 17, "title": "标题", "updatedAt": "2026-11-01T12:00:00Z",
            "state": "MERGED", "isDraft": false, "author": {"login": "octo"},
            "baseRefName": "main", "headRefName": "fix", "additions": 3, "deletions": 1,
            "changedFiles": 2, "body": long,
            "comments": {"totalCount": 12, "nodes": [
                {"author": {"login": "bot"}, "createdAt": "2026-11-01T13:00:00Z", "body": long},
            ]},
        });
        let card = detail("org/demo", &pull, Some(true)).unwrap();
        assert_eq!(card["labels"][0]["label"], "已合并");
        assert_eq!(card["url"], "https://github.com/org/demo/pull/17");
        for key in [
            "author",
            "base",
            "head",
            "additions",
            "deletions",
            "files",
            "private",
        ] {
            assert!(!card[key].is_null(), "{key}");
        }
        assert_eq!(card["body"].as_str().unwrap().chars().count(), MAX_WORDS);
        let said = &card["comments"][0];
        assert_eq!(said["author"], "bot");
        assert_eq!(said["body"].as_str().unwrap().chars().count(), MAX_WORDS);
        assert_eq!(card["more_comments"], true);
        // No such PR: GitHub answers null.
        assert!(detail("org/demo", &Value::Null, None).is_none());
    }

    #[test]
    fn faces_come_from_githubs_avatar_host_only_and_once_each() {
        let face = "https://avatars.githubusercontent.com/u/1?s=64&v=4";
        let actor = |login: &str, address: &str| json!({"login": login, "avatarUrl": address});
        let pull = json!({
            "author": actor("octo", face),
            "comments": {"nodes": [
                {"author": actor("octo", face)},
                {"author": actor("lan", "https://192.168.1.1/a.png")},
                {"author": actor("plain", "http://avatars.githubusercontent.com/u/2")},
                {"author": actor("near", "https://avatars.githubusercontent.com.example.com/u/3")},
                {"author": null},
            ]},
        });
        let wanted = faces_wanted(&pull);
        assert_eq!(wanted.len(), 1);
        assert_eq!(wanted["octo"], face);
    }

    #[test]
    fn detail_projects_head_sha_reviews_threads_and_checks() {
        let long = "文".repeat(MAX_WORDS + 10);
        let pull = json!({
            "number": 42,
            "title": "Add PR review workbench",
            "updatedAt": "2026-12-01T10:00:00Z",
            "state": "OPEN",
            "isDraft": false,
            "headRefOid": "0123456789abcdef0123456789abcdef01234567",
            "author": {"login": "alice", "avatarUrl": "https://avatars.githubusercontent.com/u/1"},
            "baseRefName": "main",
            "headRefName": "feat/review",
            "additions": 100,
            "deletions": 20,
            "changedFiles": 4,
            "body": "PR description",
            "comments": {"totalCount": 0, "nodes": []},
            "reviews": {"nodes": [
                {
                    "databaseId": 101,
                    "author": {"login": "bob", "avatarUrl": "https://avatars.githubusercontent.com/u/2"},
                    "state": "APPROVED",
                    "body": "",
                    "submittedAt": "2026-12-01T11:00:00Z"
                },
                {
                    "databaseId": 102,
                    "author": {"login": "carol", "avatarUrl": "https://avatars.githubusercontent.com/u/3"},
                    "state": "COMMENTED",
                    "body": "   "
                },
                {
                    "databaseId": 103,
                    "author": {"login": "dave", "avatarUrl": "https://avatars.githubusercontent.com/u/4"},
                    "state": "CHANGES_REQUESTED",
                    "body": long,
                    "submittedAt": "2026-12-01T12:00:00Z"
                }
            ]},
            "reviewThreads": {"nodes": [
                {
                    "id": "PRRT_1",
                    "isResolved": false,
                    "isOutdated": true,
                    "path": "src/lib.rs",
                    "line": null,
                    "originalLine": 55,
                    "diffSide": "RIGHT",
                    "comments": {"nodes": [
                        {
                            "databaseId": 501,
                            "author": {"login": "eve", "avatarUrl": "https://avatars.githubusercontent.com/u/5"},
                            "body": long,
                            "createdAt": "2026-12-01T12:10:00Z",
                            "path": "src/lib.rs",
                            "line": 55
                        }
                    ]}
                }
            ]},
            "statusCheckRollup": {
                "state": "FAILURE",
                "contexts": {"nodes": [
                    {
                        "__typename": "CheckRun",
                        "name": "cargo test",
                        "status": "COMPLETED",
                        "conclusion": "SUCCESS",
                        "detailsUrl": "https://github.com/org/demo/actions/runs/1"
                    },
                    {
                        "__typename": "CheckRun",
                        "name": "clippy",
                        "status": "COMPLETED",
                        "conclusion": "FAILURE",
                        "detailsUrl": "javascript:alert(1)"
                    },
                    {
                        "__typename": "CheckRun",
                        "name": "deploy",
                        "status": "IN_PROGRESS",
                        "conclusion": null,
                        "detailsUrl": "https://ci.example.com/job/2"
                    },
                    {
                        "__typename": "CheckRun",
                        "name": "optional",
                        "status": "COMPLETED",
                        "conclusion": "SKIPPED"
                    },
                    {
                        "__typename": "StatusContext",
                        "context": "vercel/preview",
                        "state": "SUCCESS",
                        "targetUrl": "https://vercel.com/demo/1"
                    },
                    {
                        "__typename": "StatusContext",
                        "context": "legacy/ci",
                        "state": "ERROR",
                        "targetUrl": "http://insecure.example.com"
                    }
                ]}
            }
        });

        let card = detail("org/demo", &pull, Some(false)).unwrap();
        assert_eq!(card["head_sha"], "0123456789abcdef0123456789abcdef01234567");

        // Empty COMMENTED stub is skipped; APPROVED and CHANGES_REQUESTED are kept and bounded.
        let reviews = card["reviews"].as_array().unwrap();
        assert_eq!(reviews.len(), 2);
        assert_eq!(reviews[0]["id"], 101);
        assert_eq!(reviews[0]["author"], "bob");
        assert_eq!(reviews[0]["state"], "APPROVED");
        assert_eq!(reviews[1]["id"], 103);
        assert_eq!(reviews[1]["state"], "CHANGES_REQUESTED");
        assert_eq!(
            reviews[1]["body"].as_str().unwrap().chars().count(),
            MAX_WORDS
        );

        let threads = card["review_threads"].as_array().unwrap();
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0]["id"], "PRRT_1");
        assert_eq!(threads[0]["resolved"], false);
        assert_eq!(threads[0]["outdated"], true);
        assert_eq!(threads[0]["path"], "src/lib.rs");
        assert_eq!(threads[0]["line"], 55);
        assert_eq!(threads[0]["side"], "RIGHT");
        assert_eq!(threads[0]["comments"][0]["id"], 501);
        assert_eq!(threads[0]["comments"][0]["author"], "eve");
        assert_eq!(
            threads[0]["comments"][0]["body"]
                .as_str()
                .unwrap()
                .chars()
                .count(),
            MAX_WORDS
        );

        let checks = card["checks"].as_array().unwrap();
        assert_eq!(checks.len(), 6);
        assert_eq!(
            checks[0],
            json!({"name": "cargo test", "status": "passed", "url": "https://github.com/org/demo/actions/runs/1"})
        );
        assert_eq!(checks[1], json!({"name": "clippy", "status": "failed"}));
        assert_eq!(
            checks[2],
            json!({"name": "deploy", "status": "running", "url": "https://ci.example.com/job/2"})
        );
        assert_eq!(checks[3], json!({"name": "optional", "status": "skipped"}));
        assert_eq!(
            checks[4],
            json!({"name": "vercel/preview", "status": "passed", "url": "https://vercel.com/demo/1"})
        );
        assert_eq!(checks[5], json!({"name": "legacy/ci", "status": "failed"}));

        let faces = faces_wanted(&pull);
        assert!(faces.contains_key("alice"));
        assert!(faces.contains_key("bob"));
        assert!(faces.contains_key("dave"));
        assert!(faces.contains_key("eve"));
    }

    #[test]
    fn faces_wanted_caps_unique_avatars_at_max_faces() {
        let reviews: Vec<_> = (0..35)
            .map(|i| {
                json!({
                    "author": {
                        "login": format!("user-{i:02}"),
                        "avatarUrl": format!("https://avatars.githubusercontent.com/u/{i}")
                    }
                })
            })
            .collect();
        let pull = json!({
            "author": {"login": "owner", "avatarUrl": "https://avatars.githubusercontent.com/u/999"},
            "reviews": {"nodes": reviews},
        });
        let faces = faces_wanted(&pull);
        assert_eq!(faces.len(), MAX_FACES);
        assert!(faces.contains_key("owner"));
    }

    #[test]
    fn pull_files_projection_clips_large_patches_and_recovers_truncated_array() {
        let huge = "+".repeat(MAX_PATCH_BYTES + 100);
        let items = vec![
            json!({
                "filename": "src/new.rs",
                "previous_filename": "src/old.rs",
                "status": "renamed",
                "additions": 2,
                "deletions": 1,
                "patch": huge,
            }),
            json!({
                "filename": "assets/logo.png",
                "status": "added",
                "additions": 0,
                "deletions": 0,
            }),
        ];
        let (files, truncated) = project_pull_files(&items, false);
        assert!(truncated);
        assert_eq!(files.len(), 2);
        assert_eq!(files[0]["path"], "src/new.rs");
        assert_eq!(files[0]["previous_path"], "src/old.rs");
        assert_eq!(files[0]["binary"], false);
        assert_eq!(files[0]["patch"].as_str().unwrap().len(), MAX_PATCH_BYTES);
        assert_eq!(files[1]["path"], "assets/logo.png");
        assert_eq!(files[1]["binary"], true);
        assert!(files[1].get("patch").is_none());

        let partial = r#"[{"filename":"a.rs","status":"modified","additions":1,"deletions":0,"patch":"@@ -1 +1 @@\n+{a}"},{"filename":"b.rs","patch":"cut off"#;
        let recovered = parse_truncated_json_array(partial);
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0]["filename"], "a.rs");
    }

    #[test]
    fn review_request_validation_enforces_strict_fields() {
        let valid: ReviewRequest = serde_json::from_value(json!({
            "repo": "org/demo",
            "number": 12,
            "event": "APPROVE",
            "commit_id": "abcdef1",
            "body": "LGTM"
        }))
        .unwrap();
        let payload = validate_review(&valid).unwrap();
        assert_eq!(payload["event"], "APPROVE");
        assert_eq!(payload["commit_id"], "abcdef1");

        // Unknown field rejected by deny_unknown_fields.
        assert!(serde_json::from_value::<ReviewRequest>(json!({
            "repo": "org/demo",
            "number": 12,
            "event": "APPROVE",
            "extra": true
        }))
        .is_err());

        for bad_req in [
            json!({"repo": "org/demo", "number": 12, "event": "PENDING"}),
            json!({"repo": "org/demo", "number": 12, "event": "approve"}),
            json!({"repo": "org/demo", "number": 12, "event": "APPROVE", "commit_id": "not-a-sha"}),
            json!({"repo": "org/demo", "number": 12, "event": "REQUEST_CHANGES", "body": "   "}),
            json!({"repo": "org/demo", "number": 12, "event": "COMMENT"}),
        ] {
            let req: ReviewRequest = serde_json::from_value(bad_req.clone()).unwrap();
            assert!(validate_review(&req).is_err(), "{bad_req}");
        }
    }

    #[test]
    fn comment_request_validation_routes_reply_inline_and_issue() {
        let reply_req: CommentRequest = serde_json::from_value(json!({
            "repo": "org/demo",
            "number": 9,
            "body": "Fixed!",
            "in_reply_to": 777
        }))
        .unwrap();
        assert_eq!(
            validate_comment(&reply_req).unwrap(),
            (
                "pulls/9/comments/777/replies".to_owned(),
                json!({"body": "Fixed!"})
            )
        );

        let inline_req: CommentRequest = serde_json::from_value(json!({
            "repo": "org/demo",
            "number": 9,
            "body": "Nit",
            "commit_id": "0123456789abcdef",
            "path": "src/main.rs",
            "line": 42
        }))
        .unwrap();
        assert_eq!(
            validate_comment(&inline_req).unwrap(),
            (
                "pulls/9/comments".to_owned(),
                json!({
                    "body": "Nit",
                    "commit_id": "0123456789abcdef",
                    "path": "src/main.rs",
                    "line": 42,
                    "side": "RIGHT",
                })
            )
        );

        let issue_req: CommentRequest = serde_json::from_value(json!({
            "repo": "org/demo",
            "number": 9,
            "body": "Looks good overall"
        }))
        .unwrap();
        assert_eq!(
            validate_comment(&issue_req).unwrap(),
            (
                "issues/9/comments".to_owned(),
                json!({"body": "Looks good overall"})
            )
        );

        for bad_req in [
            json!({"repo": "org/demo", "number": 9, "body": "   "}),
            json!({"repo": "org/demo", "number": 9, "body": "ok", "in_reply_to": 0}),
            json!({"repo": "org/demo", "number": 9, "body": "ok", "path": "src/a.rs", "line": 10}),
            json!({"repo": "org/demo", "number": 9, "body": "ok", "commit_id": "zzzzzzz", "path": "src/a.rs", "line": 10}),
            json!({"repo": "org/demo", "number": 9, "body": "ok", "commit_id": "abcdef1", "path": "../etc/passwd", "line": 10}),
            json!({"repo": "org/demo", "number": 9, "body": "ok", "commit_id": "abcdef1", "path": "src/a.rs", "line": 10, "side": "UP"}),
        ] {
            let req: CommentRequest = serde_json::from_value(bad_req.clone()).unwrap();
            assert!(validate_comment(&req).is_err(), "{bad_req}");
        }
    }

    #[test]
    fn merge_request_validation_enforces_head_sha_and_method() {
        let default_req: MergeRequest = serde_json::from_value(json!({
            "repo": "org/demo",
            "number": 5,
            "head_sha": "0123456789abcdef0123456789abcdef01234567"
        }))
        .unwrap();
        let payload = validate_merge(&default_req).unwrap();
        assert_eq!(payload["merge_method"], "squash");
        assert_eq!(payload["sha"], "0123456789abcdef0123456789abcdef01234567");

        let rebase: MergeRequest = serde_json::from_value(json!({
            "repo": "org/demo",
            "number": 5,
            "head_sha": "abcdef1",
            "method": "rebase"
        }))
        .unwrap();
        let payload = validate_merge(&rebase).unwrap();
        assert_eq!(payload["merge_method"], "rebase");

        for bad_req in [
            json!({"repo": "org/demo", "number": 5, "head_sha": "abc"}),
            json!({"repo": "org/demo", "number": 5, "head_sha": "ghijklm"}),
            json!({"repo": "org/demo", "number": 5, "head_sha": "abcdef1", "method": "fast-forward"}),
        ] {
            let req: MergeRequest = serde_json::from_value(bad_req.clone()).unwrap();
            assert!(validate_merge(&req).is_err(), "{bad_req}");
        }
    }

    #[tokio::test]
    async fn pull_preview_handles_ready_pending_failed_closed_fork_and_toctou() {
        use axum::{
            body::{to_bytes, Body},
            extract::OriginalUri,
            http::{header, Request, StatusCode},
            routing::{get, post},
            Router,
        };
        use std::sync::{
            atomic::{AtomicU8, AtomicUsize, Ordering},
            Arc,
        };
        use tower::ServiceExt;

        const SHA: &str = "a1b2c3d4554fc1fa21bcbc4efae3c782a70d2b9d";
        const OLD: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        const LINK: &str = "https://a1b2c3d4.app.pages.dev/";

        #[derive(Clone, Copy)]
        #[repr(u8)]
        enum Case {
            Ready,
            Pending,
            Failed,
            Closed,
            Merged,
            Fork,
            HeadChanged,
        }

        let a = crate::solo_app();
        crate::init_db(&a.db()).unwrap();
        a.connectors
            .store
            .update("github", |entry| {
                entry.fields.insert("access_token".into(), "fixture".into());
                entry.fields.insert("expires_at".into(), "0".into());
            })
            .unwrap();

        let case = Arc::new(AtomicU8::new(Case::Ready as u8));
        let graphql_calls = Arc::new(AtomicUsize::new(0));
        let deployment_reads = Arc::new(AtomicUsize::new(0));

        let upstream = Router::new()
            .route(
                "/graphql",
                post({
                    let case = case.clone();
                    let graphql_calls = graphql_calls.clone();
                    move || {
                        let case = case.clone();
                        let graphql_calls = graphql_calls.clone();
                        async move {
                            let mode = case.load(Ordering::SeqCst);
                            let read = graphql_calls.fetch_add(1, Ordering::SeqCst);
                            let state = if mode == Case::Closed as u8 {
                                "CLOSED"
                            } else if mode == Case::Merged as u8 {
                                "MERGED"
                            } else {
                                "OPEN"
                            };
                            let sha = if mode == Case::HeadChanged as u8 && read > 0 {
                                OLD
                            } else {
                                SHA
                            };
                            let (head_id, head_name) = if mode == Case::Fork as u8 {
                                (999, "forker/demo")
                            } else {
                                (42, "org/demo")
                            };
                            Json(json!({
                                "data": {
                                    "repository": {
                                        "isPrivate": true,
                                        "pullRequest": {
                                            "number": 12,
                                            "state": state,
                                            "headRefOid": sha,
                                            "baseRepository": {
                                                "databaseId": 42,
                                                "nameWithOwner": "org/demo",
                                                "isPrivate": true,
                                            },
                                            "headRepository": {
                                                "databaseId": head_id,
                                                "nameWithOwner": head_name,
                                            },
                                        }
                                    }
                                }
                            }))
                        }
                    }
                }),
            )
            .route(
                "/{*path}",
                get({
                    let case = case.clone();
                    let deployment_reads = deployment_reads.clone();
                    move |OriginalUri(uri): OriginalUri| {
                        let mode = case.load(Ordering::SeqCst);
                        let deployment_reads = deployment_reads.clone();
                        async move {
                            let body = match uri.path() {
                                "/user/installations" => json!({
                                    "total_count": 1,
                                    "installations": [{"id": 6}],
                                }),
                                "/user/installations/6/repositories" => json!({
                                    "total_count": 1,
                                    "repositories": [{"full_name": "org/demo"}],
                                }),
                                "/repos/org/demo" => json!({"full_name": "org/demo", "id": 42}),
                                "/repos/org/demo/deployments" => {
                                    deployment_reads.fetch_add(1, Ordering::SeqCst);
                                    if mode == Case::Pending as u8 {
                                        json!([])
                                    } else {
                                        json!([{
                                            "id": 11,
                                            "environment": "preview",
                                            "sha": SHA,
                                            "production_environment": false,
                                            "creator": {"id": 350, "type": "Bot"},
                                        }])
                                    }
                                }
                                "/repos/org/demo/deployments/11/statuses" => {
                                    let st = if mode == Case::Failed as u8 {
                                        "failure"
                                    } else {
                                        "success"
                                    };
                                    json!([{
                                        "id": 12,
                                        "created_at": "2026-12-04T10:00:00Z",
                                        "environment": "preview",
                                        "state": st,
                                        "environment_url": LINK,
                                        "creator": {"id": 350, "type": "Bot"},
                                    }])
                                }
                                _ => return StatusCode::NOT_FOUND.into_response(),
                            };
                            Json(body).into_response()
                        }
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        a.connectors
            .oauth_test_base(format!("http://{}", listener.local_addr().unwrap()));
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });

        let csrf = a.csrf.clone();
        let service = crate::router(a);
        let put_req = Request::builder()
            .method("PUT")
            .uri("/api/developer/preview-provider")
            .header(header::HOST, format!("localhost:{}", crate::port()))
            .header("x-csrf-token", &csrf)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({
                    "repo": "org/demo",
                    "environment": "preview",
                    "host": "app.pages.dev",
                    "creator_id": 350,
                    "allow_private": true,
                })
                .to_string(),
            ))
            .unwrap();
        let put_reply = service.clone().oneshot(put_req).await.unwrap();
        assert_eq!(put_reply.status(), StatusCode::OK);

        let fetch = || {
            let service = service.clone();
            async move {
                let req = Request::builder()
                    .uri("/api/project-updates/pull/preview?repo=org/demo&number=12")
                    .header(header::HOST, format!("localhost:{}", crate::port()))
                    .body(Body::empty())
                    .unwrap();
                let reply = service.oneshot(req).await.unwrap();
                let status = reply.status();
                let cache = reply
                    .headers()
                    .get(header::CACHE_CONTROL)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned);
                let raw = to_bytes(reply.into_body(), 32768).await.unwrap();
                let json: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
                (status, cache, json)
            }
        };

        for (mode, expected_status, expected_preview, expected_deployments) in [
            (Case::Ready, StatusCode::OK, Some("ready"), 1),
            (Case::Pending, StatusCode::OK, Some("pending"), 1),
            (Case::Failed, StatusCode::OK, Some("failed"), 1),
            (Case::Closed, StatusCode::OK, Some("closed"), 0),
            (Case::Merged, StatusCode::OK, Some("closed"), 0),
            (Case::Fork, StatusCode::OK, Some("disabled"), 0),
            (Case::HeadChanged, StatusCode::CONFLICT, None, 1),
        ] {
            case.store(mode as u8, Ordering::SeqCst);
            graphql_calls.store(0, Ordering::SeqCst);
            deployment_reads.store(0, Ordering::SeqCst);
            let (status, cache, body) = fetch().await;
            assert_eq!(status, expected_status, "{body}");
            assert_eq!(
                deployment_reads.load(Ordering::SeqCst),
                expected_deployments,
                "{body}"
            );
            assert_eq!(
                body["preview"]["status"].as_str(),
                expected_preview,
                "{body}"
            );
            if expected_status == StatusCode::OK {
                assert_eq!(cache.as_deref(), Some("no-store"));
            }
            if matches!(mode, Case::Ready) {
                assert_eq!(body["repo"], "org/demo");
                assert_eq!(body["number"], 12);
                assert_eq!(body["state"], "OPEN");
                assert_eq!(body["head_sha"], SHA);
                assert_eq!(body["preview"]["url"], LINK);
                assert_eq!(body["preview"]["environment"], "preview");
            } else {
                assert!(body["preview"].get("url").is_none(), "{body}");
                assert!(!body.to_string().contains(LINK), "{body}");
            }
            if matches!(mode, Case::Closed) {
                assert_eq!(body["state"], "CLOSED");
            } else if matches!(mode, Case::Merged) {
                assert_eq!(body["state"], "MERGED");
            }
        }
        server.abort();
    }

    #[tokio::test]
    async fn avatar_cache_reuses_fetched_faces_and_refreshes_on_new_url() {
        use axum::{routing::get, Router};
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };

        let hits = Arc::new(AtomicUsize::new(0));
        let upstream = Router::new().route(
            "/u/{id}",
            get({
                let hits = hits.clone();
                move |axum::extract::Path(id): axum::extract::Path<String>| {
                    let hits = hits.clone();
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        format!("png-{id}")
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });

        let a = crate::solo_app();
        let client = crate::http_client::no_redirect();
        let wanted = BTreeMap::from([
            ("alice".to_owned(), format!("{base}/u/1")),
            ("bob".to_owned(), format!("{base}/u/2")),
        ]);
        let first = fetch_avatars(&a.connectors, client, wanted.clone()).await;
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        let second = fetch_avatars(&a.connectors, client, wanted).await;
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        assert_eq!(first, second);

        // Changing the avatar URL triggers a fetch only for the changed URL.
        let updated = BTreeMap::from([
            ("alice".to_owned(), format!("{base}/u/1")),
            ("bob".to_owned(), format!("{base}/u/2?v=5")),
        ]);
        let third = fetch_avatars(&a.connectors, client, updated).await;
        assert_eq!(hits.load(Ordering::SeqCst), 3);
        assert_eq!(third["alice"], first["alice"]);
        assert!(third["bob"].is_string());

        server.abort();
    }

    #[tokio::test]
    async fn concurrent_pull_and_pull_files_share_one_directory_crawl() {
        use axum::{extract::Request, Router};
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };

        let dir_calls = Arc::new(AtomicUsize::new(0));
        let upstream = Router::new().fallback({
            let dir_calls = dir_calls.clone();
            move |req: Request| {
                let dir_calls = dir_calls.clone();
                async move {
                    match req.uri().path() {
                        "/user/installations" => {
                            Json(json!({"total_count": 1, "installations": [{"id": 7}]}))
                                .into_response()
                        }
                        "/user/installations/7/repositories" => {
                            dir_calls.fetch_add(1, Ordering::SeqCst);
                            tokio::time::sleep(Duration::from_millis(25)).await;
                            Json(json!({
                                "total_count": 1,
                                "repositories": [{"full_name": "org/demo"}]
                            }))
                            .into_response()
                        }
                        "/graphql" => Json(json!({
                            "data": {
                                "repository": {
                                    "isPrivate": true,
                                    "pullRequest": {
                                        "number": 5,
                                        "title": "Fast PR",
                                        "body": "",
                                        "state": "OPEN",
                                        "isDraft": false,
                                        "updatedAt": "2026-12-01T00:00:00Z",
                                        "headRefOid": "a1b2c3d4554fc1fa21bcbc4efae3c782a70d2b9d",
                                        "additions": 1,
                                        "deletions": 0,
                                        "changedFiles": 1,
                                        "author": {"login": "alice"},
                                        "labels": {"nodes": []},
                                        "comments": {"nodes": []},
                                        "reviews": {"nodes": []},
                                        "reviewThreads": {"nodes": []}
                                    }
                                }
                            }
                        }))
                        .into_response(),
                        // GitHub links a removed file where it still was, before the head.
                        "/repos/org/demo/pulls/5/files" => Json(json!([
                            {"filename": "OLD.md", "status": "removed", "additions": 0, "deletions": 1,
                                "contents_url": "https://api.github.com/repos/org/demo/contents/OLD.md?ref=0000000000000000000000000000000000000001"},
                            {"filename": "README.md", "previous_filename": "READ.md", "status": "renamed", "additions": 1, "deletions": 0,
                                "contents_url": "https://api.github.com/repos/org/demo/contents/README.md?ref=a1b2c3d4554fc1fa21bcbc4efae3c782a70d2b9d"}
                        ]))
                        .into_response(),
                        other => panic!("unexpected route {other}"),
                    }
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a = crate::solo_app();
        crate::init_db(&a.db()).unwrap();
        crate::bot_pulls::init(&a.db()).unwrap();
        a.connectors
            .store
            .update("github", |entry| {
                entry.fields.insert("access_token".into(), "fixture".into());
                entry.fields.insert("expires_at".into(), "0".into());
            })
            .unwrap();
        *a.connectors.test_base.lock().unwrap() =
            Some(format!("http://{}", listener.local_addr().unwrap()));
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });

        let (card, files) = tokio::join!(
            pull(
                State(a.clone()),
                HeaderMap::new(),
                Query(One {
                    repo: "org/demo".into(),
                    number: 5,
                }),
            ),
            pull_files(
                State(a.clone()),
                Query(PullFilesQuery {
                    repo: "org/demo".into(),
                    number: 5,
                    page: Some(1),
                }),
            ),
        );
        let (card, files) = (card.unwrap().0, files.unwrap().0);
        assert_eq!(card["number"], 5);
        assert_eq!(files["files"].as_array().unwrap().len(), 2);
        // The commit the changes end at, for the card to approve and merge as.
        assert_eq!(files["head_sha"], card["head_sha"]);
        assert_eq!(dir_calls.load(Ordering::SeqCst), 1);

        server.abort();
    }

    /// GitHub takes an approval of a commit that is no longer the head. The person approved the
    /// changes they were shown, not the ones pushed since.
    #[tokio::test]
    async fn an_approval_is_refused_once_its_commit_is_not_the_head() {
        use axum::{extract::Request, Router};
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };

        const HEAD: &str = "a1b2c3d4554fc1fa21bcbc4efae3c782a70d2b9d";
        const OLDER: &str = "0000000000000000000000000000000000000001";
        let posted = Arc::new(AtomicUsize::new(0));
        let upstream = Router::new().fallback({
            let posted = posted.clone();
            move |req: Request| {
                let posted = posted.clone();
                async move {
                    match req.uri().path() {
                        "/user/installations" => {
                            Json(json!({"total_count": 1, "installations": [{"id": 7}]}))
                        }
                        "/user/installations/7/repositories" => Json(json!({
                            "total_count": 1,
                            "repositories": [{"full_name": "org/demo"}]
                        })),
                        "/graphql" => Json(json!({"data": {"repository": {
                            "isPrivate": true,
                            "pullRequest": {"number": 5, "state": "OPEN", "headRefOid": HEAD}
                        }}})),
                        "/repos/org/demo/pulls/5/reviews" => {
                            posted.fetch_add(1, Ordering::SeqCst);
                            Json(json!({"id": 1}))
                        }
                        other => panic!("unexpected route {other}"),
                    }
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a = crate::solo_app();
        a.connectors
            .store
            .update("github", |entry| {
                entry.fields.insert("access_token".into(), "fixture".into());
                entry.fields.insert("expires_at".into(), "0".into());
            })
            .unwrap();
        *a.connectors.test_base.lock().unwrap() =
            Some(format!("http://{}", listener.local_addr().unwrap()));
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });

        for (event, commit, allowed) in [
            ("APPROVE", Some(HEAD), true),
            ("APPROVE", Some(OLDER), false),
            ("APPROVE", None, false),
            ("REQUEST_CHANGES", Some(OLDER), true),
        ] {
            posted.store(0, Ordering::SeqCst);
            let body = serde_json::from_value(json!({
                "repo": "org/demo", "number": 5, "event": event, "body": "Read it",
                "commit_id": commit,
            }))
            .unwrap();
            let answer = pull_review(State(a.clone()), HeaderMap::new(), Json(body)).await;
            assert_eq!(
                answer.map(|_| ()).map_err(|error| error.0),
                if allowed {
                    Ok(())
                } else {
                    Err(StatusCode::CONFLICT)
                },
                "{event} {commit:?}"
            );
            assert_eq!(posted.load(Ordering::SeqCst), usize::from(allowed));
        }
        server.abort();
    }

    /// Access taken away while a read is still listing the repositories: a merge asked for
    /// after that looks for itself.
    #[tokio::test]
    async fn a_merge_is_not_allowed_by_a_directory_read_that_began_earlier() {
        use axum::{extract::Request, Router};
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };

        let listed = Arc::new(AtomicUsize::new(0));
        let merged = Arc::new(AtomicUsize::new(0));
        let upstream = Router::new().fallback({
            let (listed, merged) = (listed.clone(), merged.clone());
            move |req: Request| {
                let (listed, merged) = (listed.clone(), merged.clone());
                async move {
                    match req.uri().path() {
                        "/user/installations" => {
                            Json(json!({"total_count": 1, "installations": [{"id": 7}]}))
                        }
                        "/user/installations/7/repositories" => {
                            if listed.fetch_add(1, Ordering::SeqCst) > 0 {
                                return Json(json!({"total_count": 0, "repositories": []}));
                            }
                            tokio::time::sleep(Duration::from_millis(300)).await;
                            Json(json!({
                                "total_count": 1,
                                "repositories": [{"full_name": "org/demo"}]
                            }))
                        }
                        "/repos/org/demo/pulls/5/merge" => {
                            merged.fetch_add(1, Ordering::SeqCst);
                            Json(json!({"merged": true}))
                        }
                        _ => Json(json!([])),
                    }
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a = crate::solo_app();
        a.connectors
            .store
            .update("github", |entry| {
                entry.fields.insert("access_token".into(), "fixture".into());
                entry.fields.insert("expires_at".into(), "0".into());
            })
            .unwrap();
        *a.connectors.test_base.lock().unwrap() =
            Some(format!("http://{}", listener.local_addr().unwrap()));
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });

        let reading = tokio::spawn(pull_files(
            State(a.clone()),
            Query(PullFilesQuery {
                repo: "org/demo".into(),
                number: 5,
                page: Some(1),
            }),
        ));
        while listed.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let body = serde_json::from_value(json!({
            "repo": "org/demo",
            "number": 5,
            "head_sha": "a1b2c3d4554fc1fa21bcbc4efae3c782a70d2b9d",
            "method": "squash"
        }))
        .unwrap();
        let refused = pull_merge(State(a.clone()), HeaderMap::new(), Json(body)).await;
        assert!(refused.is_err());
        assert_eq!(merged.load(Ordering::SeqCst), 0);
        assert!(reading.await.unwrap().is_ok());
        server.abort();
    }
}
