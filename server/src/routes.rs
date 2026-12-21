//! Core workbench HTTP handlers (bootstrap, retire, bot creation, task events/stop,
//! connector management, OAuth callbacks) and axum router assembly.
use crate::http_middleware::{conditional_etag, guard};
use crate::*;
use axum::{
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode},
    middleware as axum_middleware,
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
    Json, Router,
};
use rusqlite::{params, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::HashMap, sync::atomic::Ordering};

pub async fn bootstrap(State(a): State<App>) -> ApiResult {
    settings::place_currency(&a).await;
    let redirects: Vec<_> = a
        .origins()
        .iter()
        .filter(|o| !o.contains("localhost"))
        .map(|o| format!("{o}/api/oauth/callback"))
        .collect();
    let (owner_avatar, currency, rates, keep_awake, stay_online, entitlements) = {
        let c = a.read_db();
        (
            settings::owner_avatar(&c),
            settings::currency(&c),
            settings::rates(&a, &c),
            settings::keep_awake(&c),
            settings::stay_online(&c),
            quota::status(&a, &c)?,
        )
    };
    let in_team = a.hooks.policy().in_team(&a);
    let node_capabilities = json!({
        "terminal": computer::bot_shells(&a),
        "computer_use": !in_team,
        "remote_screen": !in_team,
        "local_chats": !in_team,
        "custom_vendors": true,
        "per_operation_approval": true,
        "personal_ssh": true,
        "widget_cards": true,
        "widget_sources": true,
    });
    Ok(Json(
        json!({"platform":std::env::consts::OS,"requires_full":cfg!(windows),"csrf_token":a.csrf,"connectors":a.connectors.catalog(&a),"runners":runner::catalog(&a),"redirect_uris":redirects,"cli_jobs":a.cli.snapshot(),"cli_updates":cli_setup::updates(&a),"owner_avatar":owner_avatar,"currency":currency,"rates":rates,"keep_awake":keep_awake,"stay_online":stay_online,"entitlements":entitlements,"node_capabilities":node_capabilities}),
    ))
}
/// The one request that is still answered once this backend has stopped taking work.
pub const RETIRE: &str = "/api/desktop-setup/retire";

#[derive(Default, Deserialize)]
pub struct RetireQuery {
    #[serde(default)]
    status_only: bool,
}

/// Stops this computer's backend from taking work, if none is under way, so the app can put a
/// newer one in its place: no run or queued message, no CLI being installed, upgraded or signed
/// in. The look and the stop are one step under the database lock, where every run is admitted,
/// so nothing starts between this answer and the restart. Asked again, it says yes again.
pub async fn retire(
    State(a): State<App>,
    headers: HeaderMap,
    Query(query): Query<RetireQuery>,
) -> ApiResult {
    if !desktop_setup::direct_local(&a, &headers) {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "只能在本设备上直接连接时停用后端".into(),
        ));
    }
    if query.status_only && !a.shutting_down.load(Ordering::SeqCst) {
        return Ok(Json(json!({"retired": false})));
    }
    Ok(Json(json!({"retired": retire_now(&a)?})))
}

