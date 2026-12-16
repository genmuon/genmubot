//! Native identity/control plane. A local host can also view another workbench.
use super::*;
use axum::http::header;

const PRIMARY: &str = "desktop-primary";
pub const PROFILE: &str = "desktop-profile";
/// Where the primary went, said once by `session` on the computer it left.
pub const MOVED: &str = "desktop-moved";

/// The role `activate_local` wrote, when the relay then kept the other primary.
pub fn forget_role(a: &App) {
    let _ = a.connectors.store.remove(&[PRIMARY]);
}

/// Another desktop took the primary from this one: from now on it forwards there.
#[allow(dead_code)]
pub fn replaced(a: &App, host_name: &str) {
    let _ = a.connectors.store.update_entries(MOVED, |entries| {
        entries.remove(PRIMARY);
        entries
            .entry(MOVED.into())
            .or_default()
            .fields
            .insert("to".into(), host_name.to_owned());
        Ok(true)
    });
}

/// A profile keeps its authenticated owner through sign-out.
pub fn claim_account(a: &App, owner: &str) -> Result<(), ApiError> {
    if !a.desktop {
        return Ok(());
    }
    check_account(a, owner)?;
    let mut matched = true;
    // Recheck under the store lock in case another sign-in claimed the profile.
    a.connectors
        .store
        .update(PROFILE, |entry| {
            if entry
                .fields
                .get("owner")
                .is_some_and(|known| known != owner)
            {
                matched = false;
            } else {
                entry.fields.insert("owner".into(), owner.into());
            }
        })
        .map_err(|error| ApiError(StatusCode::INTERNAL_SERVER_ERROR, error))?;
    if !matched {
        return Err(refused_profile());
    }
    Ok(())
}

fn refused_profile() -> ApiError {
    ApiError(
        StatusCode::FORBIDDEN,
        "请用这个资料原来的账号登录，或添加新账号。".into(),
    )
}

/// Check profile ownership before sign-in can register a device at a team entry.
pub fn check_account(a: &App, owner: &str) -> Result<(), ApiError> {
    if !a.desktop {
        return Ok(());
    }
    if owner.is_empty() {
        return Err(refused_profile());
    }
    let store = &a.connectors.store;
    let mut known = Vec::new();
    if let Some(value) = a.hooks.policy().account_of(None, store) {
        known.push(value);
    }
    for key in [PRIMARY, PROFILE] {
        if let Some(value) = store
            .get(key)
            .and_then(|entry| entry.fields.get("owner").cloned())
        {
            known.push(value);
        }
    }
    if let Some(value) = workspace_owner(a)? {
        known.push(value);
    }
    if known.iter().any(|existing| existing != owner) {
        return Err(refused_profile());
    }
    let app = a
        .data_dir()
        .parent()
        .ok_or_else(refused_profile)?
        .join("app");
    let prefs = match std::fs::read(app.join("desktop.json")) {
        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(prefs) if prefs.is_object() => Some(prefs),
            _ if known.is_empty() => return Err(refused_profile()),
            _ => None,
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) if known.is_empty() => return Err(refused_profile()),
        Err(_) => None,
    };
    if let Some(value) = prefs
        .as_ref()
        .and_then(|prefs| prefs["navigationScope"]["owner"].as_str())
    {
        if value != owner {
            return Err(refused_profile());
        }
        known.push(value.to_owned());
    }
    if known.is_empty()
        && app
            .join("account-left")
            .try_exists()
            .map_err(|_| refused_profile())?
    {
        return Err(refused_profile());
    }
    Ok(())
}

/// Remember the team's stable ID in the existing account profile, not the host it used.
pub fn remember_owned_team(a: &App, owner: &str, team: Option<&str>) -> Result<(), ApiError> {
    if team.is_some() {
        claim_account(a, owner)?;
    }
    a.connectors
        .store
        .update_existing(PROFILE, |entry| {
            if entry.fields.get("owner").map(String::as_str) != Some(owner)
                || entry.fields.get("active_team").map(String::as_str) == team
            {
                return Ok(false);
            }
            if let Some(team) = team {
                entry.fields.insert("active_team".into(), team.into());
            } else {
                entry.fields.remove("active_team");
            }
            Ok(true)
        })
        .map_err(|error| ApiError(StatusCode::INTERNAL_SERVER_ERROR, error))?;
    Ok(())
}

/// Clear the saved selection only if it still names the removed directory entry.
pub fn forget_owned_team(a: &App, owner: &str, team: &str) -> Result<(), ApiError> {
    a.connectors
        .store
        .update_existing(PROFILE, |entry| {
            if entry.fields.get("owner").map(String::as_str) != Some(owner)
                || entry.fields.get("active_team").map(String::as_str) != Some(team)
            {
                return Ok(false);
            }
            entry.fields.remove("active_team");
            Ok(true)
        })
        .map_err(|error| ApiError(StatusCode::INTERNAL_SERVER_ERROR, error))?;
    Ok(())
}

