//! Extension hook traits for `App`.
//!
//! OSS uses `NoopServerHooks`; commercial builds register `EnterpriseServerHooks` once at app
//! construction so core server modules stay pure OSS.
use crate::{
    bot_config, bot_workbench, credentials, providers, runner, tool_proxy::Executor, ApiError, App,
};
use axum::{
    extract::Request,
    http::{HeaderMap, StatusCode},
    response::Response,
    Router,
};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    any::Any,
    collections::{BTreeMap, BTreeSet, HashMap},
    ffi::{OsStr, OsString},
    future::Future,
    io,
    path::{Path as FsPath, PathBuf},
    pin::Pin,
    process::Command,
    sync::Arc,
    time::Duration,
};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub const AUTH_ATTEMPT_EXPIRED: &str = "验证码会话已失效，请重新发送。";
pub const SERVER_WORKSPACE_REQUIRED: &str = "首次导入 SSH 密钥需要在团队主服务器发起。";

pub const TEAM_CONTEXT: &str = "team_context";
pub const TEAM_USER_HEADER: &str = "x-genmubot-team-user";
pub const TEAM_OWNER: &str = "owner";
pub const TEAM_OWN_COMPUTER_OFF: &str = "团队管理员关闭了 Bot 使用你自己电脑上的命令和文件。";
pub const TEAM_FILES: &str = "/files";
pub const TEAM_POLICY_MISSING: &str = "公司权限尚未同步，请稍后再试";
pub const TEAM_POLICY_CHANGED: &str = "公司权限已更新或过期，请重新运行";

pub const CENTRAL_BOT_HEADER: &str = "x-genmubot-team-bot";
pub const CENTRAL_MAIN_HEADER: &str = "x-genmubot-team-main";
pub const CENTRAL_SHARED_THREAD: &str = ":shared";
pub const CENTRAL_ORIGINAL_MAIN: &str = "team-main-original";
pub const CENTRAL_WORKBENCH: &str = "dept-bots";

pub const TEAM_RUN_READS: [u32; 1] = [1];
pub const TEAM_RUN_IN: &str = "in";
pub const TEAM_RUN_VAULT: &str = "vault";
pub const TEAM_RUN_VAULT_ENV: &str = "GENMUBOT_VAULT_DIR";
pub const TEAM_RUN_LEASE: &str = "lease.json";
pub const TEAM_OPENCODE_BINARY: &str = "/opt/genmubot-opencode/opencode";
pub(crate) const TEAM_TENANTS_ENV: &str = "GENMUBOT_TEAM_TENANTS";
pub(crate) const TEAM_RUN_ENV: &str = "GENMUBOT_TEAM_RUN";

/// A value kept only until it is dropped.
pub type Guard = Box<dyn Send>;

/// Refuses once whoever asked may no longer manage providers. It reads the database that signed
/// them in, whose lock the caller holds.
pub type ProviderRequester = Arc<dyn Fn(&Connection) -> Result<(), ApiError> + Send + Sync>;

/// Starts a program in a team member's sandbox with that home alone (usage scans).
pub type TeamWorker = Box<dyn Fn(&FsPath, &OsStr) -> io::Result<Command> + Send + Sync>;

/// A connector the company does not leave open: every write asked one at a time, or closed.
/// `Off` is the stricter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Gate {
    Ask,
    Off,
}

/// Personal models or the explicit company plan issued by the team entry.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Models {
    #[default]
    Personal,
    Company(ModelPolicy),
}

impl PartialEq for Models {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Personal, Self::Personal) => true,
            // A revision that only refreshes candidates does not change a running Bot's policy.
            (Self::Company(left), Self::Company(right)) => {
                left.allowed == right.allowed && left.default == right.default
            }
            _ => false,
        }
    }
}

/// What the entry holds this workbench's Bots to.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Caps {
    /// The most of the member's files a Bot may touch; `None` is no limit.
    pub access: Option<runner::Access>,
    /// The connectors not left open.
    pub connectors: BTreeMap<String, Gate>,
    /// Company folders (top-level names under `/files`) Bots may read.
    pub folders: Vec<String>,
    pub models: Models,
    /// Whether a team member may run personal Bots on their own execution node.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub move_personal_bots: bool,
    /// Whether the member's Bots may run commands and use files on the member's own computers.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own_computer: bool,
    /// Whether the entry authorizes this workbench to run in sudo mode.
    pub sudo: bool,
}

#[allow(dead_code)]
impl Caps {
    pub fn company_models(&self) -> bool {
        matches!(self.models, Models::Company(_))
    }

    pub fn allows_model(&self, vendor: &str, model: &str) -> bool {
        match &self.models {
            Models::Personal => true,
            Models::Company(policy) => policy
                .allowed
                .iter()
                .any(|allowed| allowed.vendor == vendor && allowed.model == model),
        }
    }

