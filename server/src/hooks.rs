//! Extension hook traits for `App`.
//!
//! OSS uses `NoopServerHooks`; commercial builds register `EnterpriseServerHooks` once at app
//! construction so core server modules stay pure OSS.
use crate::{
    bot_config, bot_workbench, credentials, providers, runner, tool_proxy::Executor, ApiError,
    ApiResult, App,
};
use axum::{
    body::{Body, Bytes},
    extract::Request,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json, Router,
};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    any::Any,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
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
pub const VAULT_VALUE_LIMIT: usize = 64 * 1024;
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

/// Phantom-tagged `Box<dyn Any + Send>` drop guard / mutable opaque handle.
pub struct OpaqueGuard<Tag>(
    #[allow(dead_code)] Option<Box<dyn Any + Send>>,
    std::marker::PhantomData<fn() -> Tag>,
);

#[allow(dead_code)]
impl<Tag> OpaqueGuard<Tag> {
    pub fn noop() -> Self {
        Self(None, std::marker::PhantomData)
    }

    pub fn new<T: Send + 'static>(inner: T) -> Self {
        Self(Some(Box::new(inner)), std::marker::PhantomData)
    }

    pub fn downcast_mut<T: 'static>(&mut self) -> Option<&mut T> {
        self.0.as_mut()?.downcast_mut()
    }
}

/// Phantom-tagged `Arc<dyn Any + Send + Sync>` shared opaque handle.
pub struct OpaqueArc<Tag>(
    Arc<dyn Any + Send + Sync>,
    std::marker::PhantomData<fn() -> Tag>,
);

impl<Tag> Clone for OpaqueArc<Tag> {
    fn clone(&self) -> Self {
        Self(self.0.clone(), std::marker::PhantomData)
    }
}

#[allow(dead_code)]
impl<Tag> OpaqueArc<Tag> {
    pub fn new<T: Send + Sync + 'static>(inner: T) -> Self {
        Self(Arc::new(inner), std::marker::PhantomData)
    }

    pub fn from_arc<T: Send + Sync + 'static>(inner: Arc<T>) -> Self {
        Self(inner, std::marker::PhantomData)
    }

    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn downcast_ref<T: 'static>(&self) -> Option<&T> {
        self.0.downcast_ref()
    }

    pub fn downcast_arc<T: Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        Arc::downcast::<T>(self.0.clone()).ok()
    }
}

pub enum SlotTag {}
pub enum HeldTag {}
pub enum MoveGuardTag {}
pub enum RemoteLineTag {}
pub enum NodePollTag {}
pub enum ProviderRequesterTag {}
pub enum ModelBatchTag {}
pub enum RemoteTargetTag {}

pub type Slot = OpaqueGuard<SlotTag>;
pub type Held = OpaqueGuard<HeldTag>;
pub type MoveGuard = OpaqueGuard<MoveGuardTag>;
pub type RemoteLine = OpaqueGuard<RemoteLineTag>;
pub type NodePoll = OpaqueArc<NodePollTag>;
pub type ProviderRequester = OpaqueArc<ProviderRequesterTag>;
pub type ModelBatch = OpaqueArc<ModelBatchTag>;

/// Sandbox job launcher closure for a team member's home directory (used by usage scans).
pub type HomeJobFn = Arc<dyn Fn(&FsPath, &OsStr) -> io::Result<Command> + Send + Sync>;

/// Handle to a team member's sandbox job runner stored inside `Usage`.
#[derive(Clone)]
#[allow(dead_code)]
pub struct TeamWorker(HomeJobFn);

#[allow(dead_code)]
impl TeamWorker {
    pub fn new(
        inner: impl Fn(&FsPath, &OsStr) -> io::Result<Command> + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(inner))
    }

    pub fn home_job(&self, home: &FsPath, program: impl AsRef<OsStr>) -> io::Result<Command> {
        (self.0)(home, program.as_ref())
    }
}

/// Target workspace for reading an SSH import key from a sandboxed team container.
#[cfg(unix)]
#[derive(Deserialize, Serialize)]
pub enum SshImportWorkspace {
    Bot(String),
    Work(String),
}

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

/// Classification of an interactive ask sent to a work computer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AskKind {
    Desktop,
    NodeVendor,
    ProviderVendor,
    ReturnCopy,
    Device,
    DeviceStop,
}

pub fn ask_wait(request: &Value) -> Duration {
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

/// Team GitHub OAuth launch session handle attached by the enterprise team entry.
#[derive(Clone)]
pub struct GithubSession(Arc<dyn GithubSessionOps>);

#[allow(dead_code)]
impl GithubSession {
    pub fn new<T: GithubSessionOps + 'static>(inner: T) -> Self {
        Self(Arc::new(inner))
    }

    pub fn device(&self) -> &str {
        self.0.device()
    }

    pub fn check(&self) -> Result<(), String> {
        self.0.check()
    }

    pub async fn proof(&self, state: String, origin: &str) -> Result<String, String> {
        self.0.proof(state, origin).await
    }
}

/// Shared SSH / SFTP deployment approval wire types (serialized in `connector_actions`).
pub mod ssh_deploy {
    use serde::{Deserialize, Serialize};

    fn ssh_port() -> u16 {
        22
    }

    #[derive(Clone, Debug, Deserialize, Serialize)]
    #[serde(deny_unknown_fields)]
    pub struct SshImportRequest {
        pub workspace: String,
        pub target: String,
        pub host: String,
        #[serde(default = "ssh_port")]
        pub port: u16,
        pub user: String,
        pub host_fingerprint: String,
    }

    #[derive(Clone, Debug, Deserialize, Serialize)]
    pub struct SshImportApproval {
        #[serde(flatten)]
        pub request: SshImportRequest,
        pub file_sha256: String,
    }

    #[derive(Clone, Debug, Deserialize, Serialize)]
    pub struct SshApproval {
        pub target: String,
        pub host: String,
        pub port: u16,
        pub user: String,
        pub grant: uuid::Uuid,
        #[serde(default, skip_serializing_if = "crate::vault::is_false")]
        pub production: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub production_permission_grant: Option<String>,
        pub request: RemoteOp,
        pub file_sha256: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub node: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub node_owner: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub node_ownership_revision: Option<i64>,
    }

    #[derive(Clone, Debug, Deserialize, Serialize)]
    #[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
    pub enum RemoteOp {
        List {
            remote: String,
        },
        Download {
            remote: String,
            workspace: String,
        },
        Upload {
            remote: String,
            workspace: String,
            replace: Option<String>,
        },
        Command {
            command: String,
        },
    }

    #[allow(dead_code)]
    impl RemoteOp {
        pub fn name(&self) -> &'static str {
            match self {
                Self::List { .. } => "list",
                Self::Download { .. } => "download",
                Self::Upload { .. } => "upload",
                Self::Command { .. } => "command",
            }
        }

        pub fn requires_approval(&self) -> bool {
            matches!(self, Self::Upload { .. } | Self::Command { .. })
        }

        pub fn source_path(&self) -> Option<&str> {
            match self {
                Self::Upload { workspace, .. } => Some(workspace.as_str()),
                _ => None,
            }
        }

