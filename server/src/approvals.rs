//! Connector writes wait for the owner. The bot keeps going; the outcome comes back as a message.
use super::*;
use crate::connectors::Request as ConnectorRequest;
use crate::time_util::now;
use rusqlite::OptionalExtension;
use sha2::{Digest, Sha256};

mod decisions;
pub mod permission;
#[doc(hidden)]
pub use decisions::approve;
pub(crate) use decisions::read_grants;
#[cfg(unix)]
pub use decisions::submit_deployment;
#[cfg(test)]
pub use decisions::{answer, edit, reject};
pub use decisions::{granted, grants, thread_grants};
pub use decisions::{revoke_connector_writes, submit_company_space, submit_prepared};

fn bump_action_sync(a: &App, reply: &Value) {
    if let Some(bot) = reply["bot_id"].as_str() {
        a.sync.bump_chat(bot);
    }
    if let Some(bot) = reply["source"]["bot_id"].as_str() {
        a.sync.bump_chat(bot);
    }
    if let Some(task) = reply["task_id"].as_str() {
        if let Some(room) = rooms::room_of(&a.read_db(), task) {
            a.sync.bump_chat(&room);
        }
    }
    a.sync.bump_waiting();
    a.sync.bump_bots();
}

pub async fn approve_route(
    State(a): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(d): Json<Decision>,
) -> ApiResult {
    let reply = decisions::approve_route(State(a.clone()), Path(id), headers, Json(d)).await?;
    bump_action_sync(&a, &reply.0);
    Ok(reply)
}

pub async fn edit_route(
    State(a): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(e): Json<Edit>,
) -> ApiResult {
    let reply = decisions::edit_route(State(a.clone()), Path(id), headers, Json(e)).await?;
    bump_action_sync(&a, &reply.0);
    Ok(reply)
}

pub async fn reject_route(
    State(a): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(d): Json<Decision>,
) -> ApiResult {
    let reply = decisions::reject_route(State(a.clone()), Path(id), headers, Json(d)).await?;
    bump_action_sync(&a, &reply.0);
    Ok(reply)
}

pub async fn answer_route(
    State(a): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    answer: Result<Json<Answer>, axum::extract::rejection::JsonRejection>,
) -> ApiResult {
    let reply = decisions::answer_route(State(a.clone()), Path(id), headers, answer).await?;
    bump_action_sync(&a, &reply.0);
    Ok(reply)
}

pub fn channel_approval_prefix(channel_kind: &str) -> String {
    format!("{REQUEST_PREFIX}ch:{channel_kind}:")
}

pub fn channel_approval_request_id(channel_kind: &str, action_id: &str) -> String {
    format!("{REQUEST_PREFIX}ch:{channel_kind}:{action_id}")
}

/// High-risk, sandbox-escaping, preview-gated, or secret-redacted actions cannot be
/// decided inline from external chat channels and must be reviewed in Genmubot.
pub fn channel_inline_refused(a: &App, action: &Value) -> bool {
    if batch_approve_refused(a, action) {
        return true;
    }
    if serde_json::from_value::<ConnectorRequest>(action["request"].clone())
        .is_ok_and(|req| store_release(&req))
    {
        return true;
    }
    let connector = action["connector"].as_str().unwrap_or_default();
    let request_json = action["request"].to_string();
    crate::channels::redacted_approval_summary(connector, &request_json, &Value::Null).was_redacted
}

fn action_visible_to_channel(
    c: &Connection,
    bot: &str,
    task_id: &str,
    action_id: &str,
    channel_kind: &str,
) -> rusqlite::Result<bool> {
    let direct_prefix = format!("{channel_kind}:%");
    let approved_prefix = format!("{}%", channel_approval_prefix(channel_kind));
    c.query_row(
        "SELECT EXISTS(
             SELECT 1 FROM bot_messages m
             JOIN channel_links l
               ON l.bot_id=?1 AND l.kind=?2 AND l.error IS NULL AND l.chat IS NOT NULL
             JOIN events e
               ON e.task_id=m.task_id AND e.kind='connector_action'
             WHERE m.task_id=?3
               AND (m.request_id LIKE ?4 OR m.request_id LIKE ?5)
               AND NOT EXISTS(SELECT 1 FROM room_runs rr WHERE rr.task_id=m.task_id)
               AND json_extract(e.data,'$.action_id')=?6
               AND e.id <= l.event_cursor
         )",
        params![
            bot,
            channel_kind,
            task_id,
            direct_prefix,
            approved_prefix,
            action_id,
        ],
        |r| r.get(0),
    )
}

fn localize_channel_error(lang: &str, ApiError(status, msg): ApiError) -> String {
    if lang == "zh" {
        return msg;
    }
    let (hant, en) = match msg.as_str() {
        "操作和显示的内容不一致" => (
            "操作與顯示的內容不一致，請在 Genmubot 中查看",
            "Action details no longer match; please review in Genmubot.",
        ),
        "这个操作已过期，请让 Bot 重新提交" => (
            "這個操作已過期，請讓 Bot 重新提交",
            "This action has expired. Please ask the Bot to submit it again.",
        ),
        "这个 Bot 正在部署，请稍后再试。" => (
            "這個 Bot 正在部署，請稍後再試。",
            "This Bot is currently deploying; please try again later.",
        ),
        "保存的 SSH 操作已失效，请重新提交。" => (
            "儲存的 SSH 操作已失效，請重新提交。",
            "The saved SSH action is no longer valid; please submit it again.",
        ),
        _ => match status {
            StatusCode::PAYMENT_REQUIRED => (
                "額度不足，請在 Genmubot 中查看",
                "Insufficient quota to run this action. Please check Genmubot.",
            ),
            StatusCode::FORBIDDEN => (
                "沒有權限在此處理該審批，請在 Genmubot 中查看",
                "You do not have permission to handle this approval here. Please check Genmubot.",
            ),
            StatusCode::NOT_FOUND => ("找不到這個待批准操作", "Approval action not found."),
            _ => (
                "無法處理該審批，請在 Genmubot 中查看",
                "Could not process this approval; please review it in Genmubot.",
            ),
        },
    };
    crate::channels::channel_locale(lang, &msg, hant, en).to_owned()
}

