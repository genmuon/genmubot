//! Runtime extension hooks for `genmubot-rune`.
//!
//! Core client modules delegate edition-specific policy and optional integrations through
//! [`ClientHooks`] (attached to [`State::hooks`]) instead of compile-time edition branches
//! scattered across views, controller, and startup code.

use std::{
    any::Any,
    fmt,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

use genmubot_client_core::{Api, Reply};
use rune::El;
use rune_kit::Kit;
use serde_json::Value;

use crate::model::{Action, State};

/// What a team sign-in link (`genmubot://team?company=...&user=...`) fills in.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TeamLink {
    pub company: String,
    pub user: String,
}

/// Department token usage summary: `(rows: (depth, name, tokens), unassigned_tokens, scanning)`.
pub type DepartmentUsage = (Vec<(usize, String, u64)>, u64, bool);

/// A line rendered inside an extension-formatted approval card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalCardLine {
    pub key: String,
    /// Keep a field's localized name separate from its value for the settings list.
    pub label: Option<String>,
    pub text: String,
    pub danger: bool,
}

impl ApprovalCardLine {
    pub fn new(key: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            label: None,
            text: text.into(),
            danger: false,
        }
    }

    pub fn field(
        key: impl Into<String>,
        label: impl Into<String>,
        value: impl Into<String>,
    ) -> Self {
        Self {
            label: Some(label.into()),
            ..Self::new(key, value)
        }
    }

    pub fn danger(key: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            danger: true,
            ..Self::new(key, text)
        }
    }
}

/// Custom approval card layout and gating returned by [`DecoratorHooks::approval_card`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalCard {
    pub title: String,
    pub detail_key: String,
    pub detail: String,
    pub lines: Vec<ApprovalCardLine>,
    pub ready: bool,
    pub payload_hash: Option<String>,
}

/// Subpage back action: `(button_key, handler)`.
pub type BackAction = (&'static str, fn(&mut State));

/// Opaque extension payload carried by [`Action::Ext`].
///
/// Wrapped in `Arc` so [`Action`] remains `Clone`.
#[derive(Clone)]
pub struct ExtAction {
    pub payload: Arc<dyn Any + Send + Sync>,
    pub mutation: bool,
    pub waits_for_computers: bool,
    pub retires_dictation: bool,
}

impl ExtAction {
    #[allow(dead_code)]
    pub fn new<T: Any + Send + Sync>(value: T) -> Self {
        Self {
            payload: Arc::new(value),
            mutation: false,
            waits_for_computers: false,
            retires_dictation: false,
        }
    }

    #[allow(dead_code)]
    pub fn mutation<T: Any + Send + Sync>(value: T) -> Self {
        Self {
            payload: Arc::new(value),
            mutation: true,
            waits_for_computers: false,
            retires_dictation: false,
        }
    }

    #[allow(dead_code)]
    pub fn with_waits_for_computers(mut self) -> Self {
        self.waits_for_computers = true;
        self
    }

    #[allow(dead_code)]
    pub fn with_retires_dictation(mut self) -> Self {
        self.retires_dictation = true;
        self
    }

    #[allow(dead_code)]
    pub fn downcast_ref<T: Any>(&self) -> Option<&T> {
        self.payload.downcast_ref::<T>()
    }
}

impl fmt::Debug for ExtAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ExtAction(..)")
    }
}

/// Static edition feature flags and well-known API routes returned by [`ClientHooks::policy`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EditionPolicy {
    pub startup_updates_enabled: bool,
    pub local_only_skips_login: bool,
    pub shows_owned_team_management: bool,
    pub shows_account_entry: bool,
    pub shows_company_stage: bool,
    pub shows_multi_account_switcher: bool,
    pub primary_server_always_local: bool,
    pub includes_feishu_channel: bool,
    pub team_vault_available: bool,
    pub account_status_path: Option<&'static str>,
    pub company_me_path: Option<&'static str>,
    pub primary_server_path: Option<&'static str>,
    pub team_org_path: Option<&'static str>,
    pub team_status_path: Option<&'static str>,
}

