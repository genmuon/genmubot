//! Genmubot itself as a widget connector. Reads name a path in `READS`; requests name a change
//! in `genmubot_widget::CHANGES`.
use super::*;
use tower::ServiceExt;

pub const CONNECTOR: &str = genmubot_widget::OWN;

/// Public paths under /api (`*` is one segment), approval categories, and field descriptions.
#[rustfmt::skip]
pub(super) const READS: [(&str, &str, &str); 23] = [
    ("/computers", "电脑列表", r#"{"computers":[{"id":"string","name":"string","os":"string","installed":"boolean","online":"boolean","control":"string"}]}"#),
    ("/usage", "用量", r#"{"scanning":"boolean","done":"number","total":"number","days":"number","priced":"boolean","totals":{"requests":"number","input":"number","cached":"number","cache_write":"number","output":"number","tokens":"number","cost":"number|null"},"daily":[{"day":"string","provider":"string","requests":"number","tokens":"number","cost":"number|null"}],"models":[{"provider":"string","model":"string","requests":"number","tokens":"number","cost":"number|null"}],"limits":[{"id":"string","name":"string|null","seen_at":"number","windows":[{}]}]}"#),
    ("/usage/limits", "用量", r#"{"empty":"string","bars":[{"provider":"string","color":"string|null","left":"number","tip":"string"}],"groups":[{"id":"string","provider":"string","color":"string|null","name":"string|null","rows":[{"label":"string","left":"number","reset":"string"}]}]}"#),
    ("/bots", "Bot 列表和最新消息", r#"{"bots":[{"id":"string","name":"string","provider":"string","project":"string","created_at":"string","model":"string|null","effort":"string|null","last_preview":"string","last_failed":"boolean","queued_count":"number","pending_actions":"number","sleeping":"boolean"}]}"#),
    ("/bots/overview", "Bot 列表和最新消息", r#"{"bots":[{"id":"string","name":"string","doing":"string|null","queued":"number","waiting":"number","runs":"number","tokens":"number","cap":"number|null"}]}"#),
    ("/bots/*", "Bot 列表和最新消息", r#"{"bot":{"id":"string","name":"string","provider":"string","project":"string","created_at":"string","model":"string|null","effort":"string|null","last_preview":"string","last_failed":"boolean","queued_count":"number","pending_actions":"number","sleeping":"boolean"}}"#),
    ("/bot-groups", "Bot 列表和最新消息", r#"{"groups":[{"id":"string|null","name":"string"}]}"#),
    ("/bots/*/chat", "聊天记录", r#"{"bot":{"id":"string","name":"string"},"entries":[{"id":"number","cursor":"number","task_id":"string","kind":"string","content":"string|null","created_at":"string","event":"object|null"}],"tasks":[{"id":"string","status":"string"}],"threads":[{}],"actions":[{}],"reactions":[{}],"next_cursor":"number","has_more":"boolean","older":"boolean","forgotten":"any"}"#),
    ("/search", "聊天记录", r#"{"hits":[{"entry_id":"number","bot_id":"string","from":"string","text":"string","created_at":"string","thread":"string"}]}"#),
    ("/tasks/*/events", "聊天记录", r#"{"events":[{"id":"number","task_id":"string","kind":"string","data":"any","created_at":"string"}]}"#),
    ("/bots/*/memory", "记忆和人格", r#"{"text":"string"}"#),
    ("/bots/*/soul", "记忆和人格", r#"{"text":"string"}"#),
    ("/memory", "记忆和人格", r#"{"text":"string"}"#),
    ("/bots/*/attachments", "文件列表", r#"{"attachments":[{"id":"string","bot_id":"string","filename":"string","size_bytes":"number","status":"string","created_at":"string","stored_path":"string|null"}]}"#),
    ("/bots/*/files", "文件列表", r#"{"path":"string","entries":[{"name":"string","path":"string","directory":"boolean","size_bytes":"number|null","modified_at":"number|null"}]}"#),
    ("/bots/*/routines", "定时任务", r#"{"routines":[{"id":"string","bot_id":"string","name":"string","schedule":"string","prompt":"string","enabled":"boolean","next_run_at":"number","last_run_at":"number|null","quiet":"boolean","failure_count":"number","last_error":"string|null"}]}"#),
    ("/routines/*/runs", "定时任务", r#"{"runs":[{"status":"string","at":"number|null","reply":"string|null"}]}"#),
    ("/bots/*/processes", "后台进程", r#"[{"pid":"number","command":"string"}]"#),
    ("/actions/waiting", "待批准的事", r#"{"actions":[{"id":"string","bot_id":"string","task_id":"string","connector":"string","request":{},"status":"string","result":"any","created_at":"string","expires_at":"number"}]}"#),
    ("/settings", "设置", r#"{"currency":"string","rates":{},"version":"string","build":{},"os":"string","data_dir":"string","keep_awake":"boolean"}"#),
    ("/providers", "设置", r#"{"providers":[{"id":"string","name":"string","signed_in":"boolean|null","account":"string|null","models":[{"id":"string","name":"string"}]}],"vendors":[{"id":"string","name":"string","engine":"string"}],"presets":[{"id":"string","name":"string","engine":"string","keys_page":"string"}]}"#),
    ("/readiness", "设置", r#"{"os":"string","runners_enabled":"boolean","providers":[{"id":"string","binary":"string","installed":"boolean","enabled":"boolean","blockers":["string"]}]}"#),
    ("/islands", "挂件列表", r#"{"islands":[{"id":"string","bot_id":"string","name":"string","version":"string","data_version":"string","emoji":"string|null","pinned":"boolean","kind":"string|null","frozen":"boolean","schedule_error":"string|null","manifest":{},"approval":{"needed":"boolean","granted":"boolean","asks":["string"]}}]}"#),
];

const LOOK: [&str; 6] = [
    "themeMode",
    "colourTheme",
    "glassMode",
    "glassTint",
    "fontSize",
    "uiSize",
];

#[derive(Clone, Copy)]
pub struct SharedWidgetRead(());

fn desc(get: &str) -> Option<(&'static str, &'static str)> {
    let path = get.split('?').next()?;
    READS
        .iter()
        .find(|(p, ..)| genmubot_widget::fits(p, path))
        .map(|(_, w, s)| (*w, *s))
}
fn gets<'a>(sources: &'a [&'a Value]) -> impl Iterator<Item = &'a str> {
    sources
        .iter()
        .filter(|s| s["connector"] == CONNECTOR)
        .filter_map(|s| s["get"].as_str())
}
pub fn shape(get: &str) -> Option<Value> {
    desc(get).map(|(_, s)| serde_json::from_str(s).expect("static source shape"))
}
pub fn check(sources: &[&Value]) -> Result<(), String> {
    match gets(sources).find(|g| desc(g).is_none()) {
        Some(g) => Err(format!(
            "A widget cannot read {g} from genmubot. Readable: {}",
            guide()
        )),
        None => Ok(()),
    }
}
pub fn asks(sources: &[&Value]) -> Vec<String> {
    let asked: Vec<_> = gets(sources)
        .filter_map(|g| desc(g).map(|(w, _)| w))
        .collect();
    let (mut out, mut prev) = (Vec::new(), "");
    for &(_, k, _) in &READS {
        if k != prev && asked.contains(&k) {
            let gap = if k.starts_with(|c: char| c.is_ascii()) {
                " "
            } else {
                ""
            };
            out.push(format!("读取 Genmubot 的{gap}{k}"));
        }
        prev = k;
    }
    out
}
pub fn guide() -> String {
    let mut groups: Vec<(&str, Vec<String>)> = Vec::new();
    for (pat, kind, _) in READS {
        let p = pat.replace('*', "{id}");
        match groups.last_mut() {
            Some((k, ps)) if *k == kind => ps.push(p),
            _ => groups.push((kind, vec![p])),
        }
    }
    groups
        .into_iter()
        .map(|(k, ps)| format!("{k} {}", ps.join("、")))
        .collect::<Vec<_>>()
        .join("；")
}
pub fn changes() -> String {
    genmubot_widget::CHANGES
        .iter()
        .map(|(m, p, w)| format!("{w} {m} {}", p.replace('*', "{id}")))
        .collect::<Vec<_>>()
        .join("；")
}

fn seg<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    path.split('?')
        .next()?
        .strip_prefix(prefix)?
        .split('/')
        .next()
        .filter(|s| !s.is_empty())
}

/// Enforces shared-mode bot ownership for `/bots/*`, `/tasks/*`, and `/routines/*`.
fn check_shared_scope(a: &App, bot: &str, path: &str, msg: &str) -> Result<(), ApiError> {
    let deny = || ApiError(StatusCode::FORBIDDEN, msg.into());
    let ok = if let Some(target) = seg(path, "/bots/") {
        path != "/bots/overview" && target == bot
    } else if let Some(id) = seg(path, "/tasks/") {
        let db = a.read_db();
        let owner: Option<String> = db
            .query_row("SELECT bot_id FROM tasks WHERE id=?1", [id], |r| r.get(0))
            .optional()?;
        let priv_row: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM thread_tasks WHERE task_id=?1 AND thread_id LIKE 'u-%')",
            [id],
            |r| r.get(0),
        )?;
        owner.as_deref() == Some(bot)
            && !priv_row
            && !a
                .hooks
                .policy()
                .central_task_thread(&db, id)?
                .starts_with("u-")
    } else if let Some(id) = seg(path, "/routines/") {
        let owner: Option<String> = a
            .read_db()
            .query_row("SELECT bot_id FROM routines WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .optional()?;
        owner.as_deref() == Some(bot)
    } else {
        false
    };
    ok.then_some(()).ok_or_else(deny)
}

pub async fn read(a: &App, bot: &str, get: &str) -> Result<Value, ApiError> {
    if desc(get).is_none() {
        return Err(bad(format!("挂件不能读取 Genmubot 的 {get}")));
    }
    let shared = a.hooks.policy().shared(a);
    let mut request = axum::http::Request::get(format!("/api{get}"));
    if shared {
        let msg = "团队挂件只能读取所属 Bot 的数据";
        let deny = || ApiError(StatusCode::FORBIDDEN, msg.into());
        let ok_str = get.starts_with('/') && !get.starts_with("//") && !get.contains('#');
        let parsed = ok_str
            .then(|| reqwest::Url::parse(&format!("http://x{get}")).ok())
            .flatten()
            .ok_or_else(deny)?;
        if parsed
            .query_pairs()
            .any(|(k, v)| k == "thread" && v.starts_with("u-"))
        {
            return Err(deny());
        }
        check_shared_scope(a, bot, parsed.path(), msg)?;
        request = request
            .header(crate::hooks::CENTRAL_BOT_HEADER, bot)
            .extension(SharedWidgetRead(()));
    }
    let mut reply = call(a, request, None).await?;
    if shared {
        if let Some(b) = reply.get_mut("bot").and_then(Value::as_object_mut) {
            b.insert("computer_grants".into(), json!([]));
            b.insert("thread_grants".into(), json!([]));
        }
    }
    Ok(reply)
}

pub async fn write(
    a: &App,
    bot: &str,
    who: &HeaderMap,
    req: &connectors::Request,
) -> Result<Value, ApiError> {
    let (method, path, body_obj) = (
        req.method.as_str(),
        req.path.as_str(),
        req.body.as_ref().and_then(Value::as_object),
    );
    let bad_routine = method == "PATCH"
        && genmubot_widget::fits("/routines/*", path)
        && body_obj
            .is_none_or(|f| f.len() != 1 || !f.get("enabled").is_some_and(Value::is_boolean));
    if genmubot_widget::change(method, path).is_none() || bad_routine {
        return Err(bad(format!("挂件不能更改 Genmubot 的 {path}")));
    }
    if path == genmubot_widget::LOOK {
        let bad_look = body_obj.is_none_or(|f| {
            f.keys().any(|k| !LOOK.contains(&k.as_str()))
                || f.get("colourTheme")
                    .is_some_and(|t| !crate::desktop_preferences::free_theme(t))
        });
        if bad_look {
            return Err(bad("挂件只能改深浅色、主题、质感、字号和界面大小"));
        }
    } else if a.hooks.policy().read_only(a) {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "公司已将你的 Bot 设为只读".into(),
        ));
    }
    let shared = a.hooks.policy().shared(a);
    if shared {
        let msg = "团队挂件只能修改所属 Bot 的数据";
        let has_user = who
            .get(crate::hooks::TEAM_USER_HEADER)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|u| !u.trim().is_empty());
        let priv_t = method == "POST"
            && genmubot_widget::fits("/bots/*/messages", path)
            && req
                .body
                .as_ref()
                .and_then(|b| b["thread"].as_str())
                .is_some_and(|t| t.starts_with("u-"));
        if !has_user || priv_t {
            return Err(ApiError(StatusCode::FORBIDDEN, msg.into()));
        }
        if path != genmubot_widget::LOOK {
            check_shared_scope(a, bot, path, msg)?;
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
    call(a, asked, req.body.as_ref()).await
}

async fn call(
    a: &App,
    request: axum::http::request::Builder,
    body: Option<&Value>,
) -> Result<Value, ApiError> {
    let req = match body {
        Some(b) => request
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(axum::body::Body::from(b.to_string())),
        None => request.body(axum::body::Body::empty()),
    }
    .map_err(|e| bad(e.to_string()))?;
    // Reuse the cached authorized router (O(1) Arc clone) instead of rebuilding ~80 routes per call.
    let Ok(resp) = a.schedule_errors.own_router(a).oneshot(req).await;
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), SOURCE_LIMIT)
        .await
        .map_err(|_| bad("回复超过 1 MB"))?;
    let reply: Value = serde_json::from_slice(&bytes).map_err(|_| bad("回复不是 JSON"))?;
    if !status.is_success() {
        let msg = reply["error"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| format!("HTTP {}", status.as_u16()));
        return Err(ApiError(status, msg));
    }
    Ok(reply)
}
