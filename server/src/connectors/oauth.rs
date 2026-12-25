//! Sign-in flows and credential tokens.
use super::*;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use sha2::{Digest, Sha256};

pub(crate) const OAUTH_FLOW_TTL: Duration = Duration::from_secs(600);

/// Expiring one-time OAuth pending-state map with a 600-second window.
pub(crate) struct TimedStateMap<V>(Mutex<HashMap<String, (V, Instant)>>);

impl<V> Default for TimedStateMap<V> {
    fn default() -> Self {
        Self(Mutex::new(HashMap::new()))
    }
}

impl<V> TimedStateMap<V> {
    pub(crate) fn insert(&self, state: String, value: V) {
        self.insert_pruned(state, value, |_| true);
    }

    pub(crate) fn insert_pruned(&self, state: String, value: V, mut keep: impl FnMut(&V) -> bool) {
        let now = Instant::now();
        let mut map = self.0.lock().unwrap();
        map.retain(|_, (v, until)| now < *until && keep(v));
        map.insert(state, (value, now + OAUTH_FLOW_TTL));
    }

    pub(crate) fn restore(&self, state: String, value: V, until: Instant) {
        self.0.lock().unwrap().insert(state, (value, until));
    }

    pub(crate) fn prune(&self) {
        let now = Instant::now();
        self.0.lock().unwrap().retain(|_, (_, until)| now < *until);
    }

    pub(crate) fn remove(&self, state: &str) {
        self.0.lock().unwrap().remove(state);
    }

    pub(crate) fn take_if(
        &self,
        state: &str,
        pred: impl FnOnce(&V) -> bool,
    ) -> Option<(V, Instant)> {
        let now = Instant::now();
        let mut map = self.0.lock().unwrap();
        if !map
            .get(state)
            .is_some_and(|(v, until)| now < *until && pred(v))
        {
            return None;
        }
        map.remove(state)
    }

    pub(crate) fn keys_where(&self, mut pred: impl FnMut(&V) -> bool) -> Vec<String> {
        let now = Instant::now();
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, (v, until))| now < *until && pred(v))
            .map(|(state, _)| state.clone())
            .collect()
    }

    pub(crate) fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, (V, Instant)>> {
        self.0.lock().unwrap()
    }

    #[cfg(test)]
    pub(crate) fn expire_for_test(&self, state: &str) {
        if let Some((_, until)) = self.0.lock().unwrap().get_mut(state) {
            *until = Instant::now();
        }
    }
}

/// A one-time state and a PKCE verifier (RFC 7636) for one sign-in.
pub(super) fn fresh() -> (String, String) {
    let id = || uuid::Uuid::new_v4().simple().to_string();
    (id(), format!("{}{}", id(), id()))
}
/// The S256 challenge for a PKCE verifier.
pub fn s256(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}
pub(super) const EXPIRED: &str = "This authorization link has expired; start again";
const GOOGLE_AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const GITHUB_TOKEN_URL: &str = "https://github.com/login/oauth/access_token";
pub(super) const GITHUB_AUTHORIZE_URL: &str = "https://github.com/login/oauth/authorize";
/// The existing personal GitHub App. The relay chooses the separate team App.
const GITHUB_APP: (&str, &str) = ("Iv23limuLJZaHsg0JZwd", "genmubot");
pub(super) const GITHUB_TEAM_APP_FIELD: &str = "github_team_app";
const GITHUB_INSTALLATION_FIELD: &str = "github_installation_id";

pub(super) fn github_installation(saved: &crate::credentials::Entry) -> Option<u64> {
    saved
        .fields
        .get(GITHUB_INSTALLATION_FIELD)?
        .parse()
        .ok()
        .filter(|id| *id > 0)
}
const GITHUB_TEAM_UNAVAILABLE: &str = "团队 GitHub 连接尚未配置，请联系管理员";

pub(super) fn github_scope_error(
    team_workbench: bool,
    c: &Connector,
    saved: &crate::credentials::Entry,
) -> Option<&'static str> {
    if c.auth != Auth::GitHub {
        return None;
    }
    let signed_for_team = saved
        .fields
        .get(GITHUB_TEAM_APP_FIELD)
        .is_some_and(|value| value == "1");
    match (team_workbench, signed_for_team) {
        (true, _) if !signed_for_team || github_installation(saved).is_none() => {
            Some("请重新连接团队 GitHub，单独授权团队仓库")
        }
        (false, true) => Some("请重新连接个人 GitHub，单独授权个人仓库"),
        _ => None,
    }
}
const MICROSOFT_AUTH_URL: &str = "https://login.microsoftonline.com/common/oauth2/v2.0/authorize";
const MICROSOFT_TOKEN_URL: &str = "https://login.microsoftonline.com/common/oauth2/v2.0/token";
/// Genmubot's app at Microsoft, registered as a public desktop client: PKCE guards the sign-in
/// and no secret ships in the program.
const MICROSOFT_APP: &str = "e5a082e4-dfba-48e3-9eaf-4d5036f9dc3b";
/// A mailbox over IMAP and SMTP, and a refresh token so the owner signs in once.
const MICROSOFT_SCOPE: &str = "https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send offline_access";
const MICROSOFT_UNFINISHED: &str = "Microsoft 没有完成这次登录，重新试一次";
const MICROSOFT_AGAIN: &str = "Microsoft 登录没能续上，稍后再试；一直不行就重新登录这个邮箱";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DesktopScope {
    origin: String,
    owner: String,
    primary: String,
    session: String,
}

/// How a team Bots' sign-in state starts; the entry sends its callback to their workbench.
pub const TEAM_BOTS_STATE: &str = "teambots-";

impl DesktopScope {
    pub(crate) fn new(origin: &str, scope: (&str, &str, &str)) -> Self {
        Self {
            origin: origin.into(),
            owner: scope.0.into(),
            primary: scope.1.into(),
            session: scope.2.into(),
        }
    }

    pub(crate) fn from_oauth(scope: &crate::hooks::OAuthScope) -> Self {
        Self::new(&scope.origin, scope.parts())
    }
}