impl EditionPolicy {
    pub const OSS: Self = Self {
        startup_updates_enabled: false,
        local_only_skips_login: true,
        shows_owned_team_management: false,
        shows_account_entry: false,
        shows_company_stage: false,
        shows_multi_account_switcher: false,
        primary_server_always_local: true,
        includes_feishu_channel: false,
        team_vault_available: false,
        account_status_path: None,
        company_me_path: None,
        primary_server_path: None,
        team_org_path: None,
        team_status_path: None,
    };
}

/// Extension-owned popup menu slots routed through [`NavigationHooks`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtensionMenuKind {
    TeamSwitcher,
    Company,
    TeamCards,
}

impl ExtensionMenuKind {
    pub const ALL: [Self; 3] = [Self::TeamSwitcher, Self::Company, Self::TeamCards];
}

/// Worker routing classification for an extension panel path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PanelRouteFlags {
    pub plain_read: bool,
    pub async_read: bool,
    pub scoped_team_reply: bool,
    pub scoped_plain_read: bool,
    pub usage_read: bool,
    pub keeps_error: bool,
}

/// Outcome of default OSS panel caching/error handling invoked from [`RuntimeHooks::apply_panel_reply`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelDefaultOutcome {
    CachedOk,
    Handled(bool),
    UnhandledErr { surface_by_default: bool },
}

/// Default OSS panel-reply applicator callback passed to [`RuntimeHooks::apply_panel_reply`].
pub type PanelDefaultApplyFn<'a> =
    &'a mut dyn FnMut(&mut State, Result<Value, String>) -> PanelDefaultOutcome;

/// Lifecycle reset / transition event passed to [`RuntimeHooks::on_reset`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResetKind {
    Reconnect,
    Session,
    Business,
    SnapshotTeamBefore {
        identity_changed: bool,
        access_changed: bool,
    },
    SnapshotTeamAfter {
        access_changed: bool,
        team_changed: bool,
    },
}

/// Top-level extension bundle owned by [`State`] and the background [`crate::controller`] worker.
pub trait ClientHooks: Send + Sync + 'static {
    fn policy(&self) -> &'static EditionPolicy {
        &EditionPolicy::OSS
    }

    fn init_state(&self) -> Box<dyn Any> {
        Box::new(())
    }

    fn register_locales(&self) {}

    fn session(&self) -> &dyn SessionHooks;
    fn navigation(&self) -> &dyn NavigationHooks;
    fn decorators(&self) -> &dyn DecoratorHooks;
    fn runtime(&self) -> &dyn RuntimeHooks;

    fn mobile(&self) -> &dyn MobileHooks {
        &NOOP_MOBILE_HOOKS
    }
}

/// Callback invoked on the UI thread with the JSON answer to a mobile shell request.
pub type MobileStateCallback = Box<dyn FnOnce(&mut State, Value) + Send>;

/// UI-thread state update callback emitted from a background worker task.
pub type UiApplyFn = Box<dyn FnOnce(&mut State, &mut rune::Tx) -> bool + Send>;

/// Events emitted by [`RuntimeHooks`] worker handlers back to the UI thread.
pub enum HookEvent {
    Ui(UiApplyFn),
    Finished {
        operation: u64,
        reply: Result<(), String>,
    },
    Panel {
        path: String,
        value: Result<Value, String>,
    },
    PanelFor {
        session: u32,
        path: String,
        value: Result<Value, String>,
    },
}

impl HookEvent {
    #[allow(dead_code)]
    pub fn ui(f: impl FnOnce(&mut State, &mut rune::Tx) -> bool + Send + 'static) -> Self {
        Self::Ui(Box::new(f))
    }

    #[allow(dead_code)]
    pub fn state(f: impl FnOnce(&mut State) -> bool + Send + 'static) -> Self {
        Self::Ui(Box::new(move |state, _| f(state)))
    }
}

