//! The React BotMenu/BotDetails operations, without UI state or arbitrary API forwarding.
//! Run on the IO worker with its captured current-session Api. Every write is attempted once.
use genmubot_client_core::Api;
use serde_json::{Value, json};
use std::{collections::HashSet, fmt, sync::Arc};

pub const BACKGROUND_LIMIT: usize = 10 * 1024 * 1024;
pub const MAX_BACKUPS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    Codex,
    Claude,
    Cursor,
    Antigravity,
    Opencode,
    Gemini,
}
impl Provider {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::Cursor => "cursor",
            Self::Antigravity => "antigravity",
            Self::Opencode => "opencode",
            Self::Gemini => "gemini",
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    ReadOnly,
    Workspace,
    Full,
}
impl Access {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::Workspace => "workspace",
            Self::Full => "full",
        }
    }
}

/// Construct only from the matching confirmation button, never from persisted preferences.
/// Binding to resource ids prevents a confirmation being reused after selecting another Bot.
#[derive(Clone)]
pub enum Intent {
    Unconfirmed,
    DeleteBot { bot: String, files: bool },
    DeleteRoutine { bot: String, routine: String },
    FullAccess { bot: String },
    ResumeMarketBot { bot: String },
    DisconnectChannel { bot: String, channel: Channel },
}

/// The owner's own Telegram bot, Slack app, Discord bot or Feishu app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    Telegram,
    Slack,
    Discord,
    Feishu,
}
impl Channel {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Telegram => "telegram",
            Self::Slack => "slack",
            Self::Discord => "discord",
            Self::Feishu => "feishu",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Telegram => "Telegram",
            Self::Slack => "Slack",
            Self::Discord => "Discord",
            Self::Feishu => "Lark/飞书",
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::Feishu => genmubot_client_core::i18n::t("Lark/飞书", &[]),
            _ => self.name().to_owned(),
        }
    }

    pub fn invalid_token_message(self) -> &'static str {
        match self {
            Self::Telegram => "这不是 Telegram 令牌",
            Self::Slack => "这不是 Slack 令牌",
            Self::Discord => "这不是 Discord 令牌",
            Self::Feishu => "这不是 Lark/飞书凭证",
        }
    }
}

#[derive(Clone)]
pub enum ChannelAction {
    Read,
    /// Telegram alone: its own window makes the bot, and the reply is the link to it.
    Create,
    /// Slack's app-level token opens its socket; Feishu uses `token` = App ID and `app_token` =
    /// App Secret; the others have no `app_token`.
    Connect {
        token: String,
        app_token: String,
    },
    /// Telegram alone: the name and portrait its bot wears.
    Sync {
        look: String,
        jpeg: Arc<[u8]>,
    },
    Disconnect {
        intent: Intent,
    },
}

/// The server's shapes too: they go in headers there, and Telegram's in its address. A token
/// is never a UI status field.
pub fn valid_channel_tokens(channel: Channel, token: &str, app_token: &str) -> bool {
    let plain = |token: &str, marks: &[u8]| {
        token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || marks.contains(&byte))
    };
    let clean = |value: &str, max_chars: usize| {
        !value.is_empty()
            && value.chars().count() <= max_chars
            && value.len() <= max_chars
            && !value
                .chars()
                .any(|ch| ch.is_whitespace() || ch.is_control())
    };
    match channel {
        Channel::Telegram => {
            !token.is_empty() && token.len() < 128 && plain(token, b":_-") && app_token.is_empty()
        }
        Channel::Slack => [(token, "xoxb-"), (app_token, "xapp-")]
            .iter()
            .all(|(token, prefix)| {
                token.starts_with(prefix) && token.len() < 256 && plain(token, b"-")
            }),
        Channel::Discord => {
            (50..128).contains(&token.len())
                && plain(token, b"._-")
                && token.split('.').count() == 3
                && token.split('.').all(|part| !part.is_empty())
                && !token.starts_with("xoxb-")
                && !token.starts_with("xapp-")
                && app_token.is_empty()
        }
        Channel::Feishu => clean(token, 128) && clean(app_token, 256),
    }
}

/// The same ordered fields that Web uses to identify the name and avatar it synced.
pub fn telegram_look(bot: &Value) -> String {
    let angle = bot["avatar_angle"]
        .as_f64()
        .filter(|angle| angle.is_finite() && angle.fract() == 0.0 && (-40.0..=40.0).contains(angle))
        .map(|angle| json!(angle as i64))
        .unwrap_or_else(|| bot["avatar_angle"].clone());
    json!([
        bot["name"],
        bot["avatar_emoji"],
        bot["avatar_shape"],
        angle,
        bot["avatar_body"],
        bot["avatar_face"]
    ])
    .to_string()
}

