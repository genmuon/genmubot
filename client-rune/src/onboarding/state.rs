use super::protocol::{Call, Kind, Request};
use super::providers;
use super::view::owned_team_counts;
use crate::model::JsonExt;
use crate::theme::tr;
use genmubot_client_core::Reply;
use rune::{Color, TextEdit};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    #[default]
    Inactive,
    Starting,
    Login,
    Browser,
    Verify,
    Consent,
    Team,
    Servers,
    Models,
    Look,
    Bot,
}

/// The Main Bot step plays as three shots: a greeting, the look, then the details.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum BotStage {
    #[default]
    Hello,
    Look,
    Details,
}

/// How long the greeting stays visible, in seconds, before the avatar picker opens.
pub(super) const HELLO: f64 = 1.4;
/// How often the server page asks again while the account's primary is offline.
pub(super) const OFFLINE_POLL: Duration = Duration::from_secs(5);

#[derive(Default)]
pub struct Onboarding {
    pub(super) phase: Phase,
    pub(super) showed_servers: bool,
    pub(super) skipped_models: bool,
    pub(super) completing_setup: bool,
    pub(super) completed: Option<CompletedSetup>,
    pub(super) session: Option<u32>,
    pub(super) queued: Option<Request>,
    pub(super) busy: bool,
    pub(super) error: Option<String>,
    /// The address that received this code. A browser sign-in may only return a masked address.
    pub(super) code_recipient: Option<String>,
    pub(super) email: TextEdit,
    pub(super) relogin_email: Option<String>,
    pub(super) code: TextEdit,
    pub(super) terms: bool,
    pub(super) consent_attempt: Option<String>,
    pub(super) restart_email_attempt: bool,
    pub(super) retry_at: Option<Instant>,
    pub(super) policies: Vec<(String, String)>,
    pub(super) policy_open: Option<usize>,
    pub(super) browser: Option<(String, String)>,
    /// Which account button sent the owner to the browser, for the waiting card's mark.
    pub(super) browser_via: Option<&'static str>,
    pub(super) browser_open: Option<String>,
    pub(super) browser_return: bool,
    pub(super) account: Option<String>,
    pub(super) hosts: Vec<Value>,
    pub(super) owned_teams: Value,
    pub(super) offline_team_deletion: Option<String>,
    pub(super) team_reconnect_failed: bool,
    pub(super) primary: Option<String>,
    /// The relay lets this computer replace a primary that is gone.
    pub(super) supports_offline_replace: bool,
    pub(super) host: Option<String>,
    pub(super) restore: bool,
    /// Pure local open-source build without GenmuID sign-in or server picker.
    pub(super) local_only: bool,
    /// This device just activated itself as a brand-new local primary and restarted, so
    /// reconnecting to it must continue into `Phase::Models` and `Phase::Bot`.
    pub(super) local_setup: bool,
    /// Waiting on the server list of an account with no primary and no teams: an empty one
    /// skips the server step.
    pub(super) first_server: bool,
    /// Only advance after the refreshed catalogue confirms every selected CLI is ready.
    pub(super) setup_finished: bool,
    pub(super) customize: bool,
    /// A move of the primary to this computer: what the backend last said.
    pub(super) moving: Value,
    /// The owner chose to replace the offline primary: the ways to do it are open.
    pub(super) recovering: Option<String>,
    /// The page is asking about an offline primary on its own: it looks idle meanwhile.
    pub(super) polling: bool,
    /// What the owner pressed while it asked: sent in place of its answer.
    pub(super) deferred: Option<Request>,
    /// A signed-in launch reconnecting on its own: no cards, only the hopping Bots.
    pub(super) quiet: bool,
    /// A launch's team reconnect failed. The kept sign-in turns every other one away, so a phone
    /// offers to leave it.
    pub(super) kept_team: bool,
    pub(super) server_lookup_failed: bool,
    pub(super) main: Value,
    pub(super) requires_full: bool,
    pub(super) platform: String,
    pub(super) providers: Vec<Value>,
    /// Direct-API vendor presets from `/providers`, excluding `opencode-console` and `vertex`.
    pub(super) presets: Vec<Value>,
    /// The ticked models in tick order; the first one runs the main Bot.
    pub(super) picked: Vec<String>,
    /// Free models (OpenCode) or the owner's own AI subscription; `None` until chosen.
    pub(super) own_models: Option<bool>,
    /// The model being installed or signed in, or set on the main Bot.
    pub(super) provider: Option<String>,
    /// The API-key vendor being assigned to the main Bot, when bypassing CLI login.
    pub(super) vendor: Option<String>,
    /// Whether the quick API Key entry drawer is expanded on the models step.
    pub(super) vendor_open: bool,
    /// Selected direct-API preset id in the quick API Key drawer.
    pub(super) vendor_preset: Option<String>,
    /// Secret API Key input in the quick API Key drawer.
    pub(super) vendor_key: TextEdit,
    /// Inline error shown directly under the quick API Key input.
    pub(super) vendor_error: Option<String>,
    pub(super) job: Option<String>,
    pub(super) job_status: Value,
    pub(super) cli_code: TextEdit,
    pub(super) cli_submission: Option<(String, usize, bool, u64)>,
    pub(super) cli_revision: u64,
    pub(super) poll_at: Option<Instant>,
    pub(super) allow_full: bool,
    pub(super) look: crate::view::bot_avatar::Look,
    pub(super) bot_name: TextEdit,
    pub(super) stage: BotStage,
    /// When the greeting moves on, on the app clock; set by the first tick that sees it.
    pub(super) hello_until: Option<f64>,
    pub(super) team: TeamForm,
    /// A team link that arrived while another page was up, for the next time sign-in shows.
    pub(super) link: Option<crate::hooks::TeamLink>,
    /// This device's first run: the language is picked before the sign-in card.
    pub language_first: bool,
    pub(super) first_run: bool,
    /// Only rows touched during setup can override an existing workbench look.
    pub(crate) look_edits: std::collections::BTreeSet<&'static str>,
    pub(super) telemetry_started_at: Option<Instant>,
    pub(super) telemetry_seen_steps: u8,
    pub(super) telemetry_auto_model: bool,
    pub(super) telemetry_events: Vec<(&'static str, Value)>,
}

#[derive(Default)]
pub(super) struct TeamForm {
    pub(super) company: TextEdit,
    pub(super) user: TextEdit,
    pub(super) password: TextEdit,
    pub(super) pending: Option<String>,
}

impl TeamForm {
    pub(super) fn new(link: Option<crate::hooks::TeamLink>) -> Self {
        let link = link.unwrap_or_default();
        Self {
            company: TextEdit::new(&link.company),
            user: TextEdit::new(&link.user),
            password: TextEdit::default().secure(),
            pending: None,
        }
    }

    pub(super) fn names(&self, hooks: &dyn crate::hooks::ClientHooks) -> Option<(String, String)> {
        hooks
            .session()
            .team_login()
            .and_then(|t| t.form_names(&self.company.text, &self.user.text))
    }

    pub(super) fn secret(&self) -> Option<String> {
        (!self.password.text.is_empty()).then(|| self.password.text.clone())
    }
}

pub(super) fn primary_bot(value: &Value) -> Option<&Value> {
    value.list("bots").iter().find(|bot| bot["main"] == true)
}

pub const TERMS_URL: &str = "https://account.genmugame.com/terms/";
pub const PRIVACY_URL: &str = "https://account.genmugame.com/privacy/";

pub fn valid_email(raw: &str) -> bool {
    raw.trim().contains('@') && raw.len() <= 254
}

pub fn valid_code(code: &str) -> bool {
    code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit())
}