    pub fn capped(&self, access: runner::Access) -> runner::Access {
        let capped = self.access.map_or(access, |most| access.min(most));
        // Sudo needs no-new-privileges off, which a CLI's own sandbox would set. The container
        // is the wall for such a run.
        if capped != runner::Access::ReadOnly && self.sudo {
            return runner::Access::Full;
        }
        capped
    }

    pub fn connector_gate(&self, connector: &str) -> Option<Gate> {
        self.connectors.get(connector).copied()
    }
}

/// Authenticated remote device public key attached to tunneled HTTP requests.
#[derive(Clone, Debug)]
pub struct Peer(pub String);

/// Side marker attached to requests forwarded to a work computer (`?shared=1` vs own).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct WorkSide(pub &'static str);

/// On a desktop's poll whose session can be refused while it waits: asked again right before the
/// desktop takes queued work.
pub trait NodeAdmission: Send + Sync {
    /// Keep the guard while the work is claimed, so a change cannot slip between the two.
    fn admit(&self) -> Result<std::sync::MutexGuard<'_, Connection>, ApiError>;
}

/// Why a Bot's folder is held.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceHold {
    Copying,
    Purging,
}

impl WorkspaceHold {
    pub fn reason(self) -> &'static str {
        match self {
            Self::Copying => bot_workbench::WORK_COPYING,
            Self::Purging => bot_workbench::WORK_PURGING,
        }
    }
}

/// Where every Bot runs, and what is happening to its folder.
#[derive(Default)]
pub struct Placements {
    /// The computer a Bot runs on; one that is absent runs on the primary.
    pub computers: HashMap<String, String>,
    pub held: HashMap<String, WorkspaceHold>,
    /// The copies asked for and not finished, as the client shows them.
    pub copies: HashMap<String, Value>,
}

/// A Bot whose files are being deleted, held until this is dropped.
pub trait WorkspacePurge: Send + Sync {
    /// Erases the copies on the owner's other computers.
    fn erase_copies(&self) -> BoxFuture<'_, Result<(), ApiError>>;
    /// In the deleting transaction, right before it commits.
    fn finish(&self, tx: &Connection) -> Result<(), ApiError>;
}

/// Classification of an interactive ask sent to a work computer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AskKind {
    Desktop,
    ProviderVendor,
    ReturnCopy,
    Device,
    DeviceStop,
}

/// A request for a work computer's own backend to answer.
pub struct Ask {
    /// `{method, path, body}`.
    pub request: Value,
    pub kind: AskKind,
    /// The only account whose desktop may take it.
    pub owner: Option<String>,
    pub wait: Duration,
    /// Who asked for it, checked again when the desktop takes it.
    pub requester: Option<ProviderRequester>,
}

impl Ask {
    pub fn new(request: Value) -> Self {
        Self {
            wait: ask_wait(&request),
            request,
            kind: AskKind::Desktop,
            owner: None,
            requester: None,
        }
    }
}

fn ask_wait(request: &Value) -> Duration {
    if request["method"] == "POST"
        && request["path"]
            .as_str()
            .and_then(|path| path.strip_prefix("/api/providers/"))
            .and_then(|path| path.strip_suffix("/uninstall"))
            .is_some_and(runner::known)
    {
        Duration::from_secs(140)
    } else {
        Duration::from_secs(50)
    }
}

/// Operations exposed by a team GitHub OAuth launch session attached as an Axum extension.
#[allow(dead_code)]
pub trait GithubSessionOps: Send + Sync {
    fn device(&self) -> &str;
    fn check(&self) -> Result<(), String>;
    fn proof<'a>(&'a self, state: String, origin: &'a str)
        -> BoxFuture<'a, Result<String, String>>;
}

/// The launch session the team entry attaches to a request.
pub type GithubSession = Arc<dyn GithubSessionOps>;

/// Only this process supplies the browser callback origin. The tunnel binds it to its
/// authenticated owner, primary and existing target token; browsers cannot supply these headers.
#[derive(Clone)]
pub struct OAuthScope {
    pub origin: String,
    pub mcp_callback: bool,
    pub owner: String,
    pub primary: String,
    pub session: String,
    pub forwarded: bool,
}

impl OAuthScope {
    pub fn oss_local(a: &App) -> Option<Self> {
        let origin = a.desktop_origin.as_ref()?.clone();
        Some(Self {
            origin,
            mcp_callback: true,
            owner: "local".into(),
            primary: "local".into(),
            session: a.csrf.clone(),
            forwarded: false,
        })
    }

    pub fn parts(&self) -> (&str, &str, &str) {
        (&self.owner, &self.primary, &self.session)
    }

    pub fn current(&self, a: &App) -> bool {
        a.hooks.lifecycle().oauth_scope_current(a, self)
    }

    pub fn resolve(
        a: &App,
        forwarded: Option<axum::Extension<Self>>,
        target: Option<axum::Extension<RemoteTarget>>,
    ) -> Result<Option<Self>, ApiError> {
        match (forwarded, target) {
            (Some(scope), _) => Ok(Some(scope.0)),
            (_, Some(target)) => target.oauth_scope(a).map(Some),
            (None, None) => Ok(if a.desktop { Self::oss_local(a) } else { None }),
        }
    }