/// Values are explicit choices, not toggles evaluated after an asynchronous selection change.
#[derive(Clone)]
pub enum BotAction {
    SetBackground {
        bot: String,
        file: Option<std::path::PathBuf>,
    },
    SetPinned {
        bot: String,
        pinned: bool,
    },
    MarkUnread {
        bot: String,
    },
    MakeMain {
        bot: String,
    },
    SetHidden {
        bot: String,
        hidden: bool,
    },
    DeleteBot {
        bot: String,
        intent: Intent,
    },
    Rename {
        bot: String,
        name: String,
    },
    SetPersonality {
        bot: String,
        personality: Option<&'static str>,
    },
    Channel {
        bot: String,
        channel: Channel,
        operation: ChannelAction,
    },
    ReadGroups,
    ReadLibraryFiles {
        bot: String,
    },
    ReadLibraryFolder {
        bot: String,
        path: String,
    },
    CreateGroup {
        name: String,
    },
    DeleteGroup {
        group: String,
    },
    MoveToGroup {
        bot: String,
        group: Option<String>,
    },
    SetAccess {
        bot: String,
        access: Access,
        intent: Intent,
    },
    /// None means all connected services, Some([]) means none.
    SetConnectors {
        bot: String,
        connectors: Option<Vec<String>>,
    },
    SetWidgets {
        bot: String,
        enabled: bool,
    },
    SetDailyTokens {
        bot: String,
        tokens: Option<u64>,
    },
    SetMarketNetwork {
        bot: String,
        network: bool,
    },
    ResumeMarketBot {
        bot: String,
        intent: Intent,
    },
    SetBackups {
        bot: String,
        backups: Vec<String>,
    },
    SetComputerUse {
        bot: String,
        enabled: bool,
    },
    /// Which of the owner's desktops runs it; None is the primary.
    SetComputer {
        bot: String,
        computer: Option<String>,
        copy: bool,
    },
    /// `ask`, `auto` or `never`.
    SetApproval {
        bot: String,
        mode: String,
    },
    SetOperationApproval {
        bot: String,
        operation: &'static str,
        mode: &'static str,
    },
    SetFollowPulls {
        bot: String,
        enabled: bool,
    },
    /// The GitHub repositories it may use, `owner/name`; `None` is every one.
    SetGithubRepos {
        bot: String,
        repos: Option<Vec<String>>,
    },
    ReadComputers {
        bot: String,
    },
    SetComputerControl {
        bot: String,
        computer: String,
        held: bool,
    },
    RequestComputerPermissions {
        bot: String,
        computer: String,
    },
    RevokeComputerGrant {
        bot: String,
        computer: String,
        app: String,
    },
    RevokeToolGrant {
        bot: String,
        connector: String,
        tool: String,
    },
    ReadMailboxes {
        bot: String,
    },
    SetMailbox {
        bot: String,
        island: String,
        on: bool,
    },
    ReadRoutines {
        bot: String,
    },
    ReadRoutineRuns {
        bot: String,
        routine: String,
    },
    SetRoutineEnabled {
        bot: String,
        routine: String,
        enabled: bool,
    },
    SetRoutineQuiet {
        bot: String,
        routine: String,
        quiet: bool,
    },
    RunRoutineNow {
        bot: String,
        routine: String,
    },
    RetryRoutine {
        bot: String,
        routine: String,
    },
    DeleteRoutine {
        bot: String,
        routine: String,
        intent: Intent,
    },
    ReadProcesses {
        bot: String,
    },
    StopProcess {
        bot: String,
        pid: u32,
    },
}

impl BotAction {
    pub fn is_mutation(&self) -> bool {
        !matches!(
            self,
            Self::ReadGroups
                | Self::ReadLibraryFiles { .. }
                | Self::ReadLibraryFolder { .. }
                | Self::Channel {
                    operation: ChannelAction::Read,
                    ..
                }
                | Self::ReadMailboxes { .. }
                | Self::ReadRoutines { .. }
                | Self::ReadRoutineRuns { .. }
                | Self::ReadProcesses { .. }
                | Self::ReadComputers { .. }
        )
    }
    pub fn target_bot(&self) -> Option<&str> {
        bot_id(self)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resource {
    Computers,
    Bot(String),
    Channel { bot: String, channel: Channel },
    Groups,
    LibraryFiles(String),
    LibraryFolder { bot: String, path: String },
    Mailboxes(String),
    ComputerGrants(String),
    Routines(String),
    RoutineRuns { bot: String, routine: String },
    Processes(String),
}
impl Resource {
    /// Fixed resource/cache key, never an input to a write. ComputerGrants is
    /// mutation-only.
    pub fn path(&self) -> String {
        match self {
            Self::Computers => "/computers".into(),
            Self::Bot(bot) => format!("/bots/{bot}"),
            Self::Channel { bot, channel } => {
                format!("/bots/{bot}/{}", channel.slug())
            }
            Self::Groups => "/bot-groups".into(),
            Self::LibraryFiles(bot) => format!("/bots/{bot}/attachments?status=sent"),
            Self::LibraryFolder { bot, path } => format!(
                "/bots/{bot}/files?path={}",
                crate::composition::encode(path)
            ),
            Self::Mailboxes(bot) => format!("/bots/{bot}/mailboxes"),
            Self::ComputerGrants(bot) => format!("/bots/{bot}/computer-grants"),
            Self::Routines(bot) => format!("/bots/{bot}/routines"),
            Self::RoutineRuns { routine, .. } => format!("/routines/{routine}/runs"),
            Self::Processes(bot) => format!("/bots/{bot}/processes"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    Read,
    Updated,
    TelegramCreating,
    DeletedBot(String),
    CreatedGroup(String),
    DeletedGroup,
    ComputerGrantRevoked(String),
    ComputerChanged(String),
    RoutineChanged { bot: String, routine: String },
    ProcessSignalled,
}

pub struct BotResult {
    pub resource: Resource,
    pub value: Value,
    pub effect: Effect,
    /// Mutation success is retained if its subsequent readback fails. Never replay the write.
    pub readback: Option<Result<Value, String>>,
    pub refresh_workbench: bool,
}
impl fmt::Debug for BotResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BotResult")
            .field("resource", &self.resource)
            .field("has_readback", &self.readback.is_some())
            .field("refresh_workbench", &self.refresh_workbench)
            .finish_non_exhaustive()
    }
}

pub struct BotError {
    pub message: String,
    /// A failed write can have an unknown outcome. Preserve the original message and intent.
    pub mutation_attempted: bool,
    /// Processes refresh after an error like React, while retaining the write error.
    pub readback: Option<Result<Value, String>>,
}
impl fmt::Debug for BotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BotError")
            .field("message", &self.message)
            .field("mutation_attempted", &self.mutation_attempted)
            .field("has_readback", &self.readback.is_some())
            .finish()
    }
}
impl fmt::Display for BotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl BotError {
    fn validation(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            mutation_attempted: false,
            readback: None,
        }
    }
    fn read(message: String) -> Self {
        Self::validation(message)
    }
    fn write(message: String) -> Self {
        Self {
            message,
            mutation_attempted: true,
            readback: None,
        }
    }
}