/// Approves or rejects a pending non-question action directly from a paired personal channel.
/// Enforces personal-bot-only scoping, originating-channel ownership, `event_cursor` delivery,
/// high-risk/redacted action refusal, expiry, and atomic single-claim + message-id idempotency.
/// Approved connector writes tag their continuation run with `action:ch:{channel_kind}:{action_id}`
/// (under the reserved `REQUEST_PREFIX`) so the Bot's final reply and generated files flow back
/// only into the originating channel.
pub async fn decide_from_channel(
    a: &App,
    bot: &str,
    action_id: &str,
    approve: bool,
    channel_kind: &str,
    channel_msg: Option<(&str, &str)>,
) -> Result<String, String> {
    let lang = {
        let c = a.db.lock().unwrap();
        crate::settings::language(&c).map_or("zh", |(code, _)| code)
    };
    let tr = |zh: &str, hant, en| crate::channels::channel_locale(lang, zh, hant, en).to_owned();
    if a.hooks.policy().shared(a) {
        return Err(tr(
            "团队 Bot 的审批请在 Genmubot 中处理",
            "團隊 Bot 的審批請在 Genmubot 中處理",
            "Team Bot approvals must be handled in Genmubot.",
        ));
    }
    if !matches!(channel_kind, "telegram" | "slack" | "discord" | "feishu") {
        return Err(tr(
            "不支持的聊天通道",
            "不支援的聊天通道",
            "Unsupported channel.",
        ));
    }
    let already_handled = || {
        tr(
            "该操作已处理，无需重复操作",
            "該操作已處理，無需重複操作",
            "This action has already been handled.",
        )
    };
    let not_found = || {
        tr(
            "找不到这个待批准操作",
            "找不到這個待批准操作",
            "Approval action not found.",
        )
    };
    let payload_hash = {
        let c = a.db.lock().unwrap();
        if let Some((link_id, msg_id)) = channel_msg {
            if crate::channels::approval_message_recorded(&c, link_id, msg_id).unwrap_or(false) {
                return Ok(already_handled());
            }
        }
        let action = get_raw(a, &c, action_id).map_err(|_| not_found())?;
        if action["bot_id"].as_str() != Some(bot) {
            return Err(not_found());
        }
        if action["connector"].as_str() == Some(QUESTION) {
            return Err(tr(
                "提问卡片请在对话中直接回复",
                "提問卡片請在對話中直接回覆",
                "Please reply directly to answer a question.",
            ));
        }
        let task_id = action["task_id"].as_str().unwrap_or_default();
        if !action_visible_to_channel(&c, bot, task_id, action_id, channel_kind).unwrap_or(false) {
            return Err(not_found());
        }
        if channel_inline_refused(a, &action) {
            return Err(tr(
                "该操作需要在 Genmubot 中审核批准",
                "該操作需要在 Genmubot 中審核批准",
                "This action requires review and approval in Genmubot.",
            ));
        }
        if action["status"].as_str() != Some("pending") {
            if let Some((link_id, msg_id)) = channel_msg {
                let decision_str = if approve { "approve" } else { "reject" };
                let _ = crate::channels::record_approval_message(
                    &c,
                    link_id,
                    msg_id,
                    action_id,
                    decision_str,
                );
            }
            return Ok(already_handled());
        }
        if action["expires_at"].as_i64().unwrap_or(0) <= crate::time_util::now() {
            return Err(tr(
                "这个操作已过期，请让 Bot 重新提交",
                "這個操作已過期，請讓 Bot 重新提交",
                "This action has expired. Please ask the Bot to submit it again.",
            ));
        }
        action["payload_hash"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    };
    let decision = Decision {
        payload_hash,
        always: false,
        thread: false,
        allow_ssh_command: false,
    };
    let headers = HeaderMap::new();
    if approve {
        match decisions::start(a, action_id, &decision, Some(&headers), channel_msg)
            .map_err(|e| localize_channel_error(lang, e))?
        {
            Err(current) => {
                if current["status"].as_str() == Some("cancelled") {
                    bump_action_sync(a, &current);
                    return Err(tr(
                        "该操作已失效并被取消，请让 Bot 重新提交",
                        "該操作已失效並被取消，請讓 Bot 重新提交",
                        "This action is no longer valid and was cancelled. Please ask the Bot to submit it again.",
                    ));
                }
                Ok(already_handled())
            }
            Ok(action) => {
                bump_action_sync(a, &action);
                if action["connector"] == permission::CONNECTOR {
                    permission::decided(a, &action, false, false)
                        .map_err(|e| localize_channel_error(lang, e))?;
                    bump_action_sync(a, &action);
                    let final_status: Option<String> = {
                        let c = a.db.lock().unwrap();
                        c.query_row(
                            "SELECT status FROM connector_actions WHERE id=?1",
                            [action_id],
                            |r| r.get(0),
                        )
                        .optional()
                        .ok()
                        .flatten()
                    };
                    if final_status.as_deref() == Some("cancelled") {
                        return Err(tr(
                            "任务权限已撤销，该操作已取消",
                            "任務權限已撤銷，該操作已取消",
                            "Task permissions were revoked; this action was cancelled.",
                        ));
                    }
                } else {
                    tokio::spawn(decisions::execute_from_channel(
                        a.clone(),
                        action_id.to_owned(),
                        action,
                        channel_kind.to_owned(),
                    ));
                }
                Ok(tr(
                    "✅ 已批准，正在继续执行…",
                    "✅ 已批准，正在繼續執行…",
                    "✅ Approved, continuing…",
                ))
            }
        }
    } else {
        let (action, claimed) = decisions::reject_claimed(
            a.clone(),
            action_id.to_owned(),
            decision,
            Some(&headers),
            channel_msg,
        )
        .map_err(|e| localize_channel_error(lang, e))?;
        bump_action_sync(a, &action);
        if !claimed {
            return Ok(already_handled());
        }
        Ok(tr(
            "❌ 已拒绝该操作",
            "❌ 已拒絕該操作",
            "❌ Action rejected.",
        ))
    }
}

/// High-risk or preview-gated actions require per-card explicit approval and cannot be
/// batch-approved. Batch rejection still applies to any non-question decidable card.
pub fn batch_approve_refused(a: &App, action: &Value) -> bool {
    let connector = action["connector"].as_str().unwrap_or_default();
    let request = &action["request"];
    let method = request["method"].as_str().unwrap_or_default();
    let path = request["path"].as_str().unwrap_or_default();
    let body = &request["body"];
    if a.tool_provider.connector_id() == Some(connector) {
        return a.tool_provider.needs_record_preview(path);
    }
    match connector {
        bot_tools::deployment::CONNECTOR
        | crate::computer::CONNECTOR
        | mail::CONNECTOR
        | rooms::INVITATION => true,
        permission::CONNECTOR => {
            path.trim_start_matches('/') == "Permissions"
                || body["input"]["dangerouslyDisableSandbox"] == true
        }
        "github" => {
            let lower = path.to_ascii_lowercase();
            method == bot_tools::git::PUSH
                || method == "DELETE"
                || body["force"] == true
                || ["delete", "remove", "destroy", "merge", "transfer"]
                    .iter()
                    .any(|word| lower.contains(word))
        }
        _ => false,
    }
}

pub async fn batch_route(
    State(a): State<App>,
    headers: HeaderMap,
    Json(req): Json<BatchActionRequest>,
) -> ApiResult {
    if !matches!(req.decision.as_str(), "approve" | "reject") {
        return Err(bad("不支持的审批操作"));
    }
    if req.items.is_empty() || req.items.len() > 20 {
        return Err(bad("一次最多批量审批 20 项"));
    }
    let mut seen = std::collections::HashSet::with_capacity(req.items.len());
    let mut unique_items = Vec::with_capacity(req.items.len());
    for item in req.items {
        if seen.insert(item.id.clone()) {
            unique_items.push(item);
        }
    }
    let mut succeeded = Vec::new();
    let mut failed = Vec::new();
    for item in unique_items {
        let check = {
            let c = a.db.lock().unwrap();
            get_raw(&a, &c, &item.id).and_then(|action| {
                let task = action["task_id"].as_str().unwrap_or_default();
                a.hooks.policy().central_same_bot(&c, &headers, task)?;
                if action["connector"] == QUESTION {
                    return Err(bad("提问卡片请在对话中直接回复"));
                }
                decisions::decider(&a, &c, &headers, &action, TeamDecision::Once)?;
                if req.decision == "approve" && batch_approve_refused(&a, &action) {
                    return Err(bad("不支持的批量操作"));
                }
                Ok(())
            })
        };
        if let Err(err) = check {
            failed.push(json!({"id": item.id, "error": err.1}));
            continue;
        }
        let decision = Decision {
            payload_hash: item.payload_hash,
            always: false,
            thread: false,
            allow_ssh_command: false,
        };
        let outcome = match req.decision.as_str() {
            "approve" => {
                approve_route(
                    State(a.clone()),
                    Path(item.id.clone()),
                    headers.clone(),
                    Json(decision),
                )
                .await
            }
            "reject" => {
                reject_route(
                    State(a.clone()),
                    Path(item.id.clone()),
                    headers.clone(),
                    Json(decision),
                )
                .await
            }
            _ => unreachable!(),
        };
        match outcome {
            Ok(_) => succeeded.push(item.id),
            Err(err) => failed.push(json!({"id": item.id, "error": err.1})),
        }
    }
    Ok(Json(json!({ "succeeded": succeeded, "failed": failed })))
}

pub async fn revoke(
    State(a): State<App>,
    Path(bot): Path<String>,
    headers: HeaderMap,
    Json(r): Json<decisions::Revoke>,
) -> ApiResult {
    let reply = decisions::revoke(State(a.clone()), Path(bot.clone()), headers, Json(r)).await?;
    a.sync.bump_bots();
    a.sync.bump_chat(&bot);
    Ok(reply)
}

const LIFETIME_SECONDS: i64 = 24 * 3600;
/// A result rides in the bot's next message, which is one argument to its CLI: Linux holds
/// 128 KiB there, and the guide travels with it.
const RESULT_LIMIT: usize = 64 * 1024;
const MAIL_DELIVERY: &str = "_mail_delivery";
const ATTACHED_FILES: &str = "_attached_files";
const ACCOUNT: &str = "connector_account";
pub const QUESTION: &str = "question";
pub const REQUEST_PREFIX: &str = "action:";

#[derive(Clone, Copy)]
pub struct TeamReader<'a> {
    pub user: &'a str,
    pub admin: bool,
    pub head: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CardKind {
    Question,
    Import,
    Invitation,
    AdminWrite(&'static str),
    /// A command or file on the turn's author's own computer: theirs alone to allow.
    OwnDevice,
    Write,
}

impl CardKind {
    fn new(connector: &str, path: &str, shared: bool, production: bool) -> Self {
        if shared && connector == crate::computer::CONNECTOR && path == crate::computer::SHELL_PATH
        {
            Self::OwnDevice
        } else if bot_tools::deployment::is_import(connector, path) {
            Self::Import
        } else {
            match connector {
                QUESTION => Self::Question,
                rooms::INVITATION => Self::Invitation,
                _ => admin_approval(shared, connector, production)
                    .map_or(Self::Write, |(_, reason)| Self::AdminWrite(reason)),
            }
        }
    }

    fn of(action: &Value, shared: bool) -> Self {
        let connector = action["connector"].as_str().unwrap_or_default();
        Self::new(
            connector,
            action["request"]["path"].as_str().unwrap_or_default(),
            shared,
            bot_tools::deployment::production(connector, &action["request"]["body"]),
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TeamDecision {
    Once,
    Standing,
    Answer,
}

impl TeamReader<'_> {
    fn denial(
        self,
        kind: CardKind,
        author: Option<&str>,
        decision: TeamDecision,
    ) -> Option<&'static str> {
        let own = author == Some(self.user);
        match (kind, decision) {
            (CardKind::Question, TeamDecision::Answer) if own => return None,
            (CardKind::OwnDevice, TeamDecision::Once | TeamDecision::Standing) if own => {
                return None;
            }
            (CardKind::OwnDevice, _) => {
                return Some("这是发起人自己电脑上的操作，只有发起人能批准");
            }
            (CardKind::Question, _) | (_, TeamDecision::Answer) => {
                return Some("这是别人那一轮的卡片，只有发起的人能处理");
            }
            (CardKind::Import, _) if !self.admin || decision == TeamDecision::Standing => {
                return Some("只有团队管理员能批准导入 SSH 密钥。");
            }
            (CardKind::AdminWrite(reason), _)
                if !self.admin || decision == TeamDecision::Standing =>
            {
                return Some(reason);
            }
            (CardKind::Invitation, _) => {
                return Some("只有工作台所属账号能逐次确认协作邀请。");
            }
            _ => {}
        }
        if self.admin {
            None
        } else if decision == TeamDecision::Standing {
            Some("只有管理员能让团队 Bot 一直允许")
        } else if !self.head {
            Some("要管理员或部门负责人批准")
        } else if own {
            Some("自己发起的操作要请别人批准")
        } else {
            None
        }
    }

    pub fn card(self, action: &Value, include_requester_status: bool) -> Option<Value> {
        let kind = CardKind::of(action, true);
        let author = action["author"].as_str();
        let choice = if kind == CardKind::Question {
            TeamDecision::Answer
        } else {
            TeamDecision::Once
        };
        if let Some(reason) = self.denial(kind, author, choice) {
            if include_requester_status && author == Some(self.user) && kind != CardKind::Question {
                return Some(json!({
                    "id":action["id"],"task_id":action["task_id"],"bot_id":action["bot_id"],
                    "status":action["status"],"approval_notice":reason
                }));
            }
            return None;
        }
        let mut shown = action.clone();
        shown["can_decide"] = (choice == TeamDecision::Once).into();
        shown["can_keep_grant"] = self
            .denial(kind, author, TeamDecision::Standing)
            .is_none()
            .into();
        Some(shown)
    }

    pub fn can_act_on_pending(
        self,
        connector: &str,
        path: &str,
        production: bool,
        author: Option<&str>,
    ) -> bool {
        let kind = CardKind::new(connector, path, true, production);
        let choice = if kind == CardKind::Question {
            TeamDecision::Answer
        } else {
            TeamDecision::Once
        };
        self.denial(kind, author, choice).is_none()
    }
}

#[derive(Clone)]
pub struct AttachedFile {
    pub pointer: String,
    pub name: String,
    pub bytes: usize,
    pub sha256: String,
}

fn format_attached_size(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn present(a: &App, mut action: Value) -> Value {
    if action["connector"] == bot_tools::deployment::CONNECTOR {
        if let Some(body) = action
            .pointer_mut("/request/body")
            .and_then(Value::as_object_mut)
        {
            body.remove("node_owner");
            body.remove("node_ownership_revision");
        }
    }
    if action["connector"] == a.space_ext.approval_connector() {
        let body = &action["request"]["body"];
        // Keep file text, read snapshots, and table cells in the source turn.
        action["request"]["body"] = match action["request"]["path"].as_str() {
            Some("/space/table") => json!({"path":body["edit"]["path"].as_str()}),
            Some("/space/move") => json!({
                "path":body["path"].as_str(),"to":body["to"].as_str(),"name":body["name"].as_str()
            }),
            _ => json!({"path":body["path"].as_str()}),
        };
        if !action["result"].is_null() {
            // A parser error can quote private request contents.
            action["result"] = match action["result"]["status"].as_u64() {
                Some(status) if (200..300).contains(&status) => json!({"status":status}),
                _ => json!({"error":"执行失败"}),
            };
        }
    }
    let Some(attached) = action
        .as_object_mut()
        .and_then(|map| map.remove(ATTACHED_FILES))
        .and_then(|value| value.as_object().cloned())
    else {
        return action;
    };
    let mut pointers = Vec::new();
    for (pointer, meta) in attached {
        let name = meta["name"].as_str().unwrap_or("file");
        let bytes = meta["bytes"].as_u64().unwrap_or(0) as usize;
        let sha256 = meta["sha256"].as_str().unwrap_or("");
        let short = &sha256[..sha256.len().min(12)];
        let summary = format!("{name} ({}, sha256:{short}…)", format_attached_size(bytes));
        if let Some(slot) = action["request"]["body"].pointer_mut(&pointer) {
            *slot = Value::String(summary);
            pointers.push(format!("/body{pointer}"));
        }
    }
    if !pointers.is_empty() {
        pointers.sort();
        action["attached_files"] = json!(pointers);
    }
    action
}

pub fn init(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch("CREATE TABLE IF NOT EXISTS connector_actions(id TEXT PRIMARY KEY,bot_id TEXT NOT NULL REFERENCES bots(id),task_id TEXT NOT NULL REFERENCES tasks(id),connector TEXT NOT NULL,request TEXT NOT NULL,payload_hash TEXT NOT NULL,status TEXT NOT NULL,result TEXT,created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),expires_at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS connector_actions_bot ON connector_actions(bot_id,status);
CREATE INDEX IF NOT EXISTS connector_actions_expiry ON connector_actions(status,expires_at);
CREATE INDEX IF NOT EXISTS idx_connector_actions_task_status ON connector_actions(task_id, status);
CREATE TABLE IF NOT EXISTS connector_grants(bot_id TEXT NOT NULL REFERENCES bots(id),connector TEXT NOT NULL,tool TEXT NOT NULL,mark TEXT NOT NULL,PRIMARY KEY(bot_id,connector,tool));
CREATE TABLE IF NOT EXISTS bot_approval_modes(bot_id TEXT PRIMARY KEY REFERENCES bots(id),mode TEXT NOT NULL);")?;
    let tx = c.unchecked_transaction()?;
    let pending = tx
        .prepare("SELECT id,task_id FROM connector_actions WHERE status='approved'")?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, task) in pending {
        tx.execute("UPDATE connector_actions SET status='unknown',result=?2 WHERE id=?1", params![id,json!({"error":"执行期间服务重启，结果未能确认。请先到对应服务查看是否已生效，再决定是否重试。"}).to_string()])?;
        action_event(
            &tx,
            &task,
            "connector_action_finished",
            json!({"action_id":id,"status":"unknown"}),
        )?;
    }
    // Permission prompts block an in-flight engine call; after a restart no engine is waiting.
    let orphaned_prompts = tx
        .prepare(
            "SELECT id,task_id FROM connector_actions WHERE connector=?1 AND status='pending'",
        )?
        .query_map([permission::CONNECTOR], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, task) in orphaned_prompts {
        tx.execute(
            "UPDATE connector_actions SET status='cancelled' WHERE id=?1 AND status='pending'",
            [&id],
        )?;
        action_event(
            &tx,
            &task,
            "connector_action_finished",
            json!({"action_id":id,"status":"cancelled"}),
        )?;
    }
    tx.commit()
}
// Keep the same action visible in each source conversation, including after it is decided.
fn action_event(c: &Connection, task: &str, kind: &str, data: Value) -> rusqlite::Result<()> {
    // Only the caller of the synchronous permission prompt stops working.
    // Its parents receive a notification and may still be running.
    let mut local = data.clone();
    if kind == "connector_action" && data["connector"] == permission::CONNECTOR {
        local["waits_for_approval"] = json!(true);
    }
    event(c, task, kind, local)?;
    let mut shown = std::collections::HashSet::new();
    let current: String =
        c.query_row("SELECT bot_id FROM tasks WHERE id=?1", [task], |r| r.get(0))?;
    shown.insert(current);
    for (parent, bot) in fleet::lineage(c, task)? {
        if parent != task && shown.insert(bot) {
            event(c, &parent, kind, data.clone())?;
        }
    }
    Ok(())
}
/// How a Bot's writes wait for the owner, from most to least asking: each time; on their own
/// unless they delete or send something to people; never.
pub const MODES: [&str; 3] = ["ask", "auto", "never"];

pub const TEAM_OPERATIONS: [&str; 4] = ["files", "github", "ssh", "connectors"];

fn saved_mode(c: &Connection, bot: &str) -> String {
    c.prepare_cached("SELECT mode FROM bot_approval_modes WHERE bot_id=?1")
        .and_then(|mut q| q.query_row([bot], |r| r.get::<_, String>(0)))
        .unwrap_or_default()
}

fn valid_mode(mode: &str) -> &'static str {
    MODES.into_iter().find(|m| *m == mode).unwrap_or(MODES[0])
}

pub fn mode_from_saved(saved: &str) -> &'static str {
    if saved.trim_start().starts_with('{') {
        let configured: Value = serde_json::from_str(saved).unwrap_or_default();
        return valid_mode(configured["connectors"].as_str().unwrap_or_default());
    }
    valid_mode(saved)
}

pub fn team_modes_from_saved(saved: &str) -> Value {
    let configured: Value = serde_json::from_str(saved).unwrap_or_default();
    Value::Object(
        TEAM_OPERATIONS
            .into_iter()
            .map(|operation| {
                let mode = valid_mode(configured[operation].as_str().unwrap_or(saved));
                (operation.into(), json!(mode))
            })
            .collect(),
    )
}

pub fn mode(c: &Connection, bot: &str) -> &'static str {
    let saved = saved_mode(c, bot);
    mode_from_saved(&saved)
}

pub fn team_modes(c: &Connection, bot: &str) -> Value {
    let saved = saved_mode(c, bot);
    team_modes_from_saved(&saved)
}

pub fn set_team_mode(
    c: &Connection,
    bot: &str,
    operation: &str,
    mode: &str,
) -> rusqlite::Result<()> {
    let mut modes = team_modes(c, bot);
    modes[operation] = json!(mode);
    set_mode(c, bot, &modes.to_string())
}

fn task_mode(a: &App, c: &Connection, bot: &str, operation: &str) -> &'static str {
    let saved = saved_mode(c, bot);
    if a.hooks.policy().shared(a) || saved.trim_start().starts_with('{') {
        return valid_mode(
            team_modes_from_saved(&saved)[operation]
                .as_str()
                .unwrap_or_default(),
        );
    }
    valid_mode(&saved)
}