impl Onboarding {
    pub(crate) fn has_active_preedit(&self) -> bool {
        self.email.preedit().is_some()
            || self.code.preedit().is_some()
            || self.vendor_key.preedit().is_some()
            || self.cli_code.preedit().is_some()
            || self.bot_name.preedit().is_some()
            || self.team.company.preedit().is_some()
            || self.team.user.preedit().is_some()
            || self.team.password.preedit().is_some()
            || self.look.has_active_preedit()
    }
}

// The progress follows the path the user actually takes, including a return
// to Models. A resumed session or an automatic local server adds no fake step.
pub(super) struct CompletedSetup {
    pub(super) progress: Vec<Phase>,
    pub(super) avatar: Value,
    pub(super) until: f64,
}

impl Onboarding {
    pub fn desktop() -> Self {
        Self {
            phase: Phase::Starting,
            quiet: true,
            ..Self::default()
        }
    }

    #[cfg(any(test, not(any(target_os = "ios", target_os = "android"))))]
    pub(crate) fn relogin(saved: Option<String>) -> Self {
        Self {
            relogin_email: saved.filter(|email| {
                email.len() <= 254
                    && !email.chars().any(|c| c.is_whitespace() || c.is_control())
                    && email.split_once('@').is_some_and(|(name, domain)| {
                        !name.is_empty() && !domain.is_empty() && !domain.contains('@')
                    })
            }),
            ..Self::desktop()
        }
    }