#[derive(Clone, Copy)]
enum Method {
    Get,
    Post,
    Patch,
    Delete,
}
struct Request {
    method: Method,
    path: String,
    body: Option<Value>,
}
impl Request {
    fn get(path: String) -> Self {
        Self {
            method: Method::Get,
            path,
            body: None,
        }
    }
    fn post(path: String, body: Value) -> Self {
        Self {
            method: Method::Post,
            path,
            body: Some(body),
        }
    }
    fn patch(path: String, body: Value) -> Self {
        Self {
            method: Method::Patch,
            path,
            body: Some(body),
        }
    }
    fn delete(path: String, body: Option<Value>) -> Self {
        Self {
            method: Method::Delete,
            path,
            body,
        }
    }
    fn run(self, api: &Api) -> Result<Value, BotError> {
        let result = match self.method {
            Method::Get => api.get(&self.path),
            Method::Post => api.post(&self.path, self.body.unwrap()),
            Method::Patch => api.patch(&self.path, self.body.unwrap()),
            Method::Delete => api.delete(&self.path, self.body),
        };
        result.map_err(|error| {
            if matches!(self.method, Method::Get) {
                BotError::read(error)
            } else {
                BotError::write(error)
            }
        })
    }
}

/// No mutation retry, no session replacement and no UI selection reads occur here.
/// The server rechecks Main/busy, routine ownership and process ownership atomically too.
pub fn execute(api: &Api, action: &BotAction) -> Result<BotResult, BotError> {
    validate_action(action)?;
    match action {
        BotAction::SetBackground { bot, file } => {
            let path = format!("/bots/{bot}/background");
            let value = match file {
                Some(file) => {
                    let bytes = background_file(file)?;
                    api.upload(&path, bytes).map_err(BotError::write)?
                }
                None => Request::delete(path, None).run(api)?,
            };
            if value["id"] != *bot {
                return Err(BotError::write("背景更新已提交，请刷新 Bot 资料。".into()));
            }
            return Ok(result(
                Resource::Bot(bot.clone()),
                value,
                Effect::Updated,
                true,
            ));
        }
        BotAction::ReadGroups => return read(api, Resource::Groups),
        BotAction::ReadLibraryFiles { bot } => {
            return read(api, Resource::LibraryFiles(bot.clone()));
        }
        BotAction::ReadLibraryFolder { bot, path } => {
            return read(
                api,
                Resource::LibraryFolder {
                    bot: bot.clone(),
                    path: path.clone(),
                },
            );
        }
        BotAction::Channel {
            bot,
            channel,
            operation: ChannelAction::Read,
        } => {
            let resource = Resource::Channel {
                bot: bot.clone(),
                channel: *channel,
            };
            return read(api, resource);
        }
        BotAction::CreateGroup { name } => {
            let value =
                Request::post("/bot-groups".into(), json!({"name":name.trim()})).run(api)?;
            let id = value["id"]
                .as_str()
                .filter(|id| valid_id(id))
                .ok_or_else(|| {
                    BotError::write("分组请求已提交，但返回结果不完整。请先刷新分组。".into())
                })?
                .to_owned();
            return Ok(result(
                Resource::Groups,
                value,
                Effect::CreatedGroup(id),
                true,
            ));
        }
        BotAction::DeleteGroup { group } => {
            let value = Request::delete(format!("/bot-groups/{group}"), None).run(api)?;
            return Ok(result(Resource::Groups, value, Effect::DeletedGroup, true));
        }
        _ => {}
    }
    let bot_id = bot_id(action).expect("all remaining actions have a bot");
    let detail = Request::get(format!("/bots/{bot_id}")).run(api)?;
    let bot = detail
        .get("bot")
        .filter(|bot| bot.is_object() && bot["id"].as_str() == Some(bot_id))
        .ok_or_else(|| BotError::read("Bot 资料不完整，请刷新后再试。".into()))?;
    validate_bot(action, bot)?;
    let path = format!("/bots/{bot_id}");
    let delete_files = matches!(
        action,
        BotAction::DeleteBot {
            intent: Intent::DeleteBot { files: true, .. },
            ..
        }
    );
    let patch = |body| Request::patch(path.clone(), body);
    let request = match action {
        BotAction::Channel {
            channel, operation, ..
        } => return linked_chat(api, bot_id, *channel, operation),
        BotAction::SetPinned { pinned, .. } => patch(json!({"pinned":pinned})),
        BotAction::MarkUnread { .. } => {
            let value =
                match api.post_slow_coded(&format!("{path}/read"), json!({"unread": true}), 15) {
                    Ok(value) => value,
                    Err(error) if error.status == 404 && !bot["team"].is_object() => {
                        patch(json!({"unread": true})).run(api)?
                    }
                    Err(error) => return Err(BotError::write(error.said)),
                };
            return Ok(result(
                Resource::Bot(bot_id.into()),
                value,
                Effect::Updated,
                true,
            ));
        }
        BotAction::MakeMain { .. } => patch(json!({"main":true})),
        BotAction::SetHidden { hidden, .. } => patch(json!({"hidden":hidden})),
        BotAction::DeleteBot { .. } => {
            // Older servers must reject this route instead of silently keeping the files.
            let path = if delete_files {
                format!("{path}/with-files")
            } else {
                path.clone()
            };
            Request::delete(path, None)
        }
        BotAction::Rename { name, .. } => patch(json!({"name":name.trim()})),
        BotAction::SetPersonality { personality, .. } => Request::post(
            format!("{path}/personality"),
            json!({"personality":personality}),
        ),
        BotAction::MoveToGroup { group, .. } => patch(json!({"group_id":group})),
        BotAction::SetAccess { access, .. } => {
            let mut fields = json!({"access":access.as_str()});
            if *access == Access::Full {
                fields["confirm_full"] = json!(true);
            }
            patch(fields)
        }
        BotAction::SetConnectors { connectors, .. } => patch(json!({"connectors":connectors})),
        BotAction::SetWidgets { enabled, .. } => patch(json!({"widgets_enabled":enabled})),
        BotAction::SetDailyTokens { tokens, .. } => patch(json!({"daily_tokens":tokens})),
        BotAction::SetBackups { backups, .. } => patch(json!({"backups": backups})),
        BotAction::SetComputerUse { enabled, .. } => patch(json!({"computer_use":enabled})),
        BotAction::SetComputer { computer, copy, .. } => {
            let mut body = json!({"computer":computer,"copy":copy});
            if *copy {
                // An old primary rejects this field rather than accepting an unsafe copy.
                body["staged_copy"] = json!(true);
            }
            Request::post(format!("{path}/computer"), body)
        }
        BotAction::SetApproval { mode, .. } => patch(json!({"approval":mode})),
        BotAction::SetOperationApproval {
            operation, mode, ..
        } => patch(json!({"approval_operation":{"operation":operation,"mode":mode}})),
        BotAction::SetFollowPulls { enabled, .. } => patch(json!({"follow_pulls":enabled})),
        BotAction::SetGithubRepos { repos, .. } => patch(json!({"github_repos":repos})),
        BotAction::SetMarketNetwork { network, .. } => {
            Request::patch(format!("/market{path}"), json!({"network":network}))
        }
        BotAction::ResumeMarketBot { .. } => {
            Request::post(format!("/market{path}/resume"), json!({}))
        }
        BotAction::ReadComputers { .. } => return read(api, Resource::Computers),
        BotAction::SetComputerControl { .. } | BotAction::RequestComputerPermissions { .. } => {
            let computers = api.get("/computers").map_err(BotError::read)?;
            let request = computer_request(action, &computers)?;
            let value = request.run(api)?;
            let mut done = result(
                Resource::Computers,
                value,
                Effect::ComputerChanged(bot_id.into()),
                false,
            );
            done.readback = Some(api.get("/computers"));
            return Ok(done);
        }
        BotAction::RevokeComputerGrant { computer, app, .. } => Request::delete(
            format!("{path}/computer-grants"),
            Some(json!({"computer":computer,"app":app})),
        ),
        // Answers with the whole bot, as its other settings do.
        BotAction::RevokeToolGrant {
            connector, tool, ..
        } => Request::delete(
            format!("{path}/tool-grants"),
            Some(json!({"connector":connector,"tool":tool})),
        ),
        BotAction::ReadMailboxes { .. } => return read(api, Resource::Mailboxes(bot_id.into())),
        BotAction::SetMailbox { island, on, .. } => {
            Request::post(format!("{path}/mailboxes/{island}"), json!({"on":on}))
        }
        BotAction::ReadRoutines { .. } => return read(api, Resource::Routines(bot_id.into())),
        BotAction::ReadProcesses { .. } => return read(api, Resource::Processes(bot_id.into())),
        BotAction::StopProcess { pid, .. } => {
            let resource = Resource::Processes(bot_id.into());
            let found = api.get(&resource.path()).map_err(BotError::read)?;
            if !found.as_array().is_some_and(|items| {
                items
                    .iter()
                    .any(|item| item["pid"].as_u64() == Some(u64::from(*pid)))
            }) {
                return Err(BotError::validation(
                    "该进程已不在此 Bot 的后台列表，请先刷新。",
                ));
            }
            let write = Request::post(format!("{path}/processes/{pid}/stop"), json!({})).run(api);
            let refreshed = api.get(&resource.path());
            return match write {
                Ok(value) => {
                    let mut done = result(resource, value, Effect::ProcessSignalled, false);
                    done.readback = Some(refreshed);
                    Ok(done)
                }
                Err(mut error) => {
                    error.readback = Some(refreshed);
                    Err(error)
                }
            };
        }
        BotAction::ReadRoutineRuns { routine, .. }
        | BotAction::SetRoutineEnabled { routine, .. }
        | BotAction::SetRoutineQuiet { routine, .. }
        | BotAction::RunRoutineNow { routine, .. }
        | BotAction::RetryRoutine { routine, .. }
        | BotAction::DeleteRoutine { routine, .. } => {
            let resource = Resource::Routines(bot_id.into());
            let snapshot = api.get(&resource.path()).map_err(BotError::read)?;
            let current = snapshot["routines"]
                .as_array()
                .and_then(|items| {
                    items.iter().find(|item| {
                        item["id"].as_str() == Some(routine.as_str())
                            && item["bot_id"].as_str() == Some(bot_id)
                    })
                })
                .ok_or_else(|| BotError::validation("该例行任务已不属于此 Bot，请先刷新。"))?;
            if matches!(action, BotAction::RunRoutineNow { .. })
                && current["enabled"] == false
                && current["failure_count"].as_u64().unwrap_or(0) >= 3
            {
                return Err(BotError::validation("请先恢复这个已自动暂停的例行任务。"));
            }
            let routine_path = format!("/routines/{routine}");
            let team_query = if bot["team"].is_object() {
                format!("?bot={}", crate::composition::encode(bot_id))
            } else {
                String::new()
            };
            let request = match action {
                BotAction::ReadRoutineRuns { .. } => {
                    let value =
                        Request::get(format!("{routine_path}/runs{team_query}")).run(api)?;
                    return Ok(result(
                        Resource::RoutineRuns {
                            bot: bot_id.into(),
                            routine: routine.clone(),
                        },
                        value,
                        Effect::Read,
                        false,
                    ));
                }
                BotAction::SetRoutineEnabled { enabled, .. } => Request::patch(
                    format!("{routine_path}{team_query}"),
                    json!({"enabled":enabled}),
                ),
                BotAction::SetRoutineQuiet { quiet, .. } => Request::patch(
                    format!("{routine_path}{team_query}"),
                    json!({"quiet":quiet}),
                ),
                BotAction::RunRoutineNow { .. } => {
                    Request::post(format!("{routine_path}/run{team_query}"), json!({}))
                }
                BotAction::RetryRoutine { .. } => {
                    Request::post(format!("{routine_path}/retry{team_query}"), json!({}))
                }
                BotAction::DeleteRoutine { .. } => {
                    Request::delete(format!("{routine_path}{team_query}"), None)
                }
                _ => unreachable!(),
            };
            let value = request.run(api)?;
            let mut done = result(
                resource.clone(),
                value,
                Effect::RoutineChanged {
                    bot: bot_id.into(),
                    routine: routine.clone(),
                },
                true,
            );
            done.readback = Some(api.get(&resource.path()));
            return Ok(done);
        }
        BotAction::SetBackground { .. }
        | BotAction::ReadGroups
        | BotAction::ReadLibraryFiles { .. }
        | BotAction::ReadLibraryFolder { .. }
        | BotAction::CreateGroup { .. }
        | BotAction::DeleteGroup { .. } => unreachable!(),
    };
    let value = if delete_files {
        api.delete_slow(&request.path, request.body, 120)
            .map_err(BotError::write)
    } else {
        request.run(api)
    }
    .map_err(|mut error| {
        if matches!(action, BotAction::SetComputer { copy: true, .. })
            && error.message.contains("unknown field `staged_copy`")
        {
            error.message =
                genmubot_client_core::i18n::t_server("主服务器版本较旧，请先升级主服务器后再连接");
        }
        error
    })?;
    if matches!(action, BotAction::DeleteBot { .. })
        && (value["deleted"] != true
            || value["id"].as_str() != Some(bot_id)
            || (delete_files && value["files_deleted"] != true))
    {
        return Err(BotError::write(
            "删除请求已提交，但返回结果不完整。请先刷新 Bot 状态。".into(),
        ));
    }
    let effect = if matches!(action, BotAction::DeleteBot { .. }) {
        Effect::DeletedBot(bot_id.into())
    } else if matches!(action, BotAction::RevokeComputerGrant { .. }) {
        Effect::ComputerGrantRevoked(bot_id.into())
    } else {
        Effect::Updated
    };
    let resource = if matches!(action, BotAction::SetMailbox { .. }) {
        Resource::Mailboxes(bot_id.into())
    } else if matches!(action, BotAction::RevokeComputerGrant { .. }) {
        Resource::ComputerGrants(bot_id.into())
    } else {
        Resource::Bot(bot_id.into())
    };
    Ok(result(resource, value, effect, true))
}

