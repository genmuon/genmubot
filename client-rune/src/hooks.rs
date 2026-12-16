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

/// What a team sign-in link (`genmubot://team?company=…&user=…`) fills in.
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
    pub text: String,
    pub danger: bool,
}

impl ApprovalCardLine {
    pub fn new(key: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            text: text.into(),
            danger: false,
        }
    }

    pub fn danger(key: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            text: text.into(),
            danger: true,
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
    pub usage_name: Option<&'static str>,
}

impl ExtAction {
    #[allow(dead_code)]
    pub fn new<T: Any + Send + Sync>(value: T) -> Self {
        Self {
            payload: Arc::new(value),
            mutation: false,
            usage_name: None,
        }
    }

    #[allow(dead_code)]
    pub fn mutation<T: Any + Send + Sync>(value: T) -> Self {
        Self {
            payload: Arc::new(value),
            mutation: true,
            usage_name: None,
        }
    }

    #[allow(dead_code)]
    pub fn with_usage_name(mut self, name: &'static str) -> Self {
        self.usage_name = Some(name);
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

/// Opaque extension payload carried by [`Event::Ext`].
pub struct ExtEvent(pub Box<dyn Any + Send>);

impl ExtEvent {
    #[allow(dead_code)]
    pub fn new<T: Any + Send>(value: T) -> Self {
        Self(Box::new(value))
    }
}

impl fmt::Debug for ExtEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ExtEvent(..)")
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
    Ext(ExtEvent),
    Ui(UiApplyFn),
    Finished {
        operation: u64,
        reply: Result<(), String>,
    },
    PanelFor {
        session: u32,
        path: String,
        value: Result<Value, String>,
    },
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

/// Startup, telemetry, account session, and onboarding session policy.
pub trait SessionHooks: Send + Sync {
    fn allows_startup_snapshot(&self, _profile: &Path) -> bool {
        true
    }

    fn on_app_init(&self, _state: &mut State, _profile: &Path) {}

    // ---- Onboarding team sign-in ----

    fn parse_team_link(&self, _raw: &str) -> Option<TeamLink> {
        None
    }

    fn team_link_from_value(&self, _value: &Value) -> Option<TeamLink> {
        None
    }

    fn team_form_names(&self, _company: &str, _user: &str) -> Option<(String, String)> {
        None
    }

    fn team_company_invalid(&self, _typed: &str) -> bool {
        false
    }

    fn team_user_invalid(&self, _typed: &str) -> bool {
        false
    }

    fn team_identity(&self, _team: &Value) -> Option<String> {
        None
    }

    fn team_ready(&self, _api: &mut Api) -> Reply {
        Err(String::new())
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
}

/// Edition-specific navigation visibility, panel rendering, and panel-open side effects.
pub trait NavigationHooks: Send + Sync {
    fn on_storage_panel_opened(&self, s: &mut State) {
        s.dispatch(Action::ReadPanel(crate::view::panels::storage::PATH.into()));
    }

    fn on_appearance_panel_opened(&self, _s: &mut State) {}

    fn on_mobile_settings_opened(&self, _s: &mut State) {}

    fn on_owner_menu_opened(&self, _s: &mut State) {}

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

    fn account_back_key(&self, _s: &State) -> Option<&'static str> {
        None
    }

    fn account_back(&self, _s: &mut State) {}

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

    // ---- Company stage, overlays, menus, and team management ----

    fn company_stage_available(&self, _s: &State) -> bool {
        false
    }

    fn company_stage_title(&self, _s: &State) -> &'static str {
        "公司"
    }

    fn company_waiting_count(&self, _s: &State) -> u64 {
        0
    }

    fn press_company_key(&self, _s: &mut State) {}

    fn on_company_stage_opened(&self, _s: &mut State) {}

    fn on_company_stage_closed(&self, _s: &mut State) {}

    fn company_stage_page(&self, _s: &State, _k: &Kit, _narrow: bool) -> El {
        rune::el()
    }

    fn company_management_page(&self, _s: &State) -> Option<&'static str> {
        None
    }

    fn manages_company_providers(&self, _s: &State) -> bool {
        false
    }

    fn open_company_providers(&self, _s: &mut State) -> bool {
        false
    }