    /// A synthetic setup screen for headless scenes; nothing here reaches a service.
    #[cfg(any(test, feature = "fixtures"))]
    pub(crate) fn fixture(step: &str) -> Self {
        let mut o = Self {
            phase: match step {
                "models" | "models-choice" => Phase::Models,
                "look" => Phase::Look,
                "servers" | "servers-offline" => Phase::Servers,
                step if step.starts_with("bot") => Phase::Bot,
                "verify" => Phase::Verify,
                _ => Phase::Login,
            },
            session: None,
            account: Some("fixture-owner".into()),
            platform: "macos".into(),
            showed_servers: true,
            customize: step == "look" || step.starts_with("bot"),
            main: json!({"id":"fixture-main","name":"Genmubot","provider":"codex","main":true}),
            ..Self::default()
        };
        o.providers = ["codex", "claude", "cursor", "antigravity", "opencode"]
            .iter()
            .enumerate()
            .map(|(i, id)| {
                json!({"id":id,"name":match *id {
                "codex" => "Codex", "claude" => "Claude Code", "cursor" => "Grok Build",
                "antigravity" => "Antigravity", _ => "OpenCode"},
                "enabled":true,"installed":i < 3,"signed_in":i < 2})
            })
            .collect();
        o.picked = vec!["codex".into(), "claude".into()];
        o.provider = Some("codex".into());
        o.own_models = (step != "models-choice").then_some(false);
        if step == "verify" {
            o.email = TextEdit::new("owner@example.test");
            o.code_recipient = Some(o.email.text.clone());
        }
        if step == "servers" {
            o.hosts = vec![
                json!({"id":"mini","name":"Mac mini","online":true}),
                json!({"id":"nas","name":"Studio NAS","online":false}),
            ];
        }
        if step == "servers-offline" {
            let lang = genmubot_client_core::i18n::current();
            let loc = |zh: &'static str, en: &'static str, ja: &'static str| {
                crate::fixtures::loc_lang(lang, zh, en, ja)
            };
            o.primary = Some("home".into());
            o.hosts = vec![
                json!({"id":"home","name":loc("摸鱼王", "Home Mac", "自宅 Mac"),"online":false}),
            ];
            o.supports_offline_replace = true;
            o.owned_teams = json!({"teams":[
                {"id":"game","name":loc("株式会社幻夢ゲーム", "Genmu Game Inc.", "株式会社幻夢ゲーム"),"host":{"online":true}},
                {"id":"tech","name":loc("株式会社幻夢テクノロジー", "Genmu Tech Inc.", "株式会社幻夢テクノロジー")}
            ]});
            o.error = Some(genmubot_client_core::i18n::t_server("主服务器离线"));
        }
        if let Some(rest) = step.strip_prefix("team") {
            let hooks = crate::hooks::default_hooks();
            o.open_team(hooks.session().team_login().and_then(|t| {
                t.parse_link(
                    "genmubot://team?company=d2431335-bcb6-469a-a688-c36f616637aa&user=tanaka",
                )
            }));
            if rest == "-pending" {
                o.team.pending = Some("382 917".into());
            }
        }
        if step.starts_with("bot") {
            o.bot_step();
            o.stage = match step {
                "bot-look" => BotStage::Look,
                "bot-details" => BotStage::Details,
                _ => BotStage::Hello,
            };
        }
        o
    }

    pub(crate) fn edited_look(&mut self, key: &'static str) {
        if self.active() {
            self.look_edits.insert(key);
        }
    }

    pub(crate) fn active(&self) -> bool {
        self.phase != Phase::Inactive
    }

    pub(crate) fn is_quiet_startup(&self) -> bool {
        self.quiet
            && self.error.is_none()
            && !self.language_first
            && match self.phase {
                Phase::Starting | Phase::Servers => true,
                Phase::Team => self.team.pending.is_none(),
                _ => false,
            }
    }

    pub(crate) fn requires_auth_or_signed_out(&self) -> bool {
        matches!(
            self.phase,
            Phase::Login | Phase::Browser | Phase::Verify | Phase::Consent
        ) || (self.phase == Phase::Team && !self.quiet && self.account.is_none())
            || (self.phase == Phase::Team && self.kept_team && self.error.is_some())
            || (self.phase == Phase::Starting && self.error.is_some() && self.account.is_none())
    }

    pub fn open_servers(&mut self) {
        if self.active() {
            return;
        }
        *self = Self {
            quiet: false,
            ..Self::desktop()
        };
        self.queue(Request::Session { restore: false });
    }

    pub(crate) fn take_request(&mut self) -> Option<Request> {
        if self.queued.is_none()
            && !self.busy
            && self.poll_at.is_some_and(|at| at <= Instant::now())
        {
            self.poll_at = None;
            if let Some((id, _)) = &self.browser {
                self.call(Call::BrowserStatus(id.clone()));
            } else if let Some(job) = &self.job {
                self.call(Call::Job(job.clone()));
            } else if self.phase == Phase::Team && self.team.pending.is_some() {
                self.team_submit();
            } else if self.moving["state"] == "working" {
                self.call(Call::Move(None));
            } else if self.phase == Phase::Servers && self.primary_offline() {
                if self.recovering.is_some() {
                    // Not while the owner is choosing how to replace it: asked again after.
                    self.poll_at = Some(Instant::now() + OFFLINE_POLL);
                } else {
                    self.call(Call::Hosts);
                    self.polling = true;
                }
            }
        }
        self.queued.take()
    }

    pub(crate) fn take_browser_url(&mut self) -> Option<String> {
        self.browser_open.take()
    }

    pub(crate) fn take_browser_return(&mut self) -> bool {
        std::mem::take(&mut self.browser_return)
    }

    pub(crate) fn browser_launch_failed(&mut self) {
        self.error = Some(tr("无法打开系统浏览器。"));
    }

    /// Moves the greeting on once it has been read; true when the screen changed.
    pub(crate) fn tick(&mut self, now: f64, tx: &mut rune::Tx) -> bool {
        if let Some(result) = &self.completed {
            if now < result.until {
                tx.wake_at(result.until);
                return false;
            }
            self.completed = None;
            tx.animated();
            return true;
        }
        if self.phase != Phase::Bot || self.stage != BotStage::Hello {
            return false;
        }
        let at = *self.hello_until.get_or_insert(now + HELLO);
        if now < at {
            tx.wake_after(Duration::from_secs_f64(at - now));
            return false;
        }
        self.stage = BotStage::Look;
        true
    }

    pub(crate) fn wake_after(&self) -> Option<Duration> {
        let now = Instant::now();
        // Also wake when the resend cooldown ends, so the button comes back by itself.
        [self.poll_at, self.retry_at.filter(|at| *at > now)]
            .into_iter()
            .flatten()
            .min()
            .map(|at| at.saturating_duration_since(now))
    }

    pub(super) fn can_resend(&self) -> bool {
        self.retry_at.is_none_or(|at| at <= Instant::now())
    }

    pub(super) fn queue(&mut self, request: Request) {
        if !self.busy {
            self.error = None;
            self.busy = true;
            self.queued = Some(request);
        } else if self.polling {
            self.deferred = Some(request);
        }
    }

    pub(super) fn call(&mut self, call: Call) {
        if let Some(session) = self.session {
            self.queue(Request::Call { session, call });
        }
    }

    /// A list of personal workbenches supports connecting without moving any data.
    pub(super) fn workbenches(&self) -> bool {
        self.hosts.iter().any(|host| host["workbench"] == true)
    }

    /// The account's primary is listed and not online.
    pub(super) fn primary_offline(&self) -> bool {
        self.primary.as_ref().is_some_and(|primary| {
            self.hosts
                .iter()
                .any(|host| host["id"] == primary.as_str() && host["online"] != true)
        })
    }

    /// Replacing is offered only for a primary that is gone, never next to one that answers.
    pub(super) fn can_take_over(&self) -> bool {
        self.supports_offline_replace && !self.workbenches() && self.primary_offline()
    }

    pub(super) fn take_over(&mut self, mut body: Value) {
        if !self.can_take_over() {
            return;
        }
        let Some(expected) = self
            .recovering
            .take()
            .filter(|id| self.primary.as_ref() == Some(id))
        else {
            return;
        };
        body["offline_from"] = expected.into();
        self.error = None;
        self.call(Call::Move(Some(body)));
    }

    pub(super) fn select(&mut self, host: Option<String>) {
        self.host = host.clone();
        self.main = Value::Null;
        self.call(Call::Select(host));
    }

    pub(super) fn show_servers(&mut self) {
        self.show_servers_page();
        self.call(Call::Hosts);
    }

    pub(super) fn show_servers_page(&mut self) {
        self.phase = Phase::Servers;
        self.showed_servers = true;
        self.vendor_open = false;
        self.clear_vendor_draft();
    }

    pub(super) fn show_servers_after_team_failure(&mut self) {
        self.team_reconnect_failed = true;
        self.show_servers();
    }

    pub(super) fn finish(&mut self) {
        self.finish_with(true);
    }

    /// Completes first-run onboarding and signals the controller to
    /// carry the language, appearance, and developer mode choices into the initial preferences.
    pub(super) fn finish_new_setup(&mut self) {
        self.finish_with(false);
    }

    pub(super) fn finish_with(&mut self, preserve_navigation: bool) {
        if let (Some(session), Some(bot)) = (self.session, self.main["id"].as_str())
            && self.account.is_some()
        {
            self.completing_setup = !preserve_navigation;
            self.queue(Request::Complete {
                session,
                bot: bot.to_owned(),
                preserve_navigation,
            });
        }
    }

    pub(crate) fn finished(&mut self, result: Result<(), String>, tx: &mut rune::Tx) {
        self.busy = false;
        match result {
            Ok(()) => {
                let mut telemetry_events = std::mem::take(&mut self.telemetry_events);
                if self.completing_setup {
                    let duration_sec = self
                        .telemetry_started_at
                        .map_or(0, |started| started.elapsed().as_secs());
                    telemetry_events.push((
                        "onboarding.completed",
                        json!({
                            "total_duration_sec": duration_sec,
                        }),
                    ));
                }
                let mut progress = self.setup_steps();
                if self.skipped_models {
                    progress.retain(|step| *step != Phase::Models);
                }
                let completed = (self.completing_setup && !progress.is_empty()).then(|| {
                    let until = tx.clock() + 0.82;
                    tx.wake_at(until);
                    tx.animated();
                    CompletedSetup {
                        progress,
                        avatar: self.step_avatar(),
                        until,
                    }
                });
                *self = Self {
                    completed,
                    telemetry_events,
                    ..Self::default()
                };
            }
            Err(error) => {
                self.quiet = false;
                self.error = Some(error);
            }
        }
    }

    pub(crate) fn session(&mut self, session: Option<u32>, result: Reply, restore: bool) {
        self.session_with(
            session,
            result,
            restore,
            crate::hooks::default_hooks()
                .policy()
                .local_only_skips_login,
        );
    }

    pub(crate) fn session_with(
        &mut self,
        session: Option<u32>,
        result: Reply,
        restore: bool,
        local_only_skips_login: bool,
    ) {
        *self = Self {
            session,
            quiet: false,
            link: self.link.take(),
            relogin_email: self.relogin_email.take(),
            language_first: self.language_first,
            first_run: self.first_run,
            look_edits: std::mem::take(&mut self.look_edits),
            telemetry_started_at: self.telemetry_started_at,
            telemetry_seen_steps: self.telemetry_seen_steps,
            telemetry_events: std::mem::take(&mut self.telemetry_events),
            ..Self::desktop()
        };
        match result {
            Ok(data) if data["team"].is_object() => {
                self.relogin_email = None;
                self.quiet = restore;
                self.team_reply(data);
            }
            Ok(data) => {
                if local_only_skips_login && data["local_only"] == true {
                    self.local_only = true;
                    self.account = Some("local".into());
                    if self.language_first {
                        self.phase = Phase::Login;
                        return;
                    }
                    self.quiet = true;
                    self.language_first = false;
                    if let Some(session) = session {
                        self.queue(Request::Complete {
                            session,
                            bot: data["main_bot"].as_str().unwrap_or_default().to_owned(),
                            preserve_navigation: restore,
                        });
                    }
                    return;
                }
                let relogin_email = self.relogin_email.take();
                self.account = data["account"]["genmu_id"].as_str().map(str::to_owned);
                self.primary = data["primary"]["id"].as_str().map(str::to_owned);
                self.owned_teams = data.get("owned_teams").cloned().unwrap_or(Value::Null);
                if self.account.is_some() {
                    let (active_teams, online_teams) = owned_team_counts(&self.owned_teams);
                    if let Some(error) = data["connection_error"].as_str() {
                        self.phase = Phase::Servers;
                        self.server_lookup_failed = true;
                        self.error = Some(genmubot_client_core::i18n::t_server(error));
                    } else if let Some(id) = data["active_team"]["id"].as_str() {
                        self.phase = Phase::Servers;
                        self.quiet = restore;
                        self.call(Call::ResumeOwnedTeam(
                            data["active_team"]["host"].is_null().then(|| id.to_owned()),
                        ));
                    } else if self.primary.is_none() && active_teams == 1 && online_teams.len() == 1
                    {
                        self.phase = Phase::Servers;
                        self.quiet = restore;
                        self.call(Call::ResumeOwnedTeam(Some(online_teams[0].clone())));
                    } else if !online_teams.is_empty()
                        || (data["workbenches"] == true && data["primary"]["online"] == false)
                    {
                        self.show_servers();
                    } else if let Some(primary) = data["primary"]["id"].as_str() {
                        self.phase = Phase::Servers;
                        self.restore = restore;
                        self.local_setup = !restore;
                        self.quiet = restore;
                        self.select(Some(primary.to_owned()));
                    } else if PHONE {
                        self.show_servers();
                    } else {
                        // Likely a new account: once its server list is confirmed empty, there
                        // is nothing to choose and this computer becomes its primary.
                        self.phase = Phase::Starting;
                        self.first_server = true;
                        self.call(Call::Hosts);
                    }
                } else if data["configured"] != true {
                    self.error = Some(tr("安装包缺少 GenmuID 应用配置。"));
                } else {
                    // A phone whose last sign-in was a team one opens on the team page.
                    let hooks = crate::hooks::default_hooks();
                    self.enter_login(
                        hooks
                            .session()
                            .team_login()
                            .and_then(|t| t.link_from_value(&data["last_team"])),
                    );
                    if self.phase == Phase::Login
                        && let Some(email) = relogin_email
                    {
                        self.email = TextEdit::new(&email);
                        self.start(genmubot_client_core::i18n::current().to_owned());
                        if self.busy {
                            self.phase = Phase::Verify;
                        }
                    }
                }
            }
            Err(error) => self.error = Some(error),
        }
    }

    /// Back at signing in. A phone signs in on GenmuSDK's own page, which opens unasked, unless
    /// a team link or the last team sign-in opens the team page instead.
    pub(super) fn enter_login(&mut self, last_team: Option<crate::hooks::TeamLink>) {
        self.phase = Phase::Login;
        if let Some(link) = self.link.take().or(last_team) {
            self.open_team(Some(link));
        } else if PHONE && !self.language_first {
            self.call(Call::Login);
        }
    }

    pub(super) fn language_chosen(&mut self) {
        self.first_run |= self.language_first;
        self.language_first = false;
        if self.local_only {
            self.phase = Phase::Starting;
            self.call(Call::ConnectLocal);
        } else if self.phase == Phase::Login {
            self.enter_login(None);
        }
    }

    /// After signing out: the setup screen starts over, keeping a team link still to open.
    pub(crate) fn reopen(&mut self) {
        *self = Self {
            link: self.link.take(),
            relogin_email: self.relogin_email.take(),
            ..Self::desktop()
        };
    }

    /// A `genmubot://team?…` link: the team page, filled in, on the sign-in screen; kept for
    /// the next sign-in screen while anything else is up. True when the link was one.
    pub fn team_link(&mut self, raw: &str) -> bool {
        let hooks = crate::hooks::default_hooks();
        let Some(link) = hooks.session().team_login().and_then(|t| t.parse_link(raw)) else {
            return false;
        };
        if matches!(self.phase, Phase::Login | Phase::Team) && !self.busy {
            self.open_team(Some(link));
        } else {
            self.link = Some(link);
        }
        true
    }

    /// On the team sign-in page, so a team reply is a fresh sign-in, not a launch's reconnect.
    pub(crate) fn on_team_page(&self) -> bool {
        self.phase == Phase::Team
    }

    /// Without a link of its own, a team link that came while GenmuSDK's page was up fills it.
    pub(super) fn open_team(&mut self, link: Option<crate::hooks::TeamLink>) {
        self.phase = Phase::Team;
        self.account = None;
        self.error = None;
        self.code_recipient = None;
        self.poll_at = None;
        self.team = TeamForm::new(link.or_else(|| self.link.take()));
    }

    pub(super) fn leave_team(&mut self) {
        self.poll_at = None;
        self.team.pending = None;
        self.account = None;
        self.error = None;
        self.phase = Phase::Login;
    }

    pub(super) fn team_submit(&mut self) {
        let hooks = crate::hooks::default_hooks();
        let (Some((company, user)), Some(password)) =
            (self.team.names(hooks.as_ref()), self.team.secret())
        else {
            return;
        };
        self.call(Call::Team {
            company,
            user,
            password,
        });
    }

    /// The entry's answer: wait for the admin, or open the workbench.
    pub(super) fn team_reply(&mut self, value: Value) {
        if value["pending"] == true {
            self.team.pending = Some(value["code"].as_str().unwrap_or_default().to_owned());
            // Asked again while the page is open, until the admin approves this device.
            self.poll_at = Some(Instant::now() + Duration::from_secs(3));
            return;
        }
        self.team.pending = None;
        let hooks = crate::hooks::default_hooks();
        let Some(team_login) = hooks.session().team_login() else {
            self.error = Some(tr("登录未完成，请重试。"));
            return;
        };
        let Some(identity) = team_login.identity(&value["team"]) else {
            self.error = Some(tr("登录未完成，请重试。"));
            return;
        };
        self.phase = Phase::Team;
        self.account = Some(identity);
        self.kept_team = true;
        self.team = TeamForm::new(team_login.link_from_value(&value["team"]));
        self.call(Call::TeamResume);
    }

    pub(super) fn team_workbench(&mut self, value: Value) {
        let Some(bot) = primary_bot(&value) else {
            self.error = Some(tr("这台服务器没有可用的主 Bot。"));
            return;
        };
        // Like another device joining its primary: the workbench is set up already.
        self.main = bot.clone();
        self.finish();
    }

    pub(super) fn start(&mut self, locale: String) {
        let email = self.email.text.trim().to_owned();
        if valid_email(&email) {
            self.call(Call::Start { email, locale });
        }
    }

    /// The sign-in card's email key: like Google and Apple, only once the terms are ticked,
    /// so a new account isn't asked a second time after its code.
    pub(super) fn submit_email(&mut self) {
        if self.terms {
            self.start(genmubot_client_core::i18n::current().to_owned());
        } else {
            self.error = Some(tr("请先同意用户协议和隐私政策。"));
        }
    }

    pub(super) fn verify(&mut self) {
        let code = self.code.text.trim().to_owned();
        if valid_code(&code) {
            self.code = TextEdit::default();
            self.call(Call::Verify {
                code,
                accepted: self.terms,
            });
        }
    }

    pub(super) fn resend_code(&mut self) {
        let locale = genmubot_client_core::i18n::current().to_owned();
        if self.restart_email_attempt {
            self.start(locale);
        } else {
            self.call(Call::Resend {
                email: self.email.text.trim().to_owned(),
                locale,
            });
        }
    }

    /// The first ticked model still to install or sign in; once all are connected, the first one.
    pub(super) fn next_model(&self) -> Option<&Value> {
        let picked = || {
            self.picked
                .iter()
                .filter_map(|id| self.providers.iter().find(|item| item["id"] == *id))
        };
        picked()
            .find(|item| !connected_cli(item))
            .or_else(|| picked().next())
    }

    /// Free models need nothing but OpenCode, which only this choice installs.
    pub(super) fn offers_free(&self) -> bool {
        self.providers.iter().any(|item| item["id"] == "opencode")
    }

    pub(super) fn choose_free(&mut self) {
        self.vendor_open = false;
        self.clear_vendor_draft();
        self.own_models = Some(true);
        self.picked = vec!["opencode".into()];
        self.model_action();
    }

    pub(super) fn choose_own(&mut self) {
        self.own_models = Some(false);
        // A CLI signed in before Genmubot was installed is found and ticked already.
        self.picked = self
            .providers
            .iter()
            .filter(|item| item["id"] != "opencode")
            .filter(|item| connected_cli(item))
            .filter_map(|item| item["id"].as_str().map(str::to_owned))
            .collect();
        if self.picked.is_empty() {
            let own = self
                .providers
                .iter()
                .filter(|item| item["id"] != "opencode")
                .find(|item| item["id"] == self.main["provider"])
                .or_else(|| self.providers.iter().find(|item| item["id"] != "opencode"));
            self.picked
                .extend(own.and_then(|item| item["id"].as_str()).map(str::to_owned));
        }
    }

    pub(super) fn toggle_model(&mut self, id: String) {
        if let Some(at) = self.picked.iter().position(|picked| *picked == id) {
            // One model always stays ticked; the main Bot needs it.
            if self.picked.len() > 1 {
                self.picked.remove(at);
            }
        } else {
            self.picked.push(id);
        }
    }

    pub(super) fn model_action(&mut self) {
        let Some(item) = self.next_model() else {
            return;
        };
        let Some(provider) = item["id"].as_str().map(str::to_owned) else {
            return;
        };
        let item = item.clone();
        self.vendor_open = false;
        self.clear_vendor_draft();
        self.provider = Some(provider.clone());
        self.vendor = None;
        if connected_cli(&item) {
            let model = (self.platform == "windows" && provider == "opencode")
                .then(|| item["models"][0]["id"].as_str().map(str::to_owned))
                .flatten();
            if self.main["provider"] == provider
                && self.main["vendor"].is_null()
                && model
                    .as_deref()
                    .is_none_or(|model| self.main["model"] == model)
            {
                self.models_done();
            } else if let Some(bot) = self.main["id"].as_str() {
                self.call(Call::SetProvider {
                    bot: bot.to_owned(),
                    provider,
                    vendor: None,
                    model,
                });
            }
        } else {
            let install = item["installed"] != true;
            self.call(Call::Setup { provider, install });
        }
    }

    pub(super) fn selected_preset(&self) -> Option<&Value> {
        self.vendor_preset
            .as_deref()
            .and_then(|id| self.presets.iter().find(|preset| preset["id"] == id))
            .or_else(|| self.presets.first())
    }

    pub(super) fn clear_vendor_draft(&mut self) {
        self.vendor_key = TextEdit::default().secure();
        self.vendor_error = None;
    }

    pub(super) fn toggle_vendor_entry(&mut self) {
        self.vendor_open = !self.vendor_open;
        if self.vendor_open {
            if self.selected_preset().is_some() && self.vendor_preset.is_none() {
                self.vendor_preset = self
                    .presets
                    .first()
                    .and_then(|preset| preset["id"].as_str().map(str::to_owned));
            }
            let current = self.vendor_key.text.clone();
            self.vendor_key = TextEdit::new(current).secure();
            self.vendor_error = None;
        } else {
            self.clear_vendor_draft();
        }
    }

    pub(super) fn pick_vendor_preset(&mut self, id: String) {
        self.vendor_preset = Some(id);
        self.vendor_error = None;
    }

    pub(super) fn submit_vendor_key(&mut self) {
        if self.busy {
            return;
        }
        let Some(preset) = self.selected_preset() else {
            return;
        };
        let key_optional = crate::composition::models::is_key_optional_vendor(preset);
        let Some(id) = preset["id"].as_str().map(str::to_owned) else {
            return;
        };
        let api_key = if key_optional {
            String::new()
        } else {
            self.vendor_key.text.trim().to_owned()
        };
        if !key_optional && api_key.is_empty() {
            return;
        }
        self.vendor_error = None;
        self.error = None;
        self.call(Call::SaveVendor { id, api_key });
    }

    pub(super) fn submit_cli_code(&mut self) {
        if self.busy
            || self.job_status["stage"] != "signing_in"
            || self.job_status["takes_code"] != true
        {
            return;
        }
        let (Some(provider), Some(job)) = (self.provider.clone(), self.job.clone()) else {
            return;
        };
        if self.job_status["id"] != job || !providers::valid_code(&self.cli_code.text) {
            return;
        }
        self.cli_submission = Some((
            job.clone(),
            self.job_status["output"].as_str().unwrap_or("").len(),
            false,
            self.cli_revision,
        ));
        self.call(Call::Code {
            provider,
            job,
            code: self.cli_code.text.trim().to_owned(),
        });
    }

    pub(super) fn cli_feedback(&self) -> Option<String> {
        let (job, after, true, _) = self.cli_submission.as_ref()? else {
            return None;
        };
        if self.job.as_deref() != Some(job.as_str()) {
            return None;
        }
        let output = self.job_status["output"].as_str().unwrap_or("");
        let answer = output.get(*after..).unwrap_or(output).trim();
        Some(if answer.is_empty() {
            tr("已提交，等 CLI 确认…")
        } else {
            answer.to_owned()
        })
    }

    pub(super) fn needs_file_consent(&self) -> bool {
        self.requires_full && self.main["access"] != "full"
    }

    pub(super) fn skip_models(&mut self) {
        self.skipped_models = true;
        if self.customize {
            self.look_step();
        } else if self.needs_file_consent() {
            self.bot_step();
            self.stage = BotStage::Details;
        } else {
            self.vendor_open = false;
            self.clear_vendor_draft();
            self.finish_new_setup();
        }
    }

    pub(super) fn models_done(&mut self) {
        self.skipped_models = false;
        let auto_detected = std::mem::take(&mut self.telemetry_auto_model);
        let (provider_kind, provider_id) = if self.vendor.is_some() {
            ("api", "api_vendor")
        } else {
            match self.provider.as_deref().unwrap_or("opencode") {
                "opencode"
                    if !self
                        .providers
                        .iter()
                        .any(|item| item["id"] == "opencode" && item["account"].is_string()) =>
                {
                    ("free_opencode", "opencode")
                }
                "claude" => ("cli", "claude_code"),
                "codex" => ("cli", "codex"),
                "antigravity" => ("cli", "antigravity"),
                "cursor" => ("cli", "cursor"),
                "opencode" => ("cli", "opencode"),
                _ => ("cli", "other"),
            }
        };
        self.telemetry_events.push((
            "onboarding.model_ready",
            json!({
                "provider_kind": provider_kind,
                "provider_id": provider_id,
                "auto_detected": auto_detected,
            }),
        ));
        if self.customize {
            self.look_step();
        } else if self.needs_file_consent() {
            // Skip decoration, never the explicit Windows file-access choice.
            self.bot_step();
            self.stage = BotStage::Details;
        } else {
            self.vendor_open = false;
            self.clear_vendor_draft();
            self.finish_new_setup();
        }
    }

    pub(super) fn look_step(&mut self) {
        self.phase = Phase::Look;
        self.customize = true;
        self.vendor_open = false;
        self.clear_vendor_draft();
        self.code_recipient = None;
        self.error = None;
    }

    pub(super) fn bot_step(&mut self) {
        self.phase = Phase::Bot;
        self.vendor_open = false;
        self.clear_vendor_draft();
        self.code_recipient = None;
        self.look = crate::view::bot_avatar::Look::from_bot(&self.main);
        self.bot_name = TextEdit::new(self.main["name"].as_str().unwrap_or("Genmubot"));
        self.allow_full = false;
        self.stage = BotStage::Hello;
        self.hello_until = None;
    }

    pub(super) fn bot_ready(&self) -> bool {
        let name = self.bot_name.text.trim();
        !name.is_empty()
            && name.chars().count() <= 40
            && self.look.valid()
            // Windows only runs Full access bots (server runner.rs), so the box is required there.
            && (!self.needs_file_consent() || self.allow_full)
    }

    pub(super) fn save_bot(&mut self) {
        let Some(bot) = self.main["id"].as_str().map(str::to_owned) else {
            return;
        };
        if !self.bot_ready() {
            return;
        }
        let name = self.bot_name.text.trim().to_owned();
        let mut fields = self.look.preview("🤖");
        fields["name"] = json!(name);
        if self.allow_full {
            fields["access"] = json!("full");
            fields["confirm_full"] = json!(true);
        }
        self.call(Call::SaveBot { bot, fields });
    }

    pub(super) fn later(&mut self) {
        self.poll_at = Some(Instant::now() + Duration::from_millis(1200));
    }

    pub(super) fn signed_in(&mut self, value: &Value) {
        self.consent_attempt = None;
        self.account = value["account"]["genmu_id"].as_str().map(str::to_owned);
        if self.account.is_some() {
            self.code_recipient = None;
            self.quiet = true;
            self.call(Call::Session);
        } else {
            self.error = Some(tr("登录未完成，请重试。"));
        }
    }

    pub(crate) fn reply(&mut self, kind: Kind, result: Reply) {
        if let Kind::Code { job, session } | Kind::Job { job, session } = &kind
            && (self.job.as_deref() != Some(job.as_str()) || self.session != *session)
        {
            return;
        }
        if std::mem::take(&mut self.polling)
            && let Some(request) = self.deferred.take()
        {
            // The owner acted while the page asked on its own: theirs goes now.
            self.queued = Some(request);
            return;
        }
        self.busy = false;
        let value = match result {
            Ok(value) => value,
            Err(error) => {
                self.quiet = false;
                if matches!(kind, Kind::BrowserStatus | Kind::BrowserCancel) {
                    self.browser = None;
                    self.phase = Phase::Login;
                }
                if matches!(kind, Kind::Providers) {
                    self.setup_finished = false;
                }
                if matches!(kind, Kind::Start { .. }) {
                    self.phase = Phase::Login;
                }
                if matches!(kind, Kind::Consent { expired: true }) {
                    self.consent_attempt = None;
                    self.restart_email_attempt = true;
                    self.phase = Phase::Verify;
                }
                if matches!(kind, Kind::Select) && std::mem::take(&mut self.restore) {
                    self.call(Call::Hosts);
                }
                if matches!(kind, Kind::SelectOwnedTeam) {
                    self.show_servers_after_team_failure();
                } else if matches!(kind, Kind::Session) && !self.server_lookup_failed {
                    self.show_servers();
                }
                if matches!(kind, Kind::Job { .. })
                    || (matches!(kind, Kind::Move) && self.moving["state"] == "working")
                {
                    self.later();
                }
                if matches!(kind, Kind::Hosts) && std::mem::take(&mut self.first_server) {
                    self.show_servers_page();
                }
                if matches!(kind, Kind::Hosts | Kind::Move) {
                    // Unconfirmed by the relay: no replacing until it answers again.
                    self.supports_offline_replace = false;
                    self.recovering = None;
                }
                if matches!(kind, Kind::Hosts) && self.primary_offline() {
                    self.poll_at = Some(Instant::now() + OFFLINE_POLL);
                }
                if matches!(kind, Kind::Team) && self.phase != Phase::Login {
                    self.phase = Phase::Team;
                    self.team.pending = None;
                    self.poll_at = None;
                }
                if matches!(kind, Kind::SaveVendor) {
                    self.vendor_error = Some(error);
                    return;
                }
                self.error = Some(error);
                return;
            }
        };
        match kind {
            Kind::Login if value["team_sign_in"] == true => self.open_team(None),
            // Closing the sign-in page says nothing; a team link that came meanwhile opens now.
            Kind::Login if value["account"].is_null() => {
                if self.link.is_some() {
                    self.open_team(None);
                }
            }
            Kind::Login => self.signed_in(&value),
            // Gone back to the sign-in card while it was on its way.
            Kind::Team if self.phase == Phase::Login => {}
            Kind::Team => self.team_reply(value),
            Kind::TeamResume if self.phase == Phase::Team && self.account.is_some() => {
                self.team_workbench(value)
            }
            Kind::TeamResume => {}
            Kind::BrowserStart => {
                let pair = value["id"]
                    .as_str()
                    .zip(value["url"].as_str())
                    .filter(|(_, url)| browser_url(url));
                if let Some((id, url)) = pair {
                    self.phase = Phase::Browser;
                    self.browser = Some((id.into(), url.into()));
                    self.browser_open = Some(url.into());
                    self.later();
                } else {
                    self.error = Some(tr("无法打开账号中心。"));
                }
            }
            Kind::BrowserStatus => {
                if value["pending"] == true {
                    self.later();
                    return;
                }
                self.browser = None;
                // Google or Apple vouched for the person but not for this email, which already
                // has an account: the code mailed there finishes the sign-in on the code card.
                if value["verify_email"] == true {
                    self.phase = Phase::Verify;
                    self.consent_attempt = None;
                    self.restart_email_attempt = false;
                    self.code = TextEdit::default();
                    self.retry_at = retry_at(&value);
                    self.code_recipient = value["email"]
                        .as_str()
                        .map(str::trim)
                        .filter(|email| !email.is_empty())
                        .map(str::to_owned);
                    return;
                }
                self.phase = Phase::Login;
                if let Some(error) = value["error"].as_str() {
                    self.error = Some(error.into());
                } else {
                    self.signed_in(&value);
                    self.browser_return = self.account.is_some();
                }
            }
            Kind::BrowserCancel => {
                self.browser = None;
                self.poll_at = None;
                self.phase = Phase::Login;
            }
            Kind::Start { email } => {
                self.phase = Phase::Verify;
                self.consent_attempt = None;
                self.restart_email_attempt = false;
                self.code = TextEdit::default();
                // The form may have been edited while delivery was in flight.
                self.email = TextEdit::new(&email);
                self.code_recipient = Some(email);
                self.retry_at = retry_at(&value);
                self.policies = value
                    .list("policies")
                    .iter()
                    .filter_map(|p| Some((p["title"].as_str()?.into(), p["body"].as_str()?.into())))
                    .collect();
                self.policy_open = None;
            }
            Kind::Verify | Kind::Consent { .. } => {
                if let Some(attempt) = value["consent_attempt"].as_str() {
                    self.phase = Phase::Consent;
                    self.consent_attempt = Some(attempt.to_owned());
                    self.code_recipient = None;
                    return;
                }
                self.signed_in(&value);
            }
            Kind::Resend => {
                self.retry_at = retry_at(&value);
                self.code = TextEdit::default();
            }
            Kind::SignOut => {
                *self = Self {
                    phase: Phase::Login,
                    session: self.session,
                    ..Self::default()
                };
                self.enter_login(None);
            }
            Kind::Move => {
                if value["state"] == "failed" {
                    self.supports_offline_replace = false;
                    self.poll_at = Some(Instant::now());
                    self.error = value["error"]
                        .as_str()
                        .map(genmubot_client_core::i18n::t_server);
                }
                self.moving = value;
                if self.moving["state"] == "working" {
                    self.later();
                }
            }
            Kind::Hosts => {
                let was_offline = self.primary_offline();
                self.hosts = value["hosts"].as_array().cloned().unwrap_or_default();
                if let Some(directory) = value.get("owned_teams") {
                    self.owned_teams = directory.clone();
                }
                self.primary = value["primary"]["id"].as_str().map(str::to_owned);
                self.supports_offline_replace = value["supports_offline_replace"] == true;
                if std::mem::take(&mut self.first_server) {
                    let teams = self.owned_teams["teams"]
                        .as_array()
                        .is_some_and(|teams| !teams.is_empty());
                    if self.primary.is_none() && self.hosts.is_empty() && !teams {
                        self.select(None);
                        return;
                    }
                    self.show_servers_page();
                }
                if !self.can_take_over() || self.recovering != self.primary {
                    self.recovering = None;
                }
                // Back online after it was seen offline: join it as at launch.
                let back = was_offline
                    && self.primary.as_ref().is_some_and(|id| {
                        self.hosts
                            .iter()
                            .any(|host| host["id"] == id.as_str() && host["online"] == true)
                    });
                let (_, online_teams) = owned_team_counts(&self.owned_teams);
                if let Some(id) = self.primary.clone().filter(|id| {
                    !self.team_reconnect_failed
                        && online_teams.is_empty()
                        && !(self.workbenches() && self.primary_offline())
                        && (back || self.host.as_ref() != Some(id))
                }) {
                    if back {
                        self.restore = true;
                        self.error = None;
                    }
                    self.select(Some(id));
                } else if self.primary_offline() {
                    // Asked again until it answers, so starting that computer is all it takes.
                    self.poll_at = Some(Instant::now() + OFFLINE_POLL);
                }
            }
            Kind::RetryTeamDeletion => {
                if value["deleting"] != true
                    && let Some(id) = value["id"].as_str()
                {
                    crate::view::panels::remove_owned_team_from_directory(
                        &mut self.owned_teams,
                        id,
                    );
                }
                self.error = value["warning"]
                    .as_str()
                    .map(genmubot_client_core::i18n::t_server);
            }
            // Same as a launch: the last team, else the primary, else first-time setup.
            Kind::Session => self.session(self.session, Ok(value), true),
            Kind::Select | Kind::SelectOwnedTeam | Kind::LocalReady => {
                if value["restart_required"] == true {
                    return;
                }
                let local_setup = std::mem::take(&mut self.local_setup);
                // A primary chosen before is set up already (another device of the same
                // GenmuID did it); this one only joins it, its models and main Bot included.
                // Exception: this device just activated itself as a brand-new local primary
                // (`Select(None)` -> `restart_required`), or is running first-run OSS setup.
                let joined = !local_setup
                    && !matches!(kind, Kind::LocalReady)
                    && self.primary.is_some()
                    && (self.primary == self.host || self.workbenches());
                let restoring = std::mem::take(&mut self.restore)
                    || joined
                    || matches!(kind, Kind::SelectOwnedTeam);
                self.quiet &= restoring;
                let Some(bot) = primary_bot(&value) else {
                    if matches!(kind, Kind::SelectOwnedTeam) {
                        self.show_servers_after_team_failure();
                    } else if restoring {
                        self.call(Call::Hosts);
                    }
                    self.quiet = false;
                    self.error = Some(tr("这台服务器没有可用的主 Bot。"));
                    return;
                };
                if !self.quiet && (!restoring || self.showed_servers) {
                    let host_kind = if matches!(kind, Kind::SelectOwnedTeam) {
                        "team"
                    } else if let Some(selected_id) = self.host.as_deref()
                        && let Some(host_entry) = self
                            .hosts
                            .iter()
                            .find(|h| h["id"].as_str() == Some(selected_id))
                        && host_entry["cloud"] == true
                    {
                        if host_entry["trial"] == true {
                            "cloud_trial"
                        } else {
                            "cloud_paid"
                        }
                    } else {
                        "local"
                    };
                    self.telemetry_events.push((
                        "onboarding.host_selected",
                        json!({
                            "host_kind": host_kind,
                        }),
                    ));
                }
                self.main = bot.clone();
                self.requires_full = value["requires_full"] == true;
                self.platform = value["platform"].as_str().unwrap_or("").into();
                self.phase = Phase::Models;
                self.skipped_models = false;
                self.setup_finished = false;
                self.customize = false;
                self.provider = None;
                self.vendor = None;
                self.own_models = None;
                self.picked.clear();
                self.providers.clear();
                self.presets.clear();
                self.vendor_open = false;
                self.vendor_preset = None;
                self.vendor_key = TextEdit::default().secure();
                self.vendor_error = None;
                self.job = None;
                self.allow_full = false;
                if restoring {
                    self.finish();
                } else {
                    self.call(Call::Providers);
                }
            }
            Kind::Providers => {
                let first = self.account.is_some()
                    && self.providers.is_empty()
                    && self.picked.is_empty()
                    && self.own_models.is_none()
                    && !self.vendor_open
                    && self.main["vendor"].is_null();
                self.providers = value
                    .list("providers")
                    .iter()
                    .filter(|item| providers::available(item))
                    .cloned()
                    .collect();
                self.presets = value
                    .list("presets")
                    .iter()
                    .filter(|item| {
                        item["id"].as_str().is_some_and(|id| {
                            !id.is_empty() && !matches!(id, "opencode-console" | "vertex")
                        })
                    })
                    .cloned()
                    .collect();
                if !self
                    .vendor_preset
                    .as_deref()
                    .is_some_and(|id| self.presets.iter().any(|item| item["id"] == id))
                {
                    self.vendor_preset = self
                        .presets
                        .first()
                        .and_then(|item| item["id"].as_str().map(str::to_owned));
                }
                let providers = &self.providers;
                // A new workbench can already have a usable CLI. Keep the main Bot's
                // engine when possible. Free models still require an explicit choice.
                if first
                    && let Some(ready) = providers
                        .iter()
                        .filter(|item| {
                            connected_cli(item)
                                && (item["id"] != "opencode" || item["account"].is_string())
                        })
                        .min_by_key(|item| item["id"] != self.main["provider"])
                        .and_then(|item| item["id"].as_str())
                {
                    self.picked.push(ready.to_owned());
                    self.telemetry_auto_model = true;
                    self.model_action();
                    return;
                }
                let selection_ready = std::mem::take(&mut self.setup_finished)
                    && !self.picked.is_empty()
                    && self.picked.iter().all(|id| {
                        providers
                            .iter()
                            .any(|item| item["id"] == *id && connected_cli(item))
                    });
                self.picked
                    .retain(|id| providers.iter().any(|item| item["id"] == *id));
                if self.picked.is_empty() {
                    self.picked.extend(
                        providers
                            .iter()
                            .find(|item| item["id"] == self.main["provider"])
                            .or_else(|| providers.first())
                            .and_then(|item| item["id"].as_str())
                            .map(str::to_owned),
                    );
                }
                if selection_ready {
                    self.model_action();
                }
            }
            Kind::SaveVendor => {
                if let Some(error) = value["error"]
                    .as_str()
                    .map(str::trim)
                    .filter(|error| !error.is_empty())
                {
                    self.vendor_error = Some(error.to_owned());
                    return;
                }
                let id = value
                    .str_nonempty("id")
                    .or_else(|| self.selected_preset().and_then(|p| p["id"].as_str()))
                    .map(str::to_owned);
                let engine = value
                    .str_nonempty("engine")
                    .or_else(|| {
                        id.as_deref()
                            .and_then(|id| self.presets.iter().find(|p| p["id"] == id))
                            .and_then(|p| p["engine"].as_str())
                    })
                    .map(str::to_owned);
                let hidden: Vec<&str> = value
                    .list("hidden")
                    .iter()
                    .filter_map(Value::as_str)
                    .collect();
                let mut available: Vec<&str> = Vec::new();
                for item in value.list("models") {
                    if let Some(mid) = item.str_nonempty("id")
                        && !available.contains(&mid)
                    {
                        available.push(mid);
                    }
                }
                for item in value.list("added") {
                    if let Some(mid) = item.as_nonempty_str()
                        && !available.contains(&mid)
                    {
                        available.push(mid);
                    }
                }
                let preferred = value["preferred"].as_str().filter(|mid| {
                    !mid.is_empty() && !hidden.contains(mid) && available.contains(mid)
                });
                let model = preferred
                    .or_else(|| available.iter().copied().find(|mid| !hidden.contains(mid)))
                    .map(str::to_owned);
                let (Some(bot), Some(id), Some(provider)) =
                    (self.main["id"].as_str().map(str::to_owned), id, engine)
                else {
                    self.vendor_error = Some(tr("API Key 无效"));
                    return;
                };
                let Some(model) = model else {
                    self.vendor_error = Some(tr("请选这个供应商的模型"));
                    return;
                };
                self.clear_vendor_draft();
                self.provider = Some(provider.clone());
                self.vendor = Some(id.clone());
                self.call(Call::SetProvider {
                    bot,
                    provider,
                    vendor: Some(id),
                    model: Some(model),
                });
            }
            Kind::SetProvider => {
                self.main["provider"] = json!(self.provider);
                self.main["vendor"] = json!(self.vendor);
                self.models_done();
            }
            Kind::Setup => {
                self.job = value["job"].as_str().map(str::to_owned);
                self.job_status = Value::Null;
                self.cli_code = TextEdit::default().secure();
                self.cli_submission = None;
                self.later();
            }
            Kind::Code { job, .. } => {
                if let Some((submitted, _, accepted, revision)) = &mut self.cli_submission
                    && *submitted == job
                {
                    *accepted = true;
                    if self.cli_revision == *revision {
                        self.cli_code = TextEdit::default().secure();
                    }
                }
                self.later();
            }
            Kind::Job { .. } => match value["stage"].as_str() {
                None | Some("done" | "failed") => {
                    self.setup_finished = value["stage"] == "done" && value["error"].is_null();
                    self.job = None;
                    self.cli_code = TextEdit::default().secure();
                    self.cli_submission = None;
                    self.call(Call::Providers);
                    self.error = value["error"].as_str().map(str::to_owned);
                }
                _ => {
                    self.job_status = value;
                    self.later();
                }
            },
            Kind::Cancel => {
                self.job = None;
                self.cli_code = TextEdit::default().secure();
                self.cli_submission = None;
                self.poll_at = None;
                // Cancelling the free-model setup returns to the simple 2-card choice screen
                // instead of dropping the user into the multi-CLI checklist.
                if self.own_models == Some(true) && self.offers_free() {
                    self.own_models = None;
                }
                self.call(Call::Providers);
            }
            Kind::SaveBot => self.finish_new_setup(),
        }
    }

    pub(crate) fn clear_telemetry(&mut self) {
        self.telemetry_events.clear();
        self.telemetry_started_at = None;
        self.telemetry_seen_steps = 0;
        self.telemetry_auto_model = false;
    }

    pub fn take_telemetry(
        &mut self,
        developer_mode: bool,
        theme: &str,
    ) -> Vec<(&'static str, Value)> {
        if !self.quiet && self.phase != Phase::Inactive {
            let step = if self.language_first {
                Some((0u8, "welcome"))
            } else {
                match self.phase {
                    Phase::Login
                    | Phase::Browser
                    | Phase::Verify
                    | Phase::Consent
                    | Phase::Team => Some((1, "auth")),
                    Phase::Servers => Some((2, "host_select")),
                    Phase::Models => Some((3, "model_setup")),
                    Phase::Look => Some((4, "appearance")),
                    Phase::Bot => Some((5, "first_bot")),
                    Phase::Inactive | Phase::Starting => None,
                }
            };
            if let Some((bit, step_name)) = step {
                if self.telemetry_started_at.is_none() {
                    self.telemetry_started_at = Some(Instant::now());
                }
                let mask = 1u8 << bit;
                if self.telemetry_seen_steps & mask == 0 {
                    self.telemetry_seen_steps |= mask;
                    self.telemetry_events.push((
                        "onboarding.step_viewed",
                        json!({
                            "step": step_name,
                            "is_returning_device": !self.language_first && !self.first_run,
                        }),
                    ));
                }
            }
        }
        let mut events = std::mem::take(&mut self.telemetry_events);
        for (name, props) in &mut events {
            if *name == "onboarding.completed"
                && let Some(obj) = props.as_object_mut()
            {
                obj.insert("developer_mode".into(), json!(developer_mode));
                obj.insert("theme".into(), json!(theme));
            }
        }
        events
    }
}