fn background_file(path: &std::path::Path) -> Result<Vec<u8>, BotError> {
    let too_large =
        || BotError::validation(genmubot_client_core::i18n::t("背景图不能超过 10 MB", &[]));
    if std::fs::symlink_metadata(path)
        .is_ok_and(|metadata| metadata.len() > BACKGROUND_LIMIT as u64)
    {
        return Err(too_large());
    }
    let bytes = crate::attachments::read_file(path).map_err(BotError::validation)?;
    if bytes.len() > BACKGROUND_LIMIT {
        return Err(too_large());
    }
    if background_format(&bytes).is_none() {
        return Err(BotError::validation(genmubot_client_core::i18n::t(
            "读不了这张图片",
            &[],
        )));
    }
    Ok(bytes)
}

pub fn background_format(bytes: &[u8]) -> Option<image::ImageFormat> {
    use image::ImageFormat::{Gif, Jpeg, Png, WebP};
    image::guess_format(bytes)
        .ok()
        .filter(|format| matches!(format, Png | Jpeg | Gif | WebP))
}

fn linked_chat(
    api: &Api,
    bot: &str,
    channel: Channel,
    operation: &ChannelAction,
) -> Result<BotResult, BotError> {
    let resource = Resource::Channel {
        bot: bot.into(),
        channel,
    };
    let path = resource.path();
    let value = match operation {
        ChannelAction::Read => return read(api, resource),
        ChannelAction::Create => {
            let value = Request::post(format!("{path}/create"), json!({})).run(api)?;
            return Ok(result(resource, value, Effect::TelegramCreating, false));
        }
        // A backend older than this client takes Telegram's token and no other field.
        ChannelAction::Connect { token, .. } if channel == Channel::Telegram => {
            Request::post(path, json!({"token":token})).run(api)?
        }
        ChannelAction::Connect { token, app_token } => {
            Request::post(path, json!({"token":token,"app_token":app_token})).run(api)?
        }
        ChannelAction::Sync { look, jpeg } => {
            let query = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("look", look)
                .finish();
            api.upload(&format!("{path}/look?{query}"), jpeg.to_vec())
                .map_err(BotError::write)?
        }
        ChannelAction::Disconnect { .. } => Request::delete(path, None).run(api)?,
    };
    Ok(result(resource, value, Effect::Updated, false))
}