#[derive(Clone)]
pub struct LocalPrimary {
    pub owner: String,
    pub id: Uuid,
}

/// Only a successful broker designation writes this role. A disconnected tunnel never does.
pub fn local_role(a: &App) -> Result<Option<LocalPrimary>, ApiError> {
    let Some(saved) = a.connectors.store.get(PRIMARY) else {
        return Ok(None);
    };
    let Some(owner) = saved.fields.get("owner") else {
        return Ok(None);
    };
    let Some(id) = saved
        .fields
        .get("host_id")
        .and_then(|id| Uuid::parse_str(id).ok())
    else {
        return Ok(None);
    };
    if a.hooks
        .lifecycle()
        .genmu_signed_in_id(&a.connectors.store)
        .as_deref()
        != Some(owner)
        || a.hooks.lifecycle().remote_host_local_id(a, owner)? != Some(id)
    {
        return Ok(None);
    }
    require_workspace_owner(a, owner)?;
    Ok(Some(LocalPrimary {
        owner: owner.clone(),
        id,
    }))
}

fn workspace_owner(a: &App) -> Result<Option<String>, ApiError> {
    let path = a.data_dir().join("genmubot.sqlite3");
    if !path.exists() {
        return Ok(None);
    }
    let c = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    use rusqlite::OptionalExtension;
    if !crate::schema::table_exists(&c, "app_settings")? {
        return Ok(None);
    }
    let owner = c
        .query_row(
            "SELECT value FROM app_settings WHERE key='desktop_local_account'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    Ok(owner)
}

fn require_workspace_owner(a: &App, owner: &str) -> Result<(), ApiError> {
    if workspace_owner(a)?.is_some_and(|existing| existing != owner) {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "这台电脑的工作台已属于另一个 GenmuID".into(),
        ));
    }
    Ok(())
}

pub fn routes() -> Router<App> {
    crate::default_lifecycle_hooks()
        .desktop_local_routes()
        // Only the local desktop router serves the personal Space location.
        .route(
            "/api/space/folder",
            get(crate::space::kept_at).post(crate::space::root::choose),
        )
        .route("/api/desktop-setup/session", get(session))
        .route("/api/desktop-setup/bootstrap", get(selected_bootstrap))
        .route("/api/desktop-setup/local", post(local))
        .route(
            "/api/desktop-setup/move",
            get(move_progress).post(move_start),
        )
        // Asked of this computer's own backend, signed in or not, before a hot update of it.
        .route(crate::RETIRE, post(crate::retire))
}

async fn move_progress(State(a): State<App>) -> ApiResult {
    a.hooks
        .lifecycle()
        .primary_move(&a, crate::hooks::PrimaryMoveAction::Progress)
        .await
}