#[derive(PartialEq, Eq)]
pub(super) struct TeamGithubScope {
    desktop: DesktopScope,
    device: String,
}

impl TeamGithubScope {
    fn new(origin: &str, desktop: (&str, &str, &str), device: &str) -> Self {
        Self {
            desktop: DesktopScope::new(origin, desktop),
            device: device.into(),
        }
    }
}

/// A sign-in that left for the vendor's site and has not come back yet.
pub(super) enum Flow {
    /// Gone to GitHub; the relay keeps the token until this verifier comes for it.
    Relay {
        verifier: String,
        team: Option<Box<TeamGithubScope>>,
    },
    /// Stored only on the desktop that received a successful team launch.
    GithubBrowser {
        proof: String,
        desktop: Box<DesktopScope>,
    },
    Code {
        connector: &'static str,
        redirect: String,
        verifier: String,
        client_id: String,
        client_secret: Option<String>,
        token_endpoint: String,
        /// The audience hosted servers bind the token to, kept for its refreshes.
        resource: Option<String>,
        desktop: Option<Box<DesktopScope>>,
    },
}

impl Hub {
    fn microsoft_app(&self) -> &'static str {
        if self.test_mode {
            "synthetic-app"
        } else {
            MICROSOFT_APP
        }
    }

    #[doc(hidden)]
    pub fn oauth_test_base(&self, base: String) {
        assert!(self.test_mode, "oauth_test_base is test-only");
        *self.test_base.lock().unwrap() = Some(base);
    }

    /// GitHub trades a sign-in for a token only with the app's secret, which can't ship inside a
    /// self-hosted program, so a relay holds it. Must match `workers/github/index.js`.
    fn relay_url(&self) -> String {
        if self.test_mode {
            if let Some(base) = self.test_base.lock().unwrap().clone() {
                return format!("{base}/relay");
            }
        }
        std::env::var("GENMUBOT_GITHUB_RELAY")
            .ok()
            .map(|value| value.trim().trim_end_matches('/').to_owned())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "https://github.genmubot.com".into())
    }
    fn token_url(&self, url: &str) -> String {
        if self.test_mode {
            if let Some(base) = self.test_base.lock().unwrap().clone() {
                return format!("{base}/token");
            }
        }
        url.to_owned()
    }
    /// A live Google token for Gmail's IMAP and SMTP, once the grant covers the whole mailbox.
    pub async fn google_mail(&self, a: &crate::App) -> Result<String, String> {
        let c = self.connector("gmail")?;
        let granted = self.store.get(c.vault).unwrap_or_default();
        if !granted
            .fields
            .get("scope")
            .is_some_and(|g| g.split(' ').any(|s| s == c.scope))
        {
            return Err("到「市场」→「应用」里重新连接 Gmail，授权时勾上全部邮件权限".into());
        }
        self.token(a, c).await
    }
    #[doc(hidden)]
    pub fn mail_test_ports(&self, imap: u16, smtp: u16) {
        assert!(self.test_mode, "mail_test_ports is test-only");
        *self.test_mail.lock().unwrap() = Some((imap, smtp));
    }
    /// Where a mailbox signed in at Microsoft receives and sends: IMAP, then SMTP. Outlook.com and
    /// Microsoft 365 share the first. Known limit: one name for sending too, the one Microsoft
    /// documents for Outlook.com; work tenants are told `smtp.office365.com`, which answers as the
    /// same service. Try that second if a tenant ever refuses this one.
    pub fn microsoft_servers(&self) -> [(String, u16); 2] {
        if self.test_mode {
            if let Some((imap, smtp)) = *self.test_mail.lock().unwrap() {
                return [("127.0.0.1".into(), imap), ("127.0.0.1".into(), smtp)];
            }
        }
        [
            ("outlook.office365.com".into(), 993),
            ("smtp-mail.outlook.com".into(), 587),
        ]
    }
    /// Microsoft's sign-in page for one mailbox, with the state and the PKCE verifier its caller
    /// keeps until the browser comes back. `redirect` is matched by Microsoft to the letter.
    pub fn microsoft_page(
        &self,
        redirect: &str,
        address: &str,
    ) -> Result<(String, String, String), String> {
        let (state, verifier) = fresh();
        let challenge = s256(&verifier);
        let url = reqwest::Url::parse_with_params(
            MICROSOFT_AUTH_URL,
            &[
                ("client_id", self.microsoft_app()),
                ("response_type", "code"),
                ("response_mode", "query"),
                ("redirect_uri", redirect),
                ("scope", MICROSOFT_SCOPE),
                ("state", &state),
                ("code_challenge", &challenge),
                ("code_challenge_method", "S256"),
                // Opens on the mailbox the owner named instead of whoever the browser remembers.
                ("login_hint", address),
            ],
        )
        .map_err(|_| "Bad Microsoft sign-in address")?;
        Ok((url.into(), state, verifier))
    }
    /// Trades the code Microsoft sent back for a mailbox's first tokens, as the fields kept for it.
    pub async fn microsoft_grant(
        &self,
        code: &str,
        redirect: &str,
        verifier: &str,
    ) -> Result<BTreeMap<String, String>, String> {
        let form = [
            ("grant_type", "authorization_code"),
            ("client_id", self.microsoft_app()),
            ("code", code),
            ("redirect_uri", redirect),
            ("code_verifier", verifier),
            ("scope", MICROSOFT_SCOPE),
        ];
        let granted = self
            .post_token(&self.token_url(MICROSOFT_TOKEN_URL), &form)
            .await
            .map_err(|error| {
                // Microsoft's own word (`invalid_client`, `invalid_grant`…) tells a registration
                // that is off from a page left open too long.
                let error: String = error.chars().take(200).collect();
                eprintln!("mail: Microsoft sign-in failed: {error:?}");
                MICROSOFT_UNFINISHED
            })?;
        let fields = microsoft_fields(&granted).ok_or(MICROSOFT_UNFINISHED)?;
        // Without one the mailbox would stop working within the hour.
        if !fields.contains_key("refresh_token") {
            return Err("Microsoft 没有给出长期登录，重新试一次".into());
        }
        Ok(fields)
    }
    /// A live token for a mailbox signed in at Microsoft. Its tokens stay in the mailbox's own
    /// entry (`vault`), so each mailbox is its own account. One refresh at a time: Microsoft
    /// hands out a new refresh token with every one.
    pub async fn microsoft_mail(&self, vault: &str) -> Result<String, String> {
        let saved_token = || self.store.get(vault).as_ref().and_then(Self::saved_token);
        if let Some(token) = saved_token() {
            return Ok(token);
        }
        let turn = self.refreshing.clone().lock_owned().await;
        if let Some(token) = saved_token() {
            return Ok(token);
        }
        let refresh = self
            .store
            .get(vault)
            .and_then(|e| e.fields.get("refresh_token").cloned())
            .filter(|token| !token.is_empty())
            .ok_or(MICROSOFT_AGAIN)?;
        let form = [
            ("grant_type", "refresh_token"),
            ("client_id", self.microsoft_app()),
            ("refresh_token", refresh.as_str()),
            ("scope", MICROSOFT_SCOPE),
        ];
        let request = self.token_request(&self.token_url(MICROSOFT_TOKEN_URL), &form);
        let (store, vault) = (self.store.clone(), vault.to_owned());
        refresh_and_keep(request, turn, move |granted| {
            let fields = granted
                .ok()
                .as_ref()
                .and_then(microsoft_fields)
                .ok_or(MICROSOFT_AGAIN)?;
            let token = fields["access_token"].clone();
            store.update(&vault, |e| {
                // Signed out, or signed in again, while Microsoft was answering: not this entry's.
                if e.fields.get("refresh_token") == Some(&refresh) {
                    e.fields.extend(fields);
                }
            })?;
            Ok(token)
        })
        .await
    }
    pub(super) async fn field(
        &self,
        a: &crate::App,
        vault: &str,
        key: &str,
    ) -> Result<String, String> {
        let value = self
            .store
            .get(vault)
            .and_then(|e| e.fields.get(key).cloned())
            .filter(|v| !v.is_empty())
            .ok_or_else(|| format!("{vault} is not connected"))?;
        self.store.resolve(a, &value).await
    }
    fn saved_token(saved: &crate::credentials::Entry) -> Option<String> {
        let token = saved.fields.get("access_token").filter(|v| !v.is_empty())?;
        let until: u64 = saved.fields.get("expires_at")?.parse().ok()?;
        (until == 0 || now() + 60 < until).then(|| token.clone())
    }
    /// One refresh at a time: Notion and Cloudflare rotate refresh tokens, so a loser would be refused.
    pub(super) async fn token(&self, a: &crate::App, c: &Connector) -> Result<String, String> {
        self.token_from(a, c, None).await
    }

    pub(super) async fn token_from(
        &self,
        a: &crate::App,
        c: &Connector,
        expected_token: Option<&str>,
    ) -> Result<String, String> {
        if c.auth == Auth::Apple {
            return self.apple_token(a).await;
        }
        if c.auth == Auth::Token || c.pasted_mcp_token() {
            return self.field(a, c.vault, "api_token").await;
        }
        if c.id.starts_with(ADDED) {
            let saved = self.store.get(c.vault).unwrap_or_default();
            if saved.fields.contains_key("api_token") {
                return self.field(a, c.vault, "api_token").await;
            }
            // No header at all for a server that asks for nothing.
            if saved.fields.contains_key("open") {
                return Ok(String::new());
            }
        }
        let load = || -> Result<crate::credentials::Entry, String> {
            let saved = self
                .store
                .get(c.vault)
                .ok_or_else(|| format!("{} is not connected", c.vault))?;
            if expected_token.is_some_and(|expected| {
                saved
                    .fields
                    .get("access_token")
                    .is_none_or(|token| token != expected)
            }) {
                return Err("授权会话已经改变。".into());
            }
            if let Some(error) = connector_scope_error(a.hooks.policy().shared(a), c, &saved) {
                return Err(error);
            }
            Ok(saved)
        };
        if let Some(token) = Self::saved_token(&load()?) {
            return Ok(token);
        }
        let turn = self.refreshing.clone().lock_owned().await;
        let saved = load()?;
        if let Some(token) = Self::saved_token(&saved) {
            return Ok(token);
        }
        // Some registered MCP apps issue expiring access tokens without a refresh grant.
        if c.registered_mcp_client() && !saved.fields.contains_key("refresh_token") {
            let reason = "授权已过期，请重新连接。";
            self.lost(c, reason, Some(&saved.fields));
            return Err(reason.into());
        }
        let field = |key: &str| {
            saved
                .fields
                .get(key)
                .filter(|v| !v.is_empty())
                .ok_or_else(|| format!("{} is not connected", c.vault))
        };
        // Every request field comes from this one stored configuration. Only a client the owner
        // typed in may be an op:// reference: the rest is the service's own words, sent as they
        // are, or a server could name a secret and have it posted back.
        let owner_client = c.auth == Auth::Google || c.registered_mcp_client();
        let client = |key: &str| {
            let value = field(key).cloned();
            async move {
                match value {
                    Ok(value) if owner_client => self.store.resolve(a, &value).await,
                    value => value,
                }
            }
        };
        let (id, secret) = tokio::join!(client("client_id"), client("client_secret"));
        let (id, secret) = (id?, secret.ok());
        let base = self.base(c);
        let mut form = vec![
            ("grant_type", "refresh_token"),
            ("client_id", id.as_str()),
            ("refresh_token", field("refresh_token")?),
        ];
        if let Some(secret) = &secret {
            form.push(("client_secret", secret));
        }
        if c.auth == Auth::Mcp && c.id != "x_ads" {
            let resource = field("resource").map_or(named(&base), String::as_str);
            form.push(("resource", resource));
        }
        let request = self.token_request(field("token_endpoint")?, &form);
        let (store, vault, sent) = (self.store.clone(), c.vault, saved.fields.clone());
        let token = refresh_and_keep(request, turn, move |granted| {
            store_tokens(&store, vault, &granted?, Some(&sent))
        })
        .await
        .inspect_err(|error| {
            // A refused refresh won't heal by itself, so stop showing the connector as fine.
            if error.contains("refused") {
                self.lost(c, error, Some(&saved.fields));
            }
        })?;
        if isolated_google(c) {
            let current = self
                .store
                .get(c.vault)
                .ok_or_else(|| format!("{} is not connected", c.vault))?;
            if let Some(error) = google_scope_error(c, &current) {
                return Err(error);
            }
        }
        Ok(token)
    }
    pub(super) fn keep_tokens(
        &self,
        vault: &str,
        granted: &Value,
        expected: Option<&BTreeMap<String, String>>,
    ) -> Result<String, String> {
        store_tokens(&self.store, vault, granted, expected)
    }
    fn token_request(&self, url: &str, form: &[(&str, &str)]) -> reqwest::RequestBuilder {
        self.http_post(url)
            .header("Accept", "application/json")
            .form(form)
    }
    async fn post_token(&self, url: &str, form: &[(&str, &str)]) -> Result<Value, String> {
        answer(self.token_request(url, form), TOKEN_ENDPOINT).await
    }
    async fn apple_token(&self, a: &crate::App) -> Result<String, String> {
        let saved = self.store.get("apple").unwrap_or_default();
        let field = |key| saved.fields.get(key).filter(|value| !value.is_empty());
        let missing = || "请一起填写密钥 ID 和 .p8 密钥".to_owned();
        let (key_id, pem) = tokio::try_join!(
            self.store.resolve(a, field("key_id").ok_or_else(missing)?),
            self.store
                .resolve(a, field("private_key").ok_or_else(missing)?),
        )?;
        let issuer = match field("issuer_id") {
            Some(value) => Some(self.store.resolve(a, value).await?),
            None => None,
        };
        apple_jwt(issuer.as_deref(), &key_id, &pem, now())
    }
    fn hold(&self, state: String, flow: Flow) {
        self.flows.insert(state, flow);
    }
    /// The vendor's sign-in page for this client, bound to a one-time state and PKCE pair.
    fn authorize(
        &self,
        c: &'static Connector,
        endpoint: &str,
        token_endpoint: String,
        client: (String, Option<String>),
        redirect: (String, Option<DesktopScope>, bool),
        extra: &[(&str, &str)],
    ) -> Result<String, String> {
        let (redirect, desktop, team_bots) = redirect;
        let (state, verifier) = fresh();
        let state = match team_bots {
            true => format!("{TEAM_BOTS_STATE}{state}"),
            false => state,
        };
        let challenge = s256(&verifier);
        let mut url =
            reqwest::Url::parse(endpoint).map_err(|_| "Bad authorization endpoint".to_string())?;
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &client.0)
            .append_pair("redirect_uri", &redirect)
            .append_pair("state", &state)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .extend_pairs(extra);
        self.failed.prune();
        self.hold(
            state,
            Flow::Code {
                desktop: desktop.map(Box::new),
                connector: c.id,
                redirect,
                verifier,
                client_id: client.0,
                client_secret: client.1,
                token_endpoint,
                resource: extra
                    .iter()
                    .find(|(key, _)| *key == "resource")
                    .map(|(_, value)| value.to_string()),
            },
        );
        Ok(url.into())
    }
    /// Where a hosted server signs people in. Newer ones say so themselves (RFC 9728), often
    /// naming another host; older ones publish it at their own root.
    async fn sign_in_of(&self, c: &Connector) -> Result<(Value, String, String), String> {
        let base = self.base(c);
        let url = reqwest::Url::parse(&base).map_err(|_| "Bad connector address".to_string())?;
        let site = url.origin().ascii_serialization();
        let path = url.path().trim_end_matches('/');
        let described = format!("{site}/.well-known/oauth-protected-resource");
        let mut about = answer(self.http_get(format!("{described}{path}")), c.name).await;
        if about.is_err() && !path.is_empty() {
            about = answer(self.http_get(&described), c.name).await;
        }
        let about = about.unwrap_or_default();
        let issuer = about["authorization_servers"][0]
            .as_str()
            .unwrap_or(&site)
            .trim_end_matches('/');
        let resource = about["resource"]
            .as_str()
            .unwrap_or(named(&base))
            .to_owned();
        let scopes = about["scopes_supported"]
            .as_array()
            .map(|s| {
                s.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        let home = reqwest::Url::parse(issuer).map_err(|_| "Bad sign-in address".to_string())?;
        let origin = home.origin().ascii_serialization();
        let path = home.path().trim_end_matches('/');
        for address in [
            format!("{origin}/.well-known/oauth-authorization-server{path}"),
            format!("{issuer}/.well-known/oauth-authorization-server"),
            format!("{origin}/.well-known/openid-configuration{path}"),
            format!("{issuer}/.well-known/openid-configuration"),
        ] {
            if let Ok(server) = answer(self.http_get(address), c.name).await {
                return Ok((server, resource, scopes));
            }
        }
        Err(format!("{} did not publish where to sign in", c.name))
    }
    /// Sends the browser on its way: open `url`, or nothing when `connector` is done. Only the
    /// desktop session `scope` names may bring the answer back.
    pub async fn connect_desktop(
        &self,
        a: &crate::App,
        id: &str,
        origin: &str,
        scope: (&str, &str, &str),
        mcp_callback: bool,
    ) -> Result<Value, String> {
        let desktop = Some(DesktopScope::new(origin, scope));
        let team_bots = a.hooks.policy().shared(a);
        let c = self.connector(id)?;
        let redirect = api_oauth_redirect(origin, false);
        match c.auth {
            Auth::Mcp if c.pasted_mcp_token() => {
                Err(format!("{} connects with a pasted key", c.name))
            }
            Auth::Mcp if self.is_stdio(c) => Err(format!("{} runs locally over stdio", c.name)),
            Auth::Mcp => {
                let registered = c.registered_mcp_client();
                if registered && needs_oauth_setup(c, &self.store.get(c.vault).unwrap_or_default())
                {
                    return Err("请先填写并保存此连接器的设置。".into());
                }
                // A pre-registered app must return to the address shown during setup.
                let redirect = if mcp_callback && !registered {
                    mcp_redirect(origin).unwrap_or(redirect)
                } else {
                    redirect
                };
                let (server, resource, advertised) = self.sign_in_of(c).await?;
                let text = |key: &str| {
                    server[key]
                        .as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| format!("{} did not publish {key}", c.name))
                };
                let client = if registered {
                    (self.field(a, c.vault, "client_id").await?, None)
                } else {
                    let registration = answer(
                        self.http_post(text("registration_endpoint")?).json(&json!({
                            "client_name": "Genmubot",
                            "redirect_uris": [redirect],
                            "grant_types": ["authorization_code", "refresh_token"],
                            "response_types": ["code"],
                            "token_endpoint_auth_method": "none"
                        })),
                        c.name,
                    )
                    .await?;
                    let id = registration["client_id"]
                        .as_str()
                        .ok_or_else(|| format!("{} did not register this app", c.name))?;
                    (
                        id.to_owned(),
                        registration["client_secret"].as_str().map(str::to_owned),
                    )
                };
                let mut scope = if c.scope.is_empty() {
                    advertised
                } else {
                    c.scope.to_owned()
                };
                // Asked for by name on these servers, or the sign-in lasts an hour.
                if server["scopes_supported"]
                    .as_array()
                    .is_some_and(|s| s.iter().any(|v| v == "offline_access"))
                    && !scope.split(' ').any(|s| s == "offline_access")
                {
                    scope = format!("{scope} offline_access").trim().to_owned();
                }
                let mut extra = Vec::new();
                if c.id != "x_ads" {
                    extra.push(("resource", resource.as_str()));
                }
                if !scope.is_empty() {
                    extra.push(("scope", scope.as_str()));
                }
                let url = self.authorize(
                    c,
                    &text("authorization_endpoint")?,
                    text("token_endpoint")?,
                    client,
                    (redirect, desktop, team_bots),
                    &extra,
                )?;
                Ok(json!({"url": url}))
            }
            Auth::Google => {
                let saved = self.store.get(c.vault).unwrap_or_default();
                if isolated_google(c) && needs_oauth_setup(c, &saved) {
                    return Err("请先填写并保存此连接器的设置。".into());
                }
                let client_id = saved
                    .fields
                    .get("client_id")
                    .cloned()
                    .ok_or("请先填写并保存此连接器的设置。")?;
                let secret = saved.fields.get("client_secret").cloned();
                let mut scopes: Vec<_> = CONNECTORS
                    .iter()
                    .filter(|m| m.vault == c.vault)
                    .map(|m| m.scope)
                    .collect();
                scopes.push("email");
                let url = self.authorize(
                    c,
                    GOOGLE_AUTH_URL,
                    self.token_url(GOOGLE_TOKEN_URL),
                    (client_id, secret),
                    (redirect, desktop, team_bots),
                    &[
                        ("scope", scopes.join(" ").as_str()),
                        ("access_type", "offline"),
                        ("prompt", "consent"),
                    ],
                )?;
                Ok(json!({"url": url}))
            }
            // Always Genmubot's own app: a private one made before it may be long deleted, and
            // GitHub answers its sign-in page with a 404. Signing in clears what it left behind.
            Auth::GitHub => {
                let (state, verifier) = fresh();
                let challenge = format!("{:x}", Sha256::digest(verifier.as_bytes()));
                let authorization = format!("{state}.{challenge}");
                if team_bots {
                    return Err(GITHUB_TEAM_UNAVAILABLE.into());
                }
                let url = reqwest::Url::parse_with_params(
                    GITHUB_AUTHORIZE_URL,
                    &[
                        ("client_id", GITHUB_APP.0),
                        ("redirect_uri", &format!("{}/callback", self.relay_url())),
                        ("state", &authorization),
                    ],
                )
                .map_err(|_| "Bad GitHub sign-in address")?;
                self.hold(
                    state.clone(),
                    Flow::Relay {
                        verifier,
                        team: None,
                    },
                );
                Ok(json!({"github": {"state": state, "url": url.as_str()}}))
            }
            Auth::OnePassword => {
                // No desktop app can ask inside a member's container.
                if a.hooks.policy().member(a).is_some() {
                    return Err("团队版里的 1Password 请用服务账号令牌连接".into());
                }
                self.store.update(c.vault, |e| {
                    e.fields.insert("desktop".into(), "1".into());
                })?;
                let entry = self.verify(a, id).await?;
                if entry["status"] != "connected" {
                    self.store.update(c.vault, |e| {
                        e.fields.remove("desktop");
                    })?;
                }
                crate::connection_changed(a);
                Ok(json!({"connector": self.entry(a, c)}))
            }
            Auth::Apple | Auth::Token => Err(format!("{} connects with a pasted key", c.name)),
        }
    }
    #[cfg(any(unix, test))]
    pub async fn connect_team_github<F>(
        &self,
        origin: &str,
        scope: (&str, &str, &str),
        device: &str,
        approve: impl FnOnce(String) -> F,
    ) -> Result<Value, String>
    where
        F: std::future::Future<Output = Result<String, String>>,
    {
        let (state, verifier) = fresh();
        let challenge = format!("{:x}", Sha256::digest(verifier.as_bytes()));
        let proof = approve(format!("{state}.{challenge}")).await?;
        let team = Some(Box::new(TeamGithubScope::new(origin, scope, device)));
        self.hold(state.clone(), Flow::Relay { verifier, team });
        Ok(json!({"github": {"state": state, "proof": proof}}))
    }

    pub fn keep_github_browser(
        &self,
        state: String,
        proof: String,
        scope: &crate::hooks::OAuthScope,
    ) {
        let desktop = Box::new(DesktopScope::from_oauth(scope));
        self.hold(state, Flow::GithubBrowser { proof, desktop });
    }

    pub fn take_github_browser(
        &self,
        state: &str,
        scope: &crate::hooks::OAuthScope,
    ) -> Option<String> {
        let expected = DesktopScope::from_oauth(scope);
        let (Flow::GithubBrowser { proof, .. }, _) = self.flows.take_if(
            state,
            |flow| matches!(flow, Flow::GithubBrowser { desktop, .. } if **desktop == expected),
        )?
        else {
            return None;
        };
        Some(proof)
    }

    /// Trades the code for tokens. Returns the connector.
    pub async fn finish_desktop(
        &self,
        a: &crate::App,
        code: &str,
        state: &str,
        origin: &str,
        scope: (&str, &str, &str),
        current: impl Fn() -> bool,
    ) -> Result<&'static str, String> {
        if !current() {
            return Err(EXPIRED.into());
        }
        // Only the callback that consumes the matching flow may publish an outcome.
        let flow = self.take_code(state, &Some(DesktopScope::new(origin, scope)))?;
        let Flow::Code { connector, .. } = &flow else {
            return Err(EXPIRED.into());
        };
        let id = *connector;
        let finished = self.finish_code(a, code, flow, current).await;
        self.desktop_result(state, id, finished.is_err());
        finished
    }

    /// The vendor sent the owner back without a code: refused, or it failed on their side.
    pub fn discard_desktop(&self, state: &str, origin: &str, scope: (&str, &str, &str)) {
        if let Ok(Flow::Code { connector, .. }) =
            self.take_code(state, &Some(DesktopScope::new(origin, scope)))
        {
            self.desktop_result(state, connector, true);
        }
    }

    fn desktop_result(&self, state: &str, connector: &'static str, failed: bool) {
        if failed {
            self.failed.insert(state.to_owned(), connector);
        } else {
            self.failed.remove(state);
        }
    }

    fn take_code(&self, state: &str, expected: &Option<DesktopScope>) -> Result<Flow, String> {
        self.flows
            .take_if(state, |flow| {
                matches!(flow, Flow::Code { desktop, .. } if desktop.as_deref() == expected.as_ref())
            })
            .map(|(flow, _)| flow)
            .ok_or_else(|| EXPIRED.into())
    }

    async fn finish_code(
        &self,
        a: &crate::App,
        code: &str,
        flow: Flow,
        current: impl Fn() -> bool,
    ) -> Result<&'static str, String> {
        let Flow::Code {
            connector: id,
            redirect,
            verifier,
            client_id,
            client_secret,
            token_endpoint,
            resource,
            desktop: _,
        } = flow
        else {
            return Err(EXPIRED.into());
        };
        let c = self.connector(id)?;
        let own_client = isolated_google(c) || c.registered_mcp_client();
        let original = self.store.get(c.vault).unwrap_or_default();
        if own_client {
            let raw_id = original.fields.get("client_id").ok_or(EXPIRED)?;
            let same_id = if c.registered_mcp_client() {
                self.store.resolve(a, raw_id).await? == client_id
            } else {
                *raw_id == client_id
            };
            if !same_id || original.fields.get("client_secret") != client_secret.as_ref() {
                return Err(EXPIRED.into());
            }
        }
        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect.as_str()),
            ("client_id", client_id.as_str()),
            ("code_verifier", verifier.as_str()),
        ];
        if let Some(secret) = &client_secret {
            form.push(("client_secret", secret));
        }
        if let Some(resource) = &resource {
            form.push(("resource", resource));
        }
        let granted = self.post_token(&token_endpoint, &form).await?;
        // The primary owns this grant. A replaced/expired primary account must not persist it.
        if !current() {
            return Err(EXPIRED.into());
        }
        let mut metadata = vec![("client_id", client_id), ("token_endpoint", token_endpoint)];
        if let Some(secret) = client_secret {
            metadata.push(("client_secret", secret));
        }
        if let Some(resource) = resource {
            metadata.push(("resource", resource));
        }
        let remember = |entry: &mut crate::credentials::Entry| {
            if own_client {
                entry.fields.remove("refresh_token");
                entry.fields.remove("scope");
            }
            for (key, value) in &metadata {
                // Public client IDs may be 1Password references; retain the configured value.
                if !c.registered_mcp_client() || *key != "client_id" {
                    entry.fields.insert((*key).into(), value.clone());
                }
            }
            // A sign-in takes over from whatever an added server ran on before.
            if id.starts_with(ADDED) {
                entry.fields.remove("api_token");
                entry.fields.remove("open");
            }
        };
        // Probe using an ordinary Hub backed only by memory. Until that probe and the
        // primary-scope check finish, neither a grant nor its proof touches the vault.
        let candidate = Hub::new_for_app(Store::memory(), self.test_mode);
        // An added server is known only to the hub whose vault holds it.
        candidate.added.write().unwrap().insert(c.id, c);
        if self.test_mode {
            *candidate.test_base.lock().unwrap() = self.test_base.lock().unwrap().clone();
        }
        let verify_against = if own_client {
            original.clone()
        } else {
            self.store.get(c.vault).unwrap_or_default()
        };
        candidate
            .store
            .update(c.vault, |entry| *entry = verify_against)?;
        candidate.store.update(c.vault, remember)?;
        candidate.keep_tokens(c.vault, &granted, None)?;
        let verified = candidate.verify(a, id).await?;
        if !current() {
            return Err(EXPIRED.into());
        }
        if verified["status"] != "connected" {
            let reason = own_client.then(|| verified["error"].as_str()).flatten();
            return Err(reason
                .unwrap_or("The connection could not be verified; try again")
                .into());
        }
        if own_client {
            let verified = candidate
                .store
                .get(c.id)
                .ok_or("The connection could not be verified; try again")?;
            // One update puts the verified grant into use only if this connection's settings and
            // previous grant are what we verified against.
            let mut tools = self.tools.lock().unwrap();
            let kept = self.store.update_existing(c.vault, |entry| {
                if entry.fields != original.fields {
                    return Ok(false);
                }
                *entry = verified;
                Ok(true)
            })?;
            if !kept {
                return Err(EXPIRED.into());
            }
            if let Some(fresh) = candidate.tools.lock().unwrap().remove(c.id) {
                tools.insert(c.id, fresh);
            }
            self.clear_calendar_cache();
            return Ok(id);
        }
        self.forget_proof(c)?;
        self.store.update(c.vault, remember)?;
        self.keep_tokens(c.vault, &granted, None)?;
        // A read that began between the two writes above still saw the previous account.
        self.clear_calendar_cache();
        for member in self
            .all()
            .into_iter()
            .filter(|member| member.vault == c.vault)
        {
            let verified = candidate.store.get(member.id).unwrap_or_default();
            self.store.update(member.id, |entry| {
                entry.account = verified.account;
                entry.verified_at = verified.verified_at;
                entry.error = verified.error;
            })?;
        }
        if let Some(cached) = candidate.tools.lock().unwrap().get(c.id).cloned() {
            self.tools.lock().unwrap().insert(c.id, cached);
        }
        Ok(id)
    }
    /// Asks the relay once whether the owner has signed in at GitHub: `pending` until then, after
    /// that the connector. GitHub itself asks which repositories, in the same tab.
    pub async fn github_wait(
        &self,
        a: &crate::App,
        state: &str,
        scope: Option<(&str, (&str, &str, &str), &str)>,
        current: impl Fn() -> bool,
    ) -> Result<Value, String> {
        let team = a.hooks.policy().shared(a);
        let expected = if team {
            let (origin, parts, device) = scope.filter(|_| current()).ok_or(EXPIRED)?;
            Some(Box::new(TeamGithubScope::new(origin, parts, device)))
        } else {
            None
        };
        let (flow, until) = self
            .flows
            .take_if(
                state,
                |flow| matches!(flow, Flow::Relay { team, .. } if *team == expected),
            )
            .ok_or(EXPIRED)?;
        let Flow::Relay { verifier, .. } = &flow else {
            return Err(EXPIRED.into());
        };
        let c = self.connector("github")?;
        let path = if team { "/team/token" } else { "/token" };
        let answer = self
            .http_post(format!("{}{path}", self.relay_url()))
            .json(&json!({"state": state, "verifier": verifier}))
            .send()
            .await;
        // Not signed in yet, or the relay didn't answer this time: the owner is still at GitHub,
        // so the next ask tries again. The app stops asking at its own deadline.
        let answer = match answer {
            Ok(answer)
                if answer.status() != reqwest::StatusCode::ACCEPTED
                    && !answer.status().is_server_error() =>
            {
                answer
            }
            _ => {
                if team {
                    self.flows.restore(state.to_owned(), flow, until);
                } else {
                    self.hold(state.to_owned(), flow);
                }
                return Ok(json!({"pending": true}));
            }
        };
        if team
            && matches!(
                answer.status(),
                reqwest::StatusCode::FAILED_DEPENDENCY | reqwest::StatusCode::NOT_FOUND
            )
        {
            return Err(GITHUB_TEAM_UNAVAILABLE.into());
        }
        if team && answer.status() == reqwest::StatusCode::GONE {
            return Err(EXPIRED.into());
        }
        let reply: Value = answer
            .error_for_status()
            .map_err(|_| "The GitHub relay refused the sign-in".to_string())?
            .json()
            .await
            .map_err(|_| "The GitHub relay returned an unreadable answer".to_string())?;
        let (installation, (client_id, slug), granted) = if team {
            let app = &reply["app"];
            let client_id = app["id"]
                .as_str()
                .filter(|id| {
                    (1..=128).contains(&id.len())
                        && *id != GITHUB_APP.0
                        && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
                })
                .ok_or(GITHUB_TEAM_UNAVAILABLE)?;
            let slug = app["slug"]
                .as_str()
                .filter(|slug| {
                    (1..=100).contains(&slug.len())
                        && *slug != GITHUB_APP.1
                        && slug.bytes().all(|byte| {
                            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'
                        })
                })
                .ok_or(GITHUB_TEAM_UNAVAILABLE)?;
            let installation = reply["installation_id"]
                .as_u64()
                .filter(|id| *id > 0)
                .ok_or(GITHUB_TEAM_UNAVAILABLE)?;
            (Some(installation), (client_id, slug), &reply["grant"])
        } else {
            (None, GITHUB_APP, &reply)
        };
        let token = granted["access_token"]
            .as_str()
            .filter(|token| !token.is_empty())
            .ok_or("Token response has no access token")?;
        let endpoint = if team {
            format!("{}/team/refresh", self.relay_url())
        } else {
            self.token_url(GITHUB_TOKEN_URL)
        };
        if team && !current() {
            return Err(EXPIRED.into());
        }
        self.forget_proof(c)?;
        self.store.update(c.vault, |e| {
            e.fields.clear();
            e.fields.insert("client_id".into(), client_id.into());
            e.fields.insert("slug".into(), slug.into());
            if let Some(id) = installation {
                e.fields.insert(GITHUB_TEAM_APP_FIELD.into(), "1".into());
                e.fields
                    .insert(GITHUB_INSTALLATION_FIELD.into(), id.to_string());
            }
            e.fields.insert("token_endpoint".into(), endpoint.clone());
            token_fields(&mut e.fields, granted, token);
        })?;
        // Not after the check: the new login is in use already, and the app may stop waiting.
        crate::forget_grants(a, c.id).map_err(|_| "Could not forget the previous sign-in")?;
        self.verify(a, c.id).await?;
        crate::connection_changed(a);
        Ok(json!({"connector": self.entry(a, c)}))
    }
}