        pub fn download_path(&self) -> Option<&str> {
            match self {
                Self::Download { workspace, .. } => Some(workspace.as_str()),
                _ => None,
            }
        }
    }
}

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
            (_, Some(target)) => a
                .hooks
                .lifecycle()
                .local_oauth_scope(a, &target.0)
                .map(Some),
            (None, None) => Ok(a.hooks.lifecycle().default_oauth_scope(a)),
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

/// Opaque handle to a selected remote desktop target (attached as an Axum extension).
#[derive(Clone)]
pub struct RemoteTarget {
    #[allow(dead_code)]
    pub id: Uuid,
    pub owner: String,
    pub csrf: String,
    pub local: bool,
    own: bool,
    team_own: bool,
    provider_scope: String,
    inner: OpaqueArc<RemoteTargetTag>,
}

#[allow(dead_code)]
impl RemoteTarget {
    #[allow(clippy::too_many_arguments)]
    pub fn new<T: Send + Sync + 'static>(
        id: Uuid,
        owner: String,
        csrf: String,
        local: bool,
        own: bool,
        team_own: bool,
        provider_scope: String,
        inner: Arc<T>,
    ) -> Self {
        Self {
            id,
            owner,
            csrf,
            local,
            own,
            team_own,
            provider_scope,
            inner: OpaqueArc::from_arc(inner),
        }
    }

    pub fn own(&self) -> bool {
        self.own
    }

    pub fn team_own(&self) -> bool {
        self.team_own
    }

    pub fn provider_scope(&self) -> &str {
        &self.provider_scope
    }

    pub fn ptr_eq(&self, other: &Self) -> bool {
        self.inner.ptr_eq(&other.inner)
    }

    pub fn downcast_ref<T: 'static>(&self) -> Option<&T> {
        self.inner.downcast_ref()
    }

    pub fn downcast_arc<T: Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        self.inner.downcast_arc()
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GenmuSetupStep {
    Start,
    Resend,
    Verify,
}

pub enum PrimaryMoveAction {
    Progress,
    Start { headers: HeaderMap, body: Value },
}

#[derive(Clone, Copy, Default)]
pub struct CentralHeaders<'a> {
    pub bot: Option<&'a str>,
    pub main: &'a str,
    pub private: bool,
    pub approver: bool,
}

pub enum CentralThreadQuery<'a> {
    NamedMain,
    PrivateDevelopment,
    ArchivedMain {
        main: &'a str,
    },
    Approval {
        main: &'a str,
        private: bool,
        admin: bool,
    },
    Reserved {
        app: &'a App,
    },
    CanSee {
        app: &'a App,
        headers: &'a HeaderMap,
    },
    OwnsPrivate {
        user: &'a str,
        bot: &'a str,
    },
    MemberVisible {
        user: &'a str,
        bot: &'a str,
        main: &'a str,
        private: bool,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CentralTurnKind {
    Member,
    Limited,
    External,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CentralTaskCheck {
    SameBot,
    Visible,
}

pub enum CentralReadQuery<'a> {
    MarkedUnread,
    NeedsRead {
        main: &'a str,
        tab: &'a str,
        cursor: i64,
    },
}

pub enum CentralThreadLookup<'a> {
    MainForBot { app: &'a App, bot: &'a str },
    ForTask { db: &'a Connection, task: &'a str },
}

/// Test-only runtime overrides. Never implemented in production or debug builds (`NoopServerHooks`
/// and release/debug `EnterpriseServerHooks` return `None`); only `#[cfg(test)]` test harnesses
/// in downstream crates may provide an implementation.
pub trait TestHooks: Send + Sync {
    fn allow_loopback_http(&self) -> bool {
        false
    }

    fn allow_connector_test_overrides(&self) -> bool {
        false
    }

    fn skip_external_network(&self) -> bool {
        false
    }

    fn skip_checkpoints(&self) -> bool {
        false
    }

    fn skip_engine_launch(&self) -> bool {
        false
    }

    fn skip_cli_discovery_dir(&self) -> bool {
        false
    }

    fn skip_team_opencode_sandbox(&self) -> bool {
        false
    }
}

pub trait TelemetryHooks: Send + Sync {
    fn enabled(&self, _a: &App) -> bool {
        false
    }