/// Worker-side transition requested by [`RuntimeHooks::handle_worker_mutation`].
#[derive(Clone, Debug, Default)]
pub(crate) enum WorkerMutationEffect {
    #[default]
    None,
    InvalidateLists,
    RestartSession,
    SwitchWorkbench {
        restart_backend: bool,
        warning: Option<String>,
    },
}

/// Worker-side execution context passed to [`RuntimeHooks::handle_worker_mutation`].
pub struct WorkerMutationContext<'a> {
    api: Result<&'a Api, String>,
    operation: u64,
    session: u32,
    emit: &'a mut dyn FnMut(HookEvent),
    flush_preferences: &'a mut dyn FnMut() -> Result<(), String>,
    pub(crate) effect: WorkerMutationEffect,
}

impl<'a> WorkerMutationContext<'a> {
    pub(crate) fn new(
        api: Result<&'a Api, String>,
        operation: u64,
        session: u32,
        emit: &'a mut dyn FnMut(HookEvent),
        flush_preferences: &'a mut dyn FnMut() -> Result<(), String>,
    ) -> Self {
        Self {
            api,
            operation,
            session,
            emit,
            flush_preferences,
            effect: WorkerMutationEffect::None,
        }
    }

    pub fn api(&self) -> Result<&Api, String> {
        self.api.clone()
    }

    pub fn operation(&self) -> u64 {
        self.operation
    }

    pub fn session(&self) -> u32 {
        self.session
    }

    pub fn emit(&mut self, event: HookEvent) {
        (self.emit)(event);
    }

    pub fn finish(&mut self, reply: Result<(), String>) {
        (self.emit)(HookEvent::Finished {
            operation: self.operation,
            reply,
        });
    }

    pub fn flush_preferences(&mut self) -> Result<(), String> {
        (self.flush_preferences)()
    }

    pub fn invalidate_lists(&mut self) {
        if matches!(self.effect, WorkerMutationEffect::None) {
            self.effect = WorkerMutationEffect::InvalidateLists;
        }
    }

    pub fn request_session_restart(&mut self) {
        self.effect = WorkerMutationEffect::RestartSession;
    }

    pub fn request_workbench_switch(&mut self, restart_backend: bool, warning: Option<String>) {
        self.effect = WorkerMutationEffect::SwitchWorkbench {
            restart_backend,
            warning,
        };
    }
}

/// Bounded background worker-pool spawner passed to [`RuntimeHooks::handle_worker_action`] so
/// extension actions execute off the main worker loop without unbounded `std::thread::spawn`.
pub struct WorkerSpawner<'a>(&'a dyn Fn(Box<dyn FnOnce() + Send>));

impl<'a> WorkerSpawner<'a> {
    pub(crate) fn new(spawn: &'a dyn Fn(Box<dyn FnOnce() + Send>)) -> Self {
        Self(spawn)
    }

    pub fn spawn(&self, job: impl FnOnce() + Send + 'static) {
        (self.0)(Box::new(job));
    }
}

/// Optional mobile shell bridge hooks used when running inside iOS/Android hosts.
pub trait MobileHooks: Send + Sync {
    fn safe_viewport(&self, size: [f32; 2]) -> ([f32; 2], [f32; 2]) {
        ([0.0, 0.0], size)
    }

    fn insets(&self) -> [f32; 4] {
        [0.0; 4]
    }

    fn open_url(&self, _url: &str) -> Result<(), String> {
        Err("无法打开链接。".into())
    }

    fn scratch(&self) -> Option<PathBuf> {
        None
    }

    fn ask(&self, _op: &str, _payload: Value, _answer: Box<dyn FnOnce(Value) + Send>) -> bool {
        false
    }

    fn ask_state(&self, _op: &str, _payload: Value, _apply: MobileStateCallback) -> bool {
        false
    }

    fn dictate(&self, _state: &mut State, _tx: &mut rune::Tx) {}

    fn finish_dictation(&self) {}

    fn phone_backend(&self, _profile: &Path) -> Arc<genmubot_client_core::Server> {
        Arc::new(genmubot_client_core::Server::failed(
            "Mobile gateway is not available in this build.".into(),
        ))
    }
}