fn computer_request(action: &BotAction, computers: &Value) -> Result<Request, BotError> {
    let wanted = match action {
        BotAction::SetComputerControl { computer, .. } => {
            checked_id(computer)?;
            computer.as_str()
        }
        BotAction::RequestComputerPermissions { computer, .. } => {
            checked_id(computer)?;
            computer.as_str()
        }
        _ => return Err(BotError::validation("不支持的电脑操作。")),
    };
    let current = computers["computers"]
        .as_array()
        .and_then(|items| {
            items
                .iter()
                .find(|item| item["id"].as_str() == Some(wanted))
        })
        .ok_or_else(|| BotError::validation("找不到这台电脑，请刷新后重试。"))?;
    match action {
        BotAction::SetComputerControl { held, .. } => {
            if current["installed"] != true || current["control"] == "taking" {
                return Err(BotError::validation(
                    "这台电脑尚不能交接控制权，请检查当前状态。",
                ));
            }
            Ok(Request::post(
                format!("/computers/{wanted}/control"),
                json!({"held":held}),
            ))
        }
        BotAction::RequestComputerPermissions { .. } => {
            if current["os"] != "macos" {
                return Err(BotError::validation("系统权限请求只适用于 Mac。"));
            }
            Ok(Request::post(
                format!("/computers/{wanted}/permissions"),
                json!({}),
            ))
        }
        _ => unreachable!(),
    }
}