    fn track(&self, _a: &App, _event: &'static str, _properties: Value) {}

    fn update_user(&self, _a: &App, _operation: &'static str, _properties: Value) {}
}

struct NoopTelemetryHooks;
impl TelemetryHooks for NoopTelemetryHooks {}

/// A preset can still use a manually entered model. Never forward a vendor UUID
/// or an arbitrary model name, even if the name starts with a public prefix.
pub(crate) fn telemetry_model_labels(
    vendor: Option<&str>,
    model: &str,
) -> (&'static str, &'static str) {
    let vendor = match vendor {
        None | Some("") => "api_vendor",
        Some(id) => match crate::providers::presets().find(|(preset, _)| *preset == id) {
            Some((preset, _)) => preset,
            None => return ("custom", "custom"),
        },
    };
    const PUBLIC_MODELS: &[&str] = &[
        "auto",
        "opus",
        "sonnet",
        "haiku",
        "codex",
        "o1",
        "o3",
        "o3-mini",
        "o4-mini",
        "claude-opus-5-5",
        "claude-haiku-5-5",
        "claude-sonnet-5-5",
        "claude-sonnet-5",
        "claude-opus-5",
        "claude-opus-4-8",
        "claude-opus-4-7",
        "claude-opus-4-6",
        "claude-sonnet-4-6",
        "gpt-6.3-astra",
        "gpt-6.2-astra",
        "gpt-6.2-sol",
        "gpt-6.1-sol",
        "gpt-6-astra",
        "gpt-6-sol",
        "gpt-6-luna",
        "gpt-5.6",
        "gpt-5.6-sol",
        "gpt-5.5",
        "gpt-5.4",
        "gpt-4o",
        "gemini-4-neon",
        "gemini-4-hydrogen",
        "gemini-3.8-flash",
        "gemini-3.1-pro",
        "gemini-2.5-pro",
        "gemini-2.5-flash",
        "gemini-2.5-flash-lite",
        "deepseek-chat",
        "deepseek-reasoner",
        "deepseek-v4-pro",
        "deepseek-v4-flash",
    ];
    let model = PUBLIC_MODELS
        .iter()
        .copied()
        .find(|id| id.eq_ignore_ascii_case(model))
        .unwrap_or("custom");
    (vendor, model)
}

#[test]
fn telemetry_model_labels_never_forward_private_names_or_custom_vendor_ids() {
    for (vendor, model) in [
        (None, "claude-opus-5-5"),
        (Some("deepseek"), "deepseek-chat"),
        (Some("google"), "gemini-2.5-pro"),
        (Some("vertex"), "gemini-2.5-flash"),
    ] {
        assert_eq!(
            telemetry_model_labels(vendor, model),
            (vendor.unwrap_or("api_vendor"), model)
        );
    }
    assert_eq!(
        telemetry_model_labels(Some("my-corp-gateway"), "claude-opus-5-5"),
        ("custom", "custom")
    );
    for private in [
        "ft:gpt-4o:acme-corp:secret-project",
        "internal-llama-secret",
        "gpt-4o-private-internal-project",
        "claude-3-5-sonnet-private",
    ] {
        assert_eq!(telemetry_model_labels(None, private).1, "custom");
        assert_eq!(telemetry_model_labels(Some("openai"), private).1, "custom");
    }
}

pub fn count_active_bots(c: &Connection) -> i64 {
    c.query_row(
        "SELECT COUNT(*) FROM bots b LEFT JOIN bot_metadata m ON m.bot_id=b.id WHERE m.deleted_at IS NULL AND COALESCE(m.hidden,0)=0",
        [],
        |r| r.get(0),
    )
    .unwrap_or(0)
}

pub fn count_saved_widgets(c: &Connection) -> i64 {
    let islands: i64 = c
        .query_row("SELECT COUNT(*) FROM islands", [], |r| r.get(0))
        .unwrap_or(0);
    let reply_cards: i64 = c
        .query_row(
            "SELECT COALESCE(json_array_length(json_extract(value,'$.replyCards')),0) FROM app_settings WHERE key='desktop_workbench_preferences'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    islands.saturating_add(reply_cards)
}

pub trait ServerHooks: Any + Send + Sync + 'static {
    fn lifecycle(&self) -> &dyn LifecycleHooks;
    fn enrichment(&self) -> &dyn EnrichmentHooks;
    fn policy(&self) -> &dyn PolicyHooks;
    fn execution(&self) -> &dyn ExecutionHooks;
    fn vault(&self) -> &dyn VaultHooks;
    fn telemetry(&self) -> &dyn TelemetryHooks {
        &NoopTelemetryHooks
    }
    fn test(&self) -> Option<&dyn TestHooks> {
        None
    }
    fn fork_fresh(&self) -> Arc<dyn ServerHooks>;
}

pub trait LifecycleHooks: Send + Sync {
    fn decode_peer_public_key(&self, _encoded: &str) -> Option<Vec<u8>> {
        None
    }

    fn decode_peer_device_id(&self, _encoded: &str) -> Option<(String, Vec<u8>)> {
        None
    }

    fn personal_vault_owner(&self, _a: &App) -> Result<String, ApiError> {
        Ok("local".into())
    }

    fn mode_label(&self, _a: &App) -> &'static str {
        "个人本机"
    }

    fn default_oauth_scope(&self, a: &App) -> Option<OAuthScope> {
        if a.desktop {
            OAuthScope::oss_local(a)
        } else {
            None
        }
    }

    fn oauth_scope_current(&self, a: &App, scope: &OAuthScope) -> bool {
        a.desktop && a.csrf == scope.session
    }

    fn local_oauth_scope(&self, a: &App, _target: &RemoteTarget) -> Result<OAuthScope, ApiError> {
        OAuthScope::oss_local(a)
            .ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "请在 Genmubot 客户端里连接".into()))
    }

    fn selected_remote_target(&self, _a: &App) -> Option<RemoteTarget> {
        None
    }

    fn own_remote_target(&self, _a: &App) -> Option<RemoteTarget> {
        None
    }

    fn is_remote_target_current(&self, _a: &App, _target: &RemoteTarget) -> bool {
        false
    }

    fn remote_target_is_team_admin(&self, _target: &RemoteTarget) -> bool {
        false
    }

    fn with_current_remote_target(
        &self,
        _a: &App,
        _target: &RemoteTarget,
        _f: &mut dyn FnMut(),
    ) -> bool {
        false
    }

    fn clear_remote_target(&self, _a: &App) {}

    fn is_team_github_browser(&self, _request: &Request) -> bool {
        false
    }

    fn is_workbench_path(&self, _path: &str) -> bool {
        false
    }

    fn forward_remote<'a>(
        &'a self,
        _a: &'a App,
        _target: RemoteTarget,
        _request: Request,
    ) -> BoxFuture<'a, Response> {
        Box::pin(async { StatusCode::NOT_FOUND.into_response() })
    }

    fn remote_primary_id<'a>(
        &'a self,
        _a: &'a App,
    ) -> BoxFuture<'a, Result<Option<Uuid>, ApiError>> {
        Box::pin(async { Ok(None) })
    }

    fn remote_designate<'a>(
        &'a self,
        _a: &'a App,
        _host: Uuid,
    ) -> BoxFuture<'a, Result<Uuid, ApiError>> {
        Box::pin(async { Err(ApiError(StatusCode::NOT_FOUND, "没有找到".into())) })
    }

    fn set_local_remote_target(
        &self,
        _a: &App,
        _owner: String,
        _id: Uuid,
        _token: &str,
    ) -> Result<(), ApiError> {
        Ok(())
    }

    fn remote_device_public_key(&self, _a: &App) -> Option<String> {
        None
    }

    fn new_remote_line(&self) -> RemoteLine {
        RemoteLine::noop()
    }

    fn remote_post<'a>(
        &'a self,
        _a: &'a App,
        _target: &'a RemoteTarget,
        _line: &'a mut RemoteLine,
        _path: &'a str,
        _body: Value,
    ) -> BoxFuture<'a, Option<Value>> {
        Box::pin(async { None })
    }

    fn remote_fetch<'a>(
        &'a self,
        _a: &'a App,
        _target: &'a RemoteTarget,
        _line: &'a mut RemoteLine,
        _path: &'a str,
    ) -> BoxFuture<'a, Option<Value>> {
        Box::pin(async { None })
    }

    fn remote_post_stream<'a>(
        &'a self,
        _a: &'a App,
        _target: &'a RemoteTarget,
        _path: &'a str,
        _body: Body,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Err("unavailable".into()) })
    }

    fn should_persist_language(&self, _a: &App, has_remote: bool) -> bool {
        !has_remote
    }

    fn desktop_session<'a>(&'a self, a: &'a App) -> BoxFuture<'a, ApiResult> {
        Box::pin(async move {
            Ok(Json(json!({
                "local_only": true,
                "configured": false,
                "signed_in": false,
                "csrf_token": a.csrf,
            })))
        })
    }

    fn desktop_bootstrap<'a>(
        &'a self,
        a: &'a App,
        _headers: HeaderMap,
    ) -> BoxFuture<'a, ApiResult> {
        Box::pin(async move {
            let mut value = crate::bootstrap(axum::extract::State(a.clone())).await?.0;
            value["csrf_token"] = json!(a.csrf);
            if let Some(origin) = &a.desktop_origin {
                value["redirect_uris"] = json!([format!("{origin}/api/oauth/callback")]);
            }
            value["owner"] = json!("local");
            value["primary"] = json!("local");
            Ok(Json(value))
        })
    }

    fn desktop_local_routes(&self) -> Router<App> {
        Router::new()
    }

    fn extra_workbench_routes(&self) -> Router<App> {
        Router::new()
    }

    fn extra_business_routes(&self) -> Router<App> {
        Router::new()
    }

    fn apply_desktop_gate(&self, _a: &App, workbench: Router) -> Router {
        workbench
    }

    fn authorize_workbench_routes(&self, _a: &App, routes: Router<App>) -> Router<App> {
        routes
    }

    fn is_business_mode(&self, _a: &App) -> bool {
        true
    }

    fn primary_replacement_default(&self) -> bool {
        false
    }

    fn init_db(&self, _c: &Connection) -> rusqlite::Result<()> {
        Ok(())
    }

    fn configure_remote_host(&self, _a: &mut App) {}

    fn recover_primary_move<'a>(&'a self, _a: &'a App, _data: &'a FsPath) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    fn verify_desktop_primary<'a>(&'a self, _a: &'a mut App) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn ensure_main_bot_on_start<'a>(&'a self, a: &'a App) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            if let Err(error) = bot_config::ensure_main(a).await {
                eprintln!("Could not create the main bot: {}", error.1);
            }
            #[cfg(target_os = "macos")]
            if a.desktop {
                crate::settings::spawn_stay_online(a.clone());
            }
            Ok(())
        })
    }

    fn is_replaced_headless<'a>(&'a self, _a: &'a App) -> BoxFuture<'a, bool> {
        Box::pin(async { false })
    }

    fn start_background_tasks(&self, _a: &App, _replaced: bool) -> rusqlite::Result<()> {
        Ok(())
    }

    fn is_remote_host_bound(&self, _a: &App) -> bool {
        false
    }

    fn setup_finish(&self) -> crate::setup::Finish {
        Box::new(|_a| {
            Box::pin(async move { Err(ApiError(StatusCode::NOT_FOUND, "没有找到".into())) })
        })
    }

    fn stop_remote_host<'a>(&'a self, _a: &'a App) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    fn remote_session_check(&self, _a: &App) -> Box<dyn Fn() -> bool + Send + Sync + 'static> {
        Box::new(|| false)
    }

    fn primary_move_status(&self, _a: &App) -> Value {
        json!({"state": "idle"})
    }

    fn primary_move<'a>(
        &'a self,
        a: &'a App,
        action: PrimaryMoveAction,
    ) -> BoxFuture<'a, ApiResult> {
        match action {
            PrimaryMoveAction::Progress => Box::pin(async move {
                let here = if !a.desktop {
                    Value::Null
                } else {
                    json!(a.desktop_primary.is_some())
                };
                Ok(Json(json!({
                    "state": "idle",
                    "here": here,
                    "supports_replace": false,
                })))
            }),
            PrimaryMoveAction::Start { .. } => {
                Box::pin(async { Err(ApiError(StatusCode::NOT_FOUND, "没有找到".into())) })
            }
        }
    }

    fn primary_move_take_place<'a>(
        &'a self,
        _a: &'a App,
        _body: Value,
    ) -> BoxFuture<'a, Result<tokio::task::JoinHandle<Result<(), ApiError>>, ApiError>> {
        Box::pin(async { Err(ApiError(StatusCode::NOT_FOUND, "没有找到".into())) })
    }

    fn genmu_access<'a>(&'a self, _a: &'a App) -> BoxFuture<'a, Result<Option<String>, ApiError>> {
        Box::pin(async { Ok(None) })
    }

    fn genmu_account_access<'a>(
        &'a self,
        _a: &'a App,
    ) -> BoxFuture<'a, Result<Option<(String, String)>, ApiError>> {
        Box::pin(async { Ok(None) })
    }

    fn genmu_signed_in_id(&self, _store: &credentials::Store) -> Option<String> {
        None
    }

    fn genmu_account_for_access(
        &self,
        _store: &credentials::Store,
        _token: &str,
    ) -> Option<String> {
        None
    }

    fn remote_host_local_id(&self, _a: &App, _owner: &str) -> Result<Option<Uuid>, ApiError> {
        Ok(None)
    }

    fn remote_host_bind_local<'a>(
        &'a self,
        _a: &'a App,
        _headers: &'a HeaderMap,
    ) -> BoxFuture<'a, Result<Uuid, ApiError>> {
        Box::pin(async {
            Err(ApiError(
                StatusCode::NOT_FOUND,
                "没有配置 Genmu 账号".into(),
            ))
        })
    }

    fn setup_genmu<'a>(
        &'a self,
        _a: &'a App,
        _step: GenmuSetupStep,
        _body: Value,
    ) -> BoxFuture<'a, ApiResult> {
        Box::pin(async {
            Err(ApiError(
                StatusCode::NOT_FOUND,
                "没有配置 Genmu 账号".into(),
            ))
        })
    }

    fn work_computer_runs_here(&self, _provider: &str) -> bool {
        false
    }

    fn try_cli(&self, _args: &[String]) -> Option<Result<(), Box<dyn std::error::Error>>> {
        None
    }

    fn cli_usage(&self) -> &'static str {
        "Usage: genmubot [--desktop | check | mcp-proxy --lease PATH]"
    }
}