pub(super) fn connected_cli(item: &Value) -> bool {
    item["installed"] == true && item["signed_in"] == true
}

/// The server's RFC 3339 resend time, as an instant on this machine's clock.
pub fn retry_at(value: &Value) -> Option<Instant> {
    let at = chrono::DateTime::parse_from_rfc3339(value["retry_at"].as_str()?).ok()?;
    let wait = (at.with_timezone(&chrono::Utc) - chrono::Utc::now())
        .to_std()
        .ok()?;
    Some(Instant::now() + wait)
}

// Phones only reach a primary; they never host one.
use crate::view::quota::PHONE;

pub(super) fn color(hex: &str) -> Color {
    crate::theme::parse(hex).expect("static onboarding color")
}

pub(super) fn auth_url(provider: &str, raw: &str) -> Option<String> {
    if raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let url = url::Url::parse(raw).ok()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let parameter = |key: &str| {
        let mut pairs = url.query_pairs().filter(|(name, _)| name == key);
        let (_, value) = pairs.next()?;
        (pairs.next().is_none() && !value.is_empty()).then(|| value.into_owned())
    };
    let allowed = match (provider, url.host_str(), url.path()) {
        ("codex", Some("auth.openai.com"), "/codex/device") => true,
        ("codex", Some("auth.openai.com"), "/oauth/authorize") => parameter("redirect_uri")
            .is_some_and(|callback| {
                url::Url::parse(&callback).is_ok_and(|callback| {
                    callback.scheme() == "http"
                        && matches!(
                            callback.host_str(),
                            Some("localhost" | "127.0.0.1" | "[::1]")
                        )
                        && callback.username().is_empty()
                        && callback.password().is_none()
                        && callback.path() == "/auth/callback"
                        && callback.fragment().is_none()
                })
            }),
        ("claude", Some("claude.com"), "/cai/oauth/authorize") => true,
        ("cursor", Some("cursor.com"), "/loginDeepControl") => {
            parameter("mode").as_deref() == Some("login")
                && parameter("redirectTarget").as_deref() == Some("cli")
                && parameter("challenge").is_some()
                && parameter("uuid").is_some()
        }
        ("antigravity", Some("accounts.google.com"), "/o/oauth2/auth") => {
            parameter("redirect_uri").as_deref()
                == Some("https://antigravity.google/oauth-callback")
        }
        _ => false,
    };
    allowed.then(|| url.to_string())
}

