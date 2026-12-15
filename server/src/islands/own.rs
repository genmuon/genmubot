//! Genmubot itself as a widget connector. Reads name a path in `READS`; the owner allows
//! each widget version once. Until then the Bot sees fixed field descriptions, never the data.
//! Requests name a change in `genmubot_widget::CHANGES`; only direct appearance events skip
//! a separate confirmation.
use super::*;
use tower::ServiceExt;

pub const CONNECTOR: &str = genmubot_widget::OWN;

/// Public paths under /api (`*` is one segment), approval categories, and field descriptions.
/// Left out: /state (carries the request token),
/// sign-in and payments, mail and other connected accounts, files' contents, Telegram pairing,
/// the market, another computer's screen, and anything that changes something when read.
pub(super) const READS: [(&str, &str, &str); 23] = [
    (
        "/computers",
        "电脑列表",
        r#"{"computers":[{"id":"string","name":"string","os":"string","installed":"boolean","online":"boolean","control":"string"}]}"#,
    ),
    (
        "/usage",
        "用量",
        r#"{"scanning":"boolean","done":"number","total":"number","days":"number","priced":"boolean","totals":{"requests":"number","input":"number","cached":"number","cache_write":"number","output":"number","tokens":"number","cost":"number|null"},"daily":[{"day":"string","provider":"string","requests":"number","tokens":"number","cost":"number|null"}],"models":[{"provider":"string","model":"string","requests":"number","tokens":"number","cost":"number|null"}],"limits":[{"id":"string","name":"string|null","seen_at":"number","windows":[{}]}]}"#,
    ),
    (
        "/usage/limits",
        "用量",
        r#"{"empty":"string","bars":[{"provider":"string","color":"string|null","left":"number","tip":"string"}],"groups":[{"id":"string","provider":"string","color":"string|null","name":"string|null","rows":[{"label":"string","left":"number","reset":"string"}]}]}"#,
    ),
    // The list says what each Bot said last and is doing now, so the owner is asked for both.
    (
        "/bots",
        "Bot 列表和最新消息",
        r#"{"bots":[{"id":"string","name":"string","provider":"string","project":"string","created_at":"string","model":"string|null","effort":"string|null","last_preview":"string","last_failed":"boolean","queued_count":"number","pending_actions":"number","sleeping":"boolean"}]}"#,
    ),
    (
        "/bots/overview",
        "Bot 列表和最新消息",
        r#"{"bots":[{"id":"string","name":"string","doing":"string|null","queued":"number","waiting":"number","runs":"number","tokens":"number","cap":"number|null"}]}"#,
    ),
    (
        "/bots/*",
        "Bot 列表和最新消息",
        r#"{"bot":{"id":"string","name":"string","provider":"string","project":"string","created_at":"string","model":"string|null","effort":"string|null","last_preview":"string","last_failed":"boolean","queued_count":"number","pending_actions":"number","sleeping":"boolean"}}"#,
    ),
    (
        "/bot-groups",
        "Bot 列表和最新消息",
        r#"{"groups":[{"id":"string|null","name":"string"}]}"#,
    ),
    (
        "/bots/*/chat",
        "聊天记录",
        r#"{"bot":{"id":"string","name":"string"},"entries":[{"id":"number","cursor":"number","task_id":"string","kind":"string","content":"string|null","created_at":"string","event":"object|null"}],"tasks":[{"id":"string","status":"string"}],"threads":[{}],"actions":[{}],"reactions":[{}],"next_cursor":"number","has_more":"boolean","older":"boolean","forgotten":"any"}"#,
    ),
    (
        "/search",
        "聊天记录",
        r#"{"hits":[{"entry_id":"number","bot_id":"string","from":"string","text":"string","created_at":"string","thread":"string"}]}"#,
    ),
    (
        "/tasks/*/events",
        "聊天记录",
        r#"{"events":[{"id":"number","task_id":"string","kind":"string","data":"any","created_at":"string"}]}"#,
    ),
    ("/bots/*/memory", "记忆和人格", r#"{"text":"string"}"#),
    ("/bots/*/soul", "记忆和人格", r#"{"text":"string"}"#),
    ("/memory", "记忆和人格", r#"{"text":"string"}"#),
    (
        "/bots/*/attachments",
        "文件列表",
        r#"{"attachments":[{"id":"string","bot_id":"string","filename":"string","size_bytes":"number","status":"string","created_at":"string","stored_path":"string|null"}]}"#,
    ),
    (
        "/bots/*/files",
        "文件列表",
        r#"{"path":"string","entries":[{"name":"string","path":"string","directory":"boolean","size_bytes":"number|null","modified_at":"number|null"}]}"#,
    ),
    (
        "/bots/*/routines",
        "定时任务",
        r#"{"routines":[{"id":"string","bot_id":"string","name":"string","schedule":"string","prompt":"string","enabled":"boolean","next_run_at":"number","last_run_at":"number|null","quiet":"boolean","failure_count":"number","last_error":"string|null"}]}"#,
    ),
    (
        "/routines/*/runs",
        "定时任务",
        r#"{"runs":[{"status":"string","at":"number|null","reply":"string|null"}]}"#,
    ),
    (
        "/bots/*/processes",
        "后台进程",
        r#"[{"pid":"number","command":"string"}]"#,
    ),
    (
        "/actions/waiting",
        "待批准的事",
        r#"{"actions":[{"id":"string","bot_id":"string","task_id":"string","connector":"string","request":{},"status":"string","result":"any","created_at":"string","expires_at":"number"}]}"#,
    ),
    (
        "/settings",
        "设置",
        r#"{"currency":"string","rates":{},"version":"string","build":{},"os":"string","data_dir":"string","keep_awake":"boolean"}"#,
    ),
    (
        "/providers",
        "设置",
        r#"{"providers":[{"id":"string","name":"string","signed_in":"boolean|null","account":"string|null","models":[{"id":"string","name":"string"}]}],"vendors":[{"id":"string","name":"string","engine":"string"}],"presets":[{"id":"string","name":"string","engine":"string","keys_page":"string"}]}"#,
    ),
    (
        "/readiness",
        "设置",
        r#"{"os":"string","runners_enabled":"boolean","providers":[{"id":"string","binary":"string","installed":"boolean","enabled":"boolean","blockers":["string"]}]}"#,
    ),
    (
        "/islands",
        "挂件列表",
        r#"{"islands":[{"id":"string","bot_id":"string","name":"string","version":"string","data_version":"string","emoji":"string|null","pinned":"boolean","kind":"string|null","frozen":"boolean","schedule_error":"string|null","manifest":{},"approval":{"needed":"boolean","granted":"boolean","asks":["string"]}}]}"#,
    ),
];

/// Of the look, what a widget may set: colours stay with the picker, which knows what the
/// account bought.
const LOOK: [&str; 6] = [
    "themeMode",
    "glassMode",
    "glassClay",
    "glassTint",
    "fontSize",
    "uiSize",
];

fn description(get: &str) -> Option<(&'static str, &'static str)> {
    let path = get.split('?').next()?;
    READS
        .iter()
        .find(|(pattern, ..)| genmubot_widget::fits(pattern, path))
        .map(|(_, what, shape)| (*what, *shape))
}

/// What the owner is asked for this path, or None when a widget may not read it.
fn what(get: &str) -> Option<&'static str> {
    description(get).map(|(what, _)| what)
}

fn gets<'a>(sources: &'a [&'a Value]) -> impl Iterator<Item = &'a str> {
    sources
        .iter()
        .filter(|s| s["connector"] == CONNECTOR)
        .filter_map(|s| s["get"].as_str())
}

/// Refuses a widget at save when it names something outside the list.
pub fn check(sources: &[&Value]) -> Result<(), String> {
    match gets(sources).find(|get| what(get).is_none()) {
        Some(get) => Err(format!(
            "A widget cannot read {get} from genmubot. Readable: {}",
            guide()
        )),
        None => Ok(()),
    }
}

/// One line per kind of data, in the list's order.
pub fn asks(sources: &[&Value]) -> Vec<String> {
    let asked: Vec<&str> = gets(sources).filter_map(what).collect();
    let mut kinds: Vec<&str> = READS.iter().map(|(_, what, _)| *what).collect();
    kinds.dedup();
    kinds
        .into_iter()
        .filter(|kind| asked.contains(kind))
        .map(|kind| {
            // Joined to the name before it: a space only before Latin letters.
            let gap = if kind.starts_with(|c: char| c.is_ascii()) {
                " "
            } else {
                ""
            };
            format!("读取 Genmubot 的{gap}{kind}")
        })
        .collect()
}

/// The list as the Bot reads it in the widget tool's instructions.
pub fn guide() -> String {
    let mut kinds: Vec<(&str, Vec<String>)> = vec![];
    for (pattern, what, _) in READS {
        let path = pattern.replace('*', "{id}");
        match kinds.last_mut() {
            Some((kind, paths)) if *kind == what => paths.push(path),
            _ => kinds.push((what, vec![path])),
        }
    }
    kinds
        .into_iter()
        .map(|(kind, paths)| format!("{kind} {}", paths.join("、")))
        .collect::<Vec<_>>()
        .join("；")
}

/// What `request()` may change, as the Bot reads it in the widget tool's instructions.
pub fn changes() -> String {
    genmubot_widget::CHANGES
        .iter()
        .map(|(method, pattern, what)| format!("{what} {method} {}", pattern.replace('*', "{id}")))
        .collect::<Vec<_>>()
        .join("；")
}

#[derive(Clone, Copy)]
pub struct SharedWidgetRead(());

const SHARED_BOT_READS: [&str; 8] = [
    "/bots/*",
    "/bots/*/chat",
    "/bots/*/memory",
    "/bots/*/soul",
    "/bots/*/attachments",
    "/bots/*/files",
    "/bots/*/routines",
    "/bots/*/processes",
];

fn path_bot_segment(path: &str) -> Option<&str> {
    let path = path.split('?').next().unwrap_or(path);
    path.strip_prefix("/bots/")
        .and_then(|rest| rest.split('/').next())
        .filter(|segment| !segment.is_empty())
}

fn check_shared_task_access(a: &App, bot: &str, task_id: &str) -> Result<(), ApiError> {
    let denied = || {
        ApiError(
            StatusCode::FORBIDDEN,
            "团队挂件只能读取所属 Bot 的数据".into(),
        )
    };
    if task_id.is_empty() || task_id.contains('/') {
        return Err(denied());
    }
    let db = a.read_db();
    let owner: Option<String> = db
        .query_row("SELECT bot_id FROM tasks WHERE id=?1", [task_id], |r| {
            r.get(0)
        })
        .optional()?;
    if owner.as_deref() != Some(bot) {
        return Err(denied());
    }
    let private_task: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM thread_tasks WHERE task_id=?1 AND thread_id LIKE 'u-%')",
        [task_id],
        |r| r.get(0),
    )?;
    if private_task
        || a.hooks
            .policy()
            .central_task_thread(&db, task_id)?
            .starts_with("u-")
    {
        return Err(denied());
    }
    Ok(())
}

fn check_shared_read(a: &App, bot: &str, get: &str) -> Result<(), ApiError> {
    let denied = || {
        ApiError(
            StatusCode::FORBIDDEN,
            "团队挂件只能读取所属 Bot 的数据".into(),
        )
    };
    if !get.starts_with('/') || get.starts_with("//") || get.contains('#') {
        return Err(denied());
    }
    let parsed = reqwest::Url::parse(&format!("http://x{get}")).map_err(|_| denied())?;
    for (key, value) in parsed.query_pairs() {
        if key == "thread" && value.starts_with("u-") {
            return Err(denied());
        }
    }
    let path = parsed.path();
    if path == "/bots/overview" {
        return Err(denied());
    }
    if SHARED_BOT_READS
        .iter()
        .any(|pattern| genmubot_widget::fits(pattern, path))
    {
        if path_bot_segment(path) != Some(bot) {
            return Err(denied());
        }
        return Ok(());
    }
    if genmubot_widget::fits("/tasks/*/events", path) {
        let Some(task_id) = path
            .strip_prefix("/tasks/")
            .and_then(|rest| rest.strip_suffix("/events"))
        else {
            return Err(denied());
        };
        return check_shared_task_access(a, bot, task_id);
    }
    if genmubot_widget::fits("/routines/*/runs", path) {
        let Some(routine_id) = path
            .strip_prefix("/routines/")
            .and_then(|rest| rest.strip_suffix("/runs"))
            .filter(|id| !id.is_empty() && !id.contains('/'))
        else {
            return Err(denied());
        };
        let owner: Option<String> = a
            .read_db()
            .query_row(
                "SELECT bot_id FROM routines WHERE id=?1",
                [routine_id],
                |r| r.get(0),
            )
            .optional()?;
        if owner.as_deref() != Some(bot) {
            return Err(denied());
        }
        return Ok(());
    }
    Err(denied())
}

/// The same answer the owner's app gets, read in-process: no token, no network.
pub async fn read(a: &App, bot: &str, get: &str) -> Result<Value, ApiError> {
    if what(get).is_none() {
        return Err(bad(format!("挂件不能读取 Genmubot 的 {get}")));
    }
    let shared = a.hooks.policy().shared(a);
    let mut request = axum::http::Request::get(format!("/api{get}"));
    if shared {
        check_shared_read(a, bot, get)?;
        request = request
            .header(crate::hooks::CENTRAL_BOT_HEADER, bot)
            .extension(SharedWidgetRead(()));
    }
    let mut reply = call(a, bot, request, None).await?;
    if shared {
        if let Some(bot_obj) = reply.get_mut("bot").and_then(Value::as_object_mut) {
            bot_obj.insert("computer_grants".into(), json!([]));
            bot_obj.insert("thread_grants".into(), json!([]));
        }
    }
    Ok(reply)
}

/// One change, made as the owner's app makes it; the widget's host has asked the owner first,
/// except for a direct interaction changing the look. `who` is the caller's headers: a team's
/// entry names the person there, and the app's own rules read it.
pub async fn write(
    a: &App,
    bot: &str,
    who: &HeaderMap,
    request: &connectors::Request,
) -> Result<Value, ApiError> {
    let (method, path) = (request.method.as_str(), request.path.as_str());
    if genmubot_widget::change(method, path).is_none() {
        return Err(bad(format!("挂件不能更改 Genmubot 的 {path}")));
    }
    if method == "PATCH"
        && genmubot_widget::fits("/routines/*", path)
        && request
            .body
            .as_ref()
            .and_then(Value::as_object)
            .is_none_or(|fields| {
                fields.len() != 1 || !fields.get("enabled").is_some_and(Value::is_boolean)
            })
    {
        return Err(bad(format!("挂件不能更改 Genmubot 的 {path}")));
    }
    if path == genmubot_widget::LOOK {
        let fields = request.body.as_ref().and_then(Value::as_object);
        // Of the clay hues, the four everyone has: a redeem code gives the others.
        if fields.is_none_or(|fields| {
            fields.keys().any(|field| !LOOK.contains(&field.as_str()))
                || fields.get("glassClay").is_some_and(|hue| {
                    !["sky", "sakura", "mint", "milk"]
                        .iter()
                        .any(|free| hue == free)
                })
        }) {
            return Err(bad("挂件只能改深浅色、玻璃样式、字号和界面大小"));
        }
    } else if a.hooks.policy().read_only(a) {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "公司已将你的 Bot 设为只读".into(),
        ));
    }
    let shared = a.hooks.policy().shared(a);
    if shared {
        let denied = || {
            ApiError(
                StatusCode::FORBIDDEN,
                "团队挂件只能修改所属 Bot 的数据".into(),
            )
        };
        let has_user = who
            .get(crate::hooks::TEAM_USER_HEADER)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|user| !user.trim().is_empty());
        if !has_user {
            return Err(denied());
        }
        if path == "/settings" {
            return Err(denied());
        }
        if let Some(target) = path_bot_segment(path) {
            if target != bot {
                return Err(denied());
            }
            if method == "POST"
                && genmubot_widget::fits("/bots/*/messages", path)
                && request
                    .body
                    .as_ref()
                    .and_then(|body| body.get("thread"))
                    .and_then(Value::as_str)
                    .is_some_and(|thread| thread.starts_with("u-"))
            {
                return Err(denied());
            }
        } else if method == "POST" && genmubot_widget::fits("/tasks/*/stop", path) {
            let task_id = path
                .strip_prefix("/tasks/")
                .and_then(|rest| rest.strip_suffix("/stop"))
                .ok_or_else(denied)?;
            check_shared_task_access(a, bot, task_id)?;
        } else if (method == "PATCH" && genmubot_widget::fits("/routines/*", path))
            || (method == "POST" && genmubot_widget::fits("/routines/*/run", path))
        {
            let routine_id = path
                .strip_prefix("/routines/")
                .map(|rest| rest.strip_suffix("/run").unwrap_or(rest))
                .filter(|id| !id.is_empty() && !id.contains('/'))
                .ok_or_else(denied)?;
            let owner: Option<String> = a
                .read_db()
                .query_row(
                    "SELECT bot_id FROM routines WHERE id=?1",
                    [routine_id],
                    |r| r.get(0),
                )
                .optional()?;
            if owner.as_deref() != Some(bot) {
                return Err(denied());
            }
        } else if path != genmubot_widget::LOOK {
            return Err(denied());
        }
    }
    let mut asked = axum::http::Request::builder()
        .method(method)
        .uri(format!("/api{path}"));
    if shared {
        asked = asked.header(crate::hooks::CENTRAL_BOT_HEADER, bot);
    }
    for (name, value) in who {
        if name.as_str().starts_with("x-genmubot-team-")
            && (!shared || name.as_str() != crate::hooks::CENTRAL_BOT_HEADER)
        {
            asked = asked.header(name, value);
        }
    }
    call(a, bot, asked, request.body.as_ref()).await
}