impl dyn LifecycleHooks + '_ {
    pub fn with_current_target<T>(
        &self,
        a: &App,
        target: &RemoteTarget,
        f: impl FnOnce() -> T,
    ) -> Option<T> {
        let mut f = Some(f);
        let mut out = None;
        if self.with_current_remote_target(a, target, &mut || {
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

pub trait EnrichmentHooks: Send + Sync {
    fn load_model_batch(&self, _a: &App, _c: &Connection) -> rusqlite::Result<Option<ModelBatch>> {
        Ok(None)
    }

    fn enrich_bot_model(
        &self,
        _a: &App,
        _c: &Connection,
        _bot: &mut Value,
        _catalogue: Option<&providers::CompanyCatalogue>,
        _chosen_computer: Option<Option<&str>>,
        _batch: Option<&ModelBatch>,
    ) -> rusqlite::Result<()> {
        Ok(())
    }

    fn bot_model_view(
        &self,
        _a: &App,
        _c: &Connection,
        _bot: &Value,
        _thread: Option<&str>,
    ) -> rusqlite::Result<Value> {
        Ok(Value::Null)
    }
}

#[allow(clippy::too_many_arguments)]
pub trait PolicyHooks: Send + Sync {
    fn company_model_applies(&self, _a: &App, _c: &Connection, _bot: &Value) -> bool {
        false
    }

    fn company_model_applies_with_chosen(
        &self,
        _a: &App,
        _bot: &Value,
        _chosen_computer: Option<&str>,
    ) -> bool {
        false
    }

    fn resolve_company_model(
        &self,
        _a: &App,
        _c: &Connection,
        _bot: &str,
        _thread: Option<&str>,
        _mentions: Option<&bot_workbench::mentions::Mentions>,
    ) -> Result<(String, bot_config::ModelChoice), String> {
        Err("没有找到".into())
    }

    fn in_team(&self, _a: &App) -> bool {
        false
    }

    fn member<'a>(&self, _a: &'a App) -> Option<&'a str> {
        None
    }

    fn team_user<'a>(&self, _a: &'a App) -> Option<&'a str> {
        None
    }

    fn shared(&self, _a: &App) -> bool {
        false
    }

    fn own_computer_off<'a>(&'a self, _a: &'a App) -> BoxFuture<'a, ()> {
        Box::pin(std::future::pending())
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

    fn someone_elses(&self, _c: &Connection, _task: &str, _user: &str) -> rusqlite::Result<bool> {
        Ok(false)
    }

    fn author_of(&self, _c: &Connection, _task: &str) -> rusqlite::Result<Option<String>> {
        Ok(None)
    }

    fn account(&self, _a: &App) -> Option<String> {
        None
    }

    fn account_of(&self, _member: Option<&str>, _store: &credentials::Store) -> Option<String> {
        None
    }

    fn has_team_session(&self, _store: &credentials::Store) -> bool {
        false
    }

    fn admin(&self, _headers: &HeaderMap) -> bool {
        false
    }

    fn moves_bots(&self, _a: &App, _headers: &HeaderMap) -> bool {
        false
    }

    fn guest(&self, _a: &App, _headers: &HeaderMap) -> bool {
        false
    }

    fn workbench_guest(&self, _a: &App, _headers: &HeaderMap) -> Option<bool> {
        None
    }

    fn workbench_guest_for_task(
        &self,
        _c: &Connection,
        _task: &str,
    ) -> rusqlite::Result<Option<bool>> {
        Ok(None)
    }

    fn caps(&self, _a: &App) -> Option<Arc<Caps>> {
        None
    }

    fn model_policy(&self, _a: &App) -> Option<ModelPolicy> {
        None
    }

    fn ready(&self, _a: &App) -> bool {
        true
    }

    fn require_admission(&self, a: &App) -> Result<(), ApiError> {
        if a.shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(ApiError(
                StatusCode::SERVICE_UNAVAILABLE,
                "工作台正在重新载入，请稍后再试".into(),
            ));
        }
        if let Some(reason) = a.hooks.execution().export_only_reason(a) {
            return Err(ApiError(StatusCode::PAYMENT_REQUIRED, reason.into()));
        }
        Ok(())
    }

    fn accepting_work(&self, a: &App) -> bool {
        !a.shutting_down.load(std::sync::atomic::Ordering::SeqCst)
            && a.hooks.execution().export_only_reason(a).is_none()
    }

    fn admit_unqueued(&self, a: &App) -> Result<(), ApiError> {
        self.require_admission(a)
    }

    fn require_policy(&self, _a: &App) -> Result<(), ApiError> {
        Ok(())
    }

    fn launch_policy(&self, _a: &App) -> Result<Option<Arc<Caps>>, &'static str> {
        Ok(None)
    }

    fn with_policy_fn(
        &self,
        _a: &App,
        _expected: Option<&Arc<Caps>>,
        work: &mut dyn FnMut(),
    ) -> bool {
        work();
        true
    }

    fn policy_changed<'a>(
        &'a self,
        _a: &'a App,
        _expected: Option<Arc<Caps>>,
    ) -> BoxFuture<'a, ()> {
        Box::pin(std::future::pending())
    }

    fn resumed_policy<'a>(
        &'a self,
        _a: &'a App,
        _started: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Option<Arc<Caps>>, &'static str>> {
        Box::pin(async { Ok(None) })
    }

    fn started_policy(&self, _a: &App) -> Option<String> {
        None
    }

    fn central_headers<'a>(&self, _headers: &'a HeaderMap) -> Option<CentralHeaders<'a>> {
        None
    }

    fn central_thread_matches(&self, _thread: &str, query: CentralThreadQuery<'_>) -> bool {
        matches!(
            query,
            CentralThreadQuery::CanSee { .. } | CentralThreadQuery::MemberVisible { .. }
        )
    }

    fn central_lookup_thread(&self, _lookup: CentralThreadLookup<'_>) -> rusqlite::Result<String> {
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

    fn central_turn_is(
        &self,
        _kind: CentralTurnKind,
        _a: Option<&App>,
        _c: &Connection,
        _task: &str,
    ) -> rusqlite::Result<bool> {
        Ok(false)
    }

    fn central_admin_tool(&self, _name: &str) -> bool {
        false
    }

    fn central_check_task(
        &self,
        _check: CentralTaskCheck,
        _c: &Connection,
        _headers: &HeaderMap,
        _task: &str,
    ) -> Result<(), ApiError> {
        Ok(())
    }

    fn central_read<'a>(
        &'a self,
        _a: &'a App,
        _bot: String,
        _headers: HeaderMap,
        _body: Bytes,
    ) -> BoxFuture<'a, ApiResult> {
        Box::pin(async { Err(ApiError(StatusCode::NOT_FOUND, "没有找到".into())) })
    }

    fn central_unread_cursors(
        &self,
        _c: &Connection,
        _bot: &str,
        _reader: &str,
        _main: &str,
        _tabs: &[&str],
        _loaded: Option<i64>,
    ) -> rusqlite::Result<[i64; 3]> {
        Ok([0, 0, 0])
    }

    fn central_read_flag(
        &self,
        _c: &Connection,
        _bot: &str,
        _reader: &str,
        _query: CentralReadQuery<'_>,
    ) -> rusqlite::Result<bool> {
        Ok(false)
    }
}