const TOKEN_ENDPOINT: &str = "the token endpoint";

async fn answer(builder: reqwest::RequestBuilder, from: &str) -> Result<Value, String> {
    let response = builder
        .send()
        .await
        .map_err(|_| format!("Could not reach {from}"))?;
    let status = response.status();
    // Busy or down is no refusal: the same request may work later.
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
        return Err(format!("{from} answered HTTP {}", status.as_u16()));
    }
    let body: Value = capped(response, requests::MCP_LIMIT)
        .await
        .ok()
        .filter(|(_, truncated)| !truncated)
        .and_then(|(bytes, _)| serde_json::from_slice(&bytes).ok())
        .ok_or_else(|| format!("{from} returned an unreadable answer"))?;
    // GitHub reports refusals as HTTP 200 with an `error` field.
    if !status.is_success() || body["error"].is_string() {
        return Err(format!(
            "{from} refused the request ({})",
            body["error"].as_str().unwrap_or(status.as_str())
        ));
    }
    Ok(body)
}

/// Sends a refresh and stores what comes back even if its caller is dropped meanwhile: the
/// service may already have replaced the refresh token. `turn` is held until it is stored, so
/// nobody spends the old one again.
async fn refresh_and_keep(
    request: reqwest::RequestBuilder,
    turn: tokio::sync::OwnedMutexGuard<()>,
    keep: impl FnOnce(Result<Value, String>) -> Result<String, String> + Send + 'static,
) -> Result<String, String> {
    tokio::spawn(async move {
        let _turn = turn;
        keep(answer(request, TOKEN_ENDPOINT).await)
    })
    .await
    .map_err(|_| "The token refresh was interrupted".to_owned())?
}