pub fn set_mode(c: &Connection, bot: &str, mode: &str) -> rusqlite::Result<()> {
    if mode == MODES[0] {
        c.execute("DELETE FROM bot_approval_modes WHERE bot_id=?1", [bot])?;
    } else {
        c.execute(
            "INSERT INTO bot_approval_modes VALUES(?1,?2) ON CONFLICT(bot_id) DO UPDATE SET mode=excluded.mode",
            params![bot, mode],
        )?;
    }
    Ok(())
}

/// Whether this write goes ahead without a card.
pub fn waived(
    a: &crate::App,
    c: &Connection,
    task: &str,
    request: &ConnectorRequest,
) -> rusqlite::Result<bool> {
    Ok(why_asked(a, c, task, request)?.is_none())
}

fn mode_rank(mode: &str) -> u8 {
    match mode {
        "ask" => 2,
        "auto" => 1,
        _ => 0,
    }
}

/// The strictest Approvals mode across the delegation lineage (from the originating Bot down to
/// the executing Bot), and the name of the Bot imposing it. A caller with a looser mode (such as
/// Never ask) can never downgrade a delegated specialist Bot's stricter mode (such as Ask every
/// time).
fn strictest_mode(
    a: &App,
    c: &Connection,
    task: &str,
    operation: &str,
) -> rusqlite::Result<(&'static str, String)> {
    let lineage = fleet::lineage(c, task)?;
    if lineage.is_empty() {
        // The task counts itself, so there is none: nothing may be waived for it.
        return Err(rusqlite::Error::QueryReturnedNoRows);
    }
    let mut best_mode = "never";
    let mut best_rank = 0u8;
    let mut best_bot = String::new();
    for (_, bot) in lineage.into_iter().rev() {
        let m = task_mode(a, c, &bot, operation);
        let rank = mode_rank(m);
        if best_bot.is_empty() || rank > best_rank {
            best_mode = m;
            best_rank = rank;
            best_bot = bot;
        }
    }
    let name: String = c
        .query_row("SELECT name FROM bots WHERE id=?1", [&best_bot], |r| {
            r.get(0)
        })
        .unwrap_or(best_bot);
    Ok((best_mode, name))
}