    pub fn origin_or_headers(scope: Option<&Self>, headers: &HeaderMap) -> String {
        scope.map_or_else(
            || {
                // The ordinary Web guard has already allowlisted both headers.
                let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
                text("origin")
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("http://{}", text("host").unwrap_or("")))
            },
            |scope| scope.origin.clone(),
        )
    }
}

/// The workbench a desktop shows, or serves as one of its owner's computers.
pub trait RemoteTargetOps: Send + Sync {
    fn owner(&self) -> &str;
    fn csrf(&self) -> &str;
    /// This computer's own workbench: nothing is forwarded.
    fn local(&self) -> bool;
    /// Whose vendor copies on this computer it uses.
    fn provider_scope(&self) -> String;
    /// The owner's own primary elsewhere, or their own workbench in a team.
    fn own_workbench(&self) -> bool;
    /// Whether it may install, sign in and update this computer's CLIs for its owner.
    fn manages_machine(&self) -> bool;
    /// Still the selected one, for the account signed in.
    fn current(&self, a: &App) -> bool;
    /// Runs `f` while this computer serves it, and says whether it ran. A switch waits for `f`,
    /// so `current` must not be asked inside.
    fn while_serving(&self, a: &App, f: &mut dyn FnMut()) -> bool;
    fn forward<'a>(self: Arc<Self>, a: &'a App, request: Request) -> BoxFuture<'a, Response>;
    fn oauth_scope(&self, a: &App) -> Result<OAuthScope, ApiError>;
}

/// The desktop's gate attaches it to every request it lets through, as an Axum extension.
pub type RemoteTarget = Arc<dyn RemoteTargetOps>;

impl dyn RemoteTargetOps + '_ {
    pub fn with_serving<T>(&self, a: &App, f: impl FnOnce() -> T) -> Option<T> {
        let mut f = Some(f);
        let mut out = None;
        if self.while_serving(a, &mut || {
            if let Some(f) = f.take() {
                out = Some(f());
            }
        }) {
            out
        } else {
            None
        }
    }
}

/// Parameters for executing a turn on a remote work computer.
pub struct RemoteTurn<'a> {
    pub task: &'a str,
    pub bot: &'a str,
    pub computer: &'a str,
    pub owner: Option<&'a str>,
    pub team_author: Option<&'a str>,
    pub api_session: bool,
    pub launch: runner::Launch<'a>,
    pub folder: &'a FsPath,
    pub tools: Value,
    pub language: &'a str,
    pub execute: Executor,
    pub stop: watch::Receiver<bool>,
    pub sink: mpsc::Sender<(String, Value)>,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModelRef {
    pub vendor: String,
    pub model: String,
}

impl ModelRef {
    pub fn valid(&self) -> bool {
        (providers::presets().any(|(id, _)| id == self.vendor)
            || providers::company_custom_id(&self.vendor))
            && bot_config::valid_choice(&self.model)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModelPolicy {
    pub revision: Uuid,
    pub allowed: BTreeSet<ModelRef>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub default: Option<ModelRef>,
}

impl ModelPolicy {
    pub fn valid(&self) -> bool {
        self.allowed.iter().all(ModelRef::valid)
            && self
                .default
                .as_ref()
                .is_none_or(|model| self.allowed.contains(model))
    }
}

#[derive(Clone, Copy, Default)]
pub struct CentralHeaders<'a> {
    pub bot: Option<&'a str>,
    pub main: &'a str,
    pub private: bool,
    pub approver: bool,
}

/// Usage statistics, where the owner agreed to send them.
pub trait Telemetry: Send + Sync {
    fn track(&self, a: &App, event: &'static str, properties: Value);

    fn update_user(&self, a: &App, operation: &'static str, properties: Value);

    /// Called once a turn has settled, while `c` still holds all of its events.
    fn turn_finished(&self, a: &App, c: &Connection, task: &str, provider: &str);
}

pub trait ServerHooks: Any + Send + Sync + 'static {
    fn lifecycle(&self) -> &dyn LifecycleHooks {
        &NoopServerHooks
    }
    fn policy(&self) -> &dyn PolicyHooks {
        &NoopServerHooks
    }
    fn execution(&self) -> &dyn ExecutionHooks {
        &NoopServerHooks
    }
    /// The vault of a team's shared Bots: only the workbench they run in has one.
    fn vault(&self) -> Option<&dyn VaultHooks> {
        None
    }
    /// The way to the members' own workbenches: only the one the shared Bots run in has it.
    fn workbenches(&self) -> Option<&dyn WorkbenchHooks> {
        None
    }
    /// The way to the team Bots: only a member's own workbench in a team has it.
    fn team_bots(&self) -> Option<&dyn TeamBotHooks> {
        None
    }
    fn telemetry(&self, _a: &App) -> Option<&dyn Telemetry> {
        None
    }
    /// Whether tests are running. A downstream crate's tests link this crate built without
    /// `cfg(test)` and override it, only under `#[cfg(test)]`. It keeps engines and the network
    /// off and allows plain HTTP to the loopback.
    fn test(&self) -> bool {
        cfg!(test)
    }
}

pub trait LifecycleHooks: Send + Sync {
    fn decode_peer_device_id(&self, _encoded: &str) -> Option<(String, Vec<u8>)> {
        None
    }