/// The look and the stop in one step, for the app's backend swap and a team workbench's upgrade.
pub fn retire_now(a: &App) -> Result<bool, ApiError> {
    let c = a.db.lock().unwrap();
    if a.shutting_down.load(Ordering::SeqCst) {
        return Ok(true);
    }
    // Before a workbench is set up on this computer there is no task table: nothing runs.
    let tasks = schema::table_exists(&c, "tasks")?;
    let working = tasks
        && c.query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE status IN ('running','queued'))",
            [],
            |r| r.get(0),
        )?;
    if working || !a.stops.lock().unwrap().is_empty() {
        return Ok(false);
    }
    if tasks {
        // Some internal producers enqueue directly: until this process ends, the database
        // itself turns every new run away.
        c.execute_batch(
            "CREATE TEMP TRIGGER IF NOT EXISTS retired BEFORE INSERT ON main.tasks
             BEGIN SELECT RAISE(ABORT,'Server is shutting down'); END;",
        )?;
    }
    if !a.cli.close() {
        let _ = c.execute_batch("DROP TRIGGER IF EXISTS retired");
        return Ok(false);
    }
    a.shutting_down.store(true, Ordering::SeqCst);
    a.sync.close();
    a.warm_pool.close();
    #[cfg(windows)]
    let _ = computer::release_input();
    Ok(true)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewBot {
    #[serde(default)]
    pub idempotency_key: Option<String>,
    pub name: String,
    /// Left out, a bot starts on what the main bot runs.
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub vendor: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default = "bot_config::shape")]
    pub avatar_shape: String,
    #[serde(default = "bot_config::emoji")]
    pub avatar_emoji: String,
    #[serde(default = "bot_config::angle")]
    pub avatar_angle: i64,
    #[serde(default)]
    pub avatar_body: String,
    #[serde(default)]
    pub avatar_face: String,
    #[serde(default)]
    pub avatar_material: String,
    #[serde(default)]
    pub purpose: String,
}
#[derive(Deserialize)]
pub struct Made {
    #[serde(default)]
    pub quiet: bool,
}
/// A Bot the owner makes says hello (`bot_config::greet`); the mail helper and a bought Bot don't,
/// nor one made with `?quiet=true` (the acceptance fixtures, which start every Bot fresh).
pub async fn new_bot(
    State(a): State<App>,
    Query(made): Query<Made>,
    Json(b): Json<NewBot>,
) -> ApiResult {
    let purpose = b.purpose.clone();
    let bot = bot_config::create(a.clone(), b).await?;
    if !made.quiet {
        bot_config::greet(&a, &bot, None, &purpose)?;
        if a.hooks.telemetry().enabled(&a) {
            let count = hooks::count_active_bots(&a.read_db());
            a.hooks.telemetry().track(
                &a,
                "bot.created",
                json!({"source": "manual", "member_count": 1}),
            );
            a.hooks
                .telemetry()
                .update_user(&a, "user_set", json!({"active_bots_count": count}));
        }
    }
    Ok(bot)
}
#[derive(Deserialize)]
struct After {
    #[serde(default)]
    after: i64,
}
pub(crate) fn task_bot(c: &Connection, id: &str) -> rusqlite::Result<Option<String>> {
    c.query_row("SELECT bot_id FROM tasks WHERE id=?1", [id], |r| r.get(0))
        .optional()
}
async fn events(State(a): State<App>, Path(id): Path<String>, Query(q): Query<After>) -> ApiResult {
    let c = a.read_db();
    let mut s=c.prepare("SELECT id,task_id,kind,data,created_at FROM events WHERE task_id=?1 AND id>?2 ORDER BY id LIMIT 500")?;
    let events=s.query_map(params![id,q.after],|r|{let data:String=r.get(3)?;Ok(json!({"id":r.get::<_,i64>(0)?,"task_id":r.get::<_,String>(1)?,"kind":r.get::<_,String>(2)?,"data":serde_json::from_str::<Value>(&data).unwrap_or(json!({"text":data})),"created_at":r.get::<_,String>(4)?}))})?.collect::<Result<Vec<_>,_>>()?;
    Ok(Json(json!({"events":events})))
}
fn mark_delegation_stopped(c: &Connection, task: &str) -> rusqlite::Result<()> {
    let marked: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM events WHERE task_id=?1 AND kind='delegation_stopped')",
        [task],
        |r| r.get(0),
    )?;
    if !marked {
        event(
            c,
            task,
            "delegation_stopped",
            json!({"message":"Source and delegated work stopped by the owner"}),
        )?;
    }
    Ok(())
}
pub(crate) const STOP_REQUESTED: &str =
    "Stop requested; child termination is best effort, external effects cannot be undone";

pub(crate) fn halt(a: &App, c: &Connection, id: &str) -> rusqlite::Result<Vec<String>> {
    halt_with_reason(a, c, id, STOP_REQUESTED)
}

pub(crate) fn signal_stop(a: &App, task: &str) {
    if let Some(tx) = a.stops.lock().unwrap().get(task) {
        let _ = tx.send(true);
    }
}

pub fn halt_with_reason(
    a: &App,
    c: &Connection,
    id: &str,
    reason: &str,
) -> rusqlite::Result<Vec<String>> {
    halt_tasks(c, id, reason, |task| signal_stop(a, task))
}

