use crate::model::segment;
use crate::theme::tr;
use genmubot_client_core::{Api, Reply};
use serde_json::{Value, json};

pub(super) const SESSION: &str = "/desktop-setup/session";
pub(super) const BROWSER: &str = "/desktop-setup/auth/browser";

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

pub(super) fn expired_attempt(error: &genmubot_client_core::api::Refusal) -> bool {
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
                match hooks.policy().primary_server_path {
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
            Self::TeamResume => (
                Kind::TeamResume,
                hooks
                    .session()
                    .team_login()
                    .map_or_else(|| Err(String::new()), |t| t.ready(api)),
            ),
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