    fn personal_vault_owner(&self, _a: &App) -> Result<String, ApiError> {
        Ok("local".into())
    }

    fn mode_label(&self, _a: &App) -> &'static str {
        "个人本机"
    }

    fn oauth_scope_current(&self, a: &App, scope: &OAuthScope) -> bool {
        a.desktop && a.csrf == scope.session
    }

    fn should_persist_language(&self, _a: &App) -> bool {
        true
    }

    /// What this computer's own port serves: the workbench, and on a desktop also what its own
    /// window asks.
    fn workbench(&self, a: &App) -> Router {
        let own = if a.desktop {
            crate::desktop_setup::routes()
        } else {
            Router::new()
        };
        crate::workbench_router(a.clone(), own)
    }

    fn extra_business_routes(&self) -> Router<App> {
        Router::new()
    }

    fn authorize_workbench_routes(&self, _a: &App, routes: Router<App>) -> Router<App> {
        routes
    }

    fn init_db(&self, _c: &Connection) -> rusqlite::Result<()> {
        Ok(())
    }

    /// Called once at start, before the workbench database opens. Decides `App::business`.
    fn prepare<'a>(&'a self, _a: &'a mut App) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    /// Called once at start, before the main Bot and everything that works on its own: whose
    /// workbench this is.
    fn claim_workbench<'a>(&'a self, _a: &'a App) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    /// Called once at start, right before the server answers: the edition's own background work.
    /// Also without a workbench (`App::business`). `problem`: why the CLIs' sandboxes cannot work
    /// on this server, said already.
    fn start(&self, a: &App, _problem: Option<crate::setup::SetupProblem>) -> rusqlite::Result<()> {
        #[cfg(target_os = "macos")]
        if a.desktop {
            crate::settings::spawn_stay_online(a.clone());
        }
        #[cfg(not(target_os = "macos"))]
        let _ = a;
        Ok(())
    }

    /// Called when the server is told to stop, and again once it no longer serves.
    fn stop<'a>(&'a self, _a: &'a App) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    /// Whether what let `peer` in still stands, to be asked again and again: this computer's own
    /// session and the device's way in.
    fn remote_session_check(
        &self,
        _a: &App,
        _peer: &Peer,
    ) -> Box<dyn Fn() -> bool + Send + Sync + 'static> {
        Box::new(|| false)
    }

    fn work_computer_runs_here(&self, _provider: &str) -> bool {
        false
    }
}

/// The published models a team's Bots run with where its limits name some.
pub trait CompanyModels: Send + Sync {
    /// The engine and model of a run: what `mentions` picks, else what was saved for the
    /// conversation or the Bot, else the published default.
    fn resolve(
        &self,
        a: &App,
        c: &Connection,
        bot: &str,
        thread: Option<&str>,
        mentions: Option<&bot_workbench::mentions::Mentions>,
    ) -> Result<(String, bot_config::ModelChoice), String>;

    /// Puts its model on every row that `company_model_applies` to.
    fn show(&self, a: &App, c: &Connection, bots: &mut [&mut Value]) -> rusqlite::Result<()>;

    /// The choice in one conversation, for its model menu. Null where the Bot has its own models.
    fn view(&self, a: &App, c: &Connection, bot: &Value, thread: &str) -> rusqlite::Result<Value>;
}

/// The limits a team's entry sets on one workbench. A run is admitted under one `Arc` of them and
/// ends once that is no longer the current one, even if equal limits come back after a gap.
pub trait TeamLimits: Send + Sync {
    fn caps(&self) -> Option<Arc<Caps>>;

    /// The published model list. Its revision can be newer than the one in `caps`.
    fn model_policy(&self) -> Option<ModelPolicy>;

    /// Runs `work` if the limits still are `expected`; they cannot change meanwhile.
    fn hold(&self, expected: &Arc<Caps>, work: &mut dyn FnMut());

    /// Ready once the limits no longer are `expected`.
    fn changed(&self, expected: Arc<Caps>) -> BoxFuture<'_, ()>;

    /// The limits a run taken back after a restart goes on under: the ones it started with
    /// (`started_policy`), once the entry has sent them again. Others end it.
    fn resumed<'a>(
        &'a self,
        started: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Arc<Caps>, &'static str>>;
}

#[allow(clippy::too_many_arguments)]
pub trait PolicyHooks: Send + Sync {
    fn company(&self) -> Option<&dyn CompanyModels> {
        None
    }

    fn author(&self, _a: &App, _headers: &HeaderMap) -> Option<(String, String)> {
        None
    }