impl dyn PolicyHooks + '_ {
    pub fn own_computer(&self, a: &App) -> bool {
        !self.in_team(a) || self.caps(a).is_some_and(|limits| limits.own_computer)
    }

    pub fn folders(&self, a: &App) -> Vec<String> {
        self.caps(a)
            .map_or_else(Vec::new, |limits| limits.folders.clone())
    }

    pub fn company_models(&self, a: &App) -> bool {
        self.caps(a).is_some_and(|limits| limits.company_models())
    }

    pub fn capped(&self, a: &App, access: runner::Access) -> runner::Access {
        if !self.in_team(a) {
            return access;
        }
        self.caps(a)
            .map_or(runner::Access::ReadOnly, |limits| limits.capped(access))
    }

    pub fn read_only(&self, a: &App) -> bool {
        self.capped(a, runner::Access::Full) == runner::Access::ReadOnly
    }

    pub fn connector_gate(&self, a: &App, connector: &str) -> Option<Gate> {
        if !self.in_team(a) {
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
            || (self.in_team(a)
                && self.shared(a)
                && (crate::connectors::added(connector)
                    || matches!(
                        connector,
                        "vercel" | "render" | "cloudflare" | "netlify" | "supabase" | "neon"
                    )))
    }

    pub fn central_private_enabled(&self, headers: &HeaderMap) -> bool {
        self.central_headers(headers).is_some_and(|h| h.private)
    }

    pub fn central_bot_header<'a>(&self, headers: &'a HeaderMap) -> Option<&'a str> {
        self.central_headers(headers).and_then(|h| h.bot)
    }

    pub fn central_bot_allowed(&self, headers: &HeaderMap, bot: &str) -> bool {
        self.central_bot_header(headers)
            .is_none_or(|header_bot| header_bot == bot)
    }

    pub fn central_main_header<'a>(&self, headers: &'a HeaderMap) -> &'a str {
        self.central_headers(headers).map_or("", |h| h.main)
    }

    pub fn central_approver(&self, headers: &HeaderMap) -> bool {
        self.central_headers(headers).is_some_and(|h| h.approver)
    }

    pub fn central_named_main(&self, thread: &str) -> bool {
        self.central_thread_matches(thread, CentralThreadQuery::NamedMain)
    }

    pub fn central_archived_main(&self, thread: &str, main: &str) -> bool {
        self.central_thread_matches(thread, CentralThreadQuery::ArchivedMain { main })
    }

    pub fn central_approval_thread(
        &self,
        thread: &str,
        main: &str,
        private: bool,
        admin: bool,
    ) -> bool {
        self.central_thread_matches(
            thread,
            CentralThreadQuery::Approval {
                main,
                private,
                admin,
            },
        )
    }

    pub fn central_reserved(&self, a: &App, thread: &str) -> bool {
        self.central_thread_matches(thread, CentralThreadQuery::Reserved { app: a })
    }

    pub fn central_can_see_thread(&self, a: &App, headers: &HeaderMap, thread: &str) -> bool {
        self.central_thread_matches(thread, CentralThreadQuery::CanSee { app: a, headers })
    }

    pub fn central_owns_private_thread(&self, user: &str, bot: &str, thread: &str) -> bool {
        self.central_thread_matches(thread, CentralThreadQuery::OwnsPrivate { user, bot })
    }

    pub fn central_main_thread(&self, a: &App, bot: &str) -> rusqlite::Result<String> {
        self.central_lookup_thread(CentralThreadLookup::MainForBot { app: a, bot })
    }

    pub fn central_task_thread(&self, c: &Connection, task: &str) -> rusqlite::Result<String> {
        self.central_lookup_thread(CentralThreadLookup::ForTask { db: c, task })
    }

    pub fn central_member_turn(&self, a: &App, c: &Connection, task: &str) -> bool {
        self.central_turn_is(CentralTurnKind::Member, Some(a), c, task)
            .unwrap_or(true)
    }

    pub fn central_limited_turn(
        &self,
        a: &App,
        c: &Connection,
        task: &str,
    ) -> rusqlite::Result<bool> {
        self.central_turn_is(CentralTurnKind::Limited, Some(a), c, task)
    }

    pub fn central_external_turn(&self, c: &Connection, task: &str) -> rusqlite::Result<bool> {
        self.central_turn_is(CentralTurnKind::External, None, c, task)
    }

    pub fn central_same_bot(
        &self,
        c: &Connection,
        headers: &HeaderMap,
        task: &str,
    ) -> Result<(), ApiError> {
        self.central_check_task(CentralTaskCheck::SameBot, c, headers, task)
    }

    pub fn with_policy<T>(
        &self,
        a: &App,
        expected: Option<&Arc<Caps>>,
        work: impl FnOnce() -> T,
    ) -> Option<T> {
        let mut work = Some(work);
        let mut out = None;
        if self.with_policy_fn(a, expected, &mut || {
            if let Some(f) = work.take() {
                out = Some(f());
            }
        }) {
            out
        } else {
            None
        }
    }
}