pub(crate) fn halt_tasks(
    c: &Connection,
    id: &str,
    reason: &str,
    mut on_stop: impl FnMut(&str),
) -> rusqlite::Result<Vec<String>> {
    let mut family: std::collections::BTreeSet<String> =
        fleet::descendants(c, id)?.into_iter().collect();
    mark_delegation_stopped(c, id)?;
    family.insert(id.to_owned());
    let mut bots = Vec::new();
    for task in family {
        approvals::cancel_task(c, &task)?;
        let (bot, status): (String, String) = c.query_row(
            "SELECT bot_id,status FROM tasks WHERE id=?1",
            [&task],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if !["queued", "running"].contains(&status.as_str()) {
            continue;
        }
        on_stop(&task);
        c.execute("UPDATE tasks SET status='stopped',updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?1",[&task])?;
        event(c, &task, "stopped", json!({"message":reason}))?;
        bots.push(bot);
    }
    for (parent, _) in fleet::lineage(c, id)? {
        if parent != id {
            event(
                c,
                &parent,
                "delegation_result",
                json!({"task_id":id,"status":"stopped"}),
            )?;
        }
    }
    Ok(bots)
}
pub async fn stop(State(a): State<App>, Path(id): Path<String>, headers: HeaderMap) -> ApiResult {
    let (stopped, bot, mut bots, thread) = {
        let c = a.db.lock().unwrap();
        let bot = task_bot(&c, &id)?.ok_or_else(|| unknown("找不到这个任务"))?;
        a.hooks.policy().not_someone_elses(
            &a,
            &c,
            &headers,
            &id,
            "这是别人那一轮，只有发起的人和负责人能停",
        )?;
        let tx = c.unchecked_transaction()?;
        let thread = if a.hooks.policy().shared(&a) {
            a.hooks
                .policy()
                .central_task_thread(&tx, &id)
                .unwrap_or_default()
        } else {
            String::new()
        };
        bot_workbench::hold_after_stop(&tx, &bot, &id)?;
        let mut bots = halt(&a, &tx, &id)?;
        bots.extend(rooms::hush(&a, &tx, &id)?);
        let stopped = task(&tx, &id)?;
        tx.commit()?;
        (stopped, bot, bots, thread)
    };
    bots.sort();
    bots.dedup();
    sync_hub::bump_chat_for_thread(&a, &bot, &thread);
    for b in &bots {
        if b != &bot {
            a.sync.bump_chat(b);
        }
    }
    a.sync.bump_bots();
    a.sync.bump_waiting();
    for bot in bots {
        bot_workbench::drain(&a, &bot);
    }
    Ok(Json(stopped))
}

/// A standing yes was given with one account signed in. A new key or a new sign-in may be another
/// account's, so each of them starts from asking again, as a disconnect does.
pub fn forget_grants(a: &App, connector: &str) -> rusqlite::Result<()> {
    // Replacing one shared login changes the identity behind all of its services.
    let services = json!(a.connectors.login_services(connector)).to_string();
    let c = a.db();
    let tx = c.unchecked_transaction()?;
    tx.execute(
        "DELETE FROM connector_grants WHERE connector IN (SELECT value FROM json_each(?1))",
        [&services],
    )?;
    let pending = {
        let mut q = tx.prepare(
            "SELECT id,task_id,bot_id FROM connector_actions
             WHERE status='pending' AND connector IN (SELECT value FROM json_each(?1))",
        )?;
        let rows = q.query_map([&services], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (id, task, _) in &pending {
        approvals::cancel_action(&tx, task, id)?;
    }
    tx.commit()?;
    drop(c);
    if !pending.is_empty() {
        a.sync.bump_waiting();
        a.sync.bump_bots();
        for bot in pending
            .into_iter()
            .map(|(_, _, bot)| bot)
            .collect::<std::collections::HashSet<_>>()
        {
            a.sync.bump_chat(&bot);
            bot_workbench::drain(a, &bot);
        }
    }
    Ok(())
}
/// Saving proves nothing, so anything complete enough to try is tried straight away.
async fn save_connector(
    State(a): State<App>,
    Path(id): Path<String>,
    Json(values): Json<Map<String, Value>>,
) -> ApiResult {
    a.connectors.save(&id, &values).map_err(bad)?;
    if id == "notion" {
        connector_widgets::clear_notion_cache(&a);
    }
    forget_grants(&a, &id)?;
    a.sync.bump_boot();
    if a.connectors.status(&a, &id).map_err(bad)?["status"] == "disconnected" {
        return a.connectors.status(&a, &id).map(Json).map_err(bad);
    }
    let result = a.connectors.verify(&a, &id).await.map(Json).map_err(bad);
    a.sync.bump_boot();
    if result.is_ok() && a.hooks.telemetry().enabled(&a) {
        let category = if id == "github" {
            "github"
        } else if connectors::added(&id) {
            "mcp_custom"
        } else {
            "oauth_connector"
        };
        a.hooks.telemetry().track(
            &a,
            "connector.connected",
            json!({"category": category, "provider": id}),
        );
    }
    result
}
async fn verify_connector(State(a): State<App>, Path(id): Path<String>) -> ApiResult {
    a.connectors.verify(&a, &id).await.map(Json).map_err(bad)
}
async fn install_connector_cli(State(a): State<App>, Path(id): Path<String>) -> ApiResult {
    a.connectors
        .install_cli(&a, &id)
        .await
        .map(Json)
        .map_err(bad)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddedConnector {
    name: String,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    transport: Option<String>,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    args: Option<Vec<String>>,
    #[serde(default)]
    env: Option<BTreeMap<String, String>>,
}
fn shared_query_flag(query: &HashMap<String, String>) -> bool {
    query
        .get("shared")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}
/// An MCP server the owner names by its address or local stdio command.
async fn add_connector(
    State(a): State<App>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    Json(new): Json<AddedConnector>,
) -> ApiResult {
    let url = new.url.unwrap_or_default();
    let key = new.key.unwrap_or_default();
    let command = new.command.unwrap_or_default();
    let transport = new
        .transport
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let is_stdio = transport == Some("stdio")
        || (transport.is_none() && !command.trim().is_empty() && url.trim().is_empty());
    if is_stdio {
        if shared_query_flag(&query)
            || a.hooks.policy().shared(&a)
            || a.hooks.policy().member(&a).is_some()
        {
            return Err(ApiError(
                StatusCode::FORBIDDEN,
                "团队里的连接器由管理员在权限页添加".into(),
            ));
        }
        let args = new.args.unwrap_or_default();
        let env = new.env.unwrap_or_default();
        let result = a
            .connectors
            .add_stdio(&a, &new.name, &command, &args, &env)
            .await
            .map(Json)
            .map_err(bad);
        if result.is_ok() {
            a.sync.bump_boot();
            if a.hooks.telemetry().enabled(&a) {
                a.hooks.telemetry().track(
                    &a,
                    "connector.connected",
                    json!({"category": "mcp_custom", "provider": "mcp_stdio"}),
                );
            }
        }
        return result;
    }
    if a.hooks.policy().member(&a).is_some()
        && !(a.hooks.policy().shared(&a)
            && a.hooks.policy().admin(&headers)
            && a.hooks.policy().author(&a, &headers).is_some())
    {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "团队里的连接器由管理员在权限页添加".into(),
        ));
    }
    let result = a
        .connectors
        .add(&a, &new.name, &url, &key)
        .await
        .map(Json)
        .map_err(bad);
    if result.is_ok() {
        a.sync.bump_boot();
        if a.hooks.telemetry().enabled(&a) {
            a.hooks.telemetry().track(
                &a,
                "connector.connected",
                json!({"category": "mcp_custom", "provider": "mcp_http"}),
            );
        }
    }
    result
}
fn extract_import_config_raw(body: &str) -> Result<String, String> {
    if body.len() > 256 * 1024 + 1024 {
        return Err("Config JSON exceeds 256 KiB limit".into());
    }
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(body.trim()) {
        if map.len() == 1 {
            for key in ["raw", "json", "config", "content"] {
                if let Some(val) = map.get(key) {
                    if let Some(s) = val.as_str() {
                        return Ok(s.to_owned());
                    }
                    if val.is_object() && val.get("mcpServers").is_some() {
                        return serde_json::to_string(val)
                            .map_err(|_| "Invalid MCP JSON config".to_owned());
                    }
                }
            }
        }
    }
    Ok(body.to_owned())
}
/// Batch-imports MCP servers from a `claude_desktop_config.json`-style payload (personal mode only).
async fn import_connectors(
    State(a): State<App>,
    Query(query): Query<HashMap<String, String>>,
    body: String,
) -> ApiResult {
    if shared_query_flag(&query)
        || a.hooks.policy().shared(&a)
        || a.hooks.policy().member(&a).is_some()
    {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "团队里的连接器由管理员在权限页添加".into(),
        ));
    }
    let raw = extract_import_config_raw(&body).map_err(bad)?;
    let result = a.connectors.import_mcp_json(&a, &raw).await.map_err(bad)?;
    if result["added"].as_array().is_some_and(|a| !a.is_empty()) {
        a.sync.bump_boot();
        if a.hooks.telemetry().enabled(&a) {
            a.hooks.telemetry().track(
                &a,
                "connector.connected",
                json!({"category": "mcp_custom", "provider": "mcp_import"}),
            );
        }
    }
    Ok(Json(result))
}
async fn disconnect_connector(State(a): State<App>, Path(id): Path<String>) -> ApiResult {
    a.connectors.disconnect(&id).map_err(bad)?;
    if id == "notion" {
        connector_widgets::clear_notion_cache(&a);
    }
    forget_grants(&a, &id)?;
    a.sync.bump_boot();
    if let Ok(status) = a.connectors.status(&a, &id) {
        return Ok(Json(status));
    }
    unlist_connector(&a, &id)?;
    a.sync.bump_bots();
    Ok(Json(json!({"id":id,"removed":true})))
}
/// An added server is gone altogether, so nothing may keep pointing at it.
pub fn unlist_connector(a: &App, id: &str) -> rusqlite::Result<()> {
    a.db.lock().unwrap().execute(
        "UPDATE bot_metadata SET connectors=(SELECT json_group_array(value) FROM json_each(bot_metadata.connectors) WHERE value<>?1) WHERE connectors IS NOT NULL AND EXISTS(SELECT 1 FROM json_each(bot_metadata.connectors) WHERE value=?1)",
        [id],
    )?;
    Ok(())
}
/// Only a desktop session signs in: its own (`RemoteTarget`) or one the host forwards (`OAuthScope`).
async fn connect_connector(
    State(a): State<App>,
    Path(id): Path<String>,
    target: Option<axum::Extension<hooks::RemoteTarget>>,
    forwarded: Option<axum::Extension<hooks::OAuthScope>>,
    #[cfg(unix)] launch: Option<axum::Extension<hooks::GithubSession>>,
) -> ApiResult {
    if a.hooks.policy().shared(&a) && connectors::added(&id) {
        return Err(bad("团队自定义连接器请使用服务专用 API Key"));
    }
    let scope = hooks::OAuthScope::resolve(&a, forwarded, target)?
        .ok_or_else(|| bad("请在 Genmubot 客户端里连接"))?;
    #[cfg(unix)]
    if id == "github" && a.hooks.policy().shared(&a) {
        let axum::Extension(launch) =
            launch.ok_or_else(|| bad("请在团队连接器中启动 GitHub 授权"))?;
        return a
            .connectors
            .connect_team_github(&scope.origin, scope.parts(), launch.device(), |state| {
                launch.proof(state, &scope.origin)
            })
            .await
            .map(Json)
            .map_err(bad);
    }
    a.connectors
        .connect_desktop(&a, &id, &scope.origin, scope.parts(), scope.mcp_callback)
        .await
        .map(Json)
        .map_err(bad)
}
#[derive(Deserialize)]
struct OAuthReturn {
    code: Option<String>,
    state: Option<String>,
}
/// A hosted connector's sign-in comes back here; the real callback is under `/api`.
pub(crate) async fn mcp_callback(uri: axum::http::Uri) -> impl IntoResponse {
    (
        [
            (axum::http::header::CACHE_CONTROL, "no-store"),
            (axum::http::header::REFERRER_POLICY, "no-referrer"),
        ],
        Redirect::to(&match uri.query() {
            Some(query) => format!("/api/oauth/callback?{query}"),
            None => "/api/oauth/callback".to_owned(),
        }),
    )
}
async fn oauth_callback(
    State(a): State<App>,
    Query(back): Query<OAuthReturn>,
    headers: HeaderMap,
    target: Option<axum::Extension<hooks::RemoteTarget>>,
    forwarded: Option<axum::Extension<hooks::OAuthScope>>,
) -> Response {
    let language = settings::browser_language(&headers);
    let is_forwarded = forwarded.is_some();
    let scope = hooks::OAuthScope::resolve(&a, forwarded, target);
    // A mailbox's Microsoft sign-in comes back here too, under a state of its own.
    let code = back.code.as_deref().filter(|code| {
        !code.is_empty() && code.len() <= 8192 && !code.chars().any(char::is_control)
    });
    match scope {
        Err(_) => return oauth_html::oauth_receipt(language, false),
        Ok(Some(scope)) => {
            if let Some(state) = back.state.as_deref() {
                if let Some(done) = mail::microsoft::finish(&a, code, state, Some(&scope)).await {
                    if done && a.hooks.telemetry().enabled(&a) {
                        a.hooks.telemetry().track(
                            &a,
                            "connector.connected",
                            json!({"category": "mail", "provider": "outlook"}),
                        );
                    }
                    return if is_forwarded {
                        Json(json!({"connected": done.then_some(mail::CONNECTOR)})).into_response()
                    } else {
                        oauth_html::oauth_receipt(language, done)
                    };
                }
            }
            let connected = match (back.code.as_deref(), back.state.as_deref()) {
                (Some(code), Some(state))
                    if !code.is_empty()
                        && code.len() <= 8192
                        && !code.chars().any(char::is_control) =>
                {
                    a.connectors
                        .finish_desktop(&a, code, state, &scope.origin, scope.parts(), || {
                            scope.current(&a)
                        })
                        .await
                        .ok()
                        .filter(|id| {
                            if *id == "notion" {
                                connector_widgets::clear_notion_cache(&a);
                            }
                            forget_grants(&a, id).is_ok()
                        })
                }
                (_, Some(state)) => {
                    a.connectors
                        .discard_desktop(state, &scope.origin, scope.parts());
                    None
                }
                _ => None,
            };
            if let Some(id) = connected {
                if a.hooks.telemetry().enabled(&a) {
                    let category = if id == "github" {
                        "github"
                    } else {
                        "oauth_connector"
                    };
                    a.hooks.telemetry().track(
                        &a,
                        "connector.connected",
                        json!({"category": category, "provider": id}),
                    );
                }
            }
            // Desktop callbacks never send vendor errors, codes, state or tokens to a page/log.
            return if is_forwarded {
                Json(json!({"connected":connected})).into_response()
            } else {
                oauth_html::oauth_receipt(language, connected.is_some())
            };
        }
        Ok(None) => {}
    }
    // A mailbox's sign-in started without a desktop session; a connector's never is.
    if let Some(state) = back.state.as_deref() {
        if let Some(done) = mail::microsoft::finish(&a, code, state, None).await {
            return oauth_html::oauth_receipt(language, done);
        }
    }
    oauth_html::oauth_receipt(language, false)
}
async fn github_wait(
    State(a): State<App>,
    Path(state): Path<String>,
    #[cfg(unix)] forwarded: Option<axum::Extension<hooks::OAuthScope>>,
    #[cfg(unix)] session: Option<axum::Extension<hooks::GithubSession>>,
) -> ApiResult {
    #[cfg(unix)]
    let scope = forwarded
        .as_ref()
        .zip(session.as_ref())
        .map(|(scope, session)| (scope.origin.as_str(), scope.parts(), session.device()));
    #[cfg(not(unix))]
    let scope = None;
    let current = || {
        #[cfg(unix)]
        return session
            .as_ref()
            .is_some_and(|session| session.check().is_ok());
        #[cfg(not(unix))]
        false
    };
    let reply = a
        .connectors
        .github_wait(&a, &state, scope, current)
        .await
        .map(Json)
        .map_err(bad);
    if let Ok(Json(ref value)) = reply {
        if value["status"] == "connected" && a.hooks.telemetry().enabled(&a) {
            a.hooks.telemetry().track(
                &a,
                "connector.connected",
                json!({"category": "github", "provider": "github"}),
            );
        }
    }
    reply
}
async fn github_installed(State(a): State<App>, headers: HeaderMap) -> Response {
    let language = settings::browser_language(&headers);
    // A desktop server has no browser workbench to land on.
    if a.desktop {
        oauth_html::oauth_receipt(language, true)
    } else {
        Redirect::to("/?connected=github").into_response()
    }
}