    fn not_someone_elses(
        &self,
        _a: &App,
        _c: &Connection,
        _headers: &HeaderMap,
        _task: &str,
        _refusal: &str,
    ) -> Result<(), ApiError> {
        Ok(())
    }

    fn account(&self, _a: &App) -> Option<String> {
        None
    }

    fn has_team_session(&self, _store: &credentials::Store) -> bool {
        false
    }

    fn admin(&self, _headers: &HeaderMap) -> bool {
        false
    }

    /// The member asking in their own team workbench, if they may move its Bots to a computer.
    fn personal_node_author(&self, _a: &App, _headers: &HeaderMap) -> Option<String> {
        None
    }

    fn guest(&self, _a: &App, _headers: &HeaderMap) -> bool {
        false
    }

    fn workbench_guest(&self, _a: &App, _headers: &HeaderMap) -> Option<bool> {
        None
    }

    /// None outside a team, where nothing is limited.
    fn team_limits(&self) -> Option<&dyn TeamLimits> {
        None
    }

    fn caps(&self, _a: &App) -> Option<Arc<Caps>> {
        self.team_limits()?.caps()
    }

    fn ready(&self, _a: &App) -> bool {
        self.team_limits()
            .is_none_or(|limits| limits.caps().is_some())
    }

    fn central_headers<'a>(&self, _headers: &'a HeaderMap) -> CentralHeaders<'a> {
        CentralHeaders::default()
    }

    /// Whether `thread` is, or was, one that a team Bot's members share.
    fn central_named_main(&self, _thread: &str) -> bool {
        false
    }

    fn central_archived_main(&self, _thread: &str, _main: &str) -> bool {
        false
    }

    /// Whether a card of `thread` may be decided by whoever approves for the Bot.
    fn central_approval_thread(
        &self,
        _thread: &str,
        _main: &str,
        _private: bool,
        _admin: bool,
    ) -> bool {
        false
    }

    fn central_can_see_thread(&self, _a: &App, _headers: &HeaderMap, _thread: &str) -> bool {
        true
    }

    /// The conversation a team Bot's members share now.
    fn central_main_thread(&self, _a: &App, _bot: &str) -> rusqlite::Result<String> {
        Ok(String::new())
    }

    fn central_own(&self, _a: &App, _headers: &HeaderMap) -> Option<String> {
        None
    }

    fn central_private_thread(&self, _user: &str, _bot: &str) -> String {
        String::new()
    }

    fn central_private_thread_owner<'a>(&self, _bot: &str, _thread: &'a str) -> Option<&'a str> {
        None
    }

    fn central_watch_only(
        &self,
        _a: &App,
        _caller: (Option<&str>, bool),
        _bot: &str,
        _thread: &str,
    ) -> Result<(), ApiError> {
        Ok(())
    }

    fn central_private_tabs(
        &self,
        _c: &Connection,
        _bot: &str,
        _user: &str,
    ) -> rusqlite::Result<Vec<String>> {
        Ok(Vec::new())
    }

    /// A turn someone other than an admin asked for.
    fn central_member_turn(&self, _a: &App, _c: &Connection, _task: &str) -> bool {
        false
    }

    /// A member's turn, or an external one: it has a chat's rights only.
    fn central_limited_turn(
        &self,
        _a: &App,
        _c: &Connection,
        _task: &str,
    ) -> rusqlite::Result<bool> {
        Ok(false)
    }

    /// A turn nobody here asked for and no admin set up.
    fn central_external_turn(&self, _c: &Connection, _task: &str) -> rusqlite::Result<bool> {
        Ok(false)
    }

    fn central_admin_tool(&self, _name: &str) -> bool {
        false
    }

    fn central_same_bot(
        &self,
        _c: &Connection,
        _headers: &HeaderMap,
        _task: &str,
    ) -> Result<(), ApiError> {
        Ok(())
    }

    fn central_read(
        &self,
        _a: &App,
        _bot: &str,
        _headers: &HeaderMap,
        _request: &bot_workbench::ReadRequest,
    ) -> Result<(), ApiError> {
        Err(ApiError(StatusCode::NOT_FOUND, "没有找到".into()))
    }

    /// The reader's latest unread entries in the shared conversation, in `tabs` and in all, and
    /// whether they marked the Bot as unread.
    fn central_unread(
        &self,
        _c: &Connection,
        _bot: &str,
        _reader: &str,
        _main: &str,
        _tabs: &[&str],
    ) -> rusqlite::Result<([i64; 3], bool)> {
        Ok(([0; 3], false))
    }

    fn central_needs_read(
        &self,
        _c: &Connection,
        _bot: &str,
        _reader: &str,
        _main: &str,
        _tab: &str,
        _cursor: i64,
    ) -> rusqlite::Result<bool> {
        Ok(false)
    }
}

