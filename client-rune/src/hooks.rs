//! Runtime extension hooks for `genmubot-rune`.
//!
//! Core client modules delegate edition-specific policy and optional integrations through
//! [`ClientHooks`] (attached to [`State::hooks`]) instead of compile-time edition branches
//! scattered across views, controller, and startup code.

use std::{
    any::Any,
    path::PathBuf,
    sync::{Arc, OnceLock},
    time::Instant,
};

use genmubot_client_core::Api;
use rune::El;
use rune_kit::Kit;
use serde_json::Value;

use crate::model::State;

/// What a team sign-in link (`genmubot://team?company=...&user=...`) fills in.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TeamLink {
    pub company: String,
    pub user: String,
}

impl TeamLink {
    /// The company and sub-account a session's team names.
    pub fn read(team: &Value) -> Option<Self> {
        Some(Self {
            company: team["company"].as_str()?.into(),
            user: team["user"].as_str()?.into(),
        })
    }

    /// The member identity the backend compares owners with: `team:<company>/<user>`.
    pub fn owner(&self) -> Option<String> {
        (!self.company.is_empty() && !self.user.is_empty())
            .then(|| format!("team:{}/{}", self.company, self.user))
    }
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

/// A settings page that an edition draws; all empty for one that this crate draws.
#[derive(Default)]
pub struct EditionPage {
    pub title: Option<&'static str>,
    pub back: Option<BackAction>,
    pub content: Option<El>,
    /// The content fills the page under its heading and scrolls by itself.
    pub fills: bool,
    pub footer: Option<El>,
}

/// What an edition adds to [`crate::model::Action`]. It does its own work.
pub trait ExtAction: Any + Send + Sync {
    /// Takes the one place a change has and goes through [`Self::mutate`]; anything else goes
    /// through [`Self::run`].
    fn is_mutation(&self) -> bool;

    /// Refused while a Bot is on its way to another computer.
    fn waits_for_computers(&self) -> bool;

    /// Ends a dictation under way, as signing out does.
    fn retires_dictation(&self) -> bool;

    /// False drops it before it is sent: what asked for it is gone.
    fn is_current(&self, s: &State) -> bool;

    /// It was refused before it was sent. True when the screen changed.
    fn failed(&self, s: &mut State, error: &str) -> bool;

    /// On the worker, which waits. Ends with [`WorkerMutationContext::finish`] or
    /// [`WorkerMutationContext::request_workbench_switch`].
    fn mutate(&self, ctx: &mut WorkerMutationContext<'_>);

    /// On the worker, which does not wait: requests belong on `pool`.
    fn run(
        &self,
        session: u32,
        api: Result<Api, String>,
        pool: WorkerSpawner<'_>,
        emit: Arc<dyn Fn(HookEvent) + Send + Sync>,
    );
}

/// Static edition feature flags returned by [`ClientHooks::policy`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EditionPolicy {
    pub startup_updates_enabled: bool,
    /// People sign in with a Genmu account, on several of them if they like.
    pub genmu_account: bool,
    pub includes_feishu_channel: bool,
    /// Where the caller's company profile is read, in an edition that has one.
    pub company_me_path: Option<&'static str>,
}

impl EditionPolicy {
    pub const OSS: Self = Self {
        startup_updates_enabled: false,
        genmu_account: false,
        includes_feishu_channel: false,
        company_me_path: None,
    };
}

/// A menu a page keeps open by itself, not through [`State::panel`].
pub struct PageMenu {
    pub name: &'static str,
    /// Hangs from the title bar: the main window draws it, starting at its key.
    pub titlebar: bool,
    /// The key it hangs from.
    pub trigger: Option<String>,
    pub menu: fn(&State, &str) -> Option<(crate::view::menu::Menu, &'static str)>,
    pub close: fn(&mut State),
}

/// How the worker reads a page of the edition ([`RuntimeHooks::panel_read`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelRead {
    /// In turn with the worker's other requests.
    Plain,
    /// On the reader pool, so a slow answer holds nothing else up.
    Background,
}

/// What [`crate::controller::apply_panel_default`] did with a page's answer.
#[derive(Debug, PartialEq, Eq)]
pub enum PanelDefaultOutcome {
    CachedOk,
    Handled(bool),
    UnhandledErr {
        error: String,
        surface_by_default: bool,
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

    fn mobile(&self) -> &dyn MobileHooks {
        &NoopClientHooks
    }
}

/// Callback invoked on the UI thread with the JSON answer to a mobile shell request.
pub type MobileStateCallback = Box<dyn FnOnce(&mut State, Value) + Send>;

/// UI-thread state update callback emitted from a background worker task.
pub type UiApplyFn = Box<dyn FnOnce(&mut State, &mut rune::Tx) -> bool + Send>;

/// What work off the UI thread sends back to it: an [`ExtAction`]'s, or a page that
/// [`RuntimeHooks::handle_custom_panel_read`] read.
pub enum HookEvent {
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

impl HookEvent {
    #[allow(dead_code)]
    pub fn state(f: impl FnOnce(&mut State) -> bool + Send + 'static) -> Self {
        Self::Ui(Box::new(move |state, _| f(state)))
    }
}

/// Worker-side transition requested by [`ExtAction::mutate`].
#[derive(Clone, Debug, Default)]
pub(crate) enum WorkerMutationEffect {
    #[default]
    None,
    InvalidateLists,
    SwitchWorkbench {
        restart_backend: bool,
        warning: Option<String>,
    },
}

/// Worker-side execution context passed to [`ExtAction::mutate`].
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

