//! Read an existing, administrator-configured GitHub deployment for a verified PR revision.
use super::source::{github_get, VerifiedPull};
use crate::{ApiError, ApiResult, App};
use axum::{
    extract::{Query, State},
    http::HeaderMap,
    Json,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, net::IpAddr};

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Provider {
    pub repo: String,
    pub repository_id: u64,
    pub environment: String,
    pub host: String,
    pub creator_id: u64,
    #[serde(default)]
    pub allow_private: bool,
}

pub const HEADER: &str = "x-genmubot-team-preview-provider";
pub const VERIFY_REPOSITORY: &str = "/api/team/internal/preview-repository";
const PAGE: usize = 20;

pub fn valid_repo(name: &str) -> bool {
    name.split_once('/')
        .is_some_and(|(owner, repo)| super::part(owner, b"") && super::part(repo, b"._"))
}

impl Provider {
    pub fn valid(&self) -> bool {
        let origin = format!("https://{}/", self.host);
        let host = Url::parse(&origin).ok();
        self.repository_id > 0
            && self.creator_id > 0
            && self.host.len() <= 253
            && !self.environment.eq_ignore_ascii_case("production")
            && matches!(self.environment.len(), 1..=255)
            && self.environment.trim() == self.environment
            && !self.environment.chars().any(char::is_control)
            && host.is_some_and(|url| {
                url.host_str() == Some(self.host.as_str())
                    && url.as_str() == origin
                    && self.host.parse::<IpAddr>().is_err()
                    && self.host.contains('.')
                    && self
                        .host
                        .split('.')
                        .all(|label| super::part(label, b"") && label.len() <= 63)
                    && ![".localhost", ".local", ".internal", ".home.arpa"]
                        .iter()
                        .any(|ending| self.host.ends_with(ending))
            })
            && valid_repo(&self.repo)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepoQuery {
    pub repo: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OptionalRepoQuery {
    #[serde(default)]
    pub repo: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PersonalEdit {
    #[serde(default)]
    pub repo: Option<String>,
    pub environment: String,
    pub host: String,
    pub creator_id: u64,
    #[serde(default)]
    pub allow_private: bool,
}

fn personal_key(repo: &str) -> String {
    format!("github-preview:{}", repo.to_ascii_lowercase())
}

fn saved_personal(c: &rusqlite::Connection, repo: &str) -> rusqlite::Result<Option<Provider>> {
    Ok(crate::memory::setting(c, &personal_key(repo))?
        .and_then(|raw| serde_json::from_str::<Provider>(&raw).ok())
        .filter(|provider| provider.valid() && provider.repo.eq_ignore_ascii_case(repo)))
}

fn require_personal(a: &App) -> Result<(), ApiError> {
    if a.in_team() {
        return Err(ApiError(
            axum::http::StatusCode::NOT_FOUND,
            "找不到这个接口".into(),
        ));
    }
    Ok(())
}

pub async fn personal_read(State(a): State<App>, Query(query): Query<RepoQuery>) -> ApiResult {
    require_personal(&a)?;
    if !valid_repo(&query.repo) {
        return Err(crate::bad("仓库要写成 owner/repo"));
    }
    let provider = saved_personal(&a.read_db(), &query.repo)?;
    Ok(Json(json!({"provider": provider})))
}

pub async fn personal_save(
    State(a): State<App>,
    Query(query): Query<OptionalRepoQuery>,
    Json(edit): Json<PersonalEdit>,
) -> ApiResult {
    require_personal(&a)?;
    let repo = match (edit.repo, query.repo) {
        (Some(body_repo), Some(query_repo)) => {
            if !body_repo.eq_ignore_ascii_case(&query_repo) {
                return Err(crate::bad("仓库要写成 owner/repo"));
            }
            body_repo
        }
        (Some(repo), None) | (None, Some(repo)) => repo,
        (None, None) => return Err(crate::bad("仓库要写成 owner/repo")),
    };
    if !valid_repo(&repo) {
        return Err(crate::bad("仓库要写成 owner/repo"));
    }
    let response = github_data(&a, &repo, "", BTreeMap::new())
        .await
        .ok_or_else(|| crate::bad("无法读取已授权仓库，请检查 GitHub 连接。"))?;
    let name = response["full_name"]
        .as_str()
        .filter(|name| name.eq_ignore_ascii_case(&repo));
    let id = response["id"].as_u64().filter(|id| *id > 0);
    let (Some(name), Some(id)) = (name, id) else {
        return Err(crate::bad("此仓库不在 GitHub 授权范围内。"));
    };
    let provider = Provider {
        repo: name.to_owned(),
        repository_id: id,
        environment: edit.environment,
        host: edit.host,
        creator_id: edit.creator_id,
        allow_private: edit.allow_private,
    };
    if !provider.valid() {
        return Err(crate::bad("预览环境、HTTPS 主机名或发布 Bot ID 无效"));
    }
    crate::settings::set(
        &a.db.lock().unwrap(),
        &personal_key(&provider.repo),
        &json!(provider).to_string(),
    )?;
    a.sync.bump_boot();
    Ok(Json(json!({"provider": provider})))
}

pub async fn personal_remove(State(a): State<App>, Query(query): Query<RepoQuery>) -> ApiResult {
    require_personal(&a)?;
    if !valid_repo(&query.repo) {
        return Err(crate::bad("仓库要写成 owner/repo"));
    }
    let deleted = {
        let c = a.db.lock().unwrap();
        c.execute(
            "DELETE FROM app_settings WHERE key=?1",
            [personal_key(&query.repo)],
        )?
    };
    if deleted > 0 {
        a.sync.bump_boot();
    }
    Ok(Json(json!({"provider": null})))
}

/// Only the team entry may use the workbench to verify a repository for provider settings.
pub async fn verify_repository(
    State(a): State<App>,
    headers: HeaderMap,
    Query(query): Query<RepoQuery>,
) -> ApiResult {
    if !a.shared() || headers.contains_key(crate::hooks::TEAM_USER_HEADER) {
        return Err(ApiError(
            axum::http::StatusCode::NOT_FOUND,
            "找不到仓库".into(),
        ));
    }
    if !valid_repo(&query.repo) {
        return Err(crate::bad("仓库要写成 owner/repo"));
    }
    let response = github_data(&a, &query.repo, "", BTreeMap::new())
        .await
        .ok_or_else(|| crate::bad("团队 GitHub 无法读取此仓库"))?;
    let name = response["full_name"]
        .as_str()
        .filter(|name| name.eq_ignore_ascii_case(&query.repo));
    let id = response["id"].as_u64().filter(|id| *id > 0);
    let (Some(name), Some(id)) = (name, id) else {
        return Err(crate::bad("团队 GitHub 无法确认此仓库"));
    };
    Ok(Json(json!({"repo": name, "repository_id": id})))
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Preview {
    Disabled,
    PrivateRepository,
    Unavailable,
    UnverifiedLink,
    Pending,
    Failed,
    Ready { url: String },
}

fn trusted_creator(row: &Value, provider: &Provider) -> bool {
    row["creator"]["id"].as_u64() == Some(provider.creator_id) && row["creator"]["type"] == "Bot"
}

fn deployment_id(rows: &[Value], provider: &Provider, sha: &str) -> Option<u64> {
    rows.iter()
        .filter(|deployment| {
            deployment["sha"] == sha
                && deployment["environment"] == provider.environment
                && trusted_creator(deployment, provider)
        })
        .filter_map(|row| Some((row["id"].as_u64().filter(|id| *id > 0)?, row)))
        .max_by_key(|(id, _)| *id)
        .filter(|(_, row)| {
            row["production_environment"] == false
                && (row["original_environment"].is_null()
                    || row["original_environment"] == provider.environment)
        })
        .map(|(id, _)| id)
}

fn valid_dns_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

fn valid_sha(sha: &str) -> bool {
    sha.len() == 40
        && sha
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn preview_url(value: &Value, provider: &Provider, sha: &str) -> Option<String> {
    if !valid_sha(sha) {
        return None;
    }
    let text = value.as_str()?.trim();
    if text.len() > 2000 || value.as_str()? != text || crate::upgrade::without_secrets(text) != text
    {
        return None;
    }
    let url = Url::parse(text).ok()?;
    let normalized =
        url.as_str() == text || (url.path() == "/" && url.as_str().strip_suffix('/') == Some(text));
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !normalized
        || url.path().contains("//")
        || !url.path().bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'.' | b'-' | b'_' | b'~')
        })
    {
        return None;
    }
    let host = url.host_str()?;
    let exact_host = host == provider.host;
    let revision_subdomain = !exact_host
        && host.len() <= 253
        && host
            .strip_suffix(provider.host.as_str())
            .and_then(|prefix| prefix.strip_suffix('.'))
            .is_some_and(|sublabel| {
                valid_dns_label(sublabel)
                    && !sublabel.starts_with("xn--")
                    && sublabel.contains(&sha[..8])
            });
    if exact_host {
        if !url.path_segments()?.any(|segment| segment == sha) {
            return None;
        }
    } else if !revision_subdomain {
        return None;
    }
    Some(url.into())
}

fn latest(rows: &[Value]) -> Option<&Value> {
    let ordered: Option<Vec<_>> = rows
        .iter()
        .map(|row| Some((row["created_at"].as_str()?, row["id"].as_u64()?, row)))
        .collect();
    ordered?
        .into_iter()
        .max_by_key(|(created, id, _)| (*created, *id))
        .map(|(_, _, row)| row)
}

fn latest_status(rows: &[Value], provider: &Provider, sha: &str) -> Preview {
    if rows.is_empty() {
        return Preview::Pending;
    }
    let Some(latest) = latest(rows) else {
        return Preview::Unavailable;
    };
    if !trusted_creator(latest, provider) || latest["environment"] != provider.environment {
        return Preview::Unavailable;
    }
    match latest["state"].as_str() {
        Some("pending" | "queued" | "in_progress") => Preview::Pending,
        Some("failure" | "error" | "inactive") => Preview::Failed,
        Some("success") => preview_url(&latest["environment_url"], provider, sha)
            .map_or(Preview::UnverifiedLink, |url| Preview::Ready { url }),
        _ => Preview::Unavailable,
    }
}

async fn github_data(
    a: &App,
    repo: &str,
    endpoint: &str,
    query: BTreeMap<String, Value>,
) -> Option<Value> {
    let mut response = github_get(a, repo, endpoint, query).await.ok()?;
    if response["status"] != 200 || response["truncated"] != false {
        return None;
    }
    Some(response["data"].take())
}

fn resolve_provider(a: &App, headers: &HeaderMap, repo: &str) -> Option<Provider> {
    if a.shared() {
        headers
            .get(HEADER)
            .and_then(|value| URL_SAFE_NO_PAD.decode(value.as_bytes()).ok())
            .and_then(|raw| serde_json::from_slice::<Provider>(&raw).ok())
    } else if !a.in_team() {
        saved_personal(&a.read_db(), repo).ok().flatten()
    } else {
        None
    }
}

// A merge, a successful deployment and a public readback are three distinct facts.
// Only use attestations on the merge commit from the repository's configured publisher.
// No production URL or raw description is returned to the client.
fn production_id(rows: &[Value], provider: &Provider, sha: &str) -> Option<u64> {
    let latest = latest(rows)?;
    if rows.len() >= PAGE
        || latest["sha"] != sha
        || !trusted_creator(latest, provider)
        || latest["environment"] != "production"
        || latest["production_environment"] != true
        || (!latest["original_environment"].is_null()
            && latest["original_environment"] != "production")
    {
        return None;
    }
    latest["id"].as_u64().filter(|id| *id > 0)
}

fn production_result(rows: &[Value], provider: &Provider, sha: &str) -> Option<Value> {
    let status = latest(rows)?;
    if rows.len() >= PAGE
        || !trusted_creator(status, provider)
        || status["environment"] != "production"
    {
        return None;
    }
    let deployment = match status["state"].as_str()? {
        "pending" | "queued" | "in_progress" => "pending",
        "failure" | "error" => "failed",
        "inactive" => "inactive",
        "success" => "success",
        _ => return None,
    };
    let readback =
        deployment == "success" && status["description"] == format!("public-readback={sha}");
    Some(json!({"deployment":deployment,"public_readback":readback,"at":status["created_at"]}))
}

pub(super) async fn release(
    a: &App,
    headers: &HeaderMap,
    pull: &VerifiedPull,
    sha: &str,
) -> Option<Value> {
    let provider = resolve_provider(a, headers, &pull.repo)?;
    if !provider.valid()
        || provider.repository_id != pull.repository_id
        || !provider.repo.eq_ignore_ascii_case(&pull.repo)
        || (!pull.public && !provider.allow_private)
    {
        return None;
    }
    let query = BTreeMap::from([
        ("sha".into(), json!(sha)),
        ("environment".into(), json!("production")),
        ("per_page".into(), json!(PAGE)),
    ]);
    let rows = github_data(a, &pull.repo, "deployments", query).await?;
    let id = production_id(rows.as_array()?, &provider, sha)?;
    let statuses = github_data(
        a,
        &pull.repo,
        &format!("deployments/{id}/statuses"),
        BTreeMap::from([("per_page".into(), json!(PAGE))]),
    )
    .await?;
    production_result(statuses.as_array()?, &provider, sha)
}

// Only accept the source already authorized by the requester-bound checks route.
pub async fn read_with_environment(
    a: &App,
    headers: &HeaderMap,
    pull: &VerifiedPull,
) -> (Preview, Option<String>) {
    let provider = resolve_provider(a, headers, &pull.repo);
    let Some(provider) = provider.filter(|provider| {
        provider.valid()
            && provider.repository_id == pull.repository_id
            && provider.repo.eq_ignore_ascii_case(&pull.repo)
    }) else {
        return (Preview::Disabled, None);
    };
    let environment = Some(provider.environment.clone());
    // A third-party URL cannot enforce Genmubot's team permissions for a private build
    // unless the owner/admin explicitly opted in for this repository.
    if !pull.public && !provider.allow_private {
        return (Preview::PrivateRepository, environment);
    }
    let sha = &pull.head_sha;
    let query = BTreeMap::from([
        ("sha".into(), json!(sha)),
        ("environment".into(), json!(provider.environment)),
        ("per_page".into(), json!(PAGE)),
    ]);
    let Some(Value::Array(deployments)) = github_data(a, &pull.repo, "deployments", query).await
    else {
        return (Preview::Unavailable, environment);
    };
    if deployments.len() >= PAGE {
        return (Preview::Unavailable, environment);
    }
    let Some(id) = deployment_id(&deployments, &provider, sha) else {
        return (Preview::Pending, environment);
    };
    let Some(Value::Array(statuses)) = github_data(
        a,
        &pull.repo,
        &format!("deployments/{id}/statuses"),
        BTreeMap::from([("per_page".into(), json!(PAGE))]),
    )
    .await
    else {
        return (Preview::Unavailable, environment);
    };
    if statuses.len() >= PAGE {
        return (Preview::Unavailable, environment);
    }
    if !a.in_team()
        && saved_personal(&a.read_db(), &pull.repo)
            .ok()
            .flatten()
            .as_ref()
            != Some(&provider)
    {
        return (Preview::Unavailable, None);
    }
    (latest_status(&statuses, &provider, sha), environment)
}

pub async fn read(a: &App, headers: &HeaderMap, pull: &VerifiedPull) -> Preview {
    read_with_environment(a, headers, pull).await.0
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "a84d88e7554fc1fa21bcbc4efae3c782a70d2b9d";

    fn provider() -> Provider {
        Provider {
            repo: "org/project".into(),
            repository_id: 42,
            environment: "preview".into(),
            host: "preview.example.com".into(),
            creator_id: 350,
            allow_private: false,
        }
    }

    fn deployment(id: u64, creator: u64, environment: &str, sha: &str) -> Value {
        json!({
            "id": id, "environment": environment, "original_environment": environment,
            "sha": sha, "creator": {"id": creator, "type": "Bot"}, "production_environment": false,
        })
    }

    fn status(id: u64, state: &str, creator: u64, url: &str) -> Value {
        json!({
            "id": id, "created_at": "2026-12-04T10:00:00Z",
            "state": state, "creator": {"id": creator, "type": "Bot"}, "environment": "preview",
            "environment_url": url,
        })
    }

    #[test]
    fn production_readback_is_distinct_from_merge_and_deployment() {
        let p = provider();
        let mut d = deployment(10, 350, "production", SHA);
        d["created_at"] = json!("2026-12-04T10:00:00Z");
        assert_eq!(production_id(&[d.clone()], &p, SHA), None);
        d["production_environment"] = true.into();
        assert_eq!(production_id(&[d.clone()], &p, SHA), Some(10));
        assert_eq!(production_id(&[d], &p, "unrelated"), None);
        let mut row = status(11, "success", 350, "");
        row["environment"] = "production".into();
        let check = |row: &Value| production_result(std::slice::from_ref(row), &p, SHA).unwrap();
        assert_eq!(check(&row)["deployment"], "success");
        assert_eq!(check(&row)["public_readback"], false);
        row["description"] = format!("public-readback={SHA}").into();
        assert_eq!(check(&row)["public_readback"], true);
        let mut newer = row.clone();
        newer["id"] = 12.into();
        newer["state"] = "inactive".into();
        assert_eq!(
            production_result(&[newer, row.clone()], &p, SHA).unwrap()["public_readback"],
            false
        );
        row["creator"]["id"] = 351.into();
        assert!(production_result(&[row], &p, SHA).is_none());
    }

    #[test]
    fn chooses_only_the_latest_deployment_from_the_configured_provider_for_this_sha() {
        let mut rows = [
            deployment(11, 700, "preview", SHA),
            deployment(12, 350, "production", SHA),
            deployment(13, 350, "preview", "different-sha"),
            deployment(8, 350, "preview", SHA),
            deployment(9, 350, "preview", SHA),
        ];
        assert_eq!(deployment_id(&rows, &provider(), SHA), Some(9));
        rows[4]["production_environment"] = true.into();
        assert_eq!(deployment_id(&rows, &provider(), SHA), None);
    }

    #[test]
    fn uses_only_latest_successful_status_and_rejects_foreign_creators() {
        let provider = provider();
        let url = format!("https://{}/builds/{SHA}/", provider.host);
        let succeeded = status(3, "success", 350, &url);
        assert_eq!(
            latest_status(std::slice::from_ref(&succeeded), &provider, SHA),
            Preview::Ready { url: url.clone() }
        );
        for (state, expected) in [
            ("in_progress", Preview::Pending),
            ("failure", Preview::Failed),
            ("inactive", Preview::Failed),
        ] {
            assert_eq!(
                latest_status(
                    &[succeeded.clone(), status(4, state, 350, &url)],
                    &provider,
                    SHA
                ),
                expected
            );
        }
        assert_eq!(
            latest_status(
                &[status(4, "success", 700, &url), succeeded],
                &provider,
                SHA
            ),
            Preview::Unavailable
        );
    }

    #[test]
    fn rejects_aliases_and_urls_with_other_origins_or_credentials() {
        for origin in [
            "http://preview.example.com",
            "https://preview.example.com.evil.com",
            "https://preview.example.com:443",
            "https://token@preview.example.com",
            "https://127.0.0.1",
        ] {
            assert_eq!(
                preview_url(&json!(format!("{origin}/{SHA}/")), &provider(), SHA),
                None
            );
        }
        for path in [
            "/pr-41/".into(),
            format!("/{SHA}/?token=s"),
            format!("/{SHA}/#branch"),
        ] {
            assert_eq!(
                preview_url(
                    &json!(format!("https://preview.example.com{path}")),
                    &provider(),
                    SHA
                ),
                None
            );
        }
        for host in [
            "127.0.0.1",
            "127.1",
            "localhost",
            "machine.local",
            "preview.example.com:8443",
        ] {
            assert!(!Provider {
                host: host.into(),
                ..provider()
            }
            .valid());
        }
    }

    #[test]
    fn accepts_revision_pinned_subdomains_and_rejects_invalid_subdomain_hosts() {
        let pages = Provider {
            host: "app.pages.dev".into(),
            ..provider()
        };
        let vercel = Provider {
            host: "vercel.app".into(),
            ..provider()
        };
        assert_eq!(
            preview_url(&json!("https://a84d88e7.app.pages.dev/"), &pages, SHA).as_deref(),
            Some("https://a84d88e7.app.pages.dev/")
        );
        assert_eq!(
            preview_url(&json!("https://a84d88e7.app.pages.dev"), &pages, SHA).as_deref(),
            Some("https://a84d88e7.app.pages.dev/")
        );
        assert_eq!(
            preview_url(
                &json!("https://a84d88e7.app.pages.dev/dashboard/index.html"),
                &pages,
                SHA
            )
            .as_deref(),
            Some("https://a84d88e7.app.pages.dev/dashboard/index.html")
        );
        assert_eq!(
            preview_url(&json!("https://my-app-a84d88e7.vercel.app/"), &vercel, SHA).as_deref(),
            Some("https://my-app-a84d88e7.vercel.app/")
        );
        for rejected in [
            "https://a84d88e.app.pages.dev/",
            "https://main.app.pages.dev/",
            "https://evil.a84d88e7.app.pages.dev/",
            "https://-a84d88e7.app.pages.dev/",
            "https://a84d88e7-.app.pages.dev/",
            "https://a84d88e7.evilapp.pages.dev/",
            "https://a84d88e7.app.pages.dev:443/",
            "https://a84d88e7.app.pages.dev/?token=1",
            "https://a84d88e7.app.pages.dev/#hash",
            "https://a84d88e7.app.pages.dev//double",
            "http://a84d88e7.app.pages.dev/",
            "https://A84D88E7.app.pages.dev/",
            "https://xn--a84d88e7-i1a.app.pages.dev/",
        ] {
            assert_eq!(
                preview_url(&json!(rejected), &pages, SHA),
                None,
                "{rejected}"
            );
        }
        let long_host = format!(
            "{}.{}.{}.{}.dev",
            "a".repeat(60),
            "a".repeat(60),
            "a".repeat(60),
            "b".repeat(57)
        );
        assert_eq!(long_host.len(), 244);
        let long_provider = Provider {
            host: long_host.clone(),
            ..provider()
        };
        assert!(long_provider.valid());
        let ok_fqdn = format!("https://a84d88e7.{long_host}/");
        assert_eq!(
            preview_url(&json!(ok_fqdn), &long_provider, SHA).as_deref(),
            Some(ok_fqdn.as_str())
        );
        let too_long_fqdn = format!("https://xa84d88e7.{long_host}/");
        assert_eq!(
            preview_url(&json!(too_long_fqdn), &long_provider, SHA),
            None
        );
    }
}