impl dyn PolicyHooks + '_ {
    /// Whether this workbench's Bots may reach its owner's own computers' commands and files.
    pub fn own_computer(&self, a: &App) -> bool {
        !a.in_team() || self.caps(a).is_some_and(|limits| limits.own_computer)
    }

    /// Ready once `own_computer` is withdrawn. Never outside a team.
    pub async fn own_computer_off(&self) {
        let Some(limits) = self.team_limits() else {
            return std::future::pending().await;
        };
        while let Some(caps) = limits.caps().filter(|caps| caps.own_computer) {
            limits.changed(caps).await;
        }
    }

    pub fn folders(&self, a: &App) -> Vec<String> {
        self.caps(a)
            .map_or_else(Vec::new, |limits| limits.folders.clone())
    }

    /// Whether this Bot's model is one of `CompanyModels`. `bot` is a row of
    /// `bot_workbench::bot`: the computer chosen on it decides in a team Bots' workbench.
    pub fn company_model_applies(&self, a: &App, bot: &Value) -> bool {
        bot["provider"] != crate::rooms::PROVIDER
            && providers::ModelSource::for_device(a, bot["computer"].is_string())
                == providers::ModelSource::Company
    }

    pub fn company_models(&self, a: &App) -> bool {
        self.caps(a).is_some_and(|limits| limits.company_models())
    }

    pub fn capped(&self, a: &App, access: runner::Access) -> runner::Access {
        if !a.in_team() {
            return access;
        }
        self.caps(a)
            .map_or(runner::Access::ReadOnly, |limits| limits.capped(access))
    }

    pub fn read_only(&self, a: &App) -> bool {
        self.capped(a, runner::Access::Full) == runner::Access::ReadOnly
    }

    /// No limits yet close every connector.
    pub fn connector_gate(&self, a: &App, connector: &str) -> Option<Gate> {
        if !a.in_team() {
            return None;
        }
        match self.caps(a) {
            Some(limits) => limits.connector_gate(connector),
            None => Some(Gate::Off),
        }
    }

    pub fn connector_allowed(&self, a: &App, connector: &str) -> bool {
        self.connector_gate(a, connector) != Some(Gate::Off)
    }

    pub fn always_asks(&self, a: &App, connector: &str) -> bool {
        self.connector_gate(a, connector) == Some(Gate::Ask)
            || (a.shared()
                && (crate::connectors::added(connector)
                    || matches!(
                        connector,
                        "vercel" | "render" | "cloudflare" | "netlify" | "supabase" | "neon"
                    )))
    }

    pub fn central_bot_allowed(&self, headers: &HeaderMap, bot: &str) -> bool {
        self.central_headers(headers)
            .bot
            .is_none_or(|checked| checked == bot)
    }

    pub fn model_policy(&self, _a: &App) -> Option<ModelPolicy> {
        self.team_limits()?.model_policy()
    }

    pub fn launch_policy(&self, _a: &App) -> Result<Option<Arc<Caps>>, &'static str> {
        self.team_limits()
            .map(|limits| limits.caps().ok_or(TEAM_POLICY_MISSING))
            .transpose()
    }

    pub fn require_policy(&self, a: &App) -> Result<(), ApiError> {
        self.launch_policy(a)
            .map(drop)
            .map_err(|text| ApiError(StatusCode::SERVICE_UNAVAILABLE, text.into()))
    }

    /// The limits a run starts under, kept with it for `resumed_policy`.
    pub fn started_policy(&self, a: &App) -> Option<String> {
        serde_json::to_string(&*self.caps(a)?).ok()
    }

    pub async fn resumed_policy(
        &self,
        _a: &App,
        started: Option<&str>,
    ) -> Result<Option<Arc<Caps>>, &'static str> {
        match self.team_limits() {
            Some(limits) => limits.resumed(started).await.map(Some),
            None => Ok(None),
        }
    }

    pub fn policy_changed(&self, _a: &App, expected: Option<Arc<Caps>>) -> BoxFuture<'_, ()> {
        match self.team_limits().zip(expected) {
            Some((limits, expected)) => limits.changed(expected),
            None => Box::pin(std::future::pending()),
        }
    }

    /// Commits synchronous effects under the same policy that admitted the work.
    pub fn with_policy<T>(
        &self,
        _a: &App,
        expected: Option<&Arc<Caps>>,
        work: impl FnOnce() -> T,
    ) -> Option<T> {
        let Some(limits) = self.team_limits() else {
            return expected.is_none().then(work);
        };
        let (mut work, mut out) = (Some(work), None);
        limits.hold(expected?, &mut || out = work.take().map(|work| work()));
        out
    }
}

