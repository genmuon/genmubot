//! What this computer's own port answers beside the workbench it shows.
use super::*;
use axum::http::header;

/// Whose workbench this desktop keeps, and its ID.
#[derive(Clone)]
pub struct LocalPrimary {
    pub owner: String,
    pub id: Uuid,
}

/// What a desktop's window asks of its own computer in either edition.
pub fn machine_routes() -> Router<App> {
    Router::new()
        // Only the local desktop router serves the personal Space location.
        .route(
            "/api/space/folder",
            get(crate::space::kept_at).post(crate::space::root::choose),
        )
        // Asked of this computer's own backend, signed in or not, before a hot update of it.
        .route(crate::RETIRE, post(crate::retire))
}

pub fn routes() -> Router<App> {
    machine_routes()
        .route("/api/desktop-setup/session", get(session))
        .route("/api/desktop-setup/bootstrap", get(selected_bootstrap))
}

async fn session(State(a): State<App>, headers: HeaderMap) -> ApiResult {
    check_launch(&a, &headers)?;
    Ok(Json(json!({
        "local_only": true,
        "configured": false,
        "signed_in": false,
        "csrf_token": a.csrf,
    })))
}

async fn selected_bootstrap(State(a): State<App>, headers: HeaderMap) -> ApiResult {
    check_handoff(&a, &headers)?;
    let mut value = crate::bootstrap(State(a.clone())).await?.0;
    value["csrf_token"] = json!(a.csrf);
    if let Some(origin) = &a.desktop_origin {
        value["redirect_uris"] = json!([format!("{origin}/api/oauth/callback")]);
    }
    value["owner"] = json!("local");
    value["primary"] = json!("local");
    Ok(Json(value))
}

/// Only the app that started this backend gets its session.
pub fn check_launch(a: &App, headers: &HeaderMap) -> Result<(), ApiError> {
    let launch = headers
        .get("x-genmubot-launch")
        .and_then(|v| v.to_str().ok());
    if a.launch
        .as_deref()
        .is_some_and(|token| launch != Some(token))
    {
        return Err(ApiError(StatusCode::FORBIDDEN, "无效的桌面会话".into()));
    }
    Ok(())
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

/// Native-CSRF authenticated handoff. Ordinary csrf-empty business reads cannot bootstrap a new target.
pub fn check_handoff(a: &App, headers: &HeaderMap) -> Result<(), ApiError> {
    if !direct_local(a, headers)
        || headers.get("x-csrf-token").and_then(|v| v.to_str().ok()) != Some(&a.csrf)
    {
        return Err(ApiError(StatusCode::FORBIDDEN, "无效的桌面会话".into()));
    }
    Ok(())
}