struct NoopMobileHooks;
impl MobileHooks for NoopMobileHooks {}
static NOOP_MOBILE_HOOKS: NoopMobileHooks = NoopMobileHooks;

/// Onboarding team sign-in protocol and form validation provider returned by [`SessionHooks::team_login`].
pub trait TeamLoginProvider: Send + Sync {
    fn parse_link(&self, raw: &str) -> Option<TeamLink>;
    fn link_from_value(&self, value: &Value) -> Option<TeamLink>;
    fn form_names(&self, company: &str, user: &str) -> Option<(String, String)>;
    fn company_invalid(&self, typed: &str) -> bool;
    fn user_invalid(&self, typed: &str) -> bool;
    fn identity(&self, team: &Value) -> Option<String>;
    fn ready(&self, api: &mut Api) -> Reply;
}

/// Startup, telemetry, account session, and onboarding session policy.
pub trait SessionHooks: Send + Sync {
    fn allows_startup_snapshot(&self, _profile: &Path) -> bool {
        true
    }

    fn on_app_init(&self, _state: &mut State, _profile: &Path) {}

    fn on_usage_stats_changed(&self, _state: &mut State, _enabled: bool) {}

    fn track_ui_event(&self, _state: &State, _event: &'static str, _properties: Value) {}

    fn team_login(&self) -> Option<&dyn TeamLoginProvider> {
        None
    }

    // ---- Account session state ----

    fn has_account(&self, _s: &State) -> bool {
        false
    }

    fn account_email<'a>(&self, _s: &'a State) -> Option<&'a str> {
        None
    }

    fn signed_in_account<'a>(&self, _s: &'a State) -> Option<&'a Value> {
        None
    }

    fn account_active(&self, _s: &State) -> bool {
        false
    }

    fn account_in_payment(&self, _s: &State) -> bool {
        false
    }

    fn account_refocused(&self, _s: &mut State) -> bool {
        false
    }

    fn account_reset(&self, _s: &mut State) {}

    // ---- Team / company identity & role ----

    fn company_signed_in_user<'a>(&self, _s: &'a State) -> Option<&'a str> {
        None
    }

    fn is_team_admin(&self, _s: &State) -> bool {
        false
    }

    fn can_create_team_bot(&self, _s: &State) -> bool {
        false
    }

    fn team_account_label<'a>(&self, _s: &'a State) -> Option<&'a str> {
        None
    }

    /// True when the active workbench runs on a remote server (Cloud Workbench, remote PC/NAS, or Team)
    /// rather than this device's own local backend.
    fn is_remote_workbench(&self, s: &State) -> bool {
        let policy = s.hooks.policy();
        !crate::view::panels::storage::personal_desktop(s)
            || (!policy.primary_server_always_local
                && policy
                    .primary_server_path
                    .and_then(|path| s.panel_cache.get(path))
                    .is_none_or(|progress| progress["here"] != true))
    }

    /// True when the active workbench is a headless Personal Cloud Workbench VM.
    fn is_cloud_workbench(&self, _s: &State) -> bool {
        false
    }
}

/// Company stage, management pages, overlays, and record navigation returned by [`NavigationHooks::company_stage`].
pub trait CompanyStageHooks: Send + Sync {
    fn available(&self, s: &State) -> bool;
    fn title(&self, s: &State) -> &'static str;
    fn waiting_count(&self, s: &State) -> u64;
    fn press_key(&self, s: &mut State);
    fn on_opened(&self, s: &mut State);
    fn on_closed(&self, s: &mut State);
    fn page(&self, s: &State, k: &Kit, narrow: bool) -> El;
    fn management_page(&self, s: &State) -> Option<&'static str>;
    fn manages_providers(&self, s: &State) -> bool;
    fn open_providers(&self, s: &mut State) -> bool;
    fn open_record(&self, s: &mut State, path: &str) -> bool;
    fn overlays(&self, s: &State, k: &Kit, layer: &mut Vec<El>);
    fn peek_overlay(&self, s: &State, k: &Kit, view: [f32; 2]) -> Option<El>;
}