    fn open_company_record(&self, _s: &mut State, _path: &str) -> bool {
        false
    }

    fn company_overlays(&self, _s: &State, _k: &Kit, _layer: &mut Vec<El>) {}

    fn company_peek_overlay(&self, _s: &State, _k: &Kit, _view: [f32; 2]) -> Option<El> {
        None
    }

    fn team_put_away_questions(&self, _s: &mut State) {}

    fn management_subpage_back(&self, _s: &State, _page: &str) -> Option<BackAction> {
        None
    }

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

/// Controller/worker runtime hooks for reconnects, polling, panel replies, and opaque extensions.
pub trait RuntimeHooks: Send + Sync {
    fn on_reconnect(&self, _state: &mut State) {}

    fn on_session_reset(&self, _state: &mut State) {}

    fn on_business_reset(&self, _state: &mut State) {}

    fn on_snapshot_team_before(
        &self,
        _state: &mut State,
        _identity_changed: bool,
        _access_changed: bool,
    ) {
    }

    fn on_snapshot_team_after(
        &self,
        _state: &mut State,
        _access_changed: bool,
        _team_changed: bool,
    ) {
    }

    fn live_panel_path(&self, _state: &State, _panel: Option<&str>) -> Option<String> {
        None
    }

    fn on_owned_team_deleted(&self, _state: &mut State, _id: &str) {}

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

    fn is_current_action(&self, _state: &State, _action: &Action) -> bool {
        true
    }

    fn on_action_dispatch_error(&self, _state: &mut State, _action: &Action, _error: &str) -> bool {
        false
    }

    fn handle_worker_mutation(
        &self,
        _api: Result<&Api, String>,
        _action: Arc<dyn Any + Send + Sync>,
        _operation: u64,
        _emit: &dyn Fn(HookEvent),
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

    fn handle_ui_event(&self, _state: &mut State, _event: Box<dyn Any + Send>) -> bool {
        false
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
        assert!(policy.local_only_skips_login);
        assert!(!policy.shows_owned_team_management);
        assert!(!policy.shows_account_entry);
        assert!(!policy.shows_company_stage);
        assert!(!policy.shows_multi_account_switcher);
        assert!(policy.primary_server_always_local);
        assert!(!policy.includes_feishu_channel);
        assert!(!policy.team_vault_available);
        assert_eq!(
            hooks.runtime().panel_route("/any"),
            PanelRouteFlags::default()
        );
        assert!(!hooks.decorators().cat_account_available(&State::default()));
        assert!(hooks.decorators().approval_card(&Value::Null).is_none());
        assert!(hooks.decorators().receipt_route(1).is_none());
    }

    #[test]
    fn oss_repo_hygiene_invariants_hold() {
        fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
                if matches!(
                    name,
                    ".git" | ".build" | "target" | "node_modules" | "dist" | "third_party"
                ) {
                    continue;
                }
                if path.is_dir() {
                    walk(&path, out);
                } else {
                    out.push(path);
                }
            }
        }

        fn contains_han(s: &str) -> bool {
            s.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
        }