/// Never ask lets an engine's permission step go ahead with no card too, as [`why_asked`] lets a
/// write: unless the company asks every time, any Bot in the delegation chain is stricter, or a
/// PR follow-up limits what runs on its own.
pub(super) fn never_asks(a: &crate::App, c: &Connection, task: &str) -> rusqlite::Result<bool> {
    Ok(!a.hooks.policy().always_asks(a, permission::CONNECTOR)
        && strictest_mode(a, c, task, "files")?.0 == "never"
        && crate::bot_pulls::follow::scope(c, task)?.is_none())
}

fn admin_approval(
    shared: bool,
    connector: &str,
    production: bool,
) -> Option<(&'static str, &'static str)> {
    if connector == bot_tools::deployment::CONNECTOR && production {
        return Some((
            "production_ssh",
            "正式环境的 SSH 命令和 SFTP 上传需要管理员批准。",
        ));
    }
    (shared && crate::connectors::added(connector)).then_some((
        "team_custom",
        "团队自定义连接器的每次操作都需要管理员批准。",
    ))
}

fn operation_for(a: &App, connector: &str) -> &'static str {
    if a.tool_provider.connector_id() == Some(connector)
        || connector == a.space_ext.approval_connector()
    {
        return "files";
    }
    match connector {
        "github" => "github",
        bot_tools::deployment::CONNECTOR => "ssh",
        permission::CONNECTOR => "files",
        _ => "connectors",
    }
}

pub fn standing_allowed(
    a: &App,
    c: &Connection,
    task: &str,
    connector: &str,
) -> rusqlite::Result<bool> {
    Ok(!a.hooks.policy().always_asks(a, connector)
        && (!a.hooks.policy().shared(a)
            || strictest_mode(a, c, task, operation_for(a, connector))?.0 != "ask"))
}

/// Why this write waits for a card, as the card says it, or None when it goes ahead.
/// A delegated job follows the strictest Approvals mode across its delegation chain: a caller
/// with a looser mode (such as Never ask) can never silently downgrade a specialist Bot's
/// stricter setting.
fn why_asked(
    a: &crate::App,
    c: &Connection,
    task: &str,
    request: &ConnectorRequest,
) -> rusqlite::Result<Option<Value>> {
    if bot_tools::deployment::is_import(&request.connector, &request.path) {
        return Ok(Some(json!({"reason":"ssh_import"})));
    }
    let production = request
        .body
        .as_ref()
        .is_some_and(|body| bot_tools::deployment::production(&request.connector, body));
    if let Some((reason, _)) =
        admin_approval(a.hooks.policy().shared(a), &request.connector, production)
    {
        return Ok(Some(json!({"reason": reason})));
    }
    // A team Bot follows the Approvals mode its admin set; what it does ask goes to an admin or
    // department head (`central::approver`).
    if a.hooks.policy().always_asks(a, &request.connector)
        || (a.hooks.policy().shared(a) && store_release(request))
    {
        return Ok(Some(json!({"reason": "company"})));
    }
    let (mode, name) = strictest_mode(a, c, task, operation_for(a, &request.connector))?;
    if mode == "ask" {
        return Ok(Some(json!({"reason": "ask", "bot": name})));
    }
    // A PR follow-up can waive approval only for known PR maintenance, even in Never ask.
    if let Some(scope) = crate::bot_pulls::follow::scope(c, task)? {
        return Ok((!pull_maintenance(request, &scope)).then(|| json!({"reason": "pulls"})));
    }
    let reason = match mode {
        "auto" if a.hooks.policy().in_team(a) => {
            (!known_team_auto_write(request)).then_some("team_auto")
        }
        "auto" => reaching_out(request).then_some("auto"),
        _ => None,
    };
    Ok(reason.map(|reason| json!({"reason": reason, "bot": name})))
}

/// The record for a store release must be confirmed even when the team's Bot uses Never ask.
fn store_release(request: &ConnectorRequest) -> bool {
    if matches!(request.method.as_str(), "GET" | "HEAD") {
        return false;
    }
    let parts: Vec<_> = request.path.trim_matches('/').split('/').collect();
    match request.connector.as_str() {
        "apple" => {
            request.path.contains('%')
                || matches!(
                    parts.as_slice(),
                    [
                        "v1" | "v2" | "v3",
                        "reviewSubmissions"
                            | "appStoreVersionSubmissions"
                            | "appStoreVersionReleaseRequests"
                            | "appStoreVersionPhasedReleases",
                        ..
                    ]
                )
        }
        "google_play" => {
            request.path.contains('%')
                || matches!(parts.as_slice(), ["applications", _, "edits", edit] if edit.ends_with(":commit"))
        }
        _ => false,
    }
}

/// Auto can create unattached Git objects. Publishing a branch, merging, and unknown
/// writes still ask. Read-only requests and mail marks are handled before this policy.
fn known_team_auto_write(request: &ConnectorRequest) -> bool {
    if request.connector != "github" || request.method != "POST" || !request.query.is_empty() {
        return false;
    }
    let parts: Vec<_> = request.path.split('/').collect();
    matches!(
        parts.as_slice(),
        ["", "repos", owner, repo, "git", "blobs" | "trees" | "commits"]
            if crate::bot_pulls::part(owner, b"") && crate::bot_pulls::part(repo, b"._")
    )
}