async fn move_start(
    State(a): State<App>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult {
    a.hooks
        .lifecycle()
        .primary_move(&a, crate::hooks::PrimaryMoveAction::Start { headers, body })
        .await
}

async fn session(State(a): State<App>, headers: HeaderMap) -> ApiResult {
    let launch = headers
        .get("x-genmubot-launch")
        .and_then(|v| v.to_str().ok());
    if a.launch
        .as_deref()
        .is_some_and(|token| launch != Some(token))
    {
        return Err(ApiError(StatusCode::FORBIDDEN, "无效的桌面会话".into()));
    }
    a.hooks.lifecycle().desktop_session(&a).await
}

pub fn login_required() -> ApiError {
    ApiError(StatusCode::UNAUTHORIZED, "请先登录 GenmuID".into())
}

pub fn direct_local(a: &App, headers: &HeaderMap) -> bool {
    headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        .is_some_and(|host| {
            (a.local_origins
                .iter()
                .any(|origin| origin.strip_prefix("http://") == Some(host))
                || a.desktop_origin
                    .as_deref()
                    .is_some_and(|origin| origin.strip_prefix("http://") == Some(host)))
                && access::permits(host, headers, a.desktop_origin.as_deref())
        })
}

pub async fn selected(a: &App) -> Result<hooks::RemoteTarget, ApiError> {
    // Renews the Genmu session first, so an ended one answers as signed out.
    a.hooks.lifecycle().genmu_access(a).await?;
    let owner = a.hooks.policy().account(a).ok_or_else(login_required)?;
    let target = a
        .hooks
        .lifecycle()
        .selected_remote_target(a)
        .ok_or_else(|| conflict("请先指定并连接主服务器"))?;
    if target.owner != owner {
        return Err(login_required());
    }
    Ok(target)
}

#[allow(dead_code)]
pub async fn gate(State(a): State<App>, mut request: Request, next: Next) -> Response {
    let path = request.uri().path();
    let control = a.hooks.lifecycle().is_team_github_browser(&request)
        || (request.method() == Method::GET && path == "/api/oauth/github/installed")
        || path.starts_with("/api/desktop-setup/")
        || path == "/api/genmu"
        || path.starts_with("/api/genmu/");
    if control {
        return next.run(request).await;
    }
    if !a.hooks.lifecycle().is_workbench_path(path) {
        return StatusCode::NOT_FOUND.into_response();
    }
    match selected(&a).await {
        Ok(target) => {
            if !oauth_html::oauth_callback(&request)
                && request
                    .headers()
                    .get("x-csrf-token")
                    .and_then(|value| value.to_str().ok())
                    != Some(&target.csrf)
            {
                return ApiError(
                    StatusCode::FORBIDDEN,
                    "主服务器会话已变化，请重新连接".into(),
                )
                .into_response();
            }
            request.extensions_mut().insert(target);
            next.run(request).await
        }
        Err(error) => error.into_response(),
    }
}

/// Native-CSRF authenticated handoff. Ordinary csrf-empty business reads cannot bootstrap a new target.
async fn selected_bootstrap(State(a): State<App>, headers: HeaderMap) -> ApiResult {
    if !direct_local(&a, &headers)
        || headers.get("x-csrf-token").and_then(|v| v.to_str().ok()) != Some(&a.csrf)
    {
        return Err(ApiError(StatusCode::FORBIDDEN, "无效的桌面会话".into()));
    }
    a.hooks.lifecycle().desktop_bootstrap(&a, headers).await
}

async fn local(State(a): State<App>, headers: HeaderMap) -> ApiResult {
    if !direct_local(&a, &headers) {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "请在本设备上指定主服务器".into(),
        ));
    }
    let (owner, token) = a
        .hooks
        .lifecycle()
        .genmu_account_access(&a)
        .await?
        .ok_or_else(login_required)?;
    if let Some(saved) = a.connectors.store.get(PRIMARY) {
        if saved.fields.get("owner").is_some_and(|old| old != &owner) {
            return Err(conflict("这台电脑的主服务器已属于另一个 GenmuID"));
        }
    }
    require_workspace_owner(&a, &owner)?;
    let existing = a.hooks.lifecycle().remote_primary_id(&a).await?;
    let local_id = a.hooks.lifecycle().remote_host_local_id(&a, &owner)?;
    if existing.is_some_and(|host_id| Some(host_id) != local_id) {
        return Err(conflict("请连接已指定的主服务器"));
    }
    let id = a
        .hooks
        .lifecycle()
        .remote_host_bind_local(&a, &headers)
        .await?;
    let designated = a.hooks.lifecycle().remote_designate(&a, id).await?;
    if designated != id
        || a.hooks
            .lifecycle()
            .genmu_account_for_access(&a.connectors.store, &token)
            .as_deref()
            != Some(&owner)
    {
        return Err(login_required());
    }
    activate_local(&a, &owner, id).await
}

/// Save the local host role without changing which workbench the window is viewing.
pub async fn remember_local_host(a: &App, owner: &str, id: Uuid) -> Result<String, ApiError> {
    let (active, token) = a
        .hooks
        .lifecycle()
        .genmu_account_access(a)
        .await?
        .ok_or_else(login_required)?;
    if active != owner || a.hooks.lifecycle().remote_host_local_id(a, owner)? != Some(id) {
        return Err(login_required());
    }
    require_workspace_owner(a, owner)?;
    if let Some(saved) = a.connectors.store.get(PRIMARY) {
        if saved.fields.get("owner").is_some_and(|old| old != owner) {
            return Err(conflict("这台电脑的主服务器已属于另一个 GenmuID"));
        }
    }
    if a.hooks
        .lifecycle()
        .genmu_account_for_access(&a.connectors.store, &token)
        .as_deref()
        != Some(owner)
    {
        return Err(login_required());
    }
    a.connectors
        .store
        .update(PRIMARY, |entry| {
            entry.fields.insert("owner".into(), owner.into());
            entry.fields.insert("host_id".into(), id.to_string());
        })
        .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "无法保存主服务器".into()))?;
    Ok(token)
}

pub async fn activate_local(a: &App, owner: &str, id: Uuid) -> ApiResult {
    let token = remember_local_host(a, owner, id).await?;
    if a.desktop_primary
        .as_ref()
        .is_none_or(|role| role.id != id || role.owner != owner)
        || a.shutting_down.load(Ordering::SeqCst)
    {
        remember_owned_team(a, owner, None)?;
        return Ok(Json(
            json!({"restart_required":true,"owner":owner,"primary":id}),
        ));
    }
    settings::set(&a.db.lock().unwrap(), "desktop_local_account", owner)?;
    bot_config::ensure_main(a).await?;
    let Json(mut value) = bot_workbench::list(State(a.clone())).await?;
    a.hooks
        .lifecycle()
        .set_local_remote_target(a, owner.into(), id, &token)?;
    value["owner"] = json!(owner);
    value["primary"] = json!(id);
    Ok(Json(value))
}