pub(super) fn browser_url(raw: &str) -> bool {
    url::Url::parse(raw).is_ok_and(|url| {
        let provider = url.scheme() == "https"
            && url.port().is_none()
            && matches!(
                (url.host_str(), url.path()),
                (Some("accounts.google.com"), "/o/oauth2/v2/auth")
                    | (Some("appleid.apple.com"), "/auth/authorize")
            );
        let fixture = cfg!(debug_assertions)
            && url.scheme() == "http"
            && url.host_str() == Some("127.0.0.1")
            && matches!(url.path(), "/fixture-google" | "/fixture-apple");
        (provider || fixture)
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
    })
}

pub(super) const NAMES: [&str; 12] = [
    "Mochi", "Pixel", "Nova", "Biscuit", "Comet", "Pebble", "Ziggy", "Momo", "Luna", "Tofu",
    "Juniper", "Echo",
];

pub(super) fn random_index(len: usize) -> Option<usize> {
    let mut bytes = [0_u8; 8];
    getrandom::fill(&mut bytes).ok()?;
    Some((u64::from_le_bytes(bytes) % len as u64) as usize)
}

/// A device that has never drawn a workbench keeps no look yet: its first run.
pub fn first_run(profile: &std::path::Path) -> bool {
    genmubot_client_core::Preferences::load(Some(profile)).map_or(true, |prefs| {
        prefs.look().as_object().is_none_or(|look| look.is_empty())
    })
}