pub fn router(a: App) -> Router {
    workbench_router(a, Router::new())
}
pub fn workbench_router(a: App, extra: Router<App>) -> Router {
    business_router(
        &a,
        extra.merge(a.hooks.lifecycle().extra_workbench_routes()),
    )
    .route("/api/bootstrap", get(bootstrap))
    .layer(axum_middleware::from_fn_with_state(a.clone(), guard))
    .with_state(a)
}
pub fn business_router(a: &App, extra: Router<App>) -> Router<App> {
    extra
        .merge(fleet::routes())
        .merge(channels::routes(&a.channels))
        .merge(space::routes())
        .merge(skills::routes())
        .merge(desktop_preferences::routes())
        .merge(mail::routes())
        .merge(a.hooks.lifecycle().extra_business_routes())
        .merge(vault::routes())
        .route("/api/sync/wait", get(sync_hub::wait_route))
        .route(
            "/api/readiness",
            get(|State(a): State<App>| async move { Json(readiness::inspect(&a)) }),
        )
        .route(
            "/api/{*rest}",
            axum::routing::any(|| async {
                ApiError(StatusCode::NOT_FOUND, "未知的 API 地址".into())
            }),
        )
        .route("/api/bots", get(bot_workbench::listed).post(new_bot))
        .route("/api/cat", post(cat::claim))
        .route(
            "/api/bots/{id}",
            get(bot_workbench::detail)
                .patch(bot_config::patch)
                .delete(bot_config::delete),
        )
        .route(
            "/api/bots/{id}/with-files",
            axum::routing::delete(bot_config::delete_with_files),
        )
        .route(
            "/api/bot-groups",
            get(bot_config::groups).post(bot_config::create_group),
        )
        .route(
            "/api/bot-groups/{id}",
            axum::routing::delete(bot_config::delete_group),
        )
        .route("/api/bots/{id}/chat", get(bot_workbench::chat_route))
        .route(
            "/api/bots/{id}/development-readiness",
            get(readiness::development),
        )
        .route("/api/bots/{id}/read", post(bot_workbench::receipts::read))
        .route("/api/bots/{id}/processes", get(processes::list))
        .route("/api/bots/{id}/pulls", get(bot_pulls::list))
        .route(
            "/api/bots/{id}/turns/{task}/github-ci",
            get(bot_pulls::ci::route),
        )
        .route("/api/bots/{id}/processes/{pid}/stop", post(processes::stop))
        .route(
            "/api/bots/{id}/turns/{task}",
            axum::routing::delete(bot_workbench::forget),
        )
        .route(
            "/api/bots/{id}/turns/{task}/revert",
            post(checkpoints::revert_route),
        )
        .route(
            "/api/bots/{id}/turns/{task}/reapply",
            post(checkpoints::reapply_route),
        )
        .route("/api/bots/{id}/turns/{task}/retry", post(rooms::retry))
        .route(
            "/api/bots/{id}/messages",
            post(bot_workbench::send_route).get(bot_workbench::receipt),
        )
        .route(
            "/api/bots/{id}/queued/{task}",
            axum::routing::patch(bot_workbench::edit_queued).delete(bot_workbench::cancel_queued),
        )
        .route(
            "/api/bots/{id}/threads/compact",
            post(bot_workbench::compact_thread),
        )
        .route(
            "/api/bots/{id}/threads/fork",
            post(bot_workbench::fork_thread),
        )
        .route(
            "/api/bots/{id}/threads/{thread}",
            axum::routing::delete(bot_workbench::close_thread)
                .patch(bot_workbench::pick_thread_model),
        )
        .route(
            "/api/bots/{id}/threads/{thread}/meta",
            axum::routing::patch(bot_workbench::threads::set_meta),
        )
        .route(
            "/api/bots/{id}/recent-cards",
            get(bot_workbench::bookmarks::recent_cards),
        )
        .route(
            "/api/bots/{id}/bookmarks",
            get(bot_workbench::bookmarks::list).post(bot_workbench::bookmarks::add),
        )
        .route(
            "/api/bots/{id}/bookmarks/{entry_id}",
            axum::routing::delete(bot_workbench::bookmarks::remove),
        )
        .route(
            "/api/bots/{id}/export",
            get(bot_workbench::export::get_export),
        )
        .route(
            "/api/bots/{id}/export-space",
            post(bot_workbench::export::export_to_space),
        )
        .route("/api/bots/{id}/reactions", post(reactions::set))
        .route("/api/rooms", post(rooms::create))
        .route("/api/rooms/{id}/coordination", post(rooms::coordinate))
        .route("/api/rooms/{id}/members", post(rooms::set_members))
        .route(
            "/api/rooms/{id}/mode",
            axum::routing::patch(rooms::set_mode),
        )
        .route("/api/rooms/{id}/summarize", post(rooms::summarize))
        .route(
            "/api/bots/{id}/attachments",
            get(attachments::list_route)
                .post(attachments::upload_route)
                .layer(DefaultBodyLimit::max(attachments::FILE_LIMIT)),
        )
        .route(
            "/api/bots/{id}/attachments/{attachment_id}",
            axum::routing::delete(attachments::delete),
        )
        .route(
            "/api/bots/{id}/attachments/{attachment_id}/download",
            get(attachments::download),
        )
        .route(
            "/api/bots/{id}/background",
            get(backgrounds::get)
                .post(backgrounds::set)
                .delete(backgrounds::clear)
                .layer(DefaultBodyLimit::max(backgrounds::SIZE_LIMIT)),
        )
        .route("/api/bots/{id}/files", get(attachments::files))
        .route(
            "/api/bots/{id}/files/search",
            get(attachments::workspace_files::search),
        )
        .route("/api/bots/{id}/skills", get(dev_context::skills))
        .route("/api/bots/{id}/dev-context", get(dev_context::dev_context))
        .route("/api/dev-overview", get(dev_context::dev_overview))
        .route("/api/team/dev-overview", get(dev_context::dev_overview))
        .route(
            "/api/bots/{id}/turns/{task}/steps",
            get(dev_context::turn_steps),
        )
        .route(
            "/api/bots/{id}/files/download",
            get(attachments::file_download),
        )
        .route(
            "/api/bots/{id}/files/attach",
            post(attachments::draft_from_workspace),
        )
        .route(
            "/api/bots/{id}/routines",
            get(routines::list_route).post(routines::watch_route),
        )
        .route(
            "/api/routines",
            get(routines::all_route).post(routines::create_route),
        )
        .route(
            "/api/routines/{id}",
            axum::routing::patch(routines::set_enabled).delete(routines::delete_route),
        )
        .route("/api/routines/{id}/run", post(routines::run_now))
        .route("/api/routines/{id}/retry", post(routines::retry_now))
        .route("/api/routines/{id}/runs", get(routines::runs))
        .route("/api/search", get(search::search))
        .route("/api/bots/{id}/memory", get(memory::get_bot))
        .route("/api/bots/{id}/memory/compact", post(memory::compact))
        .route("/api/bots/{id}/soul", get(memory::get_soul))
        .route("/api/bots/{id}/personality", post(personality::set))
        .route("/api/memory", get(memory::get_shared))
        .route("/api/memory/history", get(memory::history))
        .route("/api/memory/restore", post(memory::restore))
        .route("/api/islands", get(islands::list_route))
        .route(
            "/api/islands/{id}",
            axum::routing::delete(islands::delete_route).patch(islands::change),
        )
        .route("/api/islands/mail", post(mail::create_route))
        .route("/api/islands/connector", post(connector_widgets::create))
        .route(
            "/api/connector-widgets/calendar",
            get(connector_widgets::calendar),
        )
        .route(
            "/api/connector-widgets/calendar/events",
            post(connector_widgets::calendar_create),
        )
        .route(
            "/api/connector-widgets/calendar/rsvp",
            post(connector_widgets::calendar_rsvp),
        )
        .route(
            "/api/connector-widgets/notion",
            get(connector_widgets::notion),
        )
        .route(
            "/api/connector-widgets/notion/page",
            get(connector_widgets::notion_page).post(connector_widgets::notion_save),
        )
        .route(
            "/api/connector-widgets/notion/page/delete",
            post(connector_widgets::notion_delete),
        )
        .route("/api/mail/{island}/login", post(mail::login_route))
        .route("/api/mail/{island}/logout", post(mail::logout_route))
        .route(
            "/api/mail/{island}/settings",
            axum::routing::patch(mail::settings_route),
        )
        .route("/api/mail/{island}/bot", post(mail::bot_route))
        .route(
            "/api/mail/{island}/raw/{id}/{n}",
            get(mail::attachment_route),
        )
        .route(
            "/api/mail/{island}/{*rest}",
            get(mail::owner_route)
                .post(mail::owner_route)
                .patch(mail::owner_route)
                .delete(mail::owner_route)
                // The attachments in base64, with room for the words.
                .layer(DefaultBodyLimit::max(
                    mail::FILES_LIMIT / 3 * 4 + 8 * 1024 * 1024,
                )),
        )
        .route("/api/islands/{id}/code", get(islands::code))
        .route(
            "/api/islands/{id}/data",
            get(islands::data_route)
                .post(islands::keep)
                .layer(DefaultBodyLimit::max(islands::DATA_LIMIT)),
        )
        .route(
            "/api/islands/{id}/sources/{name}",
            post(islands::source_route),
        )
        .route("/api/islands/{id}/image", post(islands::image))
        .route("/api/islands/{id}/approve", post(islands::approve))
        .route(
            "/api/islands/{id}/secrets/{name}",
            axum::routing::put(islands::put_secret).delete(islands::delete_secret),
        )
        .route("/api/islands/{id}/request", post(islands::request))
        .route("/api/tasks/{id}/events", get(events))
        .route("/api/tasks/{id}/stop", post(stop))
        .route("/api/actions/waiting", get(approvals::waiting))
        .route("/api/actions/batch", post(approvals::batch_route))
        .route("/api/actions/{id}/approve", post(approvals::approve_route))
        .route("/api/actions/{id}/edit", post(approvals::edit_route))
        .route("/api/actions/{id}/reject", post(approvals::reject_route))
        .route("/api/actions/{id}/answer", post(approvals::answer_route))
        .route(
            "/api/connectors/{id}/credentials",
            post(save_connector).delete(disconnect_connector),
        )
        .route(
            "/api/connectors",
            get(|State(a): State<App>| async move {
                Json(json!({"connectors": a.connectors.catalog(&a)}))
            })
            .post(add_connector),
        )
        .route("/api/connectors/import", post(import_connectors))
        .route("/api/connectors/{id}/verify", post(verify_connector))
        .route("/api/connectors/{id}/install", post(install_connector_cli))
        .route("/api/connectors/{id}/connect", post(connect_connector))
        .route("/api/oauth/callback", get(oauth_callback))
        .route("/api/connectors/github/wait/{state}", post(github_wait))
        // The same verified list as the project-updates picker; the client reads only `name`.
        .route(
            "/api/connectors/github/repositories",
            get(project_updates::repositories),
        )
        .route("/api/project-updates", get(project_updates::get))
        .route("/api/project-updates/pull", get(project_updates::pull))
        .route(
            "/api/project-updates/pull/preview",
            get(project_updates::pull_preview),
        )
        .route(
            "/api/project-updates/pull/files",
            get(project_updates::pull_files),
        )
        .route(
            "/api/project-updates/pull/review",
            post(project_updates::pull_review),
        )
        .route(
            "/api/project-updates/pull/comment",
            post(project_updates::pull_comment),
        )
        .route(
            "/api/project-updates/pull/merge",
            post(project_updates::pull_merge),
        )
        .route(
            "/api/project-updates/repositories",
            get(project_updates::repositories),
        )
        .route(
            "/api/developer/preview-provider",
            get(bot_pulls::preview::personal_read)
                .put(bot_pulls::preview::personal_save)
                .delete(bot_pulls::preview::personal_remove),
        )
        .route("/api/oauth/github/installed", get(github_installed))
        .route("/api/local-chats", get(local_chats::list))
        .route(
            "/api/local-chats/upgrade/preview",
            post(upgrade::preview).layer(DefaultBodyLimit::max(upgrade::REQUEST_LIMIT)),
        )
        .route(
            "/api/local-chats/upgrade",
            post(upgrade::upgrade).layer(DefaultBodyLimit::max(upgrade::REQUEST_LIMIT)),
        )
        .route("/api/usage", get(usage::route))
        .route("/api/usage/export", get(usage::export_csv))
        .route(
            "/api/usage/budget",
            get(usage::get_budget).put(usage::put_budget),
        )
        .route("/api/usage/limits", get(limits::route))
        .route(storage::ROUTE, get(storage::route))
        .route(
            "/api/backups",
            get(backup::list_route).post(backup::create_route),
        )
        .route(
            "/api/backups/import",
            post(backup::import_route).layer(DefaultBodyLimit::max(backup::ARCHIVE_LIMIT)),
        )
        .route(
            "/api/backups/{id}",
            axum::routing::delete(backup::delete_route),
        )
        .route(
            "/api/backups/{id}/archive",
            get(|| async {
                ApiError(
                    StatusCode::UPGRADE_REQUIRED,
                    "请更新 Genmubot 后再导出加密备份".into(),
                )
            })
            .post(backup::transfer::export)
            .layer(DefaultBodyLimit::max(8192)),
        )
        .route("/api/backups/transfers", post(backup::transfer::upload))
        .route(
            "/api/backups/transfers/{transfer}",
            get(backup::transfer::status).delete(backup::transfer::close),
        )
        .route(
            "/api/backups/transfers/{transfer}/chunks/{offset}",
            get(backup::transfer::download)
                .post(backup::transfer::append)
                .layer(DefaultBodyLimit::max(backup::transfer::CHUNK)),
        )
        .route(
            "/api/backups/transfers/{transfer}/restore",
            post(backup::transfer::restore).layer(DefaultBodyLimit::max(8192)),
        )
        .route("/api/settings", get(settings::get).patch(settings::patch))
        .route("/api/providers", get(providers::list))
        .merge(providers::management(a))
        .route("/api/computers", get(computer::list))
        .route(
            "/api/computers/{id}/control",
            get(computer::control_status).post(computer::control),
        )
        .route("/api/computers/{id}/screen", post(computer::screen))
        .route("/api/computers/{id}/input", post(computer::input))
        .route("/api/computers/{id}/terminal", post(computer::terminal))
        .route("/api/computers/{id}/stream", post(computer::stream))
        .route("/api/computers/{id}/direct", post(computer::direct))
        .route("/api/computers/{id}/displays", post(computer::displays))
        .route(
            "/api/computers/{id}/clipboard",
            post(computer::clipboard).layer(DefaultBodyLimit::max(4 << 20)),
        )
        .route("/api/computers/{id}/power", post(computer::power))
        .route(
            "/api/computers/{id}/files",
            post(computer::files_route).layer(DefaultBodyLimit::max(2 << 20)),
        )
        .route("/api/computers/{id}/ping", post(computer::ping))
        .route("/api/computers/{id}/browser", post(computer::browser))
        .route(
            "/api/computers/relay-stream/{token}",
            post(computer::relay_stream).layer(DefaultBodyLimit::disable()),
        )
        .route("/api/computers/poll", post(computer::poll))
        .route(
            "/api/computers/result",
            post(computer::finish).layer(DefaultBodyLimit::max(computer::RESULT_LIMIT)),
        )
        .route(
            "/api/computers/{id}/permissions",
            post(computer::permissions),
        )
        .route(
            "/api/bots/{id}/computer-grants",
            axum::routing::delete(computer::revoke),
        )
        .route(
            "/api/bots/{id}/tool-grants",
            axum::routing::delete(approvals::revoke),
        )
        .route("/api/market/status", get(market::status))
        .route("/api/market/signin", post(market::sign_in))
        .route("/api/market/do/{*path}", post(market::act))
        .route("/api/market/listings", get(market::listings))
        .route("/api/market/listings/{id}", get(market::listing))
        .route("/api/market/me", get(market::me))
        .route(
            "/api/market/licenses/{id}/install",
            post(market::install_license),
        )
        .route(
            "/api/market/bots/{id}/update",
            get(market::update_preview).post(market::update),
        )
        .route(
            "/api/market/bots/{id}",
            axum::routing::patch(market::set_network),
        )
        .route("/api/market/bots/{id}/resume", post(market::resume))
        .route("/api/market/package/preview", post(market::preview))
        .route("/api/market/package/publish", post(market::publish))
        .route("/api/market/package/export", post(market::export))
        .route(
            "/api/market/package/import",
            post(market::import).layer(DefaultBodyLimit::max(bot_package::PACKAGE_LIMIT + 4096)),
        )
        .layer(axum_middleware::from_fn_with_state(
            a.clone(),
            conditional_etag,
        ))
        .layer(axum_middleware::from_fn(gzip_response))
        .layer(axum::extract::DefaultBodyLimit::max(64 * 1024))
}