/// Edition-specific navigation visibility, panel rendering, and panel-open side effects.
pub trait NavigationHooks: Send + Sync {
    fn on_surface_opened(&self, s: &mut State, surface: &str) {
        if surface == crate::view::panels::storage::PAGE
            && crate::view::panels::storage::personal_desktop(s)
            && !s.hooks.session().is_remote_workbench(s)
        {
            s.dispatch(Action::ReadPanel(crate::view::panels::storage::PATH.into()));
        }
    }

    fn panel_back(&self, _s: &State, _page: &str) -> Option<BackAction> {
        None
    }

    fn company_stage(&self) -> Option<&dyn CompanyStageHooks> {
        None
    }

    // ---- Primary server migration ----

    fn primary_server_step_back(&self, _s: &mut State) -> bool {
        false
    }

    fn primary_server_clear(&self, _s: &mut State) {}

    fn primary_server_section(
        &self,
        _s: &State,
        _k: &Kit,
        _server: Option<El>,
    ) -> Option<(El, Option<El>)> {
        None
    }

    fn primary_server_words(&self, _progress: &Value) -> Option<String> {
        None
    }

    // ---- Billing panel ----

    fn billing_available(&self, _s: &State) -> bool {
        false
    }

    fn billing_read(&self, _s: &mut State) {}

    fn billing_page(&self, _s: &State, _k: &Kit) -> El {
        rune::el()
    }

    // ---- Owned team cards & directory ----

    fn owned_team_settings<'a>(&self, _s: &'a State) -> Option<&'a str> {
        None
    }

    fn set_owned_team_settings(&self, _s: &mut State, _id: Option<String>) {}

    fn has_team_billing(&self, _s: &State) -> bool {
        false
    }

    fn team_cards_put_away(&self, _s: &mut State) {}

    fn team_cards_page(&self, _s: &State, _k: &Kit, _narrow: bool) -> El {
        rune::el()
    }

    // ---- Titlebar / header quick team switcher ----

    fn team_switcher_trigger(&self, _s: &State, _k: &Kit, _compact: bool) -> Option<El> {
        None
    }

    // ---- Unified extension popup menus ----

    fn extension_active_menu(&self, s: &State, kind: ExtensionMenuKind) -> Option<&'static str> {
        match kind {
            ExtensionMenuKind::Company => crate::view::vault::active_menu(s),
            ExtensionMenuKind::TeamSwitcher | ExtensionMenuKind::TeamCards => None,
        }
    }

    fn extension_menu(
        &self,
        s: &State,
        _k: &Kit,
        kind: ExtensionMenuKind,
        name: &str,
    ) -> Option<(crate::view::menu::Menu, &'static str)> {
        match kind {
            ExtensionMenuKind::Company => crate::view::vault::menu(s, name),
            ExtensionMenuKind::TeamSwitcher | ExtensionMenuKind::TeamCards => None,
        }
    }

    fn extension_menu_trigger(
        &self,
        _s: &State,
        kind: ExtensionMenuKind,
        name: &str,
    ) -> Option<String> {
        match kind {
            ExtensionMenuKind::Company => crate::view::vault::menu_trigger(name).map(str::to_owned),
            ExtensionMenuKind::TeamSwitcher | ExtensionMenuKind::TeamCards => None,
        }
    }

    fn extension_close_menu(&self, s: &mut State, kind: ExtensionMenuKind) {
        if kind == ExtensionMenuKind::Company {
            crate::view::vault::close_menu(s);
        }
    }

    // ---- Account & subscription panel ----

    fn account_leave_team(&self, _s: &mut State) {}

    fn account_plan_page(&self, _s: &State) -> bool {
        false
    }

    fn account_pay_open(&self, _s: &State) -> bool {
        false
    }

    fn account_header_title(&self, _s: &State) -> Option<&'static str> {
        None
    }

    fn account_page(&self, _s: &State, _k: &Kit) -> El {
        rune::el()
    }

    fn account_pay_page(&self, _s: &State, _k: &Kit, _mobile: bool) -> Option<El> {
        None
    }

    fn account_legal(&self, _s: &State, _k: &Kit) -> Option<El> {
        None
    }

    fn account_reward_dialog(&self, _s: &State, _k: &Kit, _view: [f32; 2]) -> Vec<El> {
        Vec::new()
    }

    // ---- Team management ----

    fn team_put_away_questions(&self, _s: &mut State) {}

    fn open_new_team_bot(&self, _s: &mut State) {}

    fn create_team_bot(&self, _s: &mut State, _body: Value) {}

    fn handed_workbenches(&self, _s: &State) -> Vec<(String, String)> {
        Vec::new()
    }

    fn open_handed_workbench(&self, _s: &mut State, _user: Option<String>) {}
}

