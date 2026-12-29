//! Check and failed-step metadata for the open PR recorded in this turn.
use super::{
    preview,
    source::{github_get, verified_pull, PullState, VerifiedPull},
};
use crate::{conflict, ApiError, App};
use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::BTreeMap, time::Duration};

const PAGE: usize = 12;
const JOB_FETCHES: usize = 3;

#[derive(Deserialize)]
pub struct Requested {
    url: String,
    #[serde(default)]
    preview_only: bool,
}

pub async fn route(
    State(a): State<App>,
    Path((bot, task)): Path<(String, String)>,
    Query(asked): Query<Requested>,
    headers: HeaderMap,
) -> Result<Response, crate::ApiError> {
    // The client's request ends after 30 seconds. Keep time for the team relay to
    // return a retryable error even when GitHub or an installation lookup is slow.
    let result = tokio::time::timeout(Duration::from_secs(24), async {
        let checked = verified_pull(&a, &headers, &bot, &task, &asked.url).await?;
        let (pull, state) = &checked;
        let summary = || json!({"pull":pull.url(),"head_sha":pull.head_sha});
        let result = match state {
            PullState::Open => {
                let ci = async {
                    if asked.preview_only {
                        summary()
                    } else {
                        read(&a, pull).await
                    }
                };
                let (mut result, preview) = tokio::join!(
                    ci,
                    tokio::time::timeout(Duration::from_secs(8), preview::read(&a, &headers, pull)),
                );
                let preview = preview.unwrap_or(preview::Preview::Unavailable);
                if preview != preview::Preview::Disabled {
                    result["preview"] = json!(preview);
                }
                result
            }
            PullState::Closed => {
                let mut result = summary();
                result["state"] = "closed".into();
                result
            }
            PullState::Merged(sha) => {
                let mut result = summary();
                result["state"] = "merged".into();
                result["merge_sha"] = json!(sha);
                if let Ok(Some(release)) = tokio::time::timeout(
                    Duration::from_secs(8),
                    preview::release(&a, &headers, pull, sha),
                )
                .await
                {
                    result["release"] = release;
                }
                result
            }
        };
        if checked != verified_pull(&a, &headers, &bot, &task, &asked.url).await? {
            return Err(conflict("PR 的提交已更新，请重新查看检查结果"));
        }
        Ok(result)
    })
    .await
    .map_err(|_| {
        ApiError(
            StatusCode::GATEWAY_TIMEOUT,
            "读取 GitHub 检查超时，请刷新重试".into(),
        )
    })??;
    let mut reply = Json(result).into_response();
    reply.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(reply)
}

fn page_query() -> BTreeMap<String, Value> {
    BTreeMap::from([("per_page".into(), json!(PAGE))])
}

fn page<'a>(reply: &'a Result<Value, String>, field: &str) -> Option<(&'a [Value], bool)> {
    let reply = reply.as_ref().ok()?;
    if reply["status"] != 200 || reply["truncated"] != false {
        return None;
    }
    let rows = reply["data"][field].as_array()?;
    let count = reply["data"]["total_count"].as_u64()?;
    let shown = rows.len().min(PAGE);
    Some((&rows[..shown], count > shown as u64 || rows.len() > shown))
}

fn same_commit(row: &Value, sha: &str) -> bool {
    row["head_sha"]
        .as_str()
        .is_some_and(|head| head.eq_ignore_ascii_case(sha))
}

fn commit_status_page<'a>(
    reply: &'a Result<Value, String>,
    pull: &VerifiedPull,
) -> Option<(&'a [Value], bool, Option<&'static str>)> {
    let (rows, more) = page(reply, "statuses")?;
    let data = &reply.as_ref().ok()?["data"];
    if data["sha"]
        .as_str()
        .is_none_or(|sha| !sha.eq_ignore_ascii_case(&pull.head_sha))
        || data["repository"]["id"].as_u64() != Some(pull.repository_id)
    {
        return None;
    }
    let combined = match (data["total_count"].as_u64()?, data["state"].as_str()?) {
        // GitHub reports pending for a commit with no statuses.
        (0, "pending") if rows.is_empty() => None,
        (1.., "pending") => Some("running"),
        (1.., "failure") => Some("failed"),
        (1.., "success") => Some("passed"),
        _ => return None,
    };
    Some((rows, more, combined))
}