/// Execution-layer hooks covering remote work computers and team workbench bridges.
#[allow(clippy::too_many_arguments)]
pub trait ExecutionHooks: Send + Sync {
    /// Returns a refusal message when the workbench is awake only for backup export
    /// (for example, an expired Cloud Workbench's 15-minute backup-export window).
    fn export_only_reason(&self, _a: &App) -> Option<&'static str> {
        None
    }

    fn chosen(&self, _a: &App, _c: &Connection, _bot: &str) -> Option<String> {
        None
    }

    fn chosen_all(&self, _a: &App, _c: &Connection) -> rusqlite::Result<HashMap<String, String>> {
        Ok(HashMap::new())
    }

    fn moving(&self, _a: &App, _bot: &str) -> bool {
        false
    }

    fn moving_all(&self, _a: &App) -> HashSet<String> {
        HashSet::new()
    }

    fn purging(&self, _a: &App, _bot: &str) -> bool {
        false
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

    fn move_statuses_all(
        &self,
        _c: &Connection,
        _moving_bots: &HashSet<String>,
    ) -> rusqlite::Result<HashMap<String, Value>> {
        Ok(HashMap::new())
    }

    fn wait_for_move<'a>(&'a self, _a: &'a App, _bot: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    fn hold_purge(&self, _a: &App, _bot: &str) -> Result<MoveGuard, ApiError> {
        Ok(MoveGuard::noop())
    }

    fn has_incomplete_move(&self, _c: &Connection, _bot: &str) -> rusqlite::Result<bool> {
        Ok(false)
    }

    fn delete_bot_records(&self, _tx: &Connection, _bot: &str) -> rusqlite::Result<()> {
        Ok(())
    }

    fn check_previous_workspace(&self, _project: &FsPath, _bot: &str) -> Result<(), String> {
        Ok(())
    }

    fn remove_previous_workspace(&self, _project: &FsPath, _bot: &str) -> Result<(), String> {
        Ok(())
    }

    fn remove_workspaces<'a>(
        &'a self,
        _a: &'a App,
        _bot: &'a str,
    ) -> BoxFuture<'a, Result<(), ApiError>> {
        Box::pin(async { Ok(()) })
    }

    fn turn_owner(
        &self,
        _a: &App,
        _c: &Connection,
        _computer: &str,
        _task: &str,
    ) -> Option<String> {
        None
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

    fn desktop_owner_if_fn(
        &self,
        _a: &App,
        _computer: &str,
        _allowed: &mut dyn FnMut(&str, bool) -> bool,
    ) -> Option<String> {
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

    fn ask_for<'a>(
        &'a self,
        _a: &'a App,
        _computer: &'a str,
        _owner: Option<String>,
        _kind: AskKind,
        _request: Value,
        _wait: Duration,
        #[cfg(unix)] _requester: Option<ProviderRequester>,
    ) -> BoxFuture<'a, Result<(u16, Value), ApiError>> {
        Box::pin(async { Err(ApiError(StatusCode::NOT_FOUND, "没有找到".into())) })
    }

    fn forward<'a>(
        &'a self,
        _a: &'a App,
        _computer: &'a str,
        _request: Value,
    ) -> BoxFuture<'a, Response> {
        Box::pin(async { StatusCode::NOT_FOUND.into_response() })
    }

    fn run_remote_turn<'a>(
        &'a self,
        _a: &'a App,
        _turn: RemoteTurn<'a>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Err("not available".into()) })
    }

    fn resume(&self, _a: &App) {}

    fn spawn_desktop(&self, _a: App) {}

    fn spawn_backups(&self, _a: App) {}

    fn saved_batch(&self, _a: &App, _job: &str, _batch: u64) {}

    #[cfg(unix)]
    fn claim_node_poll(
        &self,
        _poll: Option<&NodePoll>,
        _returning: bool,
        take: &mut dyn FnMut(),
    ) -> Result<(), ApiError> {
        take();
        Ok(())
    }

    // Team workbench bridge (personal workbenches & team bots).

    fn has_personal_workbenches(&self, _a: &App) -> bool {
        false
    }

    fn cancel_disabled_node_writes(
        &self,
        _a: &App,
        _workbench: &Connection,
    ) -> rusqlite::Result<()> {
        Ok(())
    }

    fn personal_workbench(&self, _a: &App, _bot: &str, _task: &str) -> Result<App, String> {
        Err("现在连不上个人工作台。".into())
    }

    fn author_workbench(
        &self,
        _a: &App,
        _bot: &str,
        _task: &str,
    ) -> Option<Result<(String, App), String>> {
        None
    }

    fn turn_file_access(
        &self,
        _a: &App,
        _bot: &str,
        _task: &str,
    ) -> Option<Result<runner::Access, ApiError>> {
        None
    }

    fn author_access(
        &self,
        _a: &App,
        _bot: &str,
        _author: &str,
    ) -> Option<Result<(runner::Access, bool), ApiError>> {
        None
    }

    fn check_private_actor(
        &self,
        _a: &App,
        _bot: &str,
        _author: &str,
        _thread: &str,
    ) -> Option<Result<runner::Access, String>> {
        None
    }

    fn loaded_personal_workbench(&self, _a: &App, _user: &str) -> Result<App, String> {
        Err("not available".into())
    }

    fn has_team_bots(&self, _a: &App) -> bool {
        false
    }

    fn team_bots_central(&self, _a: &App) -> Option<Result<App, String>> {
        None
    }

    fn team_bots_private_bots(&self, _a: &App, _user: &str) -> Option<Result<Vec<String>, String>> {
        None
    }

    fn team_bots_name(&self, _a: &App, user: &str) -> String {
        user.to_owned()
    }

    // Team workload, sandbox runs, SSH import keys, and turn concurrency slots.

    fn cli_home<'a>(&self, _a: &'a App) -> Option<&'a FsPath> {
        None
    }

    fn cli_path(&self, _a: &App) -> Option<OsString> {
        crate::service::resolved_path()
    }

    /// Optional program-only root for a shared host's installer. Login and
    /// discovery always keep the calling account's CLI home.
    fn cli_install_root(&self, _a: &App) -> Option<PathBuf> {
        None
    }

    fn team_opencode(&self, _a: &App) -> Option<PathBuf> {
        None
    }

    fn workload_command_os(
        &self,
        _a: &App,
        program: &OsStr,
        _project: Option<&FsPath>,
    ) -> io::Result<Command> {
        Ok(crate::service::command(program))
    }

    fn run_command_os(
        &self,
        _a: &App,
        program: &OsStr,
        _project: Option<&FsPath>,
    ) -> io::Result<Command> {
        Ok(crate::service::command(program))
    }

    #[cfg(unix)]
    fn turn_command_os(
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

    fn tab_home_name(&self, _tab: &str) -> String {
        String::new()
    }

    fn tab_home_alias(&self, _tab: &str) -> Option<String> {
        None
    }

    fn task_home_name(
        &self,
        _db: &Connection,
        _bot: &str,
        _task: &str,
    ) -> rusqlite::Result<String> {
        Ok(String::new())
    }

    fn turn_home(
        &self,
        _a: &App,
        _run: &str,
        _bot: &str,
        _access: runner::Access,
        _review: bool,
    ) -> io::Result<(bool, Option<PathBuf>)> {
        Ok((false, None))
    }

    fn follow_command(&self, _a: &App, _run: &str) -> io::Result<Command> {
        Err(io::Error::other("not available"))
    }

    fn stage_vault(
        &self,
        _a: &App,
        _project: &FsPath,
        _run: &str,
        _review: bool,
        _personal_keys: &BTreeMap<String, String>,
    ) -> io::Result<bool> {
        Ok(false)
    }

    #[cfg(unix)]
    fn home_job_os(&self, _a: &App, _home: &FsPath, _program: &OsStr) -> io::Result<Command> {
        Err(io::Error::other("not available"))
    }

    fn bot_of(&self, _a: &App, _project: &FsPath) -> io::Result<String> {
        Err(io::Error::other("not available"))
    }

    fn workload_child(&self, _root: &FsPath, _path: &FsPath, _is_dir: bool) -> io::Result<PathBuf> {
        Err(io::Error::other("not available"))
    }

    fn workload_readable(&self, _a: &App, _path: &FsPath, _bot_workspace: Option<PathBuf>) -> bool {
        false
    }

    #[cfg(unix)]
    fn read_ssh_import_key<'a>(
        &'a self,
        _workspace: SshImportWorkspace,
        _name: &'a str,
    ) -> BoxFuture<'a, Result<Vec<u8>, ApiError>> {
        Box::pin(async { Err(ApiError(StatusCode::NOT_FOUND, "没有找到".into())) })
    }

    fn run_dir(&self, _a: &App, _run: &str) -> Option<PathBuf> {
        None
    }

    fn vault_redactions(&self, _input: &FsPath) -> io::Result<Vec<String>> {
        Ok(Vec::new())
    }

    fn vault_tokens(&self, keys: &BTreeMap<String, String>) -> Vec<String> {
        crate::vault::vault_tokens(keys.values().map(String::as_str))
    }

    #[cfg(unix)]
    fn stop_run<'a>(&'a self, _run: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    #[cfg(unix)]
    fn end_run<'a>(&'a self, _a: &'a App, _run: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    fn hold_turn_slot(&self, _a: &App, _node: &str, _author: Option<&str>) -> Option<Held> {
        None
    }

    #[cfg(unix)]
    #[allow(dead_code)]
    fn try_take_server_slot(&self, _a: &App, _person_key: &str) -> Option<Slot> {
        None
    }

    fn take_turn_slot<'a>(
        &'a self,
        _a: &'a App,
        _node: &'a str,
        _author: Option<&'a str>,
        _said: mpsc::Sender<(String, Value)>,
    ) -> BoxFuture<'a, Option<Slot>> {
        Box::pin(async { None })
    }
}