/// Feature decorators for channels, team vaults, Cat guide targets, and plan upgrades.
pub trait DecoratorHooks: Send + Sync {
    fn open_team_vault(&self, _s: &mut State) {}

    fn cat_account_available(&self, _s: &State) -> bool {
        false
    }

    // ---- Team / company view decorators ----

    fn team_bot_transfer_people(&self, _s: &State) -> Vec<(String, String)> {
        Vec::new()
    }

    fn send_bot_to_member(&self, _s: &mut State, _bot: &str, _to: &str) {}

    fn mail_client_letter_strip(&self, _s: &State, _k: &Kit) -> Option<El> {
        None
    }

    fn department_usage(&self, _s: &State) -> Option<DepartmentUsage> {
        None
    }

    fn department_choices(&self, _data: &Value) -> Vec<(String, String)> {
        Vec::new()
    }

    fn folder_permissions_path(&self, folder: &str) -> String {
        let encoded: String = url::form_urlencoded::byte_serialize(folder.as_bytes()).collect();
        format!("/team/permissions?folder={encoded}")
    }

    fn approval_card(&self, _action: &Value) -> Option<ApprovalCard> {
        None
    }

    fn receipt_route(&self, _id: i64) -> Option<String> {
        None
    }
}

/// Controller/worker runtime hooks for lifecycle resets, polling, panel replies, and opaque extensions.
pub trait RuntimeHooks: Send + Sync {
    fn on_reset(&self, _state: &mut State, _kind: ResetKind) {}

    fn live_panel_path(&self, _state: &State, _panel: Option<&str>) -> Option<String> {
        None
    }

    fn poll(&self, _state: &mut State, _now: Instant, _tx: &mut rune::Tx) -> bool {
        false
    }

    fn before_drain_actions(&self, _state: &mut State) {}

    fn on_mail_opened(&self, _state: &mut State, _island: &str) {}

    fn on_mail_polled(&self, _state: &mut State) -> bool {
        false
    }

    fn on_read_usage_report(&self, _state: &mut State, _days: u32) {}

    fn poll_pay(&self, _state: &mut State, _tx: &mut rune::Tx) -> bool {
        false
    }

    fn close_pay(&self) {}

    fn resend_wait(&self, _state: &State) -> Option<Duration> {
        None
    }

    fn handle_ui_action(
        &self,
        _state: &mut State,
        _action: &ExtAction,
        _current_session: Option<u32>,
    ) -> Option<bool> {
        None
    }

    fn is_current_action(&self, _state: &State, _action: &Action) -> bool {
        true
    }

    fn on_action_dispatch_error(&self, _state: &mut State, _action: &Action, _error: &str) -> bool {
        false
    }

    fn handle_worker_mutation(
        &self,
        _ctx: &mut WorkerMutationContext<'_>,
        _action: Arc<dyn Any + Send + Sync>,
    ) -> bool {
        false
    }

    fn handle_worker_action(
        &self,
        _session: u32,
        _api: Result<Api, String>,
        _action: Arc<dyn Any + Send + Sync>,
        _pool: WorkerSpawner<'_>,
        _emit: Arc<dyn Fn(HookEvent) + Send + Sync>,
    ) {
    }