/// Where turns and commands run apart from this process: on the owner's other computers, and in the
/// sandboxes of a team's server.
#[allow(clippy::too_many_arguments)]
pub trait ExecutionHooks: Send + Sync {
    /// Returns a refusal message when the workbench is awake only for backup export
    /// (for example, an expired Cloud Workbench's 15-minute backup-export window).
    fn export_only_reason(&self, _a: &App) -> Option<&'static str> {
        None
    }

    fn chosen(&self, _a: &App, _c: &Connection, _bot: &str) -> rusqlite::Result<Option<String>> {
        Ok(None)
    }

    fn placements(&self, _a: &App, _c: &Connection) -> rusqlite::Result<Placements> {
        Ok(Placements::default())
    }

    fn held(&self, _a: &App, _bot: &str) -> Option<WorkspaceHold> {
        None
    }

    fn returning(&self, _a: &App, _c: &Connection, _bot: &str) -> rusqlite::Result<bool> {
        Ok(false)
    }

    fn move_status(
        &self,
        _a: &App,
        _c: &Connection,
        _bot: &str,
    ) -> rusqlite::Result<Option<Value>> {
        Ok(None)
    }

    fn wait_for_move<'a>(&'a self, _a: &'a App, _bot: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    /// Holds the Bot in `project` while its files are deleted; `None` when no other computer
    /// can have a copy of them.
    fn hold_purge(
        &self,
        _a: &App,
        _bot: &str,
        _project: &FsPath,
    ) -> Result<Option<Box<dyn WorkspacePurge>>, ApiError> {
        Ok(None)
    }

    fn turn_owner(
        &self,
        _a: &App,
        _c: &Connection,
        _computer: &str,
        _task: &str,
    ) -> rusqlite::Result<Option<String>> {
        Ok(None)
    }

    fn team_node(
        &self,
        _a: &App,
        _computer: &str,
        _bot: &str,
        _author: Option<&str>,
    ) -> Result<Option<String>, String> {
        Ok(None)
    }

    fn active_team_node(&self, _a: &App, _task: &str) -> Result<String, String> {
        Err("not available".into())
    }

    /// Whose desktop `computer` is, and whether it runs its owner's Bots apart.
    fn desktop_owner(&self, _a: &App, _computer: &str) -> Option<(String, bool)> {
        None
    }

    fn git_install<'a>(
        &'a self,
        _a: &'a App,
        _task: &'a str,
        _name: &'a str,
        _branch: &'a str,
        _base: &'a str,
        _bundle: &'a FsPath,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Err("not available".into()) })
    }

    fn git_export<'a>(
        &'a self,
        _a: &'a App,
        _task: &'a str,
        _name: &'a str,
        _branch: &'a str,
        _bundle: &'a FsPath,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Err("not available".into()) })
    }

    /// The answer of `computer`'s own backend, as `(status, body)`.
    fn ask<'a>(
        &'a self,
        _a: &'a App,
        _computer: &'a str,
        _ask: Ask,
    ) -> BoxFuture<'a, Result<(u16, Value), ApiError>> {
        Box::pin(async { Err(ApiError(StatusCode::NOT_FOUND, "没有找到".into())) })
    }

    fn run_remote_turn<'a>(
        &'a self,
        _a: &'a App,
        _turn: RemoteTurn<'a>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Err("not available".into()) })
    }

    fn saved_batch(&self, _a: &App, _job: &str, _batch: u64) {}

    // Team workload, sandbox runs, and turn concurrency slots.

    fn cli_path(&self, _a: &App) -> Option<OsString> {
        crate::service::resolved_path()
    }

    /// Optional program-only root for a shared host's installer. Login and
    /// discovery always keep the calling account's CLI home.
    fn cli_install_root(&self, _a: &App) -> Option<PathBuf> {
        None
    }

    /// Whether the team's OpenCode is installed.
    fn team_opencode(&self, _a: &App) -> bool {
        false
    }

    fn workload_command(
        &self,
        _a: &App,
        program: &OsStr,
        _project: Option<&FsPath>,
    ) -> io::Result<Command> {
        Ok(crate::service::command(program))
    }

    #[cfg(unix)]
    fn turn_command(
        &self,
        _a: &App,
        _run: &str,
        _program: &OsStr,
        _project: &FsPath,
        _access: runner::Access,
        _review: bool,
    ) -> io::Result<(Command, bool, bool)> {
        Err(io::Error::other("not available"))
    }

    /// The home of its own that a named conversation has on the team Bots' workbench.
    fn tab_home(&self, _a: &App, _tab: &str) -> Option<PathBuf> {
        None
    }

    fn tab_home_alias(&self, _tab: &str) -> Option<String> {
        None
    }

    /// The home there that a turn of `task` runs in.
    fn task_home(
        &self,
        _a: &App,
        _db: &Connection,
        _bot: &str,
        _task: &str,
    ) -> rusqlite::Result<Option<PathBuf>> {
        Ok(None)
    }

    /// Whether a sandboxed turn may only read its Bot's folder, and the home it has instead.
    fn turn_home(
        &self,
        _a: &App,
        _run: &str,
        _project: &FsPath,
        _access: runner::Access,
        _review: bool,
    ) -> io::Result<(bool, Option<PathBuf>)> {
        Ok((false, None))
    }

    fn stage_vault(
        &self,
        _a: &App,
        _project: &FsPath,
        _run: &str,
        _personal_keys: &BTreeMap<String, String>,
    ) -> io::Result<bool> {
        Ok(false)
    }

    fn bot_of(&self, _a: &App, _project: &FsPath) -> io::Result<String> {
        Err(io::Error::other("not available"))
    }

    fn workload_child(&self, _root: &FsPath, _path: &FsPath) -> io::Result<PathBuf> {
        Err(io::Error::other("not available"))
    }

    fn workload_readable(&self, _a: &App, _path: &FsPath, _bot_workspace: Option<PathBuf>) -> bool {
        false
    }

    fn run_dir(&self, _a: &App, _run: &str) -> Option<PathBuf> {
        None
    }

    fn vault_redactions(&self, _a: &App, _run: &str) -> io::Result<Vec<String>> {
        Ok(Vec::new())
    }

    #[cfg(unix)]
    fn stop_run<'a>(&'a self, _run: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    #[cfg(unix)]
    fn end_run<'a>(&'a self, _a: &'a App, _run: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    fn take_turn_slot<'a>(
        &'a self,
        _a: &'a App,
        _node: &'a str,
        _author: Option<&'a str>,
        _said: mpsc::Sender<(String, Value)>,
    ) -> BoxFuture<'a, Option<Guard>> {
        Box::pin(async { None })
    }
}