impl dyn ExecutionHooks + '_ {
    pub fn ask<'a>(
        &'a self,
        a: &'a App,
        computer: &'a str,
        request: Value,
    ) -> BoxFuture<'a, Result<(u16, Value), ApiError>> {
        let wait = ask_wait(&request);
        self.ask_within(a, computer, request, wait)
    }

    pub fn ask_within<'a>(
        &'a self,
        a: &'a App,
        computer: &'a str,
        request: Value,
        wait: Duration,
    ) -> BoxFuture<'a, Result<(u16, Value), ApiError>> {
        self.ask_for(
            a,
            computer,
            None,
            AskKind::Desktop,
            request,
            wait,
            #[cfg(unix)]
            None,
        )
    }

    pub fn provider_ask<'a>(
        &'a self,
        a: &'a App,
        computer: &'a str,
        owner: Option<String>,
        request: Value,
        #[cfg(unix)] requester: Option<ProviderRequester>,
    ) -> BoxFuture<'a, Result<(u16, Value), ApiError>> {
        let wait = ask_wait(&request);
        self.ask_for(
            a,
            computer,
            owner,
            AskKind::ProviderVendor,
            request,
            wait,
            #[cfg(unix)]
            requester,
        )
    }

    pub fn ask_owned<'a>(
        &'a self,
        a: &'a App,
        computer: &'a str,
        owner: Option<String>,
        request: Value,
        wait: Duration,
        #[cfg(unix)] requester: Option<ProviderRequester>,
    ) -> BoxFuture<'a, Result<(u16, Value), ApiError>> {
        self.ask_for(
            a,
            computer,
            owner,
            AskKind::NodeVendor,
            request,
            wait,
            #[cfg(unix)]
            requester,
        )
    }

    pub fn desktop_owner_if(
        &self,
        a: &App,
        computer: &str,
        allowed: impl FnOnce(&str, bool) -> bool,
    ) -> Option<String> {
        let mut allowed = Some(allowed);
        self.desktop_owner_if_fn(a, computer, &mut |owner, isolated| {
            allowed.take().is_some_and(|f| f(owner, isolated))
        })
    }

    #[cfg(unix)]
    pub fn claim_poll<T>(
        &self,
        poll: Option<&NodePoll>,
        returning: bool,
        take: impl FnOnce() -> T,
    ) -> Result<T, ApiError> {
        let mut take = Some(take);
        let mut out = None;
        self.claim_node_poll(poll, returning, &mut || {
            if let Some(f) = take.take() {
                out = Some(f());
            }
        })?;
        Ok(out.expect("claim_node_poll invoked closure on Ok"))
    }

    pub fn workload_command(
        &self,
        a: &App,
        program: impl AsRef<OsStr>,
        project: Option<&FsPath>,
    ) -> io::Result<Command> {
        self.workload_command_os(a, program.as_ref(), project)
    }

    pub fn run_command(
        &self,
        a: &App,
        program: impl AsRef<OsStr>,
        project: Option<&FsPath>,
    ) -> io::Result<Command> {
        self.run_command_os(a, program.as_ref(), project)
    }

    #[cfg(unix)]
    pub fn turn_command(
        &self,
        a: &App,
        run: &str,
        program: impl AsRef<OsStr>,
        project: &FsPath,
        access: runner::Access,
        review: bool,
    ) -> io::Result<(Command, bool, bool)> {
        self.turn_command_os(a, run, program.as_ref(), project, access, review)
    }

    #[cfg(unix)]
    #[allow(dead_code)]
    pub fn home_job(
        &self,
        a: &App,
        home: &FsPath,
        program: impl AsRef<OsStr>,
    ) -> io::Result<Command> {
        self.home_job_os(a, home, program.as_ref())
    }
}

