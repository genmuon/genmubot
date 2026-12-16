//! Native desktop setup. The server owns the account, host selection and Bot permissions.
use crate::model::{State, segment};
use crate::theme::FocusHalo as _;
use crate::theme::tr;
use crate::view::checkbox::Checkbox;
use crate::view::steps;
use genmubot_client_core::{Api, Reply};
use rune::{Color, El, TextEdit, col, el, icon, row, text};
use rune_kit::{ButtonVariant, ControlSize, Kit, TextInput};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

mod providers;

const SESSION: &str = "/desktop-setup/session";
const BROWSER: &str = "/desktop-setup/auth/browser";

pub(crate) enum Request {
    Session {
        restore: bool,
    },
    Call {
        session: u32,
        call: Call,
    },
    Complete {
        session: u32,
        bot: String,
        preserve_navigation: bool,
    },
}

pub(crate) enum Response {
    Opening,
    Session(Option<u32>, Reply, bool),
    Call(Kind, Reply),
    Finished(Result<(), String>),
}

#[cfg(test)]
impl std::fmt::Debug for Response {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OnboardingResponse(<redacted>)")
    }
}

pub(crate) enum Call {
    Start {
        email: String,
        locale: String,
    },
    BrowserStart {
        provider: &'static str,
        locale: String,
    },
    BrowserStatus(String),
    BrowserCancel(String),
    /// The phone's sign-in: GenmuSDK's own page, which offers Google and Apple itself.
    Login,
    Verify {
        code: String,
        accepted: bool,
    },
    Consent(String),
    Resend {
        email: String,
        locale: String,
    },
    SignOut,
    Hosts,
    Select(Option<String>),
    /// Connect directly to the local OSS server without GenmuID login or server selection.
    ConnectLocal,
    /// Reconnect to the owned team that the local server just selected.
    ResumeOwnedTeam(Option<String>),
    RetryTeamDeletion {
        id: String,
        erase_nas: bool,
    },
    /// Asked once signed in: a primary set up before opens straight away.
    Session,
    /// The primary is gone: this computer takes over from a backup or with nothing (`None`
    /// asks how far it is).
    Move(Option<Value>),
    Team {
        company: String,
        user: String,
        password: String,
    },
    /// A launch after a team sign-in: the backend reopens the tunnel with this device's key.
    TeamResume,
    Providers,
    SaveVendor {
        id: String,
        api_key: String,
    },
    SetProvider {
        bot: String,
        provider: String,
        vendor: Option<String>,
        model: Option<String>,
    },
    Setup {
        provider: String,
        install: bool,
    },
    Job(String),
    Code {
        provider: String,
        job: String,
        code: String,
    },
    Cancel(String),
    /// The main Bot's name, look and access.
    SaveBot {
        bot: String,
        fields: Value,
    },
}

#[derive(Clone)]
pub(crate) enum Kind {
    Login,
    Start { email: String },
    BrowserStart,
    BrowserStatus,
    BrowserCancel,
    Verify,
    Consent { expired: bool },
    Resend,
    SignOut,
    Hosts,
    Select,
    LocalReady,
    SelectOwnedTeam,
    RetryTeamDeletion,
    Session,
    Move,
    Team,
    TeamResume,
    Providers,
    SaveVendor,
    SetProvider,
    Setup,
    Job { job: String, session: Option<u32> },
    Code { job: String, session: Option<u32> },
    Cancel,
    SaveBot,
}

pub(crate) fn session(api: &mut Api) -> Reply {
    let data = api.get_slow(SESSION, 65)?;
    let csrf = data["csrf_token"]
        .as_str()
        .filter(|token| !token.is_empty())
        .ok_or_else(|| tr("桌面服务未返回会话令牌。"))?;
    api.set_native_csrf(csrf.to_owned());
    Ok(data)
}

fn expired_attempt(error: &genmubot_client_core::api::Refusal) -> bool {
    error.status == 410 && error.code.as_deref() == Some("auth_attempt_expired")
}