fn result(resource: Resource, value: Value, effect: Effect, refresh_workbench: bool) -> BotResult {
    BotResult {
        resource,
        value,
        effect,
        readback: None,
        refresh_workbench,
    }
}
fn read(api: &Api, resource: Resource) -> Result<BotResult, BotError> {
    let value = Request::get(resource.path()).run(api)?;
    Ok(result(resource, value, Effect::Read, false))
}
fn valid_backup_entry(entry: &str) -> bool {
    if let Some(vendor_id) = entry.strip_prefix("vendor:") {
        valid_id(vendor_id)
    } else {
        matches!(
            entry,
            "codex" | "claude" | "cursor" | "antigravity" | "opencode"
        )
    }
}
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}
fn checked_id(id: &str) -> Result<(), BotError> {
    if valid_id(id) {
        Ok(())
    } else {
        Err(BotError::validation("资源 ID 无效。"))
    }
}
fn text(value: &str, max_bytes: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max_bytes && !value.chars().any(char::is_control)
}
fn bot_id(action: &BotAction) -> Option<&str> {
    match action {
        BotAction::ReadGroups | BotAction::CreateGroup { .. } | BotAction::DeleteGroup { .. } => {
            None
        }
        BotAction::SetBackground { bot, .. }
        | BotAction::ReadLibraryFiles { bot }
        | BotAction::ReadLibraryFolder { bot, .. }
        | BotAction::SetPinned { bot, .. }
        | BotAction::MarkUnread { bot }
        | BotAction::MakeMain { bot }
        | BotAction::SetHidden { bot, .. }
        | BotAction::DeleteBot { bot, .. }
        | BotAction::Rename { bot, .. }
        | BotAction::SetPersonality { bot, .. }
        | BotAction::Channel { bot, .. }
        | BotAction::MoveToGroup { bot, .. }
        | BotAction::SetAccess { bot, .. }
        | BotAction::SetConnectors { bot, .. }
        | BotAction::SetWidgets { bot, .. }
        | BotAction::SetDailyTokens { bot, .. }
        | BotAction::SetMarketNetwork { bot, .. }
        | BotAction::ResumeMarketBot { bot, .. }
        | BotAction::SetBackups { bot, .. }
        | BotAction::SetComputerUse { bot, .. }
        | BotAction::SetComputer { bot, .. }
        | BotAction::SetApproval { bot, .. }
        | BotAction::SetOperationApproval { bot, .. }
        | BotAction::SetFollowPulls { bot, .. }
        | BotAction::SetGithubRepos { bot, .. }
        | BotAction::ReadComputers { bot }
        | BotAction::SetComputerControl { bot, .. }
        | BotAction::RequestComputerPermissions { bot, .. }
        | BotAction::RevokeComputerGrant { bot, .. }
        | BotAction::RevokeToolGrant { bot, .. }
        | BotAction::ReadMailboxes { bot }
        | BotAction::SetMailbox { bot, .. }
        | BotAction::ReadRoutines { bot }
        | BotAction::ReadRoutineRuns { bot, .. }
        | BotAction::SetRoutineEnabled { bot, .. }
        | BotAction::SetRoutineQuiet { bot, .. }
        | BotAction::RunRoutineNow { bot, .. }
        | BotAction::RetryRoutine { bot, .. }
        | BotAction::DeleteRoutine { bot, .. }
        | BotAction::ReadProcesses { bot }
        | BotAction::StopProcess { bot, .. } => Some(bot),
    }
}