/// Match the PR or its source ref recorded when GitHub woke the task.
fn pull_maintenance(request: &ConnectorRequest, scope: &crate::bot_pulls::follow::Scope) -> bool {
    let parts: Vec<_> = request.path.split('/').collect();
    let ["", "repos", owner, repo, route @ ..] = parts.as_slice() else {
        return false;
    };
    if request.connector != "github"
        || !request.query.is_empty()
        || !crate::bot_pulls::part(owner, b"")
        || !crate::bot_pulls::part(repo, b"._")
    {
        return false;
    }
    let repo = format!("{owner}/{repo}");
    let number = |part: &str| {
        part.parse::<u64>()
            .ok()
            .filter(|&n| n > 0 && part.bytes().all(|b| b.is_ascii_digit()))
    };
    let on_pull = |pull: &str| {
        let Some(pull) = number(pull) else {
            return false;
        };
        scope
            .pull_targets
            .iter()
            .any(|target| target.number == pull && target.repo.eq_ignore_ascii_case(&repo))
    };
    match (request.method.as_str(), route) {
        ("POST", ["issues" | "pulls", pull, "comments"]) => on_pull(pull),
        ("POST", ["pulls", pull, "comments", comment, "replies"]) => {
            on_pull(pull) && number(comment).is_some()
        }
        ("PATCH", ["git", "refs", "heads", branch @ ..]) => {
            !branch.is_empty()
                && branch
                    .iter()
                    .all(|part| crate::bot_pulls::part(part, b"._"))
                && request
                    .body
                    .as_ref()
                    .and_then(Value::as_object)
                    .is_some_and(|body| {
                        matches!(body.get("force"), None | Some(Value::Bool(false)))
                    })
                && {
                    let branch = branch.join("/");
                    scope.pull_targets.iter().any(|target| {
                        target.head_branch.as_deref() == Some(branch.as_str())
                            && target
                                .head_repo
                                .as_deref()
                                .is_some_and(|head| head.eq_ignore_ascii_case(&repo))
                    })
                }
        }
        _ => false,
    }
}

/// What Auto still asks about: what deletes, or reaches people (mail, messages, payments).
fn reaching_out(request: &ConnectorRequest) -> bool {
    // Known limit: by words in the method and path; a connector naming them otherwise gets through.
    let path = request.path.to_ascii_lowercase();
    // Notion and Drive delete by flagging the item; GitHub rewrites a branch by forcing it.
    let flagged = ["archived", "in_trash", "trashed", "force"]
        .iter()
        .any(|k| request.body.as_ref().is_some_and(|b| b[*k] == true));
    request.method == "DELETE"
        || flagged
        || mail_delivery(&request.connector, &request.method, &request.path)
        || [
            "delete", "remove", "destroy", "trash", "archive", "send", "reply", "message",
            "publish", "pay", "refund", "transfer", "invite",
        ]
        .iter()
        .any(|word| path.contains(word))
}

fn mail_delivery(connector: &str, method: &str, path: &str) -> bool {
    connector == mail::CONNECTOR
        && method == "POST"
        && path
            .trim_matches('/')
            .split_once('/')
            .is_some_and(|(_, route)| matches!(route, "send" | "drafts"))
}
fn row_raw(a: &App, r: &rusqlite::Row) -> rusqlite::Result<Value> {
    let connector: String = r.get(3)?;
    let mut request: Value = serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or(Value::Null);
    let attached = request
        .as_object_mut()
        .and_then(|request| request.remove(ATTACHED_FILES));
    let account = request.as_object_mut().and_then(|r| r.remove(ACCOUNT));
    // Part of the stored hash, so a retry still finds a send that an older version made.
    if let Some(request) = request.as_object_mut() {
        request.remove(MAIL_DELIVERY);
    }
    let result = r
        .get::<_, Option<String>>(7)?
        .and_then(|s| serde_json::from_str::<Value>(&s).ok());
    let mut action = json!({
        "id": r.get::<_, String>(0)?,
        "bot_id": r.get::<_, String>(1)?,
        "task_id": r.get::<_, String>(2)?,
        "connector": connector,
        "request": request,
        "payload_hash": r.get::<_, String>(5)?,
        "status": r.get::<_, String>(6)?,
        "result": result,
        "created_at": r.get::<_, String>(8)?,
        "expires_at": r.get::<_, i64>(9)?
    });
    if a.hooks.policy().shared(a) {
        action["author"] = r.get::<_, Option<String>>(10)?.into();
    }
    if let Some(attached) = attached {
        action[ATTACHED_FILES] = attached;
    }
    if let Some(account) = account {
        action[ACCOUNT] = account;
    }
    if a.tool_provider.connector_id() == Some(connector.as_str()) {
        if let Some(fields) = request["path"]
            .as_str()
            .and_then(|path| a.tool_provider.approval_fields(path))
        {
            action["company_fields"] = fields;
        }
    }
    Ok(action)
}
fn row(a: &App, r: &rusqlite::Row) -> rusqlite::Result<Value> {
    row_raw(a, r).map(|action| present(a, action))
}
const COLUMNS: &str =
    "id,bot_id,task_id,connector,request,payload_hash,status,result,created_at,expires_at,
     (SELECT author FROM bot_messages WHERE task_id=connector_actions.task_id)";
fn get_raw(a: &crate::App, c: &Connection, id: &str) -> Result<Value, ApiError> {
    let mut action = c
        .query_row(
            &format!("SELECT {COLUMNS} FROM connector_actions WHERE id=?1"),
            [id],
            |r| row_raw(a, r),
        )
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => {
                ApiError(StatusCode::NOT_FOUND, "找不到这个操作".into())
            }
            other => other.into(),
        })?;
    ownership(a, c, &mut action)?;
    Ok(action)
}
fn get(a: &crate::App, c: &Connection, id: &str) -> Result<Value, ApiError> {
    get_raw(a, c, id).map(|action| present(a, action))
}
/// Whether every run this job passed through is the bot's own, none handed out by another.
fn own_run(c: &Connection, task: &str, bot: &str) -> rusqlite::Result<bool> {
    let lineage = fleet::lineage(c, task)?;
    Ok(!lineage.is_empty() && lineage.iter().all(|(_, b)| b == bot))
}
/// A card Genmubot itself raises (a question, a company record, an app to use, a report), not a
/// connector write: it always asks, and only a connector write can be edited before it runs.
fn raised(a: &App, connector: &str) -> bool {
    a.tool_provider.connector_id() == Some(connector)
        || [
            QUESTION,
            permission::CONNECTOR,
            crate::computer::CONNECTOR,
            crate::report::CONNECTOR,
            rooms::INVITATION,
        ]
        .contains(&connector)
}
fn ownership(a: &crate::App, c: &Connection, action: &mut Value) -> rusqlite::Result<()> {
    let admin_only = matches!(
        CardKind::of(action, a.hooks.policy().shared(a)),
        CardKind::AdminWrite(_)
    );
    if admin_only {
        let connector = action["connector"].as_str().unwrap_or_default();
        let name = a.connectors.display_name(connector);
        action["admin_only"] = json!(true);
        if let Some(name) = name {
            action["connector_name"] = json!(name);
        }
    }
    if a.hooks.policy().shared(a) {
        let task = action["task_id"].as_str().unwrap_or_default();
        let thread = a.hooks.policy().central_task_thread(c, task)?;
        action["thread"] = thread.into();
    }
    // A yes that lasts is on offer for one MCP tool, on the bot's own run.
    if action["request"]["method"] == "TOOL" {
        let (task, bot) = (
            action["task_id"].as_str().unwrap(),
            action["bot_id"].as_str().unwrap(),
        );
        let can_keep =
            standing_allowed(a, c, task, action["connector"].as_str().unwrap_or_default())?;
        let has_rule = action["connector"] != permission::CONNECTOR
            || !action["request"]["body"]["rule"]
                .as_str()
                .unwrap_or_default()
                .is_empty();
        action["standing"] = json!(!admin_only && can_keep && has_rule && own_run(c, task, bot)?);
    }
    // What made a write wait, while it waits: the cards a Bot raises itself always ask.
    if action["status"] == "pending" && !raised(a, action["connector"].as_str().unwrap_or_default())
    {
        if let Ok(request) = serde_json::from_value::<ConnectorRequest>(action["request"].clone()) {
            let task = action["task_id"].as_str().unwrap_or_default().to_owned();
            if let Some(why) = why_asked(a, c, &task, &request)? {
                action["why"] = why;
            }
        }
    }
    if let Some(source) = fleet::source(c, action["task_id"].as_str().unwrap())? {
        let bot = action["bot_id"].as_str().unwrap();
        let name: String = c.query_row("SELECT name FROM bots WHERE id=?1", [bot], |r| r.get(0))?;
        action["requester"] = json!({"bot_id":bot,"name":name});
        action["source"] = source;
    }
    if action["connector"] == bot_tools::deployment::CONNECTOR {
        let name: Option<String> = c
            .query_row(
                "SELECT COALESCE(NULLIF(author_name,''),author) FROM bot_messages WHERE task_id=?1",
                [action["task_id"].as_str().unwrap()],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        if let Some(name) = name {
            action["initiator"] = json!(name);
        }
    }
    Ok(())
}
/// The request as the table keeps it, and the hash a decision has to name.
fn stored_with_files(
    request: &ConnectorRequest,
    attached: Option<&Value>,
    account: Option<&str>,
) -> (String, String) {
    let mail_current = mail_delivery(&request.connector, &request.method, &request.path)
        && request
            .body
            .as_ref()
            .is_some_and(|body| ["forward", "files"].iter().any(|key| !body[*key].is_null()));
    let has_attached = attached.is_some_and(|v| v.as_object().is_some_and(|m| !m.is_empty()));
    let text = if mail_current || has_attached || account.is_some() {
        let mut stored = serde_json::to_value(request).expect("Request serializes");
        if let Some(account) = account {
            stored[ACCOUNT] = json!(account);
        }
        if mail_current {
            stored[MAIL_DELIVERY] = json!(true);
        }
        if let Some(attached) = attached.filter(|_| has_attached) {
            stored[ATTACHED_FILES] = attached.clone();
        }
        stored.to_string()
    } else {
        serde_json::to_string(request).expect("Request serializes")
    };
    let hash = format!("{:x}", Sha256::digest(text.as_bytes()));
    (text, hash)
}
pub fn create(
    a: &crate::App,
    c: &Connection,
    bot: &str,
    task: &str,
    request: &ConnectorRequest,
) -> rusqlite::Result<Value> {
    create_with_files(a, c, bot, task, request, &[])
}
pub fn create_with_files(
    a: &crate::App,
    c: &Connection,
    bot: &str,
    task: &str,
    request: &ConnectorRequest,
    files: &[AttachedFile],
) -> rusqlite::Result<Value> {
    create_record(a, c, bot, task, request, files, true)
}

fn create_record(
    a: &crate::App,
    c: &Connection,
    bot: &str,
    task: &str,
    request: &ConnectorRequest,
    files: &[AttachedFile],
    card: bool,
) -> rusqlite::Result<Value> {
    crate::bot_resources::write_allowed(a, c, task, request)
        .map_err(|_| rusqlite::Error::InvalidQuery)?;
    let attached = (!files.is_empty()).then(|| {
        let mut map = serde_json::Map::new();
        for file in files {
            map.insert(
                file.pointer.clone(),
                json!({"name": file.name, "bytes": file.bytes, "sha256": file.sha256}),
            );
        }
        Value::Object(map)
    });
    let account = a.connectors.approval_account(&request.connector);
    let (text, hash) = stored_with_files(request, attached.as_ref(), account.as_deref());
    let id = Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at) VALUES(?1,?2,?3,?4,?5,?6,'pending',?7)",
        params![id, bot, task, request.connector, text, hash, crate::time_util::now() + LIFETIME_SECONDS],
    )?;
    if card {
        action_event(
            c,
            task,
            "connector_action",
            json!({"action_id":id,"connector":request.connector,"method":request.method,"path":request.path}),
        )?;
    }
    action_card(a, c, &id)
}