    /// Intercepts a worker panel read that requires custom status/error handling.
    /// Returns `Some(true)` to poll after, `Some(false)` to skip poll, `None` for normal read.
    fn handle_custom_panel_read(
        &self,
        _session: u32,
        _path: &str,
        _api: Result<&Api, String>,
        _emit: &dyn Fn(HookEvent),
    ) -> Option<bool> {
        None
    }

    fn normalize_panel_read_path(&self, path: String) -> String {
        path
    }

    /// Early panel-reply filter/interceptor invoked before generic caching or error routing.
    /// Returns `Some(changed)` if consumed or rejected, or `None` to proceed with normal apply.
    fn filter_panel_reply(
        &self,
        _state: &mut State,
        _path: &str,
        _value: &Result<Value, String>,
    ) -> Option<bool> {
        None
    }

    /// Applies a panel reply around default OSS caching/error handling without heap-boxed tokens.
    fn apply_panel_reply(
        &self,
        state: &mut State,
        _path: &str,
        value: Result<Value, String>,
        _active: bool,
        default_apply: PanelDefaultApplyFn<'_>,
    ) -> bool {
        match value {
            Ok(v) => match default_apply(state, Ok(v)) {
                PanelDefaultOutcome::CachedOk => true,
                PanelDefaultOutcome::Handled(changed) => changed,
                PanelDefaultOutcome::UnhandledErr { .. } => false,
            },
            Err(error) => match default_apply(state, Err(error.clone())) {
                PanelDefaultOutcome::Handled(changed) => changed,
                PanelDefaultOutcome::UnhandledErr { surface_by_default } => {
                    if surface_by_default {
                        state.error = Some(error);
                        true
                    } else {
                        false
                    }
                }
                PanelDefaultOutcome::CachedOk => false,
            },
        }
    }

    fn panel_accepts(&self, _panel: Option<&str>, _path: &str) -> bool {
        false
    }

    fn panel_route(&self, _path: &str) -> PanelRouteFlags {
        PanelRouteFlags::default()
    }
}

/// Open-source default implementation with no enterprise extensions enabled.
#[allow(dead_code)]
#[derive(Default)]
pub struct NoopClientHooks;

impl SessionHooks for NoopClientHooks {}
impl NavigationHooks for NoopClientHooks {}
impl DecoratorHooks for NoopClientHooks {}
impl RuntimeHooks for NoopClientHooks {}

impl ClientHooks for NoopClientHooks {
    fn session(&self) -> &dyn SessionHooks {
        self
    }

    fn navigation(&self) -> &dyn NavigationHooks {
        self
    }

    fn decorators(&self) -> &dyn DecoratorHooks {
        self
    }

    fn runtime(&self) -> &dyn RuntimeHooks {
        self
    }
}

static ACTIVE_HOOKS: OnceLock<Arc<dyn ClientHooks>> = OnceLock::new();

/// Installs the process-wide default [`ClientHooks`] bundle before the app starts.
///
/// Subsequent calls after the first are no-ops. Calling [`crate::run_with_hooks`] invokes this
/// automatically so `State::default()`, background workers, onboarding helpers, and snapshot
/// restoration all observe the injected edition hooks.
pub fn install_hooks(hooks: Arc<dyn ClientHooks>) {
    let _ = ACTIVE_HOOKS.set(hooks);
}