impl Call {
    pub(crate) fn run(self, api: &mut Api, hooks: &dyn crate::hooks::ClientHooks) -> (Kind, Reply) {
        let (kind, result) = match self {
            Self::BrowserStart { provider, locale } => (
                Kind::BrowserStart,
                api.post_slow(
                    BROWSER,
                    json!({"locale":locale,"provider":provider,"accepted":true}),
                    65,
                ),
            ),
            Self::BrowserStatus(id) => (
                Kind::BrowserStatus,
                api.get(&format!("{BROWSER}/{}", segment(&id))),
            ),
            Self::BrowserCancel(id) => (
                Kind::BrowserCancel,
                api.delete(&format!("{BROWSER}/{}", segment(&id)), None),
            ),
            // The sign-in page waits on the person, so this may take a while.
            Self::Login => (Kind::Login, api.post_slow("/genmu/login", json!({}), 600)),
            Self::Start { email, locale } => {
                let result =
                    api.post_slow("/genmu/start", json!({"email":email, "locale":locale}), 65);
                (Kind::Start { email }, result)
            }
            Self::Verify { code, accepted } => (
                Kind::Verify,
                api.post_slow(
                    "/desktop-setup/auth/verify",
                    json!({"code":code, "accepted":accepted}),
                    65,
                ),
            ),
            Self::Consent(attempt) => {
                let result = api.post_slow_coded(
                    "/desktop-setup/auth/consent",
                    json!({"accepted":true,"attempt":attempt}),
                    65,
                );
                let expired = result.as_ref().is_err_and(expired_attempt);
                (
                    Kind::Consent { expired },
                    result.map_err(|error| error.said),
                )
            }
            Self::Resend { email, locale } => {
                let result = api.post_slow_coded("/genmu/resend", json!({}), 65);
                if result.as_ref().is_err_and(expired_attempt) {
                    return Self::Start { email, locale }.run(api, hooks);
                }
                (Kind::Resend, result.map_err(|error| error.said))
            }
            Self::SignOut => (
                Kind::SignOut,
                api.post_slow("/genmu/signout", json!({}), 65),
            ),
            Self::Hosts => {
                let hosts = api.get_slow("/desktop-setup/hosts", 65).map(|mut hosts| {
                    if let Ok(owned) = api.get_slow(crate::view::panels::OWNED_TEAMS, 65) {
                        hosts["owned_teams"] = owned;
                    }
                    hosts
                });
                (Kind::Hosts, hosts)
            }
            Self::Move(body) => (
                Kind::Move,
                match hooks.navigation().primary_server_path() {
                    Some(path) => match body {
                        Some(body) => api.post_slow(path, body, 65),
                        None => api.get(path),
                    },
                    None => Err(String::new()),
                },
            ),
            Self::Select(host) => {
                let result = match host {
                    Some(id) => api.post_slow("/desktop-setup/connect", json!({"id":id}), 65),
                    None => api.post_slow("/desktop-setup/local", json!({}), 65),
                };
                let result = result.and_then(|mut result| {
                    if result["restart_required"] != true {
                        let boot = api.connect()?;
                        result["requires_full"] = boot["requires_full"].clone();
                        result["platform"] = boot["platform"].clone();
                    }
                    Ok(result)
                });
                (Kind::Select, result)
            }
            Self::ConnectLocal => {
                let ready = api.connect().and_then(|boot| {
                    let mut bots = api.get("/bots")?;
                    bots["requires_full"] = boot["requires_full"].clone();
                    bots["platform"] = boot["platform"].clone();
                    Ok(bots)
                });
                (Kind::LocalReady, ready)
            }
            Self::ResumeOwnedTeam(restore) => {
                let result = match restore {
                    Some(id) => {
                        api.put_slow(crate::view::panels::OWNED_TEAMS, json!({"id": id}), 65)
                    }
                    None => Ok(Value::Null),
                };
                let ready = result.and_then(|_| {
                    let boot = api.connect()?;
                    let mut bots = api.get("/bots")?;
                    bots["requires_full"] = boot["requires_full"].clone();
                    bots["platform"] = boot["platform"].clone();
                    Ok(bots)
                });
                (Kind::SelectOwnedTeam, ready)
            }
            Self::RetryTeamDeletion { id, erase_nas } => (
                Kind::RetryTeamDeletion,
                api.delete_slow(
                    &format!(
                        "{}/{}?erase_nas={erase_nas}",
                        crate::view::panels::OWNED_TEAMS,
                        segment(&id),
                    ),
                    None,
                    390,
                ),
            ),
            Self::Session => (Kind::Session, session(api)),
            Self::Team {
                company,
                user,
                password,
            } => {
                let body = json!({"company":company,"user":user,"password":password});
                (Kind::Team, api.post_slow("/desktop-setup/team", body, 65))
            }
            Self::TeamResume => (Kind::TeamResume, hooks.session().team_ready(api)),
            Self::Providers => (Kind::Providers, api.get_slow("/providers", 65)),
            Self::SaveVendor { id, api_key } => (
                Kind::SaveVendor,
                api.patch_slow(
                    &format!("/vendors/{}", segment(&id)),
                    json!({"api_key":api_key}),
                    65,
                ),
            ),
            Self::SetProvider {
                bot,
                provider,
                vendor,
                model,
            } => (
                Kind::SetProvider,
                api.patch_slow(
                    &format!("/bots/{}", segment(&bot)),
                    json!({"provider":provider,"vendor":vendor,"model":model}),
                    65,
                ),
            ),
            Self::Setup { provider, install } => (
                Kind::Setup,
                api.post_slow(
                    &format!(
                        "/providers/{}/{}",
                        segment(&provider),
                        if install { "install" } else { "login" }
                    ),
                    json!({}),
                    65,
                ),
            ),
            Self::Job(job) => (
                Kind::Job {
                    job: job.clone(),
                    session: api.session(),
                },
                api.get("/bootstrap").map(|value| {
                    value["cli_jobs"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|item| item["id"] == job)
                        .cloned()
                        .unwrap_or(Value::Null)
                }),
            ),
            Self::Code {
                provider,
                job,
                code,
            } => (
                Kind::Code {
                    job: job.clone(),
                    session: api.session(),
                },
                api.post_slow(
                    &format!("/providers/{}/login/code", segment(&provider)),
                    json!({"code":code,"job":job}),
                    65,
                ),
            ),
            Self::Cancel(provider) => (
                Kind::Cancel,
                api.delete(&format!("/providers/{}/job", segment(&provider)), None),
            ),
            Self::SaveBot { bot, fields } => {
                let route = format!("/bots/{}", segment(&bot));
                let result = api.patch_slow(&route, fields, 65);
                (Kind::SaveBot, result)
            }
        };
        (kind, result)
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Phase {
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
enum BotStage {
    #[default]
    Hello,
    Look,
    Details,
}

/// How long the greeting stays visible, in seconds, before the avatar picker opens.
const HELLO: f64 = 1.4;
/// How often the server page asks again while the account's primary is offline.
const OFFLINE_POLL: Duration = Duration::from_secs(5);

#[derive(Default)]
pub struct Onboarding {
    phase: Phase,
    showed_servers: bool,
    skipped_models: bool,
    completing_setup: bool,
    completed: Option<CompletedSetup>,
    session: Option<u32>,
    queued: Option<Request>,
    busy: bool,
    error: Option<String>,
    /// The address that received this code. A browser sign-in may only return a masked address.
    code_recipient: Option<String>,
    email: TextEdit,
    relogin_email: Option<String>,
    code: TextEdit,
    terms: bool,
    consent_attempt: Option<String>,
    restart_email_attempt: bool,
    retry_at: Option<Instant>,
    policies: Vec<(String, String)>,
    policy_open: Option<usize>,
    browser: Option<(String, String)>,
    /// Which account button sent the owner to the browser, for the waiting card's mark.
    browser_via: Option<&'static str>,
    browser_open: Option<String>,
    browser_return: bool,
    account: Option<String>,
    hosts: Vec<Value>,
    owned_teams: Value,
    offline_team_deletion: Option<String>,
    team_reconnect_failed: bool,
    primary: Option<String>,
    /// The relay lets this computer replace a primary that is gone.
    supports_offline_replace: bool,
    host: Option<String>,
    restore: bool,
    /// Pure local open-source build without GenmuID sign-in or server picker.
    local_only: bool,
    /// This device just activated itself as a brand-new local primary and restarted, so
    /// reconnecting to it must continue into `Phase::Models` and `Phase::Bot`.
    local_setup: bool,
    /// Waiting on the server list of an account with no primary and no teams: an empty one
    /// skips the server step.
    first_server: bool,
    /// Only advance after the refreshed catalogue confirms every selected CLI is ready.
    setup_finished: bool,
    customize: bool,
    /// A move of the primary to this computer: what the backend last said.
    moving: Value,
    /// The owner chose to replace the offline primary: the ways to do it are open.
    recovering: Option<String>,
    /// The page is asking about an offline primary on its own: it looks idle meanwhile.
    polling: bool,
    /// What the owner pressed while it asked: sent in place of its answer.
    deferred: Option<Request>,
    /// A signed-in launch reconnecting on its own: no cards, only the hopping Bots.
    quiet: bool,
    /// A launch's team reconnect failed. The kept sign-in turns every other one away, so a phone
    /// offers to leave it.
    kept_team: bool,
    server_lookup_failed: bool,
    main: Value,
    requires_full: bool,
    platform: String,
    providers: Vec<Value>,
    /// Direct-API vendor presets from `/providers`, excluding `opencode-console` and `vertex`.
    presets: Vec<Value>,
    /// The ticked models in tick order; the first one runs the main Bot.
    picked: Vec<String>,
    /// Free models (OpenCode) or the owner's own AI subscription; `None` until chosen.
    own_models: Option<bool>,
    /// The model being installed or signed in, or set on the main Bot.
    provider: Option<String>,
    /// The API-key vendor being assigned to the main Bot, when bypassing CLI login.
    vendor: Option<String>,
    /// Whether the quick API Key entry drawer is expanded on the models step.
    vendor_open: bool,
    /// Selected direct-API preset id in the quick API Key drawer.
    vendor_preset: Option<String>,
    /// Secret API Key input in the quick API Key drawer.
    vendor_key: TextEdit,
    /// Inline error shown directly under the quick API Key input.
    vendor_error: Option<String>,
    job: Option<String>,
    job_status: Value,
    cli_code: TextEdit,
    cli_submission: Option<(String, usize, bool, u64)>,
    cli_revision: u64,
    poll_at: Option<Instant>,
    allow_full: bool,
    look: crate::view::bot_avatar::Look,
    bot_name: TextEdit,
    stage: BotStage,
    /// When the greeting moves on, on the app clock; set by the first tick that sees it.
    hello_until: Option<f64>,
    team: TeamForm,
    /// A team link that arrived while another page was up, for the next time sign-in shows.
    link: Option<crate::hooks::TeamLink>,
    /// This device's first run: the language is picked before the sign-in card.
    pub language_first: bool,
    /// Only rows touched during setup can override an existing workbench look.
    pub(crate) look_edits: std::collections::BTreeSet<&'static str>,
}

#[derive(Default)]
struct TeamForm {
    company: TextEdit,
    user: TextEdit,
    password: TextEdit,
    pending: Option<String>,
}

impl TeamForm {
    fn new(link: Option<crate::hooks::TeamLink>) -> Self {
        let link = link.unwrap_or_default();
        Self {
            company: TextEdit::new(&link.company),
            user: TextEdit::new(&link.user),
            password: TextEdit::default().secure(),
            pending: None,
        }
    }

    fn names(&self, hooks: &dyn crate::hooks::ClientHooks) -> Option<(String, String)> {
        hooks
            .session()
            .team_form_names(&self.company.text, &self.user.text)
    }

    fn secret(&self) -> Option<String> {
        (!self.password.text.is_empty()).then(|| self.password.text.clone())
    }
}

fn primary_bot(value: &Value) -> Option<&Value> {
    value["bots"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|bot| bot["main"] == true)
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

pub fn consent_checkbox(
    k: &Kit,
    key: &str,
    accepted: bool,
    hide_label: bool,
    on_toggle: impl Fn(&mut State) + 'static,
) -> El {
    let mut box_el = Checkbox::new(accepted)
        .label(tr("我同意使用条款和隐私政策"))
        .on_toggle(on_toggle);
    if hide_label {
        box_el = box_el.hide_label();
    }
    box_el.build(k).key(key)
}

/// Expandable policy disclosures shared by GenmuID onboarding and account sign-in.
pub fn policy_disclosures<'a>(
    k: &Kit,
    prefix: &'static str,
    policies: impl IntoIterator<Item = (&'a str, &'a str)>,
    is_open: impl Fn(usize, &str) -> bool,
    on_toggle: impl Fn(&mut State, usize, String) + Copy + 'static,
) -> Vec<El> {
    let mut out = Vec::new();
    for (index, (title, body)) in policies.into_iter().enumerate() {
        let key = format!("{prefix}-{index}");
        let open = is_open(index, &key);
        let toggle_key = key.clone();
        out.push(
            crate::view::quiet_disclosure(k, key, title.to_owned(), open)
                .on_press(move |s: &mut State| on_toggle(s, index, toggle_key.clone())),
        );
        if open {
            out.push(
                text(body.to_owned())
                    .font(crate::theme::font(k, 12.0, 400.0))
                    .color(k.c.text_muted)
                    .wrap_anywhere()
                    .selectable(true),
            );
        }
    }
    out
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
            o.open_team(hooks.session().parse_team_link(
                "genmubot://team?company=d2431335-bcb6-469a-a688-c36f616637aa&user=tanaka",
            ));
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

    fn can_resend(&self) -> bool {
        self.retry_at.is_none_or(|at| at <= Instant::now())
    }

    fn queue(&mut self, request: Request) {
        if !self.busy {
            self.error = None;
            self.busy = true;
            self.queued = Some(request);
        } else if self.polling {
            self.deferred = Some(request);
        }
    }

    fn call(&mut self, call: Call) {
        if let Some(session) = self.session {
            self.queue(Request::Call { session, call });
        }
    }

    /// A list of personal workbenches supports connecting without moving any data.
    fn workbenches(&self) -> bool {
        self.hosts.iter().any(|host| host["workbench"] == true)
    }

    /// The account's primary is listed and not online.
    fn primary_offline(&self) -> bool {
        self.primary.as_ref().is_some_and(|primary| {
            self.hosts
                .iter()
                .any(|host| host["id"] == primary.as_str() && host["online"] != true)
        })
    }

    /// Replacing is offered only for a primary that is gone, never next to one that answers.
    fn can_take_over(&self) -> bool {
        self.supports_offline_replace && !self.workbenches() && self.primary_offline()
    }

    fn take_over(&mut self, mut body: Value) {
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

    fn select(&mut self, host: Option<String>) {
        self.host = host.clone();
        self.main = Value::Null;
        self.call(Call::Select(host));
    }

    fn show_servers(&mut self) {
        self.show_servers_page();
        self.call(Call::Hosts);
    }

    fn show_servers_page(&mut self) {
        self.phase = Phase::Servers;
        self.showed_servers = true;
        self.vendor_open = false;
        self.clear_vendor_draft();
    }

    fn show_servers_after_team_failure(&mut self) {
        self.team_reconnect_failed = true;
        self.show_servers();
    }

    fn finish(&mut self) {
        self.finish_with(true);
    }

    /// Completes first-run onboarding and signals the controller to
    /// carry the language, appearance, and developer mode choices into the initial preferences.
    fn finish_new_setup(&mut self) {
        self.finish_with(false);
    }

    fn finish_with(&mut self, preserve_navigation: bool) {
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
                .session()
                .local_only_skips_login(),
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
            look_edits: std::mem::take(&mut self.look_edits),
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
                    self.enter_login(hooks.session().team_link_from_value(&data["last_team"]));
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
    fn enter_login(&mut self, last_team: Option<crate::hooks::TeamLink>) {
        self.phase = Phase::Login;
        if let Some(link) = self.link.take().or(last_team) {
            self.open_team(Some(link));
        } else if PHONE && !self.language_first {
            self.call(Call::Login);
        }
    }

    fn language_chosen(&mut self) {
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
        let Some(link) = hooks.session().parse_team_link(raw) else {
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
    fn open_team(&mut self, link: Option<crate::hooks::TeamLink>) {
        self.phase = Phase::Team;
        self.account = None;
        self.error = None;
        self.code_recipient = None;
        self.poll_at = None;
        self.team = TeamForm::new(link.or_else(|| self.link.take()));
    }

    fn leave_team(&mut self) {
        self.poll_at = None;
        self.team.pending = None;
        self.account = None;
        self.error = None;
        self.phase = Phase::Login;
    }

    fn team_submit(&mut self) {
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
    fn team_reply(&mut self, value: Value) {
        if value["pending"] == true {
            self.team.pending = Some(value["code"].as_str().unwrap_or_default().to_owned());
            // Asked again while the page is open, until the admin approves this device.
            self.poll_at = Some(Instant::now() + Duration::from_secs(3));
            return;
        }
        self.team.pending = None;
        let hooks = crate::hooks::default_hooks();
        let Some(identity) = hooks.session().team_identity(&value["team"]) else {
            self.error = Some(tr("登录未完成，请重试。"));
            return;
        };
        self.phase = Phase::Team;
        self.account = Some(identity);
        self.kept_team = true;
        self.team = TeamForm::new(hooks.session().team_link_from_value(&value["team"]));
        self.call(Call::TeamResume);
    }

    fn team_workbench(&mut self, value: Value) {
        let Some(bot) = primary_bot(&value) else {
            self.error = Some(tr("这台服务器没有可用的主 Bot。"));
            return;
        };
        // Like another device joining its primary: the workbench is set up already.
        self.main = bot.clone();
        self.finish();
    }

    fn start(&mut self, locale: String) {
        let email = self.email.text.trim().to_owned();
        if valid_email(&email) {
            self.call(Call::Start { email, locale });
        }
    }

    /// The sign-in card's email key: like Google and Apple, only once the terms are ticked,
    /// so a new account isn't asked a second time after its code.
    fn submit_email(&mut self) {
        if self.terms {
            self.start(genmubot_client_core::i18n::current().to_owned());
        } else {
            self.error = Some(tr("请先同意用户协议和隐私政策。"));
        }
    }

    fn verify(&mut self) {
        let code = self.code.text.trim().to_owned();
        if valid_code(&code) {
            self.code = TextEdit::default();
            self.call(Call::Verify {
                code,
                accepted: self.terms,
            });
        }
    }

    fn resend_code(&mut self) {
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
    fn next_model(&self) -> Option<&Value> {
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
    fn offers_free(&self) -> bool {
        self.providers.iter().any(|item| item["id"] == "opencode")
    }

    fn choose_free(&mut self) {
        self.vendor_open = false;
        self.clear_vendor_draft();
        self.own_models = Some(true);
        self.picked = vec!["opencode".into()];
        self.model_action();
    }

    fn choose_own(&mut self) {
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

    fn toggle_model(&mut self, id: String) {
        if let Some(at) = self.picked.iter().position(|picked| *picked == id) {
            // One model always stays ticked; the main Bot needs it.
            if self.picked.len() > 1 {
                self.picked.remove(at);
            }
        } else {
            self.picked.push(id);
        }
    }

    fn model_action(&mut self) {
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

    fn selected_preset(&self) -> Option<&Value> {
        self.vendor_preset
            .as_deref()
            .and_then(|id| self.presets.iter().find(|preset| preset["id"] == id))
            .or_else(|| self.presets.first())
    }

    fn clear_vendor_draft(&mut self) {
        self.vendor_key = TextEdit::default().secure();
        self.vendor_error = None;
    }

    fn toggle_vendor_entry(&mut self) {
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

    fn pick_vendor_preset(&mut self, id: String) {
        self.vendor_preset = Some(id);
        self.vendor_error = None;
    }

    fn submit_vendor_key(&mut self) {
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

    fn submit_cli_code(&mut self) {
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

    fn cli_feedback(&self) -> Option<String> {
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

    fn needs_file_consent(&self) -> bool {
        self.requires_full && self.main["access"] != "full"
    }

    fn skip_models(&mut self) {
        self.models_done();
        self.skipped_models = true;
    }

    fn models_done(&mut self) {
        self.skipped_models = false;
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

    fn look_step(&mut self) {
        self.phase = Phase::Look;
        self.customize = true;
        self.vendor_open = false;
        self.clear_vendor_draft();
        self.code_recipient = None;
        self.error = None;
    }

    fn bot_step(&mut self) {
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

    fn bot_ready(&self) -> bool {
        let name = self.bot_name.text.trim();
        !name.is_empty()
            && name.chars().count() <= 40
            && self.look.valid()
            // Windows only runs Full access bots (server runner.rs), so the box is required there.
            && (!self.needs_file_consent() || self.allow_full)
    }

    fn save_bot(&mut self) {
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

    fn later(&mut self) {
        self.poll_at = Some(Instant::now() + Duration::from_millis(1200));
    }

    fn signed_in(&mut self, value: &Value) {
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
                self.policies = value["policies"]
                    .as_array()
                    .into_iter()
                    .flatten()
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
                self.providers = value["providers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|item| providers::available(item))
                    .cloned()
                    .collect();
                self.presets = value["presets"]
                    .as_array()
                    .into_iter()
                    .flatten()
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
                let id = value["id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .or_else(|| self.selected_preset().and_then(|p| p["id"].as_str()))
                    .map(str::to_owned);
                let engine = value["engine"]
                    .as_str()
                    .filter(|engine| !engine.is_empty())
                    .or_else(|| {
                        id.as_deref()
                            .and_then(|id| self.presets.iter().find(|p| p["id"] == id))
                            .and_then(|p| p["engine"].as_str())
                    })
                    .map(str::to_owned);
                let hidden: Vec<&str> = value["hidden"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                let mut available: Vec<&str> = Vec::new();
                for item in value["models"].as_array().into_iter().flatten() {
                    if let Some(mid) = item["id"].as_str().filter(|mid| !mid.is_empty())
                        && !available.contains(&mid)
                    {
                        available.push(mid);
                    }
                }
                for item in value["added"].as_array().into_iter().flatten() {
                    if let Some(mid) = item.as_str().filter(|mid| !mid.is_empty())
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
}

fn connected_cli(item: &Value) -> bool {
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

fn color(hex: &str) -> Color {
    crate::theme::parse(hex).expect("static onboarding color")
}

fn auth_url(provider: &str, raw: &str) -> Option<String> {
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

fn browser_url(raw: &str) -> bool {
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

const NAMES: [&str; 12] = [
    "Mochi", "Pixel", "Nova", "Biscuit", "Comet", "Pebble", "Ziggy", "Momo", "Luna", "Tofu",
    "Juniper", "Echo",
];

fn random_index(len: usize) -> Option<usize> {
    let mut bytes = [0_u8; 8];
    getrandom::fill(&mut bytes).ok()?;
    Some((u64::from_le_bytes(bytes) % len as u64) as usize)
}

/// A bundled picture, kept alive in the artwork cache: the image cache holds handles weakly,
/// so one rebuilt every frame decodes again and blinks out for that frame.
fn picture(s: &State, key: &str, bytes: &'static [u8], size: f32) -> El {
    let picture = el().size(size, size).a11y_hidden();
    let Some(cache) = &s.images else {
        return picture;
    };
    let mut kept = s.artwork.borrow_mut();
    let pixels = kept
        .entry(key.into())
        .or_insert_with(|| cache.load(bytes))
        .pixels();
    picture.pixels_fit(pixels, rune::SurfaceFit::Fit)
}

/// A phone's notch, home indicator and keyboard, in points: top, right, bottom, left.
fn safe_area() -> [f32; 4] {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    return crate::hooks::default_hooks().mobile().insets();
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    [0.0; 4]
}

// The progress follows the path the user actually takes, including a return
// to Models. A resumed session or an automatic local server adds no fake step.
struct CompletedSetup {
    progress: Vec<Phase>,
    avatar: Value,
    until: f64,
}

impl Onboarding {
    pub(crate) fn setup_index(&self) -> Option<u8> {
        if self.quiet {
            return None;
        }
        match self.phase {
            Phase::Servers => Some(1),
            Phase::Models => Some(2),
            Phase::Look => Some(3),
            Phase::Bot => Some(4),
            _ => None,
        }
    }

    fn setup_steps(&self) -> Vec<Phase> {
        let mut path = Vec::with_capacity(5);
        if !self.local_only {
            path.push(Phase::Login);
        }
        if self.phase == Phase::Servers || self.showed_servers && !self.local_only {
            path.push(Phase::Servers);
        }
        let joining = self.phase == Phase::Servers && self.primary.is_some();
        if self.phase == Phase::Models || !self.skipped_models && !joining {
            path.push(Phase::Models);
        }
        if self.phase != Phase::Servers {
            if self.customize || self.phase == Phase::Look {
                path.push(Phase::Look);
            }
            if self.customize || self.phase == Phase::Bot || self.needs_file_consent() {
                path.push(Phase::Bot);
            }
        }
        path
    }

    fn step_avatar(&self) -> Value {
        if self.phase == Phase::Bot {
            self.look.preview("🤖")
        } else {
            crate::view::bot_avatar::Look::from_bot(&self.main).preview("🤖")
        }
    }
}

fn setup_counter(k: &Kit, path: &[Phase], done: usize) -> El {
    use crate::view::{icons, panels::icons as panel};
    let slots = path.iter().enumerate().map(|(i, phase)| {
        if i > done {
            return steps::dot(k, false);
        }
        let (id, glyph) = match phase {
            Phase::Servers => ("server", &panel::SERVER),
            Phase::Models => ("models", &panel::BOXES),
            Phase::Look => ("look", &panel::PALETTE),
            Phase::Bot => ("bot", &panel::BOT),
            _ => ("login", &icons::USER),
        };
        // The active dot becomes the completed icon within the same progress strip.
        if i == done {
            steps::dot(k, true)
                .key(format!("setup-{id}-active"))
                .matched(format!("setup-{id}"))
        } else {
            steps::token(
                k,
                (i + 1 == done).then(|| format!("setup-{id}")),
                glyph,
                true,
                true,
            )
        }
    });
    steps::counter(k, done, path.len(), slots)
        .key("setup-progress")
        .role("progressbar")
        .range_value(done as f64, 0.0, path.len() as f64)
        .label(format!("{done}/{}", path.len()))
}

fn header(s: &State, k: &Kit, heading: El) -> El {
    let o = &s.onboarding;
    let path = o.setup_steps();
    let done = path.iter().position(|phase| *phase == o.phase).unwrap_or(0);
    let editable = o.phase == Phase::Bot && o.stage == BotStage::Details;
    let mut avatar = o.step_avatar();
    if editable {
        avatar["name"] = json!(o.bot_name.text);
    }
    let face = crate::art::picker_avatar(s, &avatar, 36.0, k.dark, false);
    let face = if editable {
        let button = el()
            .key("onboarding-avatar")
            .role("button")
            .label(tr("换个头像"))
            .size(48.0, 48.0)
            .center()
            .radius(crate::theme::radius::PILL)
            .focusable(!o.busy)
            .disabled(o.busy)
            .focus_halo(k, crate::theme::radius::PILL)
            .press_on_return()
            .on_press(|s: &mut State| s.onboarding.look.begin_edit())
            .child(face);
        if o.busy {
            button
        } else {
            button.hover(crate::theme::hover_fill(k))
        }
    } else {
        face.opacity(0.55 + 0.45 * done as f32 / path.len() as f32)
    };
    row()
        .key("setup-header")
        .w_full()
        .gap(12.0)
        .center_y()
        .child(steps::face(k, face, 48.0, done, path.len()).key("setup-avatar"))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(heading)
                .child(setup_counter(k, &path, done).self_start()),
        )
}

pub(crate) fn completion(s: &State, k: &Kit) -> Option<El> {
    let result = s.onboarding.completed.as_ref()?;
    let done = result.progress.len();
    let avatar = crate::art::picker_avatar(s, &result.avatar, 32.0, k.dark, true);
    Some(
        row()
            .key("setup-completed")
            .role("status")
            .label(tr("已完成"))
            .gap(12.0)
            .center_y()
            .py(8.0)
            .px(14.0)
            .radius(crate::theme::radius::PILL)
            .fill(k.c.bg_base)
            .border(1.0, crate::theme::separator(k))
            .child(steps::face(k, avatar, 42.0, done, done))
            .child(setup_counter(k, &result.progress, done)),
    )
}

fn title(k: &Kit, value: &str) -> El {
    text(value.to_owned())
        .font(crate::theme::font(k, 20.0, 600.0).lh(crate::theme::line(k, 26.0)))
        .color(k.c.text_base)
        .role("heading")
        .wrap_anywhere()
}

/// The ring round the account's mark while the browser has the owner, and the disc inside it.
const WAIT_RING: f32 = 64.0;
const WAIT_DISC: f32 = 48.0;

fn label(k: &Kit, value: &str) -> El {
    text(value.to_owned())
        .font(crate::theme::font(k, 13.0, 400.0).lh(20.0))
        .color(k.c.text_muted)
        .wrap_anywhere()
}

const CARD_MARGIN: f32 = 16.0;
const CARD_PADDING: f32 = 28.0;
const INPUT_INSET: f32 = 12.0;

/// The Genmu Account Centre field: a 48pt white well with a hairline edge that turns ink
/// while focused (auth.css `.auth-web .auth-field input`).
fn input(
    k: &Kit,
    key: &str,
    label: &str,
    value: &TextEdit,
    edit: fn(&mut Onboarding) -> &mut TextEdit,
    // Enter does what the step's main button does, while that button can be pressed.
    submit: Option<fn(&mut State)>,
) -> El {
    input_with(k, key, label, value, edit, std::convert::identity, submit)
}

fn input_with(
    k: &Kit,
    key: &str,
    label: &str,
    value: &TextEdit,
    edit: fn(&mut Onboarding) -> &mut TextEdit,
    configure: impl FnOnce(TextInput) -> TextInput,
    submit: Option<fn(&mut State)>,
) -> El {
    let edge = if value.focused {
        (2.0, k.c.text_base)
    } else {
        (1.0, k.c.text_base.alpha(0.16))
    };
    let field = TextInput::new(value)
        .label(label)
        .placeholder(label)
        .width(None)
        .height(46.0)
        .text_style(crate::theme::font(k, 15.0, 400.0).lh(crate::theme::line(k, 22.0)))
        .on_edit(move |s: &mut State| edit(&mut s.onboarding))
        .on_submit(move |s: &mut State, _| {
            if let Some(submit) = submit {
                submit(s);
            }
        })
        .plain();
    el().key(key)
        .w_full()
        .h(48.0)
        .radius(crate::theme::radius::MD)
        .pl(INPUT_INSET)
        .center_y()
        .fill(if k.dark {
            crate::theme::tint(k)
        } else {
            Color::WHITE
        })
        .border(edge.0, edge.1)
        .child(configure(field).build(k).w_full())
}

/// Keep the address recognizable on narrow screens without changing the delivery target.
fn code_hint(recipient: &str, style: rune::TextStyle, width: f32) -> String {
    use genmubot_client_core::i18n::t;
    let prefix = t("验证码已发送到 {0}", &[""]);
    let remaining = width - rune::text::measure(&prefix, &[], style, None).0;
    let fit = rune::text::fit_middle(recipient, style, remaining, &rune::MiddleTruncate::DEFAULT);
    t("验证码已发送到 {0}", &[&fit.format(recipient, "…")])
}

fn styled_button(
    k: &Kit,
    key: &str,
    label: &str,
    disabled: bool,
    variant: ButtonVariant,
    press: impl Fn(&mut State) + 'static,
) -> El {
    crate::theme::Button::new(label)
        .variant(variant)
        .control_size(ControlSize::Large)
        .disabled(disabled)
        .on_press(press)
        .build(k)
        .key(key)
}

/// `input`'s Enter: the step's main action, only while its button could be pressed.
fn when(ready: bool, submit: fn(&mut State)) -> Option<fn(&mut State)> {
    ready.then_some(submit)
}

fn sub_heading(k: &Kit, value: impl rune::el::IntoTextStr) -> El {
    text(value)
        .font(crate::theme::font(k, 16.0, 600.0).lh(22.0))
        .color(k.c.text_base)
        .role("heading")
}

/// The step's main action: the app's own Submit key, full width.
fn primary(
    k: &Kit,
    key: &str,
    label: &str,
    disabled: bool,
    press: impl Fn(&mut State) + 'static,
) -> El {
    styled_button(k, key, label, disabled, ButtonVariant::Submit, press)
        .w_full()
        .h(48.0)
        .radius(crate::theme::radius::PILL)
}

fn pill_button(
    k: &Kit,
    key: &str,
    label: &str,
    disabled: bool,
    press: impl Fn(&mut State) + 'static,
) -> El {
    styled_button(k, key, label, disabled, ButtonVariant::Neutral, press)
        .w_full()
        .h(48.0)
        .radius(crate::theme::radius::PILL)
}

/// A device that has never drawn a workbench keeps no look yet: its first run.
pub fn first_run(profile: &std::path::Path) -> bool {
    genmubot_client_core::Preferences::load(Some(profile)).map_or(true, |prefs| {
        prefs.look().as_object().is_none_or(|look| look.is_empty())
    })
}

/// "Hello" in each of [`LANGUAGES`](genmubot_client_core::i18n::LANGUAGES), said by the page
/// in the language picked.
fn hello(code: &str) -> &'static str {
    match code {
        "id" => "Halo",
        "de" | "nl" => "Hallo",
        "es" => "Hola",
        "fr" => "Bonjour",
        "it" => "Ciao",
        "pl" => "Cześć",
        "pt" => "Olá",
        "tr" => "Merhaba",
        "ru" => "Привет",
        "ja" => "こんにちは",
        "zh" | "zh-Hant" => "你好",
        "ko" => "안녕하세요",
        _ => "Hello",
    }
}

/// The first run's first card: every language by its own name. A pick switches the page at
/// once, so it greets and reads in the language chosen before Continue leads to sign-in.
const LANGUAGE_SELECT: &str = "onboarding-language";

/// A greeting, language and colour choices, then Continue.
/// The open list goes into `layer`, over the page.
fn language_card(s: &State, k: &Kit, width: f32, layer: &mut Vec<El>) -> El {
    use genmubot_client_core::i18n::{LANGUAGES, current};
    let now = current();
    let names: Vec<String> = LANGUAGES
        .iter()
        .map(|(_, name)| (*name).to_owned())
        .collect();
    let current_idx = LANGUAGES.iter().position(|(code, _)| *code == now);
    let shown = current_idx.map_or("", |i| LANGUAGES[i].1);
    let open = crate::view::select_open(s, LANGUAGE_SELECT);
    if open {
        let min_width = rune::memo::layout("onboarding-language-trigger")
            .map_or(280.0, |[_, _, width, _]| width);
        layer.extend(crate::view::select_menu(
            s,
            k,
            LANGUAGE_SELECT,
            &tr("选择你的语言"),
            &names,
            current_idx,
            min_width,
            |s, index, _| {
                if let Some((code, _)) = LANGUAGES.get(index) {
                    s.dispatch(crate::model::Action::SetLanguage((*code).to_owned()));
                }
            },
        ));
    }
    let button_label = tr("按键颜色");
    let label_font = crate::theme::font(k, 15.0, 500.0);
    let swatches = crate::view::tabs::swatch_strip_width(crate::theme::FLOW_PALETTES.len());
    // Two insets, the palette icon and two gaps share the row with the label.
    let label_space = width - 2.0 * 12.0 - 16.0 - 2.0 * 8.0 - swatches;
    let button_label = if rune::text::measure(&button_label, &[], label_font, None)
        .0
        .ceil()
        > label_space
    {
        tr("颜色")
    } else {
        button_label
    };
    let field = row()
        .key("onboarding-language-trigger")
        .role("combobox")
        .label(tr("选择你的语言"))
        .a11y_value(shown)
        .expanded(open)
        .focusable(true)
        .focus_halo(k, crate::theme::radius::MD)
        .w_full()
        .h(44.0)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .radius(crate::theme::radius::MD)
        // Open, it keeps its hover fill: the list takes the pointer the moment it is pressed.
        .fill(if open {
            crate::theme::hover_fill(k)
        } else {
            Color::TRANSPARENT
        })
        .hover(crate::theme::hover_fill(k))
        .child(icon(&crate::view::icons::GLOBE, 16.0).color(k.c.text_muted))
        .child(
            text(shown)
                .font(crate::theme::font(k, 15.0, 500.0))
                .color(k.c.text_base)
                .grow(1.0)
                .min_w(0.0)
                .max_lines(1),
        )
        .child(
            icon(
                if open {
                    k.glyph.chevron_up
                } else {
                    k.glyph.chevron_down
                },
                16.0,
            )
            .color(k.c.text_muted),
        )
        .on_press(|s: &mut State| crate::view::toggle_select(s, LANGUAGE_SELECT));
    col()
        .w_full()
        .gap(16.0)
        .child(
            col()
                .w_full()
                .gap(6.0)
                .center()
                .pb(8.0)
                .child(
                    // Keyed by language, so each pick says hello anew.
                    text(hello(now))
                        .key(format!("onboarding-hello-{now}"))
                        .font(crate::theme::font(k, 32.0, 700.0))
                        .color(k.c.text_base)
                        .role("heading")
                        .transition(
                            rune::Transition::offset(0.0, 8.0)
                                .combined(rune::Transition::opacity()),
                        ),
                )
                .child(
                    text(tr("选择你的语言"))
                        .font(crate::theme::font(k, 14.0, 400.0))
                        .color(k.c.text_muted),
                ),
        )
        .child(
            crate::theme::card(k)
                .child(field)
                .child(crate::theme::hairline(k))
                .child(
                    row()
                        .w_full()
                        .min_h(44.0)
                        .px(12.0)
                        .py(6.0)
                        .gap(8.0)
                        .center_y()
                        .child(
                            icon(&crate::view::panels::icons::PALETTE, 16.0).color(k.c.text_muted),
                        )
                        .child(
                            text(button_label)
                                .key("onboarding-palette-label")
                                .font(label_font)
                                .color(k.c.text_base)
                                .grow(1.0)
                                .min_w(0.0)
                                .max_lines(1),
                        )
                        .child(crate::view::panels::appearance::palette_bar(s, k, false)),
                ),
        )
        .child(primary(
            k,
            "onboarding-language-continue",
            &tr("继续"),
            false,
            move |s| {
                // Accepting the displayed system language never fires a menu selection.
                s.language = now.into();
                s.onboarding.language_chosen();
            },
        ))
}

/// "GENMU ID" as the Account Centre signs its card: heavy type, an aurora highlighter
/// under "ID", the letters rising in one after another (AuthSignature.tsx).
fn wordmark(k: &Kit) -> El {
    let style = crate::theme::font(k, 44.0, 900.0).lh(48.0).tracking(-2.0);
    let letter = |index: usize, value: &str| {
        text(value.to_owned())
            .font(style)
            .color(k.c.text_base)
            .transition(rune::Transition::offset(0.0, 10.0).combined(rune::Transition::opacity()))
            .enter_delay(index as f32 * 0.04)
    };
    // The highlighter is the "ID" box's own background, so it always sits under the letters.
    let band = color("#b5a5ef").alpha(0.8);
    let clear = band.alpha(0.0);
    let id = letter(5, "ID")
        .px(2.0)
        .radius(crate::theme::radius::XS)
        .linear_gradient(
            0.0,
            [
                (0.0, clear),
                (0.12, clear),
                (0.12, band),
                (0.46, band),
                (0.46, clear),
                (1.0, clear),
            ],
        );
    row()
        .w_full()
        .center()
        .pb(24.0)
        .role("heading")
        .label(tr("登录 GenmuID"))
        .children(
            "GENMU"
                .chars()
                .enumerate()
                .map(|(i, c)| letter(i, &c.to_string()).a11y_hidden()),
        )
        .child(id.ml(10.0).a11y_hidden())
}

fn button(
    k: &Kit,
    key: &str,
    label: &str,
    disabled: bool,
    press: impl Fn(&mut State) + 'static,
) -> El {
    styled_button(k, key, label, disabled, ButtonVariant::GhostMuted, press)
}

fn external(k: &Kit, key: &str, title: &str, url: String) -> El {
    text(title.to_owned())
        .font(crate::theme::font(k, 12.0, 600.0))
        .color(k.c.text_base)
        .key(key)
        .role("link")
        .label(title)
        .focusable(true)
        .focus_ring(1.5, 1.0, k.c.border_focus)
        .on_press(move |s: &mut State| s.dispatch(crate::model::Action::OpenUrl(url.clone())))
}

fn actions(children: impl IntoIterator<Item = El>) -> El {
    row()
        .w_full()
        .gap(4.0)
        .center()
        .flex_wrap()
        .children(children)
}

/// The "or" between the email form and the account buttons.
fn or_line(k: &Kit) -> El {
    let line = || el().h(1.0).grow(1.0).fill(crate::theme::separator(k));
    row()
        .w_full()
        .gap(10.0)
        .center_y()
        .child(line())
        .child(label(k, &tr("或")))
        .child(line())
        .a11y_hidden()
}

fn provider_button(
    s: &State,
    k: &Kit,
    provider: &'static str,
    name: &'static str,
    busy: bool,
) -> El {
    let logo = providers::logo(s, provider);
    let title = genmubot_client_core::i18n::t("使用 {0} 继续", &[name]);
    // Account Centre `.auth-method`: a white pill, the mark and the name, ink on white in
    // both themes so the Google and Apple marks keep their own colours.
    let ink = color("#17171c");
    crate::theme::Button::new(&title)
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Large)
        .disabled(busy)
        .label_with(move |style, _| {
            row()
                .gap(8.0)
                .center()
                .child(logo)
                .child(text(name).font(style).color(ink))
        })
        .on_press(move |s: &mut State| {
            let locale = genmubot_client_core::i18n::current().to_owned();
            if s.onboarding.terms {
                s.onboarding.browser_via = Some(provider);
                s.onboarding.call(Call::BrowserStart { provider, locale });
            } else {
                s.onboarding.error = Some(tr("请先同意用户协议和隐私政策。"));
            }
        })
        .build(k)
        .key(format!("onboarding-{provider}"))
        .w(0.0)
        .grow(1.0)
        .h(48.0)
        .radius(crate::theme::radius::PILL)
        .fill(Color::WHITE)
        .border(1.0, ink.alpha(0.16))
}

/// One consent checkbox beside the policy links; the privacy policy covers error reports, which
/// can be turned off in general settings.
fn terms(k: &Kit, accepted: bool) -> El {
    let words = |value: &str| {
        text(value.to_owned())
            .font(crate::theme::font(k, 12.0, 400.0))
            .color(k.c.text_muted)
    };
    // Each language places the two links itself (Japanese puts both before the verb):
    // splitting at the braces leaves text at even places and the blank's number at odd ones.
    let link = |key, title: String, url: &str| external(k, key, &title, url.into());
    let line = tr("我同意{0}和{1}");
    let pieces = line.split(['{', '}']).enumerate().filter_map(|(i, piece)| {
        Some(match (i % 2, piece.trim()) {
            (0, "") => return None,
            (0, piece) => words(piece),
            (_, "0") => link("onboarding-terms-link", tr("用户协议"), TERMS_URL),
            _ => link("onboarding-privacy-link", tr("隐私政策"), PRIVACY_URL),
        })
    });
    row()
        .w_full()
        .min_h(32.0)
        .gaps(2.0, 4.0)
        .flex_wrap()
        .center()
        .child(consent_checkbox(
            k,
            "onboarding-terms",
            accepted,
            true,
            |s| s.onboarding.terms = !s.onboarding.terms,
        ))
        .children(pieces)
}

/// One place to work in: its mark, name and state, opened with a press.
fn choice(
    k: &Kit,
    key: &str,
    mark: &'static rune::Icon,
    name: String,
    state: Option<(Color, String)>,
    disabled: bool,
    press: impl Fn(&mut State) + 'static,
) -> El {
    choice_card(k, key, mark, name, state, None, disabled, press)
}

/// [`choice`] with a line under its name.
#[allow(clippy::too_many_arguments)]
fn choice_card(
    k: &Kit,
    key: &str,
    mark: &'static rune::Icon,
    name: String,
    state: Option<(Color, String)>,
    below: Option<String>,
    disabled: bool,
    press: impl Fn(&mut State) + 'static,
) -> El {
    let label = match (&state, &below) {
        (Some((_, state)), _) => format!("{name} · {state}"),
        (None, Some(below)) => format!("{name} · {below}"),
        (None, None) => name.clone(),
    };
    let (ink, muted, accent) = (k.c.text_base, k.c.text_muted, k.c.text_accent);
    let wash = k.c.bg_accent.alpha(0.16);
    let title = crate::theme::font(k, 15.0, 600.0);
    let note = crate::theme::font(k, 12.0, 500.0);
    crate::theme::Button::new(label)
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Large)
        .disabled(disabled)
        .label_with(move |_, _| {
            row()
                .grow(1.0)
                .min_w(0.0)
                .gap(12.0)
                .center_y()
                .child(
                    el().size(36.0, 36.0)
                        .radius(crate::theme::radius::MD)
                        .fill(wash)
                        .center()
                        .child(icon(mark, 20.0).color(accent))
                        .a11y_hidden(),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(name)
                                .font(title)
                                .color(ink)
                                .min_w(0.0)
                                .max_lines(1)
                                .truncate(),
                        )
                        .children(below.map(|below| {
                            // Two lines at most, the second ending in "…" if it still overflows.
                            text(below).font(note).color(muted).max_lines(2).min_w(0.0)
                        })),
                )
                .children(state.map(|(color, state)| text(state).font(note).color(color)))
                .child(icon(&crate::view::icons::CHEVRON_RIGHT, 16.0).color(muted))
        })
        .on_press(press)
        .build(k)
        .key(key)
        .w_full()
        .min_h(60.0)
        .px(12.0)
        // A two-line note under the name still clears the edges.
        .py(6.0)
        .radius(crate::theme::radius::LG)
}

/// Compact expandable quick API Key entry for the models step (zero-CLI path).
fn vendor_quick_entry(k: &Kit, o: &Onboarding, busy: bool) -> Option<El> {
    if o.presets.is_empty() {
        return None;
    }
    let toggle = crate::view::quiet_disclosure(
        k,
        "onboarding-vendor-toggle",
        tr("或直接使用 API Key（无需安装 CLI）"),
        o.vendor_open,
    )
    .on_press(|s: &mut State| {
        if !s.onboarding.busy {
            s.onboarding.toggle_vendor_entry();
        }
    });
    let mut section = col()
        .w_full()
        .gap(10.0)
        .child(row().w_full().center().child(toggle));
    if !o.vendor_open {
        return Some(section);
    }
    let active_id = o
        .selected_preset()
        .and_then(|preset| preset["id"].as_str())
        .unwrap_or("");
    let mut chips = row()
        .w_full()
        .gap(6.0)
        .flex_wrap()
        .role("radiogroup")
        .label(tr("API Key"));
    for preset in &o.presets {
        let Some(id) = preset["id"].as_str() else {
            continue;
        };
        let name = preset["name"].as_str().unwrap_or(id).to_owned();
        let selected = id == active_id;
        let pick_id = id.to_owned();
        let chip = row()
            .key(format!("onboarding-vendor-preset-{id}"))
            .role("radio")
            .label(&name)
            .checked(selected)
            .focusable(!busy)
            .focus_halo(k, crate::theme::radius::PILL)
            .h(28.0)
            .px(10.0)
            .center()
            .radius(crate::theme::radius::PILL)
            .fill(if selected {
                k.c.bg_accent.alpha(0.16)
            } else {
                k.c.text_base.alpha(0.04)
            })
            .border(
                1.0,
                if selected {
                    k.c.bg_accent
                } else {
                    k.c.text_base.alpha(0.10)
                },
            )
            .hover(crate::theme::hover_fill(k))
            .child(
                text(name)
                    .font(crate::theme::font(k, 12.0, 500.0))
                    .color(if selected {
                        k.c.text_accent
                    } else {
                        k.c.text_base
                    }),
            )
            .on_press(move |s: &mut State| {
                if !s.onboarding.busy {
                    s.onboarding.pick_vendor_preset(pick_id.clone());
                }
            });
        chips = chips.child(chip);
    }
    let key_optional = o
        .selected_preset()
        .is_some_and(crate::composition::models::is_key_optional_vendor);
    let ready = !busy
        && o.selected_preset().is_some()
        && (key_optional || !o.vendor_key.text.trim().is_empty());
    let keys_page = o
        .selected_preset()
        .filter(|_| !key_optional)
        .and_then(|preset| preset["keys_page"].as_str())
        .filter(|raw| {
            url::Url::parse(raw).is_ok_and(|url| {
                url.scheme() == "https" && url.username().is_empty() && url.password().is_none()
            })
        })
        .map(str::to_owned);
    let mut drawer = col()
        .key("onboarding-vendor-drawer")
        .w_full()
        .gap(4.5)
        .px(12.0)
        .py(12.0)
        .radius(crate::theme::radius::LG)
        .fill(k.c.text_base.alpha(0.03))
        .border(1.0, k.c.text_base.alpha(0.08))
        .child(chips);
    if key_optional {
        let guidance = match active_id {
            "ollama" => {
                "本地运行 Ollama，无需 API Key；请先在本机启动 Ollama，点击连接即可自动拉取已下载模型。"
            }
            "lmstudio" => {
                "本地运行 LM Studio，无需 API Key；请在 LM Studio 开启本地服务后点击连接。"
            }
            _ => "",
        };
        if !guidance.is_empty() {
            drawer = drawer.child(
                text(tr(guidance))
                    .key("onboarding-vendor-local-guidance")
                    .font(crate::theme::font(k, 13.0, 400.0))
                    .color(k.c.text_muted)
                    .wrap_anywhere(),
            );
        }
    } else {
        drawer = drawer.child(crate::theme::hairline(k)).child(input_with(
            k,
            "onboarding-vendor-key",
            &tr("粘贴 API Key"),
            &o.vendor_key,
            |o| &mut o.vendor_key,
            |field| field.on_change(|s: &mut State, _| s.onboarding.vendor_error = None),
            when(ready, |s| s.onboarding.submit_vendor_key()),
        ));
    }
    if let Some(error) = &o.vendor_error {
        drawer = drawer.child(
            text(genmubot_client_core::i18n::t_server(error))
                .key("onboarding-vendor-error")
                .font(crate::theme::font(k, 13.0, 400.0))
                .color(crate::theme::danger(k))
                .wrap_anywhere(),
        );
    }
    if let Some(url) = keys_page {
        drawer = drawer.child(row().w_full().child(external(
            k,
            "onboarding-vendor-keys-page",
            &tr("获取 API Key"),
            url,
        )));
    }
    let save_caption = if key_optional {
        tr("连接本地模型")
    } else {
        tr("保存并开始使用")
    };
    drawer = drawer.child(crate::theme::hairline(k)).child(primary(
        k,
        "onboarding-vendor-save",
        &save_caption,
        !ready,
        |s| s.onboarding.submit_vendor_key(),
    ));
    section = section.child(drawer);
    Some(section)
}

/// One provider in the model form: its logo, name and state, ticked like a checkbox.
fn model_row(k: &Kit, item: &Value, platform: &str, selected: bool, busy: bool) -> Option<El> {
    let id = item["id"].as_str()?.to_owned();
    let name = if platform == "windows" && id == "opencode" {
        "OpenCode · DeepSeek V4.1 Flash Free".to_owned()
    } else {
        item["name"].as_str().unwrap_or(&id).to_owned()
    };
    let state = if item["installed"] != true {
        tr("未安装")
    } else if item["signed_in"] != true {
        tr("需要登录")
    } else {
        tr("已连接")
    };
    let connected = connected_cli(item);
    let mut row = row()
        .key(format!("onboarding-provider-{id}"))
        .role("checkbox")
        .label(&name)
        .checked(selected)
        .focusable(!busy)
        .focus_halo(k, crate::theme::radius::MD)
        .w_full()
        .min_h(52.0)
        .px(12.0)
        .gap(12.0)
        .radius(crate::theme::radius::MD)
        .center_y()
        .hover(crate::theme::hover_fill(k))
        .child(
            el().size(32.0, 32.0)
                .radius(crate::theme::radius::SM)
                .fill(crate::theme::tint(k))
                .center()
                .child(crate::view::panels::provider_mark(&id, k))
                .a11y_hidden(),
        )
        .child(
            text(name)
                .font(crate::theme::font(k, 15.0, 600.0))
                .color(k.c.text_base)
                .grow(1.0)
                .min_w(0.0)
                .max_lines(1)
                .truncate(),
        )
        .child(
            text(state)
                .font(crate::theme::font(k, 12.0, 500.0))
                .color(if connected {
                    k.c.success.fg
                } else {
                    k.c.text_muted
                }),
        )
        .child(
            el().size(20.0, 20.0)
                .radius(crate::theme::radius::PILL)
                .center()
                .border(if selected { 0.0 } else { 1.5 }, k.c.border_base)
                .fill(if selected {
                    k.c.bg_accent
                } else {
                    Color::TRANSPARENT
                })
                .children(
                    selected.then(|| icon(&crate::view::icons::CHECK, 14.0).color(k.c.submit_fg)),
                )
                .a11y_hidden(),
        );
    if selected {
        row = crate::theme::chosen(k, row);
    }
    if !busy {
        row = row.on_press(move |s: &mut State| s.onboarding.toggle_model(id.clone()));
    }
    Some(row)
}

/// Rises and fades in, `delay` seconds after it mounts; leaves at once, so the shot it
/// belongs to never overlaps the next one.
fn arrive(element: El, delay: f32) -> El {
    element
        .transition(rune::Transition::asymmetric(
            rune::Transition::offset(0.0, 14.0).combined(rune::Transition::opacity()),
            rune::Transition::none(),
        ))
        .enter_delay(delay)
}

/// The greeting behind the avatar dialog, then the Main Bot form.
fn bot_view(s: &State, k: &Kit, frame: El, notes: Vec<El>) -> El {
    let o = &s.onboarding;
    let busy = o.busy;
    let save_bot = when(!busy && o.bot_ready(), |s| s.onboarding.save_bot());
    if o.stage != BotStage::Details {
        let hello = title(k, &tr("一起设置你的主 Bot 吧！"))
            .key("onboarding-hello")
            .focusable(o.stage == BotStage::Hello)
            .focus_ring(1.5, 1.0, k.c.border_focus)
            .on_press(|s: &mut State| s.onboarding.stage = BotStage::Look);
        return col()
            .w_full()
            .center()
            .min_h(320.0)
            .child(arrive(header(s, k, hello).max_w(300.0), 0.0));
    }
    let identity = row()
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .center_y()
        .child(el().grow(1.0).min_w(0.0).child(input(
            k,
            "onboarding-bot-name",
            &tr("名字"),
            &o.bot_name,
            |o| &mut o.bot_name,
            save_bot,
        )))
        .child(crate::view::icon_button_off(
            "onboarding-random-name",
            tr("随机名字"),
            &crate::view::icons::REFRESH,
            28.0,
            k,
            busy,
            |s: &mut State| {
                if let Some(i) = random_index(NAMES.len()) {
                    s.onboarding.bot_name = TextEdit::new(NAMES[i]);
                }
            },
        ));
    let developer = crate::theme::Toggle::new(s.developer)
        .label(tr("开发者模式"))
        .disabled(busy)
        .on_toggle(|s: &mut State| s.developer = !s.developer)
        .build(k)
        .w_full()
        .px(12.0)
        .min_h(46.0)
        .key("onboarding-developer");
    let panel = crate::theme::card(k);
    let panel = if crate::theme::is_solid(k) || crate::theme::is_clay(k) {
        panel
    } else {
        panel
            .fill(crate::theme::mix_srgb(
                k.c.bg_base,
                Color::WHITE,
                if k.dark { 0.055 } else { 0.92 },
            ))
            .border(1.0, crate::theme::separator(k))
    };
    let mut form = panel
        .role("group")
        .label(tr("主 Bot"))
        .key("onboarding-bot-form")
        .child(header(s, k, title(k, &tr("主 Bot"))).padding(12.0))
        .child(crate::theme::hairline(k))
        .child(identity)
        .child(crate::theme::hairline(k))
        .child(developer);
    if o.needs_file_consent() {
        let full_label = if o.local_only {
            "允许此 Bot 读写这台电脑上的文件"
        } else {
            "允许此 Bot 读写主服务器上的所有文件"
        };
        let mut consent = col().w_full().gap(4.0).padding(12.0).child(
            Checkbox::new(o.allow_full)
                .label(genmubot_client_core::i18n::t(full_label, &[]))
                .on_toggle(|s: &mut State| s.onboarding.allow_full = !s.onboarding.allow_full)
                .build(k)
                .key("onboarding-full"),
        );
        // Done stays off until the box is ticked, so say why.
        if !o.allow_full {
            consent = consent.child(
                label(
                    k,
                    &tr("在 Windows 上，Bot 需要这项权限才能工作。勾选后才能完成。"),
                )
                .key("onboarding-full-hint"),
            );
        }
        form = form.child(crate::theme::hairline(k)).child(consent);
    }
    let mut card = col()
        .w_full()
        .gap(16.0)
        .key("onboarding-shot-details")
        .child(arrive(form, 0.04))
        .child(arrive(
            primary(
                k,
                "onboarding-open",
                &tr("完成"),
                busy || !o.bot_ready(),
                |s| s.onboarding.save_bot(),
            ),
            0.10,
        ));
    if o.needs_file_consent() && !o.customize {
        card = card.child(models_back(k, busy));
    }
    frame.child(card).children(notes)
}

fn models_back(k: &Kit, busy: bool) -> El {
    actions([button(
        k,
        "onboarding-appearance-back",
        &tr("返回模型设置"),
        busy,
        back_to_models,
    )])
}

fn back_to_models(s: &mut State) {
    crate::view::panels::appearance::close_colour_card(s);
    let o = &mut s.onboarding;
    if !o.busy {
        o.look.cancel_edit();
        o.phase = Phase::Models;
        o.skipped_models = false;
        o.call(Call::Providers);
    }
}

fn back_to_look(s: &mut State) {
    let o = &mut s.onboarding;
    if !o.busy {
        o.look.cancel_edit();
        o.look_step();
    }
}

fn avatar_dialog(s: &State, k: &Kit, view: [f32; 2]) -> Vec<El> {
    use crate::view::{bot_avatar, panels};

    let o = &s.onboarding;
    bot_avatar::Dialog {
        look: &o.look,
        choices: bot_avatar::Choices::Appearance,
        disabled: o.busy,
        edit: |s| &mut s.onboarding.look,
        use_robot: |_| {},
        close: |s| {
            if s.onboarding.stage == BotStage::Look {
                back_to_look(s);
            } else {
                s.onboarding.look.cancel_edit();
            }
        },
        buttons: [
            panels::action(k, "onboarding-back-look", "返回", o.busy, back_to_look),
            panels::primary(
                k,
                "onboarding-look-done",
                "继续",
                o.busy || !o.look.valid(),
                |s| {
                    s.onboarding.look.finish_edit();
                    s.onboarding.stage = BotStage::Details;
                },
            ),
        ],
        error: s.error.as_deref(),
    }
    .build(s, k, view)
}

/// What to do while the account's primary is offline: the page joins it once it answers.
fn offline_hint(o: &Onboarding) -> Option<String> {
    if !o.primary_offline() || o.workbenches() {
        return None;
    }
    let name = o
        .hosts
        .iter()
        .find(|host| o.primary.as_deref().is_some_and(|id| host["id"] == id))
        .and_then(|host| host["name"].as_str())
        .filter(|name| !name.is_empty() && *name != "Genmubot");
    Some(match name {
        Some(name) => genmubot_client_core::i18n::t(
            "在「{0}」上打开 Genmubot，连上后这里会自动进入。",
            &[name],
        ),
        None => tr("在主服务器那台电脑上打开 Genmubot，连上后这里会自动进入。"),
    })
}

pub(crate) fn view(s: &State, k: &Kit, reduced: bool, (width, height): (f32, f32)) -> Option<El> {
    let o = &s.onboarding;
    if s.snapshot_preview
        && !s.startup_update
        && s.fatal.is_none()
        && s.error.is_none()
        && (!o.active() || o.is_quiet_startup())
    {
        return None;
    }
    // Signed in, but the workbench's appearance is still loading: keep the bouncing Bots.
    let holding = !o.active()
        && !s.settled
        && !s.snapshot_preview
        && s.error.is_none()
        && crate::controller::settling(s);
    if !o.active() && !holding {
        return None;
    }
    let dark = k.dark;
    let [top, right, bottom, left] = safe_area();
    let window_width = width - left - right;
    let window_height = height - top - bottom;
    // Its own asking about an offline primary leaves the page as it is.
    let busy = o.busy && !o.polling;
    let heading = match o.phase {
        Phase::Starting => tr("正在启动…"),
        Phase::Login => tr("登录 GenmuID"),
        Phase::Browser => tr("在浏览器中登录"),
        Phase::Verify => String::new(),
        Phase::Consent => tr("使用条款与隐私政策"),
        Phase::Team => tr("团队登录"),
        Phase::Servers if o.workbenches() => tr("工作台"),
        Phase::Servers => tr("选择服务器"),
        Phase::Models => tr("连接模型"),
        Phase::Look => tr("外观"),
        Phase::Bot => tr("设置你的主 Bot"),
        Phase::Inactive => String::new(),
    };
    let standard_width = (window_width * 0.34).clamp(400.0, 460.0);
    let look_width = (window_width * 0.44).clamp(440.0, 540.0);
    // Leave space for the swatches even on a narrow phone.
    let padding = if window_width < 360.0 && (o.language_first || o.phase == Phase::Look) {
        CARD_MARGIN
    } else {
        CARD_PADDING
    };
    let inner = |width: f32| width.min(window_width - 2.0 * CARD_MARGIN) - 2.0 * padding;
    let base = || {
        let card = col()
            .key("onboarding-card")
            .w_full()
            .padding(padding)
            .gap(12.0);
        if o.phase == Phase::Look {
            return crate::theme::surface(card, s, k, 21);
        }
        card.radius(crate::theme::radius::XL)
            .fill(k.c.bg_base)
            .border(0.5, k.c.border_muted)
            .shadow(
                24.0,
                64.0,
                Color::BLACK.alpha(if dark { 0.4 } else { 0.14 }),
            )
    };
    // Signing in is the Account Centre's card: its wordmark, no app header.
    let account = matches!(
        o.phase,
        Phase::Starting | Phase::Login | Phase::Browser | Phase::Verify | Phase::Consent
    );
    let mut card = if o.phase == Phase::Bot {
        base()
    } else if o.phase == Phase::Team {
        base().child(team_heading(k, &heading, busy))
    } else if account {
        // A phone signs in on GenmuSDK's page, which carries the wordmark: one is enough.
        let card = if PHONE {
            base()
        } else {
            base().child(wordmark(k))
        };
        if matches!(o.phase, Phase::Login | Phase::Browser | Phase::Verify) {
            card
        } else {
            // Under the wordmark a full-size heading competes with it.
            card.child(sub_heading(k, heading.clone()).wrap_anywhere())
        }
    } else {
        let heading = header(s, k, title(k, &heading));
        let heading = if o.phase == Phase::Servers && !o.server_lookup_failed {
            heading.child(
                crate::view::icon_key::icon_key_in(
                    "onboarding-refresh",
                    tr("刷新"),
                    &crate::view::icons::REFRESH,
                    28.0,
                    k,
                    crate::view::icon_key::Look::default().disabled(busy),
                    |s: &mut State| {
                        if !s.onboarding.busy {
                            s.onboarding.call(Call::Hosts);
                        }
                    },
                    |base| base,
                )
                .help(tr("刷新")),
            )
        } else {
            heading
        };
        base().child(heading)
    };
    let back = || {
        if o.local_only {
            button(k, "onboarding-skip-models", &tr("跳过"), busy, |s| {
                s.onboarding.skip_models();
            })
        } else {
            button(
                k,
                "onboarding-servers",
                &tr("返回服务器选择"),
                busy,
                |s| s.onboarding.show_servers(),
            )
        }
    };
    let customize = || {
        Checkbox::new(o.customize)
            .label(tr("自定义外观和主 Bot"))
            .disabled(busy)
            .on_toggle(|s: &mut State| s.onboarding.customize = !s.onboarding.customize)
            .build(k)
            .key("onboarding-customize")
    };
    match o.phase {
        Phase::Starting => {
            if o.error.is_some() || s.error.is_some() {
                card = card.child(primary(
                    k,
                    "onboarding-retry-session",
                    &tr("重试"),
                    busy,
                    |s| {
                        if s.onboarding.local_only {
                            s.onboarding.call(Call::ConnectLocal);
                        } else {
                            s.onboarding.queue(Request::Session { restore: true });
                        }
                    },
                ));
            } else {
                card = card.child(label(k, &genmubot_client_core::i18n::t_server(&s.status)));
            }
        }
        Phase::Browser => {
            // The account's mark in a white disc, a ring turning round it while the browser
            // has the owner; then where they went.
            let mark = o
                .browser_via
                .map_or_else(|| el().a11y_hidden(), |via| providers::logo(s, via));
            let waiting = el()
                .size(WAIT_RING, WAIT_RING)
                .center()
                .child(crate::view::parts::spinner(k, WAIT_RING).absolute(0.0, 0.0))
                .child(
                    el().size(WAIT_DISC, WAIT_DISC)
                        .center()
                        .radius(crate::theme::radius::PILL)
                        .fill(Color::WHITE)
                        .border(1.0, color("#17171c").alpha(0.12))
                        .child(mark),
                );
            card = card.child(
                col()
                    .w_full()
                    .gap(6.0)
                    .center()
                    .child(waiting.mb(10.0))
                    .child(sub_heading(k, heading.clone()).align(rune::Align::Center)),
            );
            if let Some((id, url)) = &o.browser {
                let (id, url) = (id.clone(), url.clone());
                card = card.child(
                    actions([
                        styled_button(
                            k,
                            "onboarding-reopen-browser",
                            &tr("重新打开"),
                            false,
                            ButtonVariant::Neutral,
                            move |s| s.onboarding.browser_open = Some(url.clone()),
                        ),
                        button(
                            k,
                            "onboarding-cancel-browser",
                            &tr("取消"),
                            busy,
                            move |s| s.onboarding.call(Call::BrowserCancel(id.clone())),
                        ),
                    ])
                    .pt(8.0),
                );
            }
        }
        // GenmuSDK's page is open while busy; the button brings it back once it was closed.
        Phase::Login if PHONE => {
            if !busy {
                card = card.child(primary(
                    k,
                    "onboarding-auth",
                    &tr("登录 Genmu 账号"),
                    false,
                    |s| s.onboarding.call(Call::Login),
                ));
                card = card.child(pill_button(
                    k,
                    "onboarding-team",
                    &tr("团队登录"),
                    false,
                    |s| s.onboarding.open_team(None),
                ));
            }
        }
        Phase::Login => {
            let invalid = !valid_email(&o.email.text);
            card = card
                .child(input(
                    k,
                    "onboarding-email",
                    &tr("邮箱地址"),
                    &o.email,
                    |o| &mut o.email,
                    when(!(busy || invalid), |s| s.onboarding.submit_email()),
                ))
                .child(primary(
                    k,
                    "onboarding-auth",
                    &tr("登录 / 注册"),
                    busy || invalid,
                    |s| s.onboarding.submit_email(),
                ))
                // A sub-account's company agreed to the terms; its page has no tick.
                .child(pill_button(
                    k,
                    "onboarding-team",
                    &tr("团队登录"),
                    busy,
                    |s| s.onboarding.open_team(None),
                ))
                .child(or_line(k))
                .child(
                    row().w_full().gap(8.0).children(
                        [("google", "Google"), ("apple", "Apple")]
                            .into_iter()
                            .map(|(id, name)| provider_button(s, k, id, name, busy)),
                    ),
                )
                .child(terms(k, o.terms))
                .child(label(
                    k,
                    &tr(
                        "登录后，同一账号的其他设备可访问这台电脑上的 Bot 和文件。退出登录即断开。",
                    ),
                ));
        }
        Phase::Team => card = team_page(k, card, o),
        Phase::Verify => {
            let valid = valid_code(o.code.text.trim());
            card = card
                .child(input_with(
                    k,
                    "onboarding-code",
                    &tr("六位验证码"),
                    &o.code,
                    |o| &mut o.code,
                    |field| {
                        let Some(recipient) = &o.code_recipient else {
                            return field;
                        };
                        let field = field.description(genmubot_client_core::i18n::t(
                            "验证码已发送到 {0}",
                            &[recipient],
                        ));
                        if !o.code.text.is_empty() {
                            return field;
                        }
                        let card = standard_width.min(window_width - 2.0 * CARD_MARGIN);
                        let padding = k
                            .metrics
                            .field
                            .unwrap_or_else(|| rune_kit::FieldMetrics::kit(k))
                            .padding_x;
                        let room =
                            card - 2.0 * CARD_PADDING - INPUT_INSET - padding.max(6.0) - padding;
                        let hint =
                            crate::theme::font(k, 13.0, 400.0).lh(crate::theme::line(k, 22.0));
                        field
                            .placeholder(code_hint(recipient, hint, room))
                            .text_style(hint)
                    },
                    when(!(busy || !valid), |s| s.onboarding.verify()),
                ))
                .child(primary(
                    k,
                    "onboarding-auth",
                    &tr("继续"),
                    busy || !valid,
                    |s| s.onboarding.verify(),
                ))
                .child(actions([
                    button(
                        k,
                        "onboarding-resend",
                        &tr("重新发送"),
                        busy || !o.can_resend(),
                        |s| s.onboarding.resend_code(),
                    ),
                    change_email(k, busy),
                ]));
        }
        Phase::Consent => {
            let open_index = o.policy_open;
            card = card
                .children(policy_disclosures(
                    k,
                    "onboarding-policy",
                    o.policies.iter().map(|(n, b)| (n.as_str(), b.as_str())),
                    |index, _| open_index == Some(index),
                    |s, index, _| {
                        let o = &mut s.onboarding;
                        o.policy_open = (o.policy_open != Some(index)).then_some(index);
                    },
                ))
                .child(terms(k, o.terms))
                .child(primary(
                    k,
                    "onboarding-auth",
                    &tr("继续"),
                    busy || !o.terms || o.consent_attempt.is_none(),
                    |s| {
                        if let Some(attempt) = s.onboarding.consent_attempt.clone() {
                            s.onboarding.call(Call::Consent(attempt));
                        }
                    },
                ))
                .child(actions([change_email(k, busy)]));
        }
        Phase::Servers => 'servers: {
            use crate::view::panels::{
                confirm_offline_team_removal, owned_team_rows, owned_team_server_settings,
            };

            if o.server_lookup_failed {
                card = card
                    .child(label(k, &tr("GenmuID 已登录，主服务器连接未完成。")))
                    .child(actions([
                        button(k, "onboarding-refresh", &tr("重试"), busy, |s| {
                            s.onboarding.call(Call::Session)
                        }),
                        button(k, "onboarding-signout", &tr("换个账号"), busy, |s| {
                            s.onboarding.call(Call::SignOut)
                        }),
                    ]));
                break 'servers;
            }

            if let Some(id) = &o.offline_team_deletion
                && let Some(team) = o.owned_teams["teams"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|team| team["id"] == id.as_str() && team["deleting"] == true)
            {
                let id = id.clone();
                let name = team["name"].as_str().unwrap_or_default();
                card = card.child(confirm_offline_team_removal(
                    s,
                    k,
                    name,
                    |s| s.onboarding.offline_team_deletion = None,
                    move |s| {
                        s.onboarding.offline_team_deletion = None;
                        s.onboarding.call(Call::RetryTeamDeletion {
                            id: id.clone(),
                            erase_nas: false,
                        });
                    },
                ));
                break 'servers;
            }
            if let Some(settings) = owned_team_server_settings(s, k, &o.owned_teams, busy, |s| {
                s.onboarding.call(Call::Hosts);
            }) {
                card = card.child(settings);
                break 'servers;
            }
            let mut list = col().w_full().gap(8.0);
            let presence = |online: bool| {
                if online {
                    (k.c.success.fg, tr("在线"))
                } else {
                    (k.c.text_muted, tr("离线"))
                }
            };
            list = list.children(
                o.owned_teams["teams"]
                    .as_array()
                    .filter(|teams| !teams.is_empty())
                    .map(|_| {
                        owned_team_rows(
                            k,
                            &o.owned_teams,
                            busy,
                            |s, id| s.onboarding.call(Call::ResumeOwnedTeam(id)),
                            |s, id, online| {
                                if online {
                                    s.onboarding.call(Call::RetryTeamDeletion {
                                        id,
                                        erase_nas: true,
                                    });
                                } else {
                                    s.onboarding.offline_team_deletion = Some(id);
                                }
                            },
                        )
                    }),
            );
            for host in &o.hosts {
                let Some(id) = host["id"].as_str().map(str::to_owned) else {
                    continue;
                };
                let online = host["online"] == true;
                let personal = host["workbench"] == true;
                let name = host["name"].as_str().unwrap_or_default();
                let title = if personal && !name.is_empty() {
                    name.to_owned()
                } else if name.is_empty() || name == "Genmubot" {
                    tr("主服务器")
                } else {
                    format!("{} · {name}", tr("主服务器"))
                };
                let glyph = if personal && host["cloud"] != true {
                    &crate::view::icons::MONITOR_BOLD
                } else {
                    &crate::view::icons::SERVER_BOLD
                };
                let detail = if host["local"] == true {
                    (k.c.text_muted, tr("这台电脑"))
                } else if host["expired"] == true {
                    (k.c.text_muted, tr("已到期"))
                } else {
                    presence(online)
                };
                list = list.child(choice(
                    k,
                    &format!("onboarding-host-{id}"),
                    glyph,
                    title,
                    Some(detail),
                    busy || !online
                        || (!personal && o.primary.as_ref().is_some_and(|primary| primary != &id)),
                    move |s| s.onboarding.select(Some(id.clone())),
                ));
            }
            let sign_out = || {
                choice(
                    k,
                    "onboarding-signout",
                    &crate::view::icons::LOG_OUT_BOLD,
                    tr("换个账号"),
                    None,
                    busy,
                    |s| s.onboarding.call(Call::SignOut),
                )
            };
            if PHONE {
                // A phone can open a personal workbench but cannot host one.
                if o.hosts.is_empty() {
                    card = card.child(label(
                        k,
                        &tr("先在电脑上打开 Genmubot，用同一账号登录并保持在线，再回到这里刷新。"),
                    ));
                }
                card = card.child(list.child(sign_out()));
                if let Some(hint) = offline_hint(o) {
                    card = card.child(label(k, &hint));
                }
            } else {
                if !o.workbenches() && o.primary.is_none() {
                    list = list.child(choice_card(
                        k,
                        "onboarding-local",
                        &crate::view::icons::MONITOR_BOLD,
                        tr("使用本设备"),
                        None,
                        Some(tr("这台电脑成为主服务器，你的 Bot 在这里运行")),
                        busy || o.moving["state"] == "working",
                        |s| s.onboarding.select(None),
                    ));
                } else if o.can_take_over() {
                    // Not a second primary: the relay hands this one's role over, and the old
                    // one stops taking work if it ever comes back (`view::panels::primary_server`).
                    list = list.child(choice(
                        k,
                        "onboarding-replace",
                        &crate::view::icons::MONITOR_BOLD,
                        tr("换成这台电脑"),
                        None,
                        busy || o.moving["state"] == "working",
                        |s| {
                            let onboarding = &mut s.onboarding;
                            if onboarding.recovering.take().is_none() {
                                onboarding.recovering = onboarding.primary.clone();
                            }
                        },
                    ));
                }
                card = card.child(list.child(sign_out()));
                if let Some(hint) = offline_hint(o) {
                    card = card.child(label(k, &hint));
                }
                if let Some(words) = s.hooks.navigation().primary_server_words(&o.moving) {
                    card = card.child(label(k, &words));
                } else if o.recovering.is_some() && o.can_take_over() {
                    card = card
                        .child(label(
                            k,
                            &tr("原来的主服务器会被换下，以后开机也不再接活。Bot、对话和文件从它的备份文件夹恢复；没有备份就从空开始。"),
                        ))
                        .child(actions([
                            crate::theme::Button::new(tr("从备份恢复"))
                                .variant(ButtonVariant::GhostMuted)
                                .control_size(ControlSize::Large)
                                .disabled(busy)
                                .on_press_tx(|s: &mut State, tx: &mut rune::Tx| {
                                    crate::view::panels::pick_folder(
                                        s,
                                        tx,
                                        "选择备份文件夹",
                                        |s, folder| s.onboarding.take_over(json!({"from": folder})),
                                    )
                                })
                                .build(k)
                                .key("onboarding-move-backup"),
                            button(k, "onboarding-move-empty", &tr("从空开始"), busy, |s| {
                                s.onboarding.take_over(json!({"empty": true}))
                            }),
                        ]));
                }
            }
        }
        Phase::Models if o.job.is_some() => {
            let waiting = o.job_status["stage"] == "signing_in";
            let confirming = o.job_status["confirming"] == true;
            card = card.child(label(
                k,
                &if confirming {
                    tr("已提交，等 CLI 确认…")
                } else if waiting {
                    tr("等待授权…")
                } else {
                    tr("正在安装或检查模型…")
                },
            ));
            if let Some(url) = o.job_status["url"]
                .as_str()
                .and_then(|raw| auth_url(o.provider.as_deref().unwrap_or(""), raw))
            {
                card = card.child(
                    styled_button(
                        k,
                        "onboarding-browser",
                        &tr("在浏览器授权"),
                        false,
                        ButtonVariant::Submit,
                        move |s| s.dispatch(crate::model::Action::OpenUrl(url.clone())),
                    )
                    .w_full(),
                );
            }
            if let Some(code) = o.job_status["code"].as_str() {
                card = card.child(
                    text(code.to_owned())
                        .font(crate::theme::font(k, 20.0, 700.0))
                        .color(k.c.text_base)
                        .selectable(true),
                );
            }
            if waiting && o.job_status["takes_code"] == true {
                card = card
                    .child(input(
                        k,
                        "onboarding-cli-code",
                        &tr("授权码"),
                        &o.cli_code,
                        |o| {
                            o.cli_revision = o.cli_revision.saturating_add(1);
                            &mut o.cli_code
                        },
                        when(!(busy || !providers::valid_code(&o.cli_code.text)), |s| {
                            s.onboarding.submit_cli_code()
                        }),
                    ))
                    .child(primary(
                        k,
                        "onboarding-cli-code-submit",
                        &tr("提交授权码"),
                        busy || !providers::valid_code(&o.cli_code.text),
                        |s| s.onboarding.submit_cli_code(),
                    ));
            }
            if !confirming && let Some(answer) = o.cli_feedback() {
                card = card.child(label(k, &answer));
            }
            card = card.child(actions([button(
                k,
                "onboarding-cancel",
                &tr("取消"),
                busy,
                |s| {
                    if let Some(provider) = s.onboarding.provider.clone() {
                        s.onboarding.call(Call::Cancel(provider));
                    }
                },
            )]));
        }
        Phase::Models if o.own_models.is_none() && o.offers_free() => {
            let mut footer = vec![back()];
            if !o.local_only {
                footer.push(button(
                    k,
                    "onboarding-skip-models",
                    &tr("稍后配置"),
                    busy,
                    |s| s.onboarding.skip_models(),
                ));
            }
            card = card
                .child(choice_card(
                    k,
                    "onboarding-models-free",
                    &crate::view::icons::GIFT,
                    tr("使用免费模型"),
                    None,
                    Some(tr("无需 AI 订阅")),
                    busy,
                    |s| s.onboarding.choose_free(),
                ))
                .child(choice_card(
                    k,
                    "onboarding-models-own",
                    &crate::view::icons::CARD,
                    tr("使用我的 AI 订阅"),
                    None,
                    Some(tr("Codex、Claude Code、Grok Build 或 Antigravity")),
                    busy,
                    |s| s.onboarding.choose_own(),
                ))
                .children(vendor_quick_entry(k, o, busy))
                .child(customize())
                .child(actions(footer));
        }
        Phase::Models => {
            let mut rows = Vec::new();
            // Chosen to use their own subscription, the owner is not shown the free one.
            let own = o.own_models == Some(false);
            for item in o
                .providers
                .iter()
                .filter(|item| !(own && item["id"] == "opencode"))
            {
                let selected = o.picked.iter().any(|id| item["id"] == *id);
                rows.extend(model_row(k, item, &o.platform, selected, busy));
            }
            let form = crate::view::divided(k, rows)
                .gap(0.5)
                .role("group")
                .label(tr("模型"));
            card = card.child(form).child(customize());
            if let Some(provider) = o.next_model() {
                let installed = provider["installed"] == true;
                let connected = connected_cli(provider);
                let name = provider["name"].as_str().unwrap_or("");
                let action = if connected && !o.customize && !o.needs_file_consent() {
                    tr("完成")
                } else if connected {
                    tr("继续")
                } else if !installed {
                    genmubot_client_core::i18n::t("安装并连接 {0}", &[name])
                } else if o.platform == "windows" && provider["id"] == "opencode" {
                    tr("检查免费模型")
                } else {
                    genmubot_client_core::i18n::t("登录 {0}", &[name])
                };
                card = card.child(primary(k, "onboarding-model-action", &action, busy, |s| {
                    s.onboarding.model_action()
                }));
            } else {
                card = card.child(primary(
                    k,
                    "onboarding-model-refresh",
                    &tr("重新检查"),
                    busy,
                    |s| s.onboarding.call(Call::Providers),
                ));
            }
            card = card.children(vendor_quick_entry(k, o, busy));
            // Back to free or own, where that was asked.
            let first = if o.offers_free() {
                button(k, "onboarding-models-back", &tr("返回"), busy, |s| {
                    s.onboarding.own_models = None;
                    s.onboarding.vendor_open = false;
                    s.onboarding.clear_vendor_draft();
                })
            } else {
                back()
            };
            let mut footer = vec![first];
            if !o.local_only {
                footer.push(button(
                    k,
                    "onboarding-skip-models",
                    &tr("稍后配置"),
                    busy,
                    |s| s.onboarding.skip_models(),
                ));
            }
            card = card.child(actions(footer));
        }
        Phase::Look => {
            let compact_width = (window_width < 560.0).then(|| inner(look_width));
            card = card
                .child(crate::view::panels::appearance::colour_controls(
                    s,
                    k,
                    compact_width,
                    false,
                ))
                // Like every other step: the main action first, the way back under it.
                .child(primary(
                    k,
                    "onboarding-appearance-next",
                    &tr("继续"),
                    busy,
                    |s| {
                        crate::view::panels::appearance::close_colour_card(s);
                        s.onboarding.bot_step();
                    },
                ))
                .child(models_back(k, busy));
        }
        Phase::Bot => {}
        Phase::Inactive => {}
    }
    // Desktops have the account switcher; a phone has no other way off a team it cannot reach.
    if PHONE && o.kept_team && matches!(o.phase, Phase::Login | Phase::Team) {
        card = card.child(button(
            k,
            "onboarding-signout",
            &tr("换个账号"),
            busy,
            |s| s.onboarding.call(Call::SignOut),
        ));
    }
    if !PHONE && matches!(o.phase, Phase::Starting | Phase::Login) {
        let locked = busy && o.phase == Phase::Login;
        card = card
            .children(s.accounts.iter().flatten().map(|(number, name, _)| {
                let number = *number;
                pill_button(
                    k,
                    &format!("onboarding-account-{number}"),
                    &genmubot_client_core::i18n::t("切换到 {0}", &[name]),
                    locked,
                    move |s| s.account_request = Some(crate::model::AccountRequest::Switch(number)),
                )
            }))
            .children(s.signed_out_accounts.iter().map(|(number, name)| {
                let number = *number;
                pill_button(
                    k,
                    &format!("onboarding-relogin-{number}"),
                    &format!("{} · {name}", tr("重新登录")),
                    locked,
                    move |s| {
                        s.account_request = Some(crate::model::AccountRequest::Relogin(number))
                    },
                )
            }));
        if s.recovering_account && s.accounts.is_some() {
            card = card.child(pill_button(
                k,
                "onboarding-add-account",
                &tr("添加账号"),
                locked,
                |s| s.account_request = Some(crate::model::AccountRequest::Add),
            ));
        }
    }
    let mut notes = Vec::new();
    if let Some(error) = o
        .error
        .as_ref()
        .or_else(|| {
            (o.phase == Phase::Starting)
                .then_some(s.error.as_ref())
                .flatten()
        })
        // The primary's own row already says it is offline.
        // Server errors arrive already translated, so compare in the reader's language.
        .filter(|error| {
            !(o.phase == Phase::Servers
                && genmubot_client_core::i18n::t_server(error)
                    == genmubot_client_core::i18n::t_server("主服务器离线"))
        })
    {
        notes.push(
            text(genmubot_client_core::i18n::t_server(error))
                .font(crate::theme::font(k, 13.0, 400.0))
                .color(crate::theme::danger(k))
                .wrap_anywhere(),
        );
    }
    let quiet = (o.quiet || holding) && o.error.is_none() && s.error.is_none();
    let mut language_layer = Vec::new();
    let card = if o.language_first && o.phase == Phase::Login {
        base().child(language_card(
            s,
            k,
            inner(standard_width),
            &mut language_layer,
        ))
    } else if quiet && let Some(result) = completion(s, k) {
        result
    } else if quiet {
        col()
            .w_full()
            .center()
            .child(crate::view::parts::bot_dots(s, k, reduced))
    } else if o.phase == Phase::Bot {
        bot_view(s, k, card, notes)
    } else {
        card.children(notes)
    };
    let look_phase = o.phase == Phase::Look && !quiet;
    let card_width = if look_phase {
        look_width
    } else {
        standard_width
    };
    let page = col()
        .w_full()
        .min_h(window_height)
        .center()
        .px(CARD_MARGIN)
        .py(32.0)
        .child(col().w_full().max_w(card_width).child(card));
    // Only the incoming page fades. The advancing icon flies independently.
    let page = if let Some(step) = o.setup_index() {
        page.key(format!("setup-page-{step}"))
            .transition(rune::Transition::opacity())
            .transition_motion(
                rune::Curve::tween(0.16, rune::Easing::EASE_OUT),
                rune::Anim::INSTANT,
            )
    } else {
        page
    };
    let mut root = col()
        .key("onboarding-viewport")
        .transition(rune::Transition::none())
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(k.c.page);
    if look_phase {
        root = root
            .child(crate::theme::aurora(s, k, width, height))
            .child(crate::theme::page_probe(s).key("page"));
    }
    root = root.child(crate::view::parts::bare_scrollbar(
        k,
        col()
            .w_full()
            .h_full()
            .min_h(0.0)
            // The backdrop runs under the system bars; the card keeps clear of them.
            .pt(top)
            .pr(right)
            .pb(bottom)
            .pl(left)
            .scroll(rune::ScrollSpec {
                stick_bottom: false,
            })
            .child(page),
    ));
    if o.phase == Phase::Bot && (o.stage == BotStage::Look || o.look.editing()) {
        root = root.child(
            el().pin(Some(left), Some(top), Some(right), Some(bottom))
                .children(avatar_dialog(s, k, [window_width, window_height])),
        );
    }
    if !look_phase {
        root = root.child(crate::theme::page_probe(s).key("page"));
    }
    if look_phase {
        let colour_layer = crate::view::panels::appearance::colour_card(s, k);
        if !colour_layer.is_empty() {
            root = root.child(
                el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .children(colour_layer),
            );
        }
    }
    if !language_layer.is_empty() {
        root = root.child(
            el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .children(language_layer),
        );
    }
    Some(root)
}

/// Counts non-deleting owned teams and collects IDs of those whose host is currently online.
fn owned_team_counts(directory: &Value) -> (usize, Vec<String>) {
    let mut total_active = 0usize;
    let mut online = Vec::new();
    if let Some(teams) = directory["teams"].as_array() {
        for team in teams {
            if team["deleting"] == true {
                continue;
            }
            total_active += 1;
            if team["host"]["online"] == true
                && let Some(id) = team["id"].as_str()
            {
                online.push(id.to_owned());
            }
        }
    }
    (total_active, online)
}

/// The team page's title bar: the way back to the sign-in card, then its name.
fn team_heading(k: &Kit, heading: &str, busy: bool) -> El {
    row()
        .w_full()
        .gap(4.0)
        .center_y()
        .child(
            el().key("onboarding-team-back")
                .role("button")
                .label(tr("返回"))
                .focusable(!busy)
                .size(28.0, 28.0)
                .radius(crate::theme::radius::SM)
                .hover(crate::theme::hover_fill(k))
                .focus_halo(k, crate::theme::radius::SM)
                .center()
                .child(icon(&crate::view::panels::icons::CHEVRON_LEFT, 16.0).color(k.c.text_muted))
                .on_press(|s: &mut State| {
                    if !s.onboarding.busy {
                        s.onboarding.leave_team();
                    }
                }),
        )
        .child(sub_heading(k, heading.to_owned()).wrap_anywhere())
}

fn team_page(k: &Kit, card: El, o: &Onboarding) -> El {
    let busy = o.busy;
    if o.account.is_some() {
        let message = if o.error.is_some() {
            tr("团队账号已登录，工作台连接未完成。")
        } else {
            tr("团队账号已登录，正在连接工作台…")
        };
        return card.child(label(k, &message)).child(actions([
            button(k, "onboarding-team-retry", &tr("重试"), busy, |s| {
                s.onboarding.call(Call::TeamResume)
            }),
            button(
                k,
                "onboarding-team-relogin",
                &tr("重新登录"),
                busy,
                |s| {
                    s.onboarding.account = None;
                    s.onboarding.error = None;
                },
            ),
        ]));
    }
    let f = &o.team;
    if let Some(code) = &f.pending {
        return card.child(
            col()
                .w_full()
                .gap(6.0)
                .py(12.0)
                .center()
                .child(
                    text(code.clone())
                        .key("onboarding-team-code")
                        .font(crate::theme::font(k, 32.0, 700.0).tracking(2.0))
                        .color(k.c.text_base)
                        .selectable(true),
                )
                .child(label(k, &tr("等管理员批准这台设备")).align(rune::Align::Center))
                .child(
                    label(k, &tr("把上面的数字告诉管理员，批准后这里会自动继续"))
                        .align(rune::Align::Center),
                ),
        );
    }
    let hooks = crate::hooks::default_hooks();
    let ready = f.names(hooks.as_ref()).is_some() && f.secret().is_some();
    let submit = when(!busy && ready, |s| s.onboarding.team_submit());
    // A field filled in (from a team link, say) has lost its placeholder, so every field keeps its
    // name above it; always drawn, so the card does not grow on the first keystroke. The field
    // already carries the name for screen readers.
    let named = |name: &str, field: El| {
        col()
            .w_full()
            .gap(4.0)
            .child(label(k, name).a11y_hidden())
            .child(field)
    };
    let company = tr("团队 ID 或主账号 GenmuID");
    let user = tr("子账号");
    let password = tr("密码");
    card.gap(5.5)
        .child(named(
            &company,
            input(
                k,
                "onboarding-team-company",
                &company,
                &f.company,
                |o| &mut o.team.company,
                submit,
            ),
        ))
        .children(
            hooks
                .session()
                .team_company_invalid(&f.company.text)
                .then(|| label(k, &tr("填管理员给你的团队 ID，或主账号的 GenmuID"))),
        )
        .child(crate::theme::hairline(k))
        .child(named(
            &user,
            input(
                k,
                "onboarding-team-user",
                &user,
                &f.user,
                |o| &mut o.team.user,
                submit,
            ),
        ))
        .children(
            hooks
                .session()
                .team_user_invalid(&f.user.text)
                .then(|| label(k, &tr("子账号是 2 到 32 位字母或数字，或邮箱"))),
        )
        .child(crate::theme::hairline(k))
        .child(named(
            &password,
            input(
                k,
                "onboarding-team-password",
                &password,
                &f.password,
                |o| &mut o.team.password,
                submit,
            ),
        ))
        .child(crate::theme::hairline(k))
        .child(primary(
            k,
            "onboarding-team-submit",
            &tr("登录"),
            busy || !ready,
            |s| s.onboarding.team_submit(),
        ))
}

fn change_email(k: &Kit, busy: bool) -> El {
    button(
        k,
        "onboarding-email-change",
        &tr("换个邮箱"),
        busy,
        |s| {
            s.onboarding.phase = Phase::Login;
            s.onboarding.code_recipient = None;
            s.onboarding.error = None;
            s.onboarding.terms = false;
            s.onboarding.consent_attempt = None;
            s.onboarding.restart_email_attempt = false;
            s.onboarding.code = TextEdit::default();
        },
    )
}

#[cfg(test)]
mod tests;