fn action_card(a: &App, c: &Connection, id: &str) -> rusqlite::Result<Value> {
    let mut action = c.query_row(
        &format!("SELECT {COLUMNS} FROM connector_actions WHERE id=?1"),
        [id],
        |r| row(a, r),
    )?;
    ownership(a, c, &mut action)?;
    Ok(action)
}

pub fn bump_created(a: &crate::App, bot: &str, room: Option<&str>, thread: &str) {
    crate::sync_hub::bump_chat_for_thread(a, bot, thread);
    if let Some(room) = room {
        a.sync.bump_chat(room);
    }
    a.sync.bump_waiting();
    a.sync.bump_bots();
}
// Walk up from actual cards, not down from every past turn of a busy bot.
// UNION keeps each card unique even when several ancestors share a bot or a room.
pub(crate) fn pending_owners() -> String {
    format!(
        "WITH RECURSIVE ancestors(action_id, task_id) AS (
    SELECT id, task_id FROM connector_actions a
    WHERE a.status='pending' AND NOT {}
    UNION
    SELECT a.action_id, d.parent_task FROM ancestors a JOIN delegations d ON d.task_id=a.task_id
), owners(action_id, bot_id) AS (
    SELECT a.action_id, t.bot_id FROM ancestors a JOIN tasks t ON t.id=a.task_id
    UNION
    SELECT a.action_id, r.room_id FROM ancestors a JOIN room_runs r ON r.task_id=a.task_id
)",
        left_with_turn("a")
    )
}
/// Whether the card left the chat with its turn. The turn sent again after a failure is told to
/// use the first one's card for the same action (`decisions::record`), so only questions leave
/// with a retried turn.
fn left_with_turn(card: &str) -> String {
    format!(
        "EXISTS(SELECT 1 FROM forgotten_turns f LEFT JOIN bot_messages r ON r.task_id=f.task_id
         WHERE f.task_id={card}.task_id
           AND ({card}.connector='{QUESTION}' OR json_extract(r.payload,'$.retried') IS NULL))"
    )
}

/// The cards of one tab of the bot's chat, chosen before the limit so another tab's can't crowd them out:
/// everything still waiting, plus recent outcomes so a card keeps its final state.
pub fn in_thread(
    a: &crate::App,
    c: &Connection,
    bot: &str,
    thread: &str,
) -> rusqlite::Result<Vec<Value>> {
    let mut q = c.prepare_cached(&format!(
        "WITH RECURSIVE visible(task_id) AS (
             SELECT task_id FROM room_runs WHERE room_id=?1
             UNION SELECT d.task_id FROM delegations d JOIN tasks t ON t.id=d.parent_task
                   WHERE t.bot_id=?1 AND EXISTS(SELECT 1 FROM delegations)
             UNION SELECT d.task_id FROM delegations d JOIN visible v ON d.parent_task=v.task_id
         )
         SELECT {COLUMNS} FROM connector_actions
         WHERE ((bot_id=?1 AND EXISTS(SELECT 1 FROM tasks t WHERE t.id=connector_actions.task_id AND t.bot_id=?1))
                OR task_id IN (SELECT task_id FROM visible))
           AND {}=?2
           AND NOT {}
           AND NOT EXISTS(
               SELECT 1 FROM events e INDEXED BY events_task_cursor WHERE e.task_id=connector_actions.task_id
                 AND e.kind='connector_action_started' AND json_extract(e.data,'$.automatic')=1
                 AND json_extract(e.data,'$.action_id')=connector_actions.id
           )
         ORDER BY status='pending' DESC,created_at DESC,task_id,status,rowid LIMIT 50",
        crate::bot_workbench::shown_sql("connector_actions.task_id"),
        left_with_turn("connector_actions")
    ))?;
    let mut rows = q
        .query_map(params![bot, thread], |r| row(a, r))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for action in &mut rows {
        ownership(a, c, action)?;
    }
    Ok(rows)
}
pub fn pending_count(c: &Connection, bot: &str) -> rusqlite::Result<i64> {
    c.prepare_cached(&format!(
        "{} SELECT count(*) FROM owners WHERE bot_id=?1",
        pending_owners()
    ))?
    .query_row([bot], |r| r.get(0))
}

pub fn pending_counts(c: &Connection) -> rusqlite::Result<HashMap<String, i64>> {
    let mut stmt = c.prepare_cached(&format!(
        "{} SELECT bot_id, COUNT(*) FROM owners GROUP BY bot_id",
        pending_owners()
    ))?;
    let mut counts = HashMap::new();
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        counts.insert(r.get::<_, String>(0)?, r.get::<_, i64>(1)?);
    }
    Ok(counts)
}
#[derive(Default, serde::Serialize)]
pub(crate) struct TeamPending {
    main: i64,
    private: i64,
    all: i64,
    approvals: i64,
    other_approvals: i64,
    private_approvals: i64,
    other_private_approvals: i64,
}

/// Each card is scoped to its owning Bot. Questions belong to the person who
/// asked, even when an admin can inspect the conversation.
pub(crate) fn team_pending_for(
    c: &Connection,
    policy: &dyn hooks::PolicyHooks,
    reader: &str,
    mains: HashMap<&str, &str>,
) -> rusqlite::Result<HashMap<String, TeamPending>> {
    let admin = TeamReader {
        user: reader,
        admin: true,
        head: false,
    };
    let head = TeamReader {
        user: reader,
        admin: false,
        head: true,
    };
    let mut query = c.prepare_cached(&format!(
        "SELECT a.bot_id, a.connector, coalesce(json_extract(a.request,'$.path'),''),
                json_type(a.request,'$.body.production') IS 'true', m.author, coalesce(x.thread_id,'')
         FROM connector_actions a
         LEFT JOIN bot_messages m ON m.task_id=a.task_id
         LEFT JOIN thread_tasks x ON x.task_id=a.task_id
         WHERE a.status='pending' AND a.expires_at>?2
           AND NOT {}
           AND a.bot_id IN (SELECT key FROM json_each(?1))",
        left_with_turn("a")
    ))?;
    let mut rows = query.query(params![
        serde_json::to_string(&mains).unwrap(),
        crate::time_util::now()
    ])?;
    let mut counts = HashMap::<String, TeamPending>::new();
    while let Some(row) = rows.next()? {
        let bot: String = row.get(0)?;
        let Some(&main) = mains.get(bot.as_str()) else {
            continue;
        };
        let tab: String = row.get(5)?;
        if policy.central_archived_main(&tab, main) {
            continue;
        }
        let kind = CardKind::new(
            &row.get::<_, String>(1)?,
            &row.get::<_, String>(2)?,
            true,
            row.get(3)?,
        );
        let author: Option<String> = row.get(4)?;
        let author = author.as_deref();
        if kind == CardKind::Question {
            if admin.denial(kind, author, TeamDecision::Answer).is_none() {
                let private = policy.central_owns_private_thread(reader, &bot, &tab);
                let count = counts.entry(bot).or_default();
                count.main += i64::from(tab == main);
                count.private += i64::from(private);
                count.all += 1;
            }
        } else {
            let count = counts.entry(bot).or_default();
            let private = tab.starts_with("u-");
            let (admins, heads) = if private {
                (
                    &mut count.private_approvals,
                    &mut count.other_private_approvals,
                )
            } else {
                (&mut count.approvals, &mut count.other_approvals)
            };
            for (role, total) in [(admin, admins), (head, heads)] {
                if role.denial(kind, author, TeamDecision::Once).is_none()
                    && policy.central_approval_thread(&tab, main, private, role.admin)
                {
                    *total += 1;
                }
            }
        }
    }
    Ok(counts)
}
/// Every approval the owner can still decide, oldest first: the Bot list shows them, so a phone
/// decides where it lands. Questions stay in their chat, where the answer is typed. `home` is the
/// Bot whose row leads to the action: the group it was raised in, else the Bot the owner asked.
pub fn waiting_actions(a: &crate::App, c: &Connection) -> rusqlite::Result<Vec<Value>> {
    waiting_cards(a, c, false)
}