/// The members a shared Bot works for, and their own workbenches.
pub trait WorkbenchHooks: Send + Sync {
    /// The author of a running private turn, and their workbench.
    fn author_workbench(
        &self,
        source: &App,
        bot: &str,
        task: &str,
    ) -> Result<(String, App), String>;

    /// What the author of `task` may let a Bot do with files.
    fn turn_file_access(
        &self,
        source: &App,
        bot: &str,
        task: &str,
    ) -> Result<runner::Access, ApiError>;

    /// The same for `author` on `bot`, and whether they are an administrator.
    fn author_access(&self, bot: &str, author: &str) -> Result<(runner::Access, bool), ApiError>;

    /// Refuses unless `thread` is still `author`'s private conversation with `bot`.
    fn check_private_actor(
        &self,
        bot: &str,
        author: &str,
        thread: &str,
    ) -> Result<runner::Access, String>;

    /// `user`'s workbench, if it is loaded.
    fn loaded(&self, user: &str) -> Result<App, String>;
}

/// The team Bots a member's own Bots may hand work to.
pub trait TeamBotHooks: Send + Sync {
    /// The workbench they run in, if it is loaded.
    fn central(&self) -> Result<App, String>;

    /// Those that keep a private conversation with `user`.
    fn private_bots(&self, user: &str) -> Result<Vec<String>, String>;

    /// How `user` is named there.
    fn name(&self, user: &str) -> String;
}

/// The shared Bots' vault: administrators' key cards and the SSH connections saved in it.
pub trait VaultHooks: Send + Sync {
    fn card_author_is_admin(&self, author: &str) -> bool;

    fn save_key_from_card(
        &self,
        bot: &str,
        author: &str,
        raw_id: &str,
        item: crate::vault::Item,
    ) -> Result<Option<crate::vault::CardChange>, ApiError>;

    fn rollback_card(&self, bot: &str, change: crate::vault::CardChange) -> Result<(), ApiError>;

    /// Cancels the waiting writes of execution nodes that may no longer run, then removes the
    /// staged upload files no action needs.
    fn sweep(&self, workbench: &Connection) -> rusqlite::Result<()>;

    /// The hosts of `bot`'s SSH connections, which its commands may not reach on their own.
    fn deployment_origins(&self, bot: &str) -> Result<Vec<String>, String>;

    /// Checks the node an SSH approval was asked from, and keeps its authorization from changing
    /// while the guard is held.
    fn approval_node_guard(
        &self,
        workbench: &Connection,
        task: &str,
        bot: &str,
        id: &str,
        approved: &Value,
    ) -> Result<Option<std::sync::MutexGuard<'_, Connection>>, ApiError>;

    /// The SSH/SFTP tools a turn of `bot` is given; `runs` adds those that use a connection.
    fn ssh_tools(&self, bot: &str, runs: bool) -> Vec<Value>;

    fn call_ssh<'a>(
        &'a self,
        a: &'a App,
        bot: &'a str,
        task: &'a str,
        tool: &'a str,
        arguments: Value,
    ) -> BoxFuture<'a, Result<Value, String>>;

    /// Runs an approved SSH action.
    fn run_ssh<'a>(
        &'a self,
        a: &'a App,
        bot: &'a str,
        task: &'a str,
        id: &'a str,
        request: &'a crate::connectors::Request,
        allow_ssh_command: bool,
    ) -> BoxFuture<'a, Result<Value, String>>;
}

/// Default OSS hook implementation with zero-cost no-op behavior.
#[allow(dead_code)]
pub struct NoopServerHooks;

impl LifecycleHooks for NoopServerHooks {}
impl PolicyHooks for NoopServerHooks {}
impl ExecutionHooks for NoopServerHooks {}

impl ServerHooks for NoopServerHooks {}
