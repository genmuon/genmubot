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
use rusqlite::OptionalExtension;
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
    let raw: Option<String> = c
        .query_row(
            "SELECT value FROM app_settings WHERE key=?1",
            [personal_key(repo)],
            |row| row.get(0),
        )
        .optional()?;
    Ok(raw
        .and_then(|raw| serde_json::from_str::<Provider>(&raw).ok())
        .filter(|provider| provider.valid() && provider.repo.eq_ignore_ascii_case(repo)))
}

fn require_personal(a: &App) -> Result<(), ApiError> {
    if a.hooks.policy().in_team(a) {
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
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO app_settings(key,value) VALUES(?1,?2)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            rusqlite::params![personal_key(&provider.repo), json!(provider).to_string()],
        )?;
    }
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
    if !a.hooks.policy().shared(&a) || headers.contains_key(crate::hooks::TEAM_USER_HEADER) {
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

fn latest_status(rows: &[Value], provider: &Provider, sha: &str) -> Preview {
    if rows.is_empty() {
        return Preview::Pending;
    }
    let ordered: Option<Vec<_>> = rows
        .iter()
        .map(|row| Some((row["created_at"].as_str()?, row["id"].as_u64()?, row)))
        .collect();
    let Some((_, _, latest)) = ordered.and_then(|rows| {
        rows.into_iter()
            .max_by_key(|(created, id, _)| (*created, *id))
    }) else {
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
    if a.hooks.policy().shared(a) {
        headers
            .get(HEADER)
            .and_then(|value| URL_SAFE_NO_PAD.decode(value.as_bytes()).ok())
            .and_then(|raw| serde_json::from_slice::<Provider>(&raw).ok())
    } else if !a.hooks.policy().in_team(a) {
        saved_personal(&a.read_db(), repo).ok().flatten()
    } else {
        None
    }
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
    if !a.hooks.policy().in_team(a)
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