/// Returns the active hook bundle, falling back to [`NoopClientHooks`] when none has been
/// installed.
pub fn default_hooks() -> Arc<dyn ClientHooks> {
    ACTIVE_HOOKS
        .get()
        .cloned()
        .unwrap_or_else(|| Arc::new(NoopClientHooks))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noop_hooks_expose_open_source_defaults() {
        let hooks = NoopClientHooks;
        let policy = hooks.policy();
        assert_eq!(policy, &EditionPolicy::OSS);
        assert!(!policy.startup_updates_enabled);
        assert!(hooks.session().allows_startup_snapshot(Path::new("/tmp")));
        assert!(hooks.session().team_login().is_none());
        assert_eq!(
            hooks.session().is_remote_workbench(&State::default()),
            crate::view::quota::PHONE
        );
        assert!(!hooks.session().is_cloud_workbench(&State::default()));
        assert!(policy.local_only_skips_login);
        assert!(!policy.shows_owned_team_management);
        assert!(!policy.shows_account_entry);
        assert!(!policy.shows_company_stage);
        assert!(!policy.shows_multi_account_switcher);
        assert!(policy.primary_server_always_local);
        assert!(!policy.includes_feishu_channel);
        assert!(!policy.team_vault_available);
        assert!(hooks.navigation().company_stage().is_none());
        assert!(
            hooks
                .navigation()
                .panel_back(&State::default(), "account")
                .is_none()
        );
        assert_eq!(
            hooks.runtime().panel_route("/any"),
            PanelRouteFlags::default()
        );
        assert!(!hooks.decorators().cat_account_available(&State::default()));
        assert!(hooks.decorators().approval_card(&Value::Null).is_none());
        assert!(hooks.decorators().receipt_route(1).is_none());
    }

    #[test]
    fn only_a_confirmed_local_primary_can_read_personal_folders() {
        use crate::view::panels::storage;
        const ROUTE: &str = "/test/primary";
        struct Routed;
        impl ClientHooks for Routed {
            fn policy(&self) -> &'static EditionPolicy {
                &EditionPolicy {
                    primary_server_always_local: false,
                    primary_server_path: Some(ROUTE),
                    ..EditionPolicy::OSS
                }
            }
            fn session(&self) -> &dyn SessionHooks {
                &NoopClientHooks
            }
            fn navigation(&self) -> &dyn NavigationHooks {
                &NoopClientHooks
            }
            fn decorators(&self) -> &dyn DecoratorHooks {
                &NoopClientHooks
            }
            fn runtime(&self) -> &dyn RuntimeHooks {
                &NoopClientHooks
            }
        }

        for team in [false, true] {
            for here in [None, Some(false), Some(true)] {
                let mut s = State {
                    hooks: Arc::new(Routed),
                    ..State::default()
                };
                if team {
                    s.boot["team"] = serde_json::json!({"user":"owner"});
                }
                if let Some(local) = here {
                    s.panel_cache
                        .insert(ROUTE.into(), serde_json::json!({"here":local}));
                }
                s.with_hooks(|h, s| h.navigation().on_surface_opened(s, storage::PAGE));
                let local = !team && !crate::view::quota::PHONE && here == Some(true);
                assert_eq!(!s.hooks.session().is_remote_workbench(&s), local);
                assert_eq!(
                    s.actions
                        .iter()
                        .any(|a| matches!(a, Action::ReadPanel(p) if p == storage::PATH)),
                    local
                );
            }
        }
    }

    #[test]
    fn ext_action_and_hook_ui_event_round_trip() {
        let action = Action::Ext(
            ExtAction::mutation(42u64)
                .with_waits_for_computers()
                .with_retires_dictation(),
        );
        let cloned = action.clone();
        match cloned {
            Action::Ext(payload) => {
                assert_eq!(payload.downcast_ref::<u64>(), Some(&42u64));
                assert!(payload.mutation);
                assert!(payload.waits_for_computers);
                assert!(payload.retires_dictation);
                assert_eq!(format!("{payload:?}"), "ExtAction(..)");
            }
            _ => panic!("expected Action::Ext"),
        }

        let event = HookEvent::state(|s| {
            s.notice = Some("applied".into());
            true
        });
        let mut state = State::default();
        let mut tx = rune::Tx::default();
        match event {
            HookEvent::Ui(apply) => {
                assert!(apply(&mut state, &mut tx));
                assert_eq!(state.notice.as_deref(), Some("applied"));
            }
            _ => panic!("expected HookEvent::Ui"),
        }
    }
}