fn validate_action(action: &BotAction) -> Result<(), BotError> {
    if let Some(bot) = bot_id(action) {
        checked_id(bot)?;
    }
    match action {
        BotAction::ReadLibraryFolder { path, .. }
            if !crate::composition::workspace_path(path, true) =>
        {
            return Err(BotError::validation("工作目录路径无效。"));
        }
        BotAction::CreateGroup { name }
            if !text(name, 60) || name.trim().encode_utf16().count() > 30 =>
        {
            return Err(BotError::validation(
                "分组名称不能为空，最多 30 字符且不超过 60 字节。",
            ));
        }
        BotAction::Rename { name, .. }
            if !text(name, 100) || name.trim().encode_utf16().count() > 30 =>
        {
            return Err(BotError::validation(
                "Bot 名称不能为空，最多 30 字符且不超过 100 字节。",
            ));
        }
        BotAction::DeleteGroup { group } => checked_id(group)?,
        BotAction::Channel {
            channel,
            operation: ChannelAction::Create | ChannelAction::Sync { .. },
            ..
        } if *channel != Channel::Telegram => {
            return Err(BotError::validation("这个 Bot 没有此项设置。"));
        }
        BotAction::Channel {
            operation: ChannelAction::Sync { look, jpeg },
            ..
        } if look.is_empty()
            || look.len() > 512
            || jpeg.len() > 1024 * 1024
            || !jpeg.starts_with(&[0xff, 0xd8]) =>
        {
            return Err(BotError::validation("这不是 JPEG 图片"));
        }
        BotAction::Channel {
            channel,
            operation: ChannelAction::Connect { token, app_token },
            ..
        } if !valid_channel_tokens(*channel, token, app_token) => {
            return Err(BotError::validation(channel.invalid_token_message()));
        }
        BotAction::Channel {
            bot,
            channel,
            operation: ChannelAction::Disconnect { intent },
        } if !matches!(intent, Intent::DisconnectChannel { bot: confirmed, channel: chosen }
            if confirmed == bot && chosen == channel) =>
        {
            return Err(BotError::validation(genmubot_client_core::i18n::t(
                "请先确认断开 {0}。",
                &[&channel.label()],
            )));
        }
        BotAction::MoveToGroup {
            group: Some(group), ..
        } => checked_id(group)?,
        BotAction::SetDailyTokens {
            tokens: Some(tokens),
            ..
        } if *tokens == 0 || *tokens > i64::MAX as u64 => {
            return Err(BotError::validation("每天用量必须为正数或不限。"));
        }
        BotAction::SetBackups { backups, .. } => {
            if backups.len() > MAX_BACKUPS {
                return Err(BotError::validation("备用引擎需要与当前引擎不同。"));
            }
            let mut seen = HashSet::new();
            for entry in backups {
                if !valid_backup_entry(entry) {
                    return Err(BotError::validation("资源 ID 无效。"));
                }
                if !seen.insert(entry) {
                    return Err(BotError::validation("备用引擎需要与当前引擎不同。"));
                }
            }
        }
        BotAction::SetConnectors {
            connectors: Some(ids),
            ..
        } => {
            let mut seen = HashSet::new();
            for id in ids {
                checked_id(id)?;
                if !seen.insert(id) {
                    return Err(BotError::validation("应用列表不能重复。"));
                }
            }
        }
        BotAction::DeleteBot { bot, intent } if !matches!(intent,Intent::DeleteBot{bot:confirmed,..} if confirmed==bot) =>
        {
            return Err(BotError::validation("请先确认删除这个 Bot。"));
        }
        BotAction::SetAccess {
            bot,
            access: Access::Full,
            intent,
        } if !matches!(intent,Intent::FullAccess{bot:confirmed} if confirmed==bot) => {
            return Err(BotError::validation("请先确认给这个 Bot 完全权限。"));
        }
        BotAction::ResumeMarketBot { bot, intent } if !matches!(intent, Intent::ResumeMarketBot { bot: confirmed } if confirmed == bot) =>
        {
            return Err(BotError::validation("请先确认继续运行这个 Bot。"));
        }
        BotAction::SetMailbox { island, .. } => checked_id(island)?,
        BotAction::SetComputerControl { computer, .. } => checked_id(computer)?,
        BotAction::RevokeComputerGrant { computer, app, .. } => {
            checked_id(computer)?;
            if !text(app, 1024) {
                return Err(BotError::validation("电脑应用授权无效。"));
            }
        }
        BotAction::RevokeToolGrant {
            connector, tool, ..
        } => {
            checked_id(connector)?;
            if !text(tool, 1024) {
                return Err(BotError::validation("资源 ID 无效。"));
            }
        }
        BotAction::StopProcess { pid, .. } if *pid == 0 || *pid > i32::MAX as u32 => {
            return Err(BotError::validation("后台进程编号无效。"));
        }
        BotAction::ReadRoutineRuns { routine, .. }
        | BotAction::SetRoutineEnabled { routine, .. }
        | BotAction::SetRoutineQuiet { routine, .. }
        | BotAction::RunRoutineNow { routine, .. }
        | BotAction::RetryRoutine { routine, .. } => checked_id(routine)?,
        BotAction::DeleteRoutine {
            bot,
            routine,
            intent,
        } => {
            checked_id(routine)?;
            if !matches!(intent,Intent::DeleteRoutine{bot:confirmed_bot,routine:confirmed_routine} if confirmed_bot==bot&&confirmed_routine==routine)
            {
                return Err(BotError::validation("请先确认删除这个例行任务。"));
            }
        }
        _ => {}
    }
    Ok(())
}