    pub fn request_workbench_switch(&mut self, restart_backend: bool, warning: Option<String>) {
        self.effect = WorkerMutationEffect::SwitchWorkbench {
            restart_backend,
            warning,
        };
    }
}

/// Bounded background worker-pool spawner passed to [`ExtAction::run`] so extension actions
/// execute off the main worker loop without unbounded `std::thread::spawn`.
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
    /// Safe-area insets plus the keyboard, in points: top, right, bottom, left.
    fn insets(&self) -> [f32; 4] {
        [0.0; 4]
    }

    fn open_url(&self, _url: &str) -> bool {
        false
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
}

/// How a team member's sign-in is read, returned by [`SessionHooks::team_login`].
pub trait TeamLoginProvider: Send + Sync {
    fn parse_link(&self, raw: &str) -> Option<TeamLink>;
    /// The company as sent, when what was typed reads right.
    fn company(&self, typed: &str) -> Option<String>;
    /// The sub-account or its email as sent, when what was typed reads right.
    fn user(&self, typed: &str) -> Option<String>;
}

/// The account, team and workbench in use, how a team member signs in, and usage counting.
pub trait SessionHooks: Send + Sync {
    /// Asked only where usage is counted: [`crate::usage::track_ui`].
    fn track_ui_event(&self, _state: &State, _event: &'static str, _properties: Value) {}

    fn team_login(&self) -> Option<&dyn TeamLoginProvider> {
        None
    }

    // ---- Account session state ----

    fn has_account(&self, _s: &State) -> bool {
        false
    }

    /// Who is signed in, as the avatar menu shows and copies it.
    fn signed_in_as<'a>(&self, _s: &'a State) -> Option<&'a str> {
        None
    }

    fn account_in_payment(&self, _s: &State) -> bool {
        false
    }

    fn account_refocused(&self, _s: &mut State) -> bool {
        false
    }

    fn account_reset(&self, _s: &mut State) {}

    // ---- Team / company identity & role ----

    fn is_team_admin(&self, _s: &State) -> bool {
        false
    }