        fn is_word_boundary(line: &str, pat: &str) -> bool {
            let bytes = line.as_bytes();
            let mut offset = 0;
            while let Some(pos) = line[offset..].find(pat) {
                let start = offset + pos;
                let end = start + pat.len();
                let left_ok = start == 0
                    || !(bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_');
                let right_ok = end == bytes.len()
                    || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
                if left_ok && right_ok {
                    return true;
                }
                offset = start + pat.len();
            }
            false
        }

        let oss_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("oss root");
        let mut files = Vec::new();
        walk(oss_root, &mut files);

        let erp_route = concat!("/team/", "company/");
        let erp_term_1 = concat!("pay", "roll");
        let erp_term_2 = concat!("pay", "slip");
        let erp_suite = "\u{65e5}\u{672c}\u{6cd5}\u{4eba}\u{7ecf}\u{8425}\u{5957}\u{4ef6}";
        let int_team_entry = concat!("team", "_entry");
        let int_workbenches = concat!("Personal", "Workbenches");
        let int_team_db = concat!("team", ".sqlite3");
        let int_team_env = concat!("GENMUBOT_", "TEAM_");

        for path in &files {
            let rel = path
                .strip_prefix(oss_root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if rel == "scripts/check-hygiene.py" {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(path) else {
                continue;
            };
            if !rel.starts_with("docs/") {
                let lower = text.to_ascii_lowercase();
                assert!(
                    !text.contains(erp_route)
                        && !lower.contains(erp_term_1)
                        && !lower.contains(erp_term_2)
                        && !text.contains(erp_suite),
                    "SEC-A5-02 leak in {rel}"
                );
            }
            assert!(
                !is_word_boundary(&text, int_team_entry)
                    && !text.contains(int_workbenches)
                    && !text.contains(int_team_db),
                "SEC-A5-03 internal symbol leak in {rel}"
            );
            for line in text.lines() {
                if line.contains(int_team_env) {
                    let allowed = (rel == "client-rune/src/view/panels.rs"
                        && line.contains(concat!("GENMUBOT_", "TEAM_COMPANY")))
                        || (rel == "server/src/hooks.rs"
                            && (line.contains(concat!("GENMUBOT_", "TEAM_TENANTS"))
                                || line.contains(concat!("GENMUBOT_", "TEAM_RUN"))));
                    assert!(allowed, "SEC-A5-03 env leak in {rel}: {line}");
                }
            }
            let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
            if matches!(ext, "rs" | "toml" | "ps1" | "sh" | "py" | "swift")
                && rel != "client-core/src/i18n.rs"
            {
                for (idx, line) in text.lines().enumerate() {
                    let trimmed = line.trim_start_matches(['\u{feff}', ' ', '\t']);
                    let is_comment = match ext {
                        "rs" | "swift" => {
                            if trimmed.starts_with("///") && rel == "server/src/cat.rs" {
                                false
                            } else {
                                trimmed.starts_with("//") || trimmed.starts_with("/*")
                            }
                        }
                        "toml" | "ps1" | "sh" | "py" => trimmed.starts_with('#'),
                        _ => false,
                    };
                    assert!(
                        !(is_comment && contains_han(line)),
                        "SEC-A5-05 non-English comment in {rel}:{}",
                        idx + 1
                    );
                }
            }
        }

        let spdx = "// SPDX-License-Identifier: AGPL-3.0-only";
        assert!(
            std::fs::read_to_string(oss_root.join("helper/macos/Package.swift"))
                .unwrap()
                .contains(spdx)
        );
        for swift in files.iter().filter(|p| {
            p.starts_with(oss_root.join("helper/macos"))
                && p.extension().and_then(|s| s.to_str()) == Some("swift")
        }) {
            assert!(
                std::fs::read_to_string(swift).unwrap().contains(spdx),
                "missing SPDX header in {}",
                swift.display()
            );
        }
        assert!(
            std::fs::read_to_string(oss_root.join("scripts/package-personal.iss"))
                .unwrap()
                .contains(r"LicenseFile=..\LICENSE")
        );
        let pkg_py = std::fs::read_to_string(oss_root.join("scripts/package-personal.py")).unwrap();
        assert!(
            pkg_py.contains("usr/share/doc/genmubot-personal") && pkg_py.contains("\"copyright\"")
        );
        let hygiene_script =
            std::fs::read_to_string(oss_root.join("scripts/check-hygiene.py")).unwrap();
        assert!(hygiene_script.contains("users\\.noreply\\.github\\.com"));
    }

    #[test]
    fn ext_action_and_event_round_trip_downcast() {
        let action = Action::Ext(ExtAction::new(42u64));
        let cloned = action.clone();
        match cloned {
            Action::Ext(payload) => {
                assert_eq!(payload.downcast_ref::<u64>(), Some(&42u64));
                assert!(!payload.mutation);
                assert_eq!(format!("{payload:?}"), "ExtAction(..)");
            }
            _ => panic!("expected Action::Ext"),
        }

        let event = HookEvent::Ext(ExtEvent::new("hello".to_owned()));
        match event {
            HookEvent::Ext(payload) => {
                assert_eq!(format!("{payload:?}"), "ExtEvent(..)");
                let value = payload.0.downcast::<String>().expect("String payload");
                assert_eq!(*value, "hello");
            }
            _ => panic!("expected HookEvent::Ext"),
        }
    }
}