fn validate_bot(action: &BotAction, bot: &Value) -> Result<(), BotError> {
    let special = !bot["special"].is_null();
    let room = bot.get("members").is_some_and(Value::is_array);
    match action {
        BotAction::DeleteBot { .. } => {
            if bot["main"].as_bool() != Some(false) || special {
                return Err(BotError::validation("Main Bot 和专属 Bot 不能删除。"));
            }
            if bot["can_change_provider"].as_bool() != Some(true) {
                return Err(BotError::validation(genmubot_client_core::i18n::t(
                    "Bot 正在工作，请停止后再删除。",
                    &[],
                )));
            }
        }
        BotAction::Channel {
            channel: Channel::Telegram,
            ..
        } if special => {
            return Err(BotError::validation("专属 Bot 不开放 Telegram 设置。"));
        }
        BotAction::Channel {
            channel: Channel::Telegram,
            ..
        } if room || bot["provider"] == "room" => {
            return Err(BotError::validation("群不能连接 Telegram"));
        }
        BotAction::Channel {
            operation: ChannelAction::Sync { look, .. },
            ..
        } if *look != telegram_look(bot) => {
            return Err(BotError::validation("Bot 外观已经变化，请重新读取。"));
        }
        BotAction::MakeMain { .. } if special || room || !bot["market"].is_null() => {
            return Err(BotError::validation("此 Bot 不能设为 Main Bot。"));
        }
        BotAction::SetMarketNetwork { .. } | BotAction::ResumeMarketBot { .. }
            if special || !bot["market"].is_object() =>
        {
            return Err(BotError::validation("不是市场的 Bot"));
        }
        BotAction::ResumeMarketBot { .. } if bot["market"]["paused"] != true => {
            return Err(BotError::validation(
                "这个 Bot 的运行状态已经变化，请先刷新。",
            ));
        }
        BotAction::SetHidden { hidden: true, .. } if bot["main"] == true => {
            return Err(BotError::validation("Main Bot 会保留在侧边栏。"));
        }
        BotAction::SetAccess { .. }
        | BotAction::SetConnectors { .. }
        | BotAction::SetWidgets { .. }
        | BotAction::SetComputerUse { .. }
        | BotAction::SetComputer { .. }
        | BotAction::SetApproval { .. }
        | BotAction::SetOperationApproval { .. }
        | BotAction::SetFollowPulls { .. }
        | BotAction::SetGithubRepos { .. }
        | BotAction::RevokeComputerGrant { .. }
        | BotAction::RevokeToolGrant { .. }
        | BotAction::ReadComputers { .. }
        | BotAction::SetComputerControl { .. }
        | BotAction::RequestComputerPermissions { .. }
            if special =>
        {
            return Err(BotError::validation("专属 Bot 的权限不能更改。"));
        }
        BotAction::SetDailyTokens { .. } => {
            if room {
                return Err(BotError::validation("群聊没有独立的每天用量设置。"));
            }
        }
        BotAction::SetBackups { backups, .. } => {
            if room {
                return Err(BotError::validation("群聊没有独立的备用引擎。"));
            }
            let current_vendor = bot["vendor"].as_str().filter(|v| !v.is_empty());
            let matches_primary = |entry: &str| {
                if let Some(vendor_id) = entry.strip_prefix("vendor:") {
                    current_vendor == Some(vendor_id)
                } else {
                    current_vendor.is_none() && bot["provider"] == entry
                }
            };
            if backups
                .iter()
                .enumerate()
                .any(|(i, entry)| matches_primary(entry) || backups[..i].contains(entry))
            {
                return Err(BotError::validation("备用引擎需要与当前引擎不同。"));
            }
        }
        BotAction::ReadMailboxes { .. }
        | BotAction::SetMailbox { .. }
        | BotAction::ReadProcesses { .. }
        | BotAction::StopProcess { .. }
            if room || special =>
        {
            return Err(BotError::validation("这个 Bot 没有此项设置。"));
        }
        BotAction::ReadRoutines { .. }
        | BotAction::ReadRoutineRuns { .. }
        | BotAction::SetRoutineEnabled { .. }
        | BotAction::SetRoutineQuiet { .. }
        | BotAction::RunRoutineNow { .. }
        | BotAction::RetryRoutine { .. }
        | BotAction::DeleteRoutine { .. }
            if special =>
        {
            return Err(BotError::validation("专属 Bot 没有可编辑的例行任务。"));
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
#[path = "bot_operations/tests.rs"]
mod tests;