/// Refresh replies belong only to the stored configuration that sent the request. A 401 may
/// expire the old token meanwhile, which changes no configuration.
fn store_tokens(
    store: &Store,
    vault: &str,
    granted: &Value,
    expected: Option<&BTreeMap<String, String>>,
) -> Result<String, String> {
    let token = granted["access_token"]
        .as_str()
        .ok_or("Token response has no access token")?;
    let kept = store.update_existing(vault, |e| {
        let configuration = |fields: &BTreeMap<String, String>| {
            let mut fields = fields.clone();
            fields.remove("expires_at");
            fields
        };
        if expected.is_some_and(|fields| configuration(&e.fields) != configuration(fields)) {
            return Ok(false);
        }
        token_fields(&mut e.fields, granted, token);
        // A new Notion grant can represent another workspace with the same tools.
        if vault == "notion" && expected.is_none() {
            e.fields
                .insert("grant_id".into(), uuid::Uuid::new_v4().to_string());
        }
        Ok(true)
    })?;
    if !kept {
        return Err(format!("{vault} is not connected"));
    }
    Ok(token.to_owned())
}

fn token_fields(fields: &mut BTreeMap<String, String>, granted: &Value, token: &str) {
    let until = granted["expires_in"].as_u64().map_or(0, |s| now() + s);
    fields.insert("access_token".into(), token.into());
    fields.insert("expires_at".into(), until.to_string());
    for key in ["refresh_token", "scope"] {
        if let Some(value) = granted[key].as_str().filter(|v| !v.is_empty()) {
            fields.insert(key.into(), value.to_owned());
        }
    }
}