/// Personal questions can appear in the Bot list. Shared questions are
/// only delivered in their own conversation.
pub fn waiting_questions(a: &crate::App, c: &Connection) -> rusqlite::Result<Vec<Value>> {
    if a.hooks.policy().shared(a) {
        return Ok(Vec::new());
    }
    waiting_cards(a, c, true)
}

fn waiting_cards(a: &crate::App, c: &Connection, questions: bool) -> rusqlite::Result<Vec<Value>> {
    let mut q = c.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM connector_actions
         WHERE status='pending' AND (connector=?1)=?2 AND expires_at>?3
           AND NOT {}
           AND NOT EXISTS(SELECT 1 FROM bot_metadata m WHERE m.bot_id=connector_actions.bot_id AND m.deleted_at IS NOT NULL)
         ORDER BY created_at,id LIMIT ?4",
        left_with_turn("connector_actions")
    ))?;
    // The shared entry filters by reader after this query.
    let limit = if a.hooks.policy().shared(a) { -1 } else { 20 };
    let mut rows = q
        .query_map(
            params![QUESTION, questions, crate::time_util::now(), limit],
            |r| row(a, r),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for action in &mut rows {
        ownership(a, c, action)?;
        let asked = action["source"]["task_id"]
            .as_str()
            .or(action["task_id"].as_str())
            .unwrap_or_default();
        let room = rooms::room_of(c, asked);
        let thread = if room.is_some() {
            String::new()
        } else if a.hooks.policy().shared(a) {
            action["thread"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_default()
        } else {
            bot_workbench::thread_of(c, asked)?
        };
        let home = room
            .or_else(|| action["source"]["bot_id"].as_str().map(str::to_owned))
            .unwrap_or_else(|| action["bot_id"].as_str().unwrap_or_default().to_owned());
        action["home"] = json!(home);
        action["thread"] = json!(thread);
    }
    Ok(rows)
}
pub async fn waiting(State(a): State<App>) -> ApiResult {
    let c = a.read_db();
    let actions = waiting_actions(&a, &c)?;
    let questions = waiting_questions(&a, &c)?;
    Ok(Json(json!({ "actions": actions, "questions": questions })))
}
/// Stops revoke work which has not been approved; an external operation already in flight cannot
/// be undone, but its result must not start another task in the stopped delegation.
pub fn cancel_task(c: &Connection, task: &str) -> rusqlite::Result<()> {
    let ids = c
        .prepare("SELECT id FROM connector_actions WHERE task_id=?1 AND status='pending'")?
        .query_map([task], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for id in ids {
        cancel_action(c, task, &id)?;
    }
    Ok(())
}

/// Cancels what still waits on `tasks`, the turns leaving the chat; without `questions` those stay,
/// for a turn that can come back. Returns whether anything did.
pub(crate) fn cancel_leaving(
    c: &Connection,
    tasks: &[String],
    questions: bool,
) -> rusqlite::Result<bool> {
    let waiting = c
        .prepare_cached(
            "SELECT id,task_id FROM connector_actions
             WHERE task_id IN (SELECT value FROM json_each(?1)) AND status='pending'
               AND (?2 OR connector<>?3)",
        )?
        .query_map(
            params![json!(tasks).to_string(), questions, QUESTION],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, task) in &waiting {
        cancel_action(c, task, id)?;
    }
    Ok(!waiting.is_empty())
}

pub(super) fn cancel_action_settling(
    c: &Connection,
    task: &str,
    id: &str,
) -> rusqlite::Result<Option<String>> {
    if c.execute(
        "UPDATE connector_actions SET status='cancelled' WHERE id=?1 AND task_id=?2 AND status='pending'",
        params![id, task],
    )? != 0 {
        action_event(
            c,
            task,
            "connector_action_finished",
            json!({"action_id":id,"status":"cancelled"}),
        )?;
        permission::wake(id);
        return rooms::coordination::settle_rejection(c, task);
    }
    Ok(None)
}

pub fn cancel_action(c: &Connection, task: &str, id: &str) -> rusqlite::Result<()> {
    cancel_action_settling(c, task, id)?;
    Ok(())
}

#[cfg(unix)]
pub fn cancel_node_writes(
    c: &Connection,
    disabled: impl Fn(&str) -> bool,
    stale_ssh: impl Fn(&str, Option<i64>) -> bool,
) -> rusqlite::Result<()> {
    let tx = c.unchecked_transaction()?;
    let pending = tx
        .prepare(
            "SELECT id,task_id,json_extract(request,'$.body.node'),connector=?1,
               CASE WHEN json_type(request,'$.body.node_ownership_revision')='integer'
                    THEN json_extract(request,'$.body.node_ownership_revision') END
             FROM connector_actions
             WHERE status='pending' AND json_type(request,'$.body.node')='text'
               AND ((connector=?1 AND json_extract(request,'$.method')='SSH'
                     AND json_extract(request,'$.path')='/ssh')
                 OR (connector='github' AND json_extract(request,'$.method')='PUSH'))",
        )?
        .query_map([bot_tools::deployment::CONNECTOR], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, bool>(3)?,
                row.get::<_, Option<i64>>(4)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, task, node, ssh, revision) in pending {
        if disabled(&node) || ssh && stale_ssh(&node, revision) {
            cancel_action(&tx, &task, &id)?;
        }
    }
    tx.commit()
}
/// A bot's question shares the action table: a card that waits on the owner and outlives the run.
pub fn ask(
    a: &crate::App,
    c: &Connection,
    bot: &str,
    task: &str,
    questions: Value,
) -> rusqlite::Result<Value> {
    let thread = crate::bot_workbench::thread_of(c, task)?;
    let open = open_questions(c, bot, &thread, Some(task))?;
    // A repeated tool call must not invalidate the form the owner is filling in.
    // Compare the complete question payload, including options and secret targets.
    if open.len() == 1 && open[0].1 == task {
        let card = action_card(a, c, &open[0].0)?;
        if card["expires_at"]
            .as_i64()
            .is_some_and(|until| until > crate::time_util::now())
            && card["request"]["body"]["questions"] == questions
        {
            return Ok(card);
        }
    }
    for (id, source) in open {
        close_question(c, &id, &source, "expired")?;
    }
    let request = ConnectorRequest {
        connector: QUESTION.into(),
        method: "ASK".into(),
        path: "/".into(),
        query: Default::default(),
        body: Some(json!({"questions":questions})),
    };
    create(a, c, bot, task, &request)
}
/// A draft the owner has yet to decide on gives way to the next one in the same conversation:
/// one problem, one card.
pub fn redraft(
    a: &crate::App,
    c: &Connection,
    bot: &str,
    task: &str,
    request: &ConnectorRequest,
) -> rusqlite::Result<Value> {
    replace(a, c, bot, task, request, false)
}

/// As `redraft`, but cards drafted in this same run stay: several things asked for at once
/// each keep their card, and only a later run's card stands for a correction.
pub fn redraft_after_run(
    a: &crate::App,
    c: &Connection,
    bot: &str,
    task: &str,
    request: &ConnectorRequest,
) -> rusqlite::Result<Value> {
    replace(a, c, bot, task, request, true)
}

fn replace(
    a: &crate::App,
    c: &Connection,
    bot: &str,
    task: &str,
    request: &ConnectorRequest,
    same_run_stays: bool,
) -> rusqlite::Result<Value> {
    let waiting = c
        .prepare(&format!(
            "SELECT id,task_id FROM connector_actions a WHERE bot_id=?1 AND connector=?2 AND status='pending' AND {}=?3",
            crate::bot_workbench::thread_sql("a.task_id"),
        ))?
        .query_map(
            params![bot, request.connector, crate::bot_workbench::thread_of(c, task)?],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, source) in waiting {
        if same_run_stays && source == task {
            continue;
        }
        close_question(c, &id, &source, "cancelled")?;
    }
    create(a, c, bot, task, request)
}
/// Goes on with every question whose service is connected by now (`Question::connector`).
pub fn resume_connected(a: &App) {
    let waiting = || -> rusqlite::Result<Vec<(String, String, String)>> {
        a.read_db()
            .prepare(&format!(
                "SELECT id,payload_hash,json_extract(request,'$.body.questions[0].connector') AS service
                 FROM connector_actions
                 WHERE connector=?1 AND status='pending' AND expires_at>?2
                   AND service IS NOT NULL AND NOT {}",
                left_with_turn("connector_actions")
            ))?
            .query_map(params![QUESTION, crate::time_util::now()], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect()
    };
    let waiting = waiting().unwrap_or_else(|e| {
        eprintln!("could not read the questions that wait for a connection: {e}");
        Vec::new()
    });
    for (id, hash, service) in waiting {
        if !a.connectors.is_connected(a, &service) {
            continue;
        }
        let name = a.connectors.display_name(&service).unwrap_or(&service);
        match decisions::answer_connected(a, &id, &hash, &format!("{name}（{service}）")) {
            Ok(Json(reply)) => bump_action_sync(a, &reply),
            Err(error) => eprintln!("could not go on after connecting {service}: {}", error.1),
        }
    }
}
pub enum ChatQuestion {
    None,
    Answered(String),
    /// Several questions are open, or the pending question needs its secure input or a connection.
    Ambiguous,
}

/// A typed reply can answer an unambiguous question.
pub fn answer_in_chat(
    c: &Connection,
    bot: &str,
    thread: &str,
    author: Option<&str>,
) -> rusqlite::Result<ChatQuestion> {
    let open = workbench_questions(c, bot, thread, author)?;
    match open.as_slice() {
        [] => Ok(ChatQuestion::None),
        [(id, task)] => {
            let own_control: bool = c.query_row(
                "SELECT EXISTS(
                     SELECT 1 FROM json_each(request,'$.body.questions')
                     WHERE json_type(value,'$.secret') IS 'text'
                        OR json_type(value,'$.connector') IS 'text'
                 ) FROM connector_actions WHERE id=?1",
                [id],
                |row| row.get(0),
            )?;
            if own_control {
                // Sending other chat must leave the secure or connection card pending.
                return Ok(ChatQuestion::Ambiguous);
            }
            close_question(c, id, task, "answered")?;
            Ok(ChatQuestion::Answered(task.clone()))
        }
        _ => Ok(ChatQuestion::Ambiguous),
    }
}

/// Whether words typed away from the chat can answer question `id`: it is the only one open in
/// the tab, and it asks one thing in plain words. Choices are how a Bot confirms what has no
/// approval card, and a key, a command or a connection needs its own control, so those wait for
/// the chat.
pub fn words_answer(
    c: &Connection,
    bot: &str,
    thread: &str,
    author: Option<&str>,
    id: &str,
) -> rusqlite::Result<bool> {
    let open = workbench_questions(c, bot, thread, author)?;
    if !matches!(open.as_slice(), [(only, _)] if only == id) {
        return Ok(false);
    }
    c.query_row(
        "SELECT COALESCE(json_array_length(request,'$.body.questions')=1
             AND COALESCE(json_array_length(request,'$.body.questions[0].options'),0)=0
             AND json_type(request,'$.body.questions[0].question')='text'
             AND NOT EXISTS(SELECT 1 FROM json_each(request,'$.body.questions[0]')
                 WHERE key IN ('secret','secret_fields','command','connector') AND type<>'null'),0)
         FROM connector_actions WHERE id=?1",
        [id],
        |row| row.get(0),
    )
}

pub fn workbench_questions(
    c: &Connection,
    bot: &str,
    thread: &str,
    author: Option<&str>,
) -> rusqlite::Result<Vec<(String, String)>> {
    let mut open = open_questions(c, bot, thread, None)?;
    // In the team Bots' workbench a message answers no one else's question.
    if let Some(author) = author {
        let mut mine = Vec::new();
        for (id, task) in open {
            if !crate::default_policy_hooks().someone_elses(c, &task, author)? {
                mine.push((id, task));
            }
        }
        open = mine;
    }
    Ok(open)
}
fn open_questions(
    c: &Connection,
    bot: &str,
    thread: &str,
    replacing: Option<&str>,
) -> rusqlite::Result<Vec<(String, String)>> {
    let exact_task = replacing.is_some_and(|task| fleet::delegated(c, task));
    let mut q = c.prepare(&format!(
        "SELECT id,task_id FROM connector_actions a
         WHERE bot_id=?1 AND connector=?2 AND status='pending'
           AND (?4 IS NOT NULL OR a.expires_at>?6)
           AND NOT {}
           AND {}=?3
           AND ((?5 AND a.task_id=?4) OR (NOT ?5
                AND NOT EXISTS(SELECT 1 FROM delegations d WHERE d.task_id=a.task_id AND d.from_bot IS NOT NULL)))",
        left_with_turn("a"),
        crate::bot_workbench::thread_sql("a.task_id"),
    ))?;
    let rows = q.query_map(
        params![
            bot,
            QUESTION,
            thread,
            replacing,
            exact_task,
            crate::time_util::now()
        ],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    rows.collect()
}
fn close_question(c: &Connection, id: &str, task: &str, status: &str) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE connector_actions SET status=?2 WHERE id=?1",
        [id, status],
    )?;
    action_event(
        c,
        task,
        "connector_action_finished",
        json!({"action_id":id,"status":status}),
    )?;
    permission::wake(id);
    Ok(())
}
/// Expires cards nobody answered in time, and returns them.
pub fn sweep(c: &Connection) -> rusqlite::Result<Vec<(String, String)>> {
    let tx = c.unchecked_transaction()?;
    let expired = {
        let mut q = tx.prepare(
            "SELECT id,task_id FROM connector_actions WHERE status='pending' AND expires_at<=?1",
        )?;
        let rows = q
            .query_map(params![crate::time_util::now()], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        rows
    };
    for (id, task) in &expired {
        tx.execute(
            "UPDATE connector_actions SET status='expired' WHERE id=?1",
            [id],
        )?;
        action_event(
            &tx,
            task,
            "connector_action_finished",
            json!({"action_id":id,"status":"expired"}),
        )?;
    }
    tx.commit()?;
    Ok(expired)
}
/// A Bot told its request would come back as a message hears that nobody approved it in time.
/// A permission card's run is told by the card itself; a question needs no answer.
fn tell_expired(a: &App, c: &Connection, id: &str) -> Result<Option<String>, ApiError> {
    let action = get(a, c, id)?;
    let connector = action["connector"].as_str().unwrap_or_default();
    let bot = action["bot_id"].as_str().unwrap_or_default().to_owned();
    if connector == permission::CONNECTOR || connector == QUESTION {
        // No message for an expired question. A queued report may now be ready.
        return Ok(Some(bot));
    }
    let content = format!(
        "你提交的操作 {connector} {} {} 等了 {} 小时没人批准，已经过期，没有执行。告诉用户这件事；还需要的话，等用户确认后再重新提交。",
        action["request"]["method"].as_str().unwrap_or_default(),
        action["request"]["path"].as_str().unwrap_or_default(),
        LIFETIME_SECONDS / 3600,
    );
    let tx = c.unchecked_transaction()?;
    decisions::tell_bot(
        a,
        &tx,
        &bot,
        id,
        action["task_id"].as_str().unwrap_or_default(),
        &content,
        None,
    )?;
    tx.commit()?;
    Ok(Some(bot))
}
pub fn sweep_app(a: &App) -> rusqlite::Result<()> {
    let c = a.db();
    let mut told = Vec::new();
    let mut expired_rooms = Vec::new();
    let expired = sweep(&c)?;
    let had_expired = !expired.is_empty();
    for (id, task) in expired {
        if let Some(room) = rooms::room_of(&c, &task) {
            expired_rooms.push(room);
        }
        match tell_expired(a, &c, &id) {
            Ok(Some(bot)) => told.push(bot),
            Ok(None) => {}
            Err(error) => eprintln!("could not tell the Bot its approval expired: {}", error.1),
        }
    }
    a.hooks.execution().cancel_disabled_node_writes(a, &c)?;
    a.hooks.vault().sweep_ssh_artifacts(a, &c)?;
    bot_tools::git::sweep_bundles(a, &c)?;
    drop(c);
    told.dedup();
    expired_rooms.dedup();
    if had_expired {
        a.sync.bump_waiting();
        a.sync.bump_bots();
    }
    for room in expired_rooms {
        a.sync.bump_chat(&room);
    }
    for bot in told {
        a.sync.bump_chat(&bot);
        bot_workbench::drain(a, &bot);
    }
    fleet::release(a);
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchActionItem {
    id: String,
    payload_hash: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchActionRequest {
    items: Vec<BatchActionItem>,
    decision: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    payload_hash: String,
    /// For a request to use an app, or to call an MCP tool: keep the yes for next time too.
    #[serde(default)]
    always: bool,
    /// For an engine's permission card (`permission`): keep the yes for this tab of the chat.
    #[serde(default)]
    thread: bool,
    #[serde(default)]
    allow_ssh_command: bool,
}
/// The owner's changes to a connector write, each a value by its JSON pointer into the request.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    payload_hash: String,
    changes: Vec<Change>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    at: String,
    value: Value,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    payload_hash: String,
    text: String,
    /// The value entered in a single-field secure question. It only goes to the vault.
    #[serde(default)]
    secret: Option<String>,
    /// The values entered in a multi-field secure question, ordered like `questions`.
    #[serde(default)]
    secrets: Option<Vec<String>>,
    #[serde(default)]
    skip: bool,
}
#[cfg(test)]
mod chat_bug_tests;
#[cfg(test)]
mod tests;