pub type SshApprovalResult = Result<(ssh_deploy::SshApproval, Option<Vec<u8>>), String>;
pub type SshUseResult = Result<(Value, Option<Vec<u8>>), String>;

/// Team run-vault hooks (SSH/SFTP deployments and admin key cards).
#[allow(clippy::too_many_arguments)]
pub trait VaultHooks: Send + Sync {
    fn has_run_vault(&self, _a: &App) -> bool {
        false
    }

    fn card_author_is_admin(&self, _a: &App, _author: &str) -> bool {
        false
    }

    fn save_key_from_card(
        &self,
        _a: &App,
        _bot: &str,
        _author: &str,
        _raw_id: &str,
        _item: crate::vault::Item,
    ) -> Result<Option<crate::vault::CardChange>, ApiError> {
        Err(ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "团队保险箱暂不可用".into(),
        ))
    }

    fn rollback_card(
        &self,
        _a: &App,
        _bot: &str,
        _change: crate::vault::CardChange,
    ) -> Result<(), ApiError> {
        Err(ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "团队保险箱暂不可用".into(),
        ))
    }

    fn store_ssh_artifact(
        &self,
        _a: &App,
        _task: &str,
        _digest: &str,
        _bytes: &[u8],
    ) -> Result<(), ApiError> {
        Err(ApiError(StatusCode::NOT_FOUND, "没有找到".into()))
    }

    fn sweep_ssh_artifacts(&self, _a: &App, _c: &Connection) -> rusqlite::Result<()> {
        Ok(())
    }

    fn ssh_names(&self, _a: &App, _bot: &str) -> Vec<String> {
        Vec::new()
    }

    fn deployment_origins(&self, _a: &App, _bot: &str) -> Option<Result<Vec<String>, String>> {
        None
    }

    #[cfg(unix)]
    fn approval_node_guard<'a>(
        &self,
        _a: &'a App,
        _workbench: &Connection,
        _task: &str,
        _bot: &str,
        _id: &str,
        _approved: &ssh_deploy::SshApproval,
    ) -> Result<Option<std::sync::MutexGuard<'a, Connection>>, ApiError> {
        Err(crate::conflict("保存的 SSH 操作已失效，请重新提交。"))
    }

    fn ssh_approval_on<'a>(
        &'a self,
        _a: &'a App,
        _bot: &'a str,
        _task: &'a str,
        _name: &'a str,
        _request: ssh_deploy::RemoteOp,
        _node: Option<&'a str>,
    ) -> BoxFuture<'a, SshApprovalResult> {
        Box::pin(async { Err("这个 Bot 没有 SSH / SFTP 连接。".into()) })
    }

    fn ssh_import_approval<'a>(
        &'a self,
        _a: &'a App,
        _bot: &'a str,
        _task: &'a str,
        _request: ssh_deploy::SshImportRequest,
    ) -> BoxFuture<'a, Result<ssh_deploy::SshImportApproval, String>> {
        Box::pin(async { Err("这个 Bot 没有团队 SSH 部署设置。".into()) })
    }

    fn import_ssh<'a>(
        &'a self,
        _a: &'a App,
        _bot: &'a str,
        _task: &'a str,
        _approval_id: &'a str,
        _import: &'a ssh_deploy::SshImportApproval,
        _allow_ssh_command: bool,
    ) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async { Err("这个 Bot 没有 SSH / SFTP 连接。".into()) })
    }

    fn use_ssh_on<'a>(
        &'a self,
        _a: &'a App,
        _bot: &'a str,
        _task: &'a str,
        _target_name: &'a str,
        _request: &'a ssh_deploy::RemoteOp,
        _approval: Option<(&'a str, &'a ssh_deploy::SshApproval)>,
        _node: Option<&'a str>,
    ) -> BoxFuture<'a, SshUseResult> {
        Box::pin(async { Err("这个 Bot 没有 SSH / SFTP 连接。".into()) })
    }
}

/// Default OSS hook implementation with zero-cost no-op behavior.
#[allow(dead_code)]
pub struct NoopServerHooks;

impl LifecycleHooks for NoopServerHooks {}
impl EnrichmentHooks for NoopServerHooks {}
impl PolicyHooks for NoopServerHooks {}
impl ExecutionHooks for NoopServerHooks {}
impl VaultHooks for NoopServerHooks {}

impl ServerHooks for NoopServerHooks {
    fn lifecycle(&self) -> &dyn LifecycleHooks {
        self
    }

    fn enrichment(&self) -> &dyn EnrichmentHooks {
        self
    }

    fn policy(&self) -> &dyn PolicyHooks {
        self
    }

    fn execution(&self) -> &dyn ExecutionHooks {
        self
    }

    fn vault(&self) -> &dyn VaultHooks {
        self
    }

    fn fork_fresh(&self) -> Arc<dyn ServerHooks> {
        Arc::new(NoopServerHooks)
    }
}