/// What a Microsoft token answer leaves in a mailbox's entry. A refresh that names no new
/// refresh token keeps the one already there.
fn microsoft_fields(granted: &Value) -> Option<BTreeMap<String, String>> {
    let token = granted["access_token"].as_str().filter(|t| !t.is_empty())?;
    let mut fields = BTreeMap::new();
    token_fields(&mut fields, granted, token);
    Some(fields)
}
/// Resolves a loopback (`127.0.0.1` or `localhost`) origin to a validated `http://localhost:<port><path>`.
pub(crate) fn localhost_callback_redirect(origin: &str, callback_path: &str) -> Option<String> {
    let port = origin
        .strip_prefix("http://127.0.0.1:")
        .or_else(|| origin.strip_prefix("http://localhost:"))?;
    if !port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    port.parse::<u16>()
        .ok()
        .filter(|&p| p != 0)
        .map(|p| format!("http://localhost:{p}{callback_path}"))
}

pub(crate) fn api_oauth_redirect(origin: &str, force_localhost: bool) -> String {
    if force_localhost {
        if let Some(url) = localhost_callback_redirect(origin, "/api/oauth/callback") {
            return url;
        }
    }
    format!("{origin}/api/oauth/callback")
}

/// Hosted servers register desktop apps the way MCP clients usually come back: to `localhost`,
/// at `/oauth/callback`. Lark, Feishu, Calendly, Convex, Dropbox and others refuse anything
/// else, so this machine's listener answers there and passes the browser on to the real route.
pub(super) fn mcp_redirect(origin: &str) -> Option<String> {
    localhost_callback_redirect(origin, MCP_CALLBACK)
}
pub const MCP_CALLBACK: &str = "/oauth/callback";
/// What a server is called while signing in to it: its address without the query (RFC 8707),
/// which is where an added server may carry a key that the sign-in page has no business seeing.
fn named(address: &str) -> &str {
    address.split(['?', '#']).next().unwrap_or(address)
}
pub(super) fn apple_jwt(
    issuer: Option<&str>,
    key_id: &str,
    pem: &str,
    at: u64,
) -> Result<String, String> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    use ring::{rand::SystemRandom, signature};

    let mut der = crate::bridge_shared::decode_pkcs8_pem_bytes(pem)
        .map_err(|_| "Invalid Apple .p8 private key".to_owned())?;
    let rng = SystemRandom::new();
    let key_res = signature::EcdsaKeyPair::from_pkcs8(
        &signature::ECDSA_P256_SHA256_FIXED_SIGNING,
        &der,
        &rng,
    );
    crate::bridge_extras::zeroize_bytes(&mut der);
    let key = key_res.map_err(|_| "Invalid Apple .p8 private key".to_owned())?;

    let mut claims = json!({"iat": at, "exp": at + 900, "aud": "appstoreconnect-v1"});
    match issuer {
        Some(issuer) => claims["iss"] = json!(issuer),
        None => claims["sub"] = json!("user"),
    }
    let header = json!({"alg": "ES256", "kid": key_id, "typ": "JWT"});
    let signing_input = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header.to_string()),
        URL_SAFE_NO_PAD.encode(claims.to_string())
    );
    let sig = key
        .sign(&rng, signing_input.as_bytes())
        .map_err(|_| "Apple JWT signing failed".to_owned())?;
    Ok(format!(
        "{signing_input}.{}",
        URL_SAFE_NO_PAD.encode(sig.as_ref())
    ))
}