    /// True when the active workbench runs on a remote server (Cloud Workbench, remote PC/NAS, or Team)
    /// rather than this device's own local backend.
    fn is_remote_workbench(&self, _s: &State) -> bool {
        false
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
    fn on_opened(&self, s: &mut State);
    fn on_closed(&self, s: &mut State);
    fn page(&self, s: &State, k: &Kit, narrow: bool) -> El;
    fn management_page(&self, s: &State) -> Option<&'static str>;
    fn manages_providers(&self, s: &State) -> bool;
    /// Opens the card on one of its pages.
    fn open_page(&self, s: &mut State, page: &'static str);
    fn open_record(&self, s: &mut State, path: &str) -> bool;
    fn overlays(&self, s: &State, k: &Kit, layer: &mut Vec<El>);
    fn peek_overlay(&self, s: &State, k: &Kit, view: [f32; 2]) -> Option<El>;
}

/// Edition-specific navigation visibility, panel rendering, and panel-open side effects.
pub trait NavigationHooks: Send + Sync {
    fn on_surface_opened(&self, _s: &mut State, _surface: &str) {}

    fn page(&self, _s: &State, _k: &Kit, _page: &str, _mobile: bool) -> EditionPage {
        EditionPage::default()
    }

    fn company_stage(&self) -> Option<&dyn CompanyStageHooks> {
        None
    }

    // ---- Billing panel ----

    fn billing_available(&self, _s: &State) -> bool {
        false
    }

    // ---- Owned team cards & directory ----

    /// The settings and the avatar's menu lead to the owner's teams.
    fn shows_owned_teams(&self, _s: &State) -> bool {
        false
    }

    fn team_cards_put_away(&self, _s: &mut State) {}

    // ---- Titlebar / header quick team switcher ----

    fn team_switcher_trigger(&self, _s: &State, _k: &Kit, _compact: bool) -> Option<El> {
        None
    }

    /// The open one of the pages' own menus.
    fn page_menu(&self, s: &State) -> Option<PageMenu> {
        crate::view::vault::page_menu(s)
    }

    // ---- Account & subscription panel ----

    fn account_leave_team(&self, _s: &mut State) {}

    fn account_pay_open(&self, _s: &State) -> bool {
        false
    }

    fn account_reward_dialog(&self, _s: &State, _k: &Kit, _view: [f32; 2]) -> Vec<El> {
        Vec::new()
    }

    // ---- Team management ----

    fn team_put_away_questions(&self, _s: &mut State) {}

    fn create_team_bot(&self, _s: &mut State, _body: Value) {}

    fn handed_workbenches(&self, _s: &State) -> Vec<(String, String)> {
        Vec::new()
    }

    fn open_handed_workbench(&self, _s: &mut State, _user: Option<String>) {}
}

/// What an edition adds to shared Bots, mail, usage, folders and approval cards.
pub trait DecoratorHooks: Send + Sync {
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

    fn approval_card(&self, _action: &Value) -> Option<ApprovalCard> {
        None
    }
}

/// Controller/worker runtime hooks for lifecycle resets, polling, and panel reads and replies.
pub trait RuntimeHooks: Send + Sync {
    /// The backend answers, for the first time or again.
    fn on_reconnected(&self, _state: &mut State) {}

    /// The backend session ended, and what was read in it with it.
    fn on_session_reset(&self, _state: &mut State) {}

    /// The window shows another workbench from here on.
    fn on_business_reset(&self, _state: &mut State) {}

    /// The lists about to be taken in name another team or person (`identity_changed`), or give
    /// this person other rights in the same team.
    fn before_team_change(&self, _state: &mut State, _identity_changed: bool) {}

    /// The lists, read again every few seconds, were taken in.
    fn after_snapshot(&self, _state: &mut State, _access_changed: bool, _team_changed: bool) {}

    /// Once a pass, when [`State::busy`] is known and before the queued actions are sent. True
    /// when the screen changed.
    fn poll(&self, _state: &mut State, _now: Instant, _tx: &mut rune::Tx) -> bool {
        false
    }

    fn on_mail_opened(&self, _state: &mut State, _island: &str) {}

    fn on_read_usage_report(&self, _state: &mut State, _days: u32) {}

    fn poll_pay(&self, _state: &mut State, _tx: &mut rune::Tx) -> bool {
        false
    }

    fn close_pay(&self) {}

    /// Reads a page that needs more than its value, or answers under another path, and sends the
    /// answer itself. False leaves the page to the usual read.
    fn handle_custom_panel_read(
        &self,
        _session: u32,
        _path: &str,
        _api: Result<&Api, String>,
        _emit: &dyn Fn(HookEvent),
    ) -> bool {
        false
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

    /// Applies a page's answer around [`crate::controller::apply_panel_default`]. `active` when
    /// the page on screen is the one that asked.
    fn apply_panel_reply(
        &self,
        state: &mut State,
        path: &str,
        value: Result<Value, String>,
        active: bool,
    ) -> bool {
        match crate::controller::apply_panel_default(state, path, value, active) {
            PanelDefaultOutcome::CachedOk => true,
            PanelDefaultOutcome::Handled(changed) => changed,
            PanelDefaultOutcome::UnhandledErr {
                error,
                surface_by_default,
            } => {
                if surface_by_default {
                    state.error = Some(error);
                }
                surface_by_default
            }
        }
    }

    /// None for a page the edition does not read.
    fn panel_read(&self, _path: &str) -> Option<PanelRead> {
        None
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
impl MobileHooks for NoopClientHooks {}
impl ClientHooks for NoopClientHooks {}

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
        assert!(hooks.session().team_login().is_none());
        assert!(!hooks.session().is_cloud_workbench(&State::default()));
        assert!(!policy.genmu_account);
        assert!(!policy.includes_feishu_channel);
        assert!(hooks.navigation().company_stage().is_none());
        assert!(!hooks.navigation().shows_owned_teams(&State::default()));
        let kit = crate::theme::kit(false);
        let page = hooks
            .navigation()
            .page(&State::default(), &kit, "account", false);
        assert!(page.content.is_none() && page.back.is_none());
        assert!(hooks.runtime().panel_read("/any").is_none());
        assert!(hooks.decorators().approval_card(&Value::Null).is_none());
    }

    #[test]
    fn a_hook_ui_event_round_trip() {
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