async fn call(
    a: &App,
    bot: &str,
    request: axum::http::request::Builder,
    body: Option<&Value>,
) -> Result<Value, ApiError> {
    // A Bot from the market stays apart from the owner's other Bots and settings.
    if market::traded(&a.db.lock().unwrap(), bot).is_some() {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "从市场获取的 Bot 不能读写 Genmubot 的数据".into(),
        ));
    }
    let request = match body {
        Some(body) => request
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(axum::body::Body::from(body.to_string())),
        None => request.body(axum::body::Body::empty()),
    }
    .map_err(|e| bad(e.to_string()))?;
    // No token to check in here, but who may change what in a shared workbench still holds.
    let routes = a
        .hooks
        .lifecycle()
        .authorize_workbench_routes(a, business_router(a, Router::new()))
        .with_state(a.clone());
    let Ok(response) = routes.oneshot(request).await;
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), SOURCE_LIMIT)
        .await
        .map_err(|_| bad("回复超过 1 MB"))?;
    let reply: Value = serde_json::from_slice(&body).map_err(|_| bad("回复不是 JSON"))?;
    if !status.is_success() {
        let error = reply["error"].as_str().map(str::to_owned);
        return Err(ApiError(
            status,
            error.unwrap_or_else(|| format!("HTTP {}", status.as_u16())),
        ));
    }
    Ok(reply)
}

/// Public field descriptions do not depend on the owner's data or whether an ID exists.
pub fn shape(get: &str) -> Option<Value> {
    description(get).map(|(_, shape)| serde_json::from_str(shape).expect("static source shape"))
}