pub fn check_run_status(status: Option<&str>, conclusion: Option<&str>) -> &'static str {
    let status = status.map(str::to_ascii_lowercase);
    let conclusion = conclusion.map(str::to_ascii_lowercase);
    match (status.as_deref(), conclusion.as_deref()) {
        (Some("completed"), Some("success")) => "passed",
        (
            Some("completed"),
            Some(
                "failure" | "startup_failure" | "timed_out" | "action_required" | "cancelled"
                | "stale",
            ),
        ) => "failed",
        (Some("completed"), Some("skipped" | "neutral")) => "skipped",
        (Some("in_progress" | "queued" | "requested" | "waiting" | "pending"), _) => "running",
        _ => "unavailable",
    }
}

pub fn status_context_status(state: Option<&str>) -> &'static str {
    match state.map(str::to_ascii_lowercase).as_deref() {
        Some("success") => "passed",
        Some("failure" | "error") => "failed",
        Some("pending" | "expected") => "running",
        _ => "unavailable",
    }
}

fn status(row: &Value) -> &'static str {
    check_run_status(row["status"].as_str(), row["conclusion"].as_str())
}

fn name(value: &Value) -> String {
    let value = value.as_str().unwrap_or_default();
    crate::upgrade::without_secrets(value)
        .chars()
        .filter(|ch| !ch.is_control())
        .take(120)
        .collect()
}

fn projected(row: &Value) -> Value {
    json!({"name":name(&row["name"]),"status":status(row)})
}

fn failed_steps(job: &Value) -> Vec<Value> {
    job["steps"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|step| status(step) == "failed")
        .filter_map(|step| {
            Some(json!({"name":name(&step["name"]),"number":step["number"].as_u64()?}))
        })
        .take(PAGE)
        .collect()
}

async fn read(a: &App, pull: &VerifiedPull) -> Value {
    let sha = pull.head_sha.as_str();
    let repo = pull.repo.as_str();
    let mut workflow_query = page_query();
    workflow_query.insert("head_sha".into(), json!(sha));
    let check_path = format!("commits/{sha}/check-runs");
    let status_path = format!("commits/{sha}/status");
    let (check_reply, workflow_reply, status_reply) = tokio::join!(
        github_get(a, repo, &check_path, page_query()),
        github_get(a, repo, "actions/runs", workflow_query),
        github_get(a, repo, &status_path, page_query()),
    );
    let checks = page(&check_reply, "check_runs");
    let workflows = page(&workflow_reply, "workflow_runs");
    let statuses = commit_status_page(&status_reply, pull);
    let mut incomplete = checks.is_none_or(|(_, more)| more)
        || workflows.is_none_or(|(_, more)| more)
        || statuses.is_none_or(|(_, more, _)| more);
    let mut check_rows = Vec::new();
    for check in checks.into_iter().flat_map(|(rows, _)| rows) {
        if same_commit(check, sha) {
            check_rows.push(projected(check));
        } else {
            incomplete = true;
        }
    }
    for row in statuses.into_iter().flat_map(|(rows, _, _)| rows) {
        let state = status_context_status(row["state"].as_str());
        incomplete |= state == "unavailable";
        check_rows.push(json!({"name":name(&row["context"]),"status":state}));
    }
    let mut workflow_rows = Vec::new();
    let mut jobs_requested = 0;
    for workflow in workflows.into_iter().flat_map(|(rows, _)| rows) {
        if !same_commit(workflow, sha) {
            incomplete = true;
            continue;
        }
        let mut job_rows = Vec::new();
        if status(workflow) == "failed" {
            let run = workflow["id"].as_u64().filter(|id| *id > 0);
            let attempt = workflow["run_attempt"]
                .as_u64()
                .filter(|attempt| *attempt > 0);
            if let Some((run, attempt)) = run.zip(attempt).filter(|_| jobs_requested < JOB_FETCHES)
            {
                jobs_requested += 1;
                let jobs = github_get(
                    a,
                    repo,
                    &format!("actions/runs/{run}/attempts/{attempt}/jobs"),
                    page_query(),
                )
                .await;
                if let Some((jobs, more)) = page(&jobs, "jobs") {
                    incomplete |= more;
                    for job in jobs {
                        if !same_commit(job, sha) || job["run_id"].as_u64() != Some(run) {
                            incomplete = true;
                            continue;
                        }
                        if status(job) == "failed" {
                            let steps = failed_steps(job);
                            let mut row = projected(job);
                            row["failed_steps"] = json!(steps);
                            job_rows.push(row);
                        }
                    }
                } else {
                    incomplete = true;
                }
            } else {
                incomplete = true;
            }
        }
        let mut row = projected(workflow);
        row["jobs"] = json!(job_rows);
        workflow_rows.push(row);
    }
    let state = {
        let states: Vec<_> = check_rows
            .iter()
            .chain(&workflow_rows)
            .filter_map(|row| row["status"].as_str())
            .chain(statuses.and_then(|(_, _, combined)| combined))
            .collect();
        if states.contains(&"failed") {
            "failed"
        } else if states.contains(&"running") {
            "running"
        } else if incomplete || states.contains(&"unavailable") {
            "unavailable"
        } else if states.contains(&"passed") {
            "passed"
        } else if states.contains(&"skipped") {
            "skipped"
        } else {
            "no_checks"
        }
    };
    json!({
        "pull":pull.url(), "head_sha":sha, "status":state, "incomplete":incomplete,
        "checks_available":checks.is_some(), "actions_available":workflows.is_some(),
        "checks":check_rows, "workflows":workflow_rows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::{to_bytes, Body},
        extract::OriginalUri,
        http::{Request, StatusCode},
        routing::get,
        Router,
    };
    use std::sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    };
    use tower::ServiceExt;

    const URL: &str = "https://github.com/studio/project/pull/17";
    const HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const OLD: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const ROUTE: &str = "/api/bots/b/turns/task/github-ci?url=https%3A%2F%2Fgithub.com%2Fstudio%2Fproject%2Fpull%2F17";

    fn fixture() -> App {
        let a = crate::solo_app();
        {
            let c = a.db.lock().unwrap();
            crate::init_db(&c).unwrap();
            c.execute_batch(
                "INSERT INTO bots(id,name,provider,project) VALUES('b','Bot','codex','/test');
                 INSERT INTO bot_metadata(bot_id,connectors) VALUES('b',json_array('github'));
                 INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
                    VALUES('task','b','open PR','completed','task'),('other','b','mention PR','completed','other');
                 INSERT INTO task_access(task_id,access,connectors,computer_use)
                    VALUES('task','workspace','[\"github\"]',0),('other','workspace',NULL,0);
                 INSERT INTO bot_messages(id,bot_id,task_id,request_id,payload,continuation,continuation_reason,author)
                    VALUES('source','b','task','request','{}','','','suzuki');
                 INSERT INTO bot_threads(id,bot_id) VALUES('u-suzuki-b','b');
                 INSERT INTO thread_tasks(task_id,thread_id) VALUES('task','u-suzuki-b');"
            ).unwrap();
            crate::event(
                &c,
                "task",
                "tool_result",
                json!({"status":"succeeded","result_pull":URL}),
            )
            .unwrap();
            crate::event(
                &c,
                "other",
                "output",
                json!({"status":"succeeded","result_pull":URL}),
            )
            .unwrap();
        }
        a.connectors
            .store
            .update("github", |entry| {
                entry
                    .fields
                    .insert("access_token".into(), "credential-not-returned".into());
                entry.fields.insert("expires_at".into(), "0".into());
            })
            .unwrap();
        a
    }

    #[derive(Clone, Copy)]
    enum StatusFixture {
        Empty,
        Failure,
        Pending,
        Denied,
        WrongHead,
        FailureOnLaterPage,
        Success,
    }

    #[tokio::test]
    async fn github_ci_metadata_tracks_the_exact_commit_and_refuses_a_changed_head() {
        let a = fixture();
        let changed = Arc::new(AtomicBool::new(false));
        let count = Arc::new(AtomicUsize::new(0));
        let statuses = Arc::new(std::sync::Mutex::new(None));
        let upstream = Router::new().route("/{*path}", get({
            let changed = changed.clone();
            let count = count.clone();
            let statuses = statuses.clone();
            move |OriginalUri(uri): OriginalUri| {
                let changed = changed.clone();
                let count = count.clone();
                let status = *statuses.lock().unwrap();
                async move {
                    let path = uri.path();
                    let response = if path == "/repos/studio/project/pulls/17" {
                        let last = count.fetch_add(1, Ordering::SeqCst) % 2 == 1
                            && changed.load(Ordering::SeqCst);
                        json!({
                            "html_url":URL, "state":"open", "number":17,
                            "head":{"repo":{"id":7,"full_name":"studio/project"},"sha":if last {OLD} else {HEAD}},
                            "base":{"repo":{"id":7,"full_name":"studio/project","private":true}},
                        })
                    } else if path == format!("/repos/studio/project/commits/{HEAD}/check-runs") {
                        match status {
                            None => json!({"total_count":2,"check_runs":[
                                {"head_sha":HEAD,"name":"Build","status":"completed","conclusion":"failure",
                                 "output":{"text":"private check body"}},
                                {"head_sha":OLD,"name":"Old check","status":"completed","conclusion":"failure"}
                            ]}),
                            Some(StatusFixture::Failure | StatusFixture::Denied | StatusFixture::WrongHead
                                | StatusFixture::FailureOnLaterPage) => json!({"total_count":1,"check_runs":[
                                {"head_sha":HEAD,"name":"Build","status":"completed","conclusion":"success"}
                            ]}),
                            Some(_) => json!({"total_count":0,"check_runs":[]}),
                        }
                    } else if path == format!("/repos/studio/project/commits/{HEAD}/status") {
                        assert_eq!(uri.query(), Some("per_page=12"));
                        let (sha, combined, count, rows) = match status {
                            None | Some(StatusFixture::Empty) => (HEAD, "pending", 0, json!([])),
                            Some(StatusFixture::Failure) => (HEAD, "failure", 1, json!([
                                {"context":"External CI","state":"error","description":"private status description",
                                 "target_url":"https://ci.example.com/private-build"}
                            ])),
                            Some(StatusFixture::Pending) => (HEAD, "pending", 1, json!([
                                {"context":"External CI","state":"pending"}
                            ])),
                            Some(StatusFixture::Denied) => return StatusCode::FORBIDDEN.into_response(),
                            Some(StatusFixture::WrongHead) => (OLD, "failure", 1, json!([
                                {"context":"Old status","state":"failure"}
                            ])),
                            Some(StatusFixture::FailureOnLaterPage) => (HEAD, "failure", PAGE+1, json!([
                                {"context":"External CI","state":"success"}
                            ])),
                            Some(StatusFixture::Success) => (HEAD, "success", 1, json!([
                                {"context":"External CI","state":"success"}
                            ])),
                        };
                        json!({"sha":sha,"repository":{"id":7},"state":combined,"total_count":count,"statuses":rows})
                    } else if path == "/repos/studio/project/actions/runs" {
                        assert!(uri.query().unwrap().contains(&format!("head_sha={HEAD}")));
                        if status.is_none() {
                            json!({"total_count":1,"workflow_runs":[
                                {"id":12,"run_attempt":2,"head_sha":HEAD,"name":"CI","status":"completed","conclusion":"failure"},
                            ]})
                        } else {
                            json!({"total_count":0,"workflow_runs":[]})
                        }
                    } else {
                        assert_eq!(path, "/repos/studio/project/actions/runs/12/attempts/2/jobs");
                        json!({"total_count":1,"jobs":[{
                            "run_id":12,"head_sha":HEAD,"name":"Test","status":"completed","conclusion":"failure",
                            "steps":[{"name":"Unit tests","number":2,"status":"completed","conclusion":"failure","log":"private log"},
                                     {"name":"Install","number":1,"status":"completed","conclusion":"success"}],
                            "runner_name":"private runner"
                        }]})
                    };
                    Json(response).into_response()
                }
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        a.connectors
            .oauth_test_base(format!("http://{}", listener.local_addr().unwrap()));
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
        let service = crate::router(a);
        let request = || {
            Request::builder()
                .uri(ROUTE)
                .header(header::HOST, format!("localhost:{}", crate::port()))
                .body(Body::empty())
                .unwrap()
        };
        let reply = service.clone().oneshot(request()).await.unwrap();
        let (parts, body) = reply.into_parts();
        let raw = to_bytes(body, 32768).await.unwrap();
        assert_eq!(
            parts.status,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&raw)
        );
        assert_eq!(parts.headers[header::CACHE_CONTROL], "no-store");
        let result: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(result["head_sha"], HEAD);
        assert_eq!(result["status"], "failed");
        assert_eq!(result["incomplete"], true);
        assert_eq!(
            result["checks"],
            json!([{"name":"Build","status":"failed"}])
        );
        assert_eq!(
            result["workflows"][0]["jobs"][0]["failed_steps"],
            json!([{"name":"Unit tests","number":2}])
        );
        let raw = std::str::from_utf8(&raw).unwrap();
        for unwanted in [
            "private log",
            "private check body",
            "private runner",
            "credential-not-returned",
            "Old check",
        ] {
            assert!(!raw.contains(unwanted));
        }
        for (fixture, state, incomplete, checks) in [
            (StatusFixture::Empty, "no_checks", false, json!([])),
            (
                StatusFixture::Failure,
                "failed",
                false,
                json!([
                    {"name":"Build","status":"passed"},{"name":"External CI","status":"failed"}
                ]),
            ),
            (
                StatusFixture::Pending,
                "running",
                false,
                json!([{"name":"External CI","status":"running"}]),
            ),
            (
                StatusFixture::Denied,
                "unavailable",
                true,
                json!([{"name":"Build","status":"passed"}]),
            ),
            (
                StatusFixture::WrongHead,
                "unavailable",
                true,
                json!([{"name":"Build","status":"passed"}]),
            ),
            (
                StatusFixture::FailureOnLaterPage,
                "failed",
                true,
                json!([
                    {"name":"Build","status":"passed"},{"name":"External CI","status":"passed"}
                ]),
            ),
            (
                StatusFixture::Success,
                "passed",
                false,
                json!([{"name":"External CI","status":"passed"}]),
            ),
        ] {
            *statuses.lock().unwrap() = Some(fixture);
            let reply = service.clone().oneshot(request()).await.unwrap();
            assert_eq!(reply.status(), StatusCode::OK);
            let raw = to_bytes(reply.into_body(), 32768).await.unwrap();
            let result: Value = serde_json::from_slice(&raw).unwrap();
            assert_eq!(result["status"], state);
            assert_eq!(result["incomplete"], incomplete);
            assert_eq!(result["checks"], checks);
            let raw = std::str::from_utf8(&raw).unwrap();
            assert!(!raw.contains("private status description"));
            assert!(!raw.contains("ci.example.com"));
        }
        *statuses.lock().unwrap() = None;
        changed.store(true, Ordering::SeqCst);
        let changed_reply = service.oneshot(request()).await.unwrap();
        assert_eq!(changed_reply.status(), StatusCode::CONFLICT);
        server.abort();
    }
}
