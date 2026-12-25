//! Outlook and Microsoft 365 mailboxes sign in on Microsoft's own page, in the owner's browser.
//! No password reaches Genmubot: the mailbox keeps the tokens Microsoft hands back, and IMAP and
//! SMTP are then spoken as for any other mailbox.
use super::*;
use crate::connectors::{api_oauth_redirect, DesktopScope, TimedStateMap, OAUTH_FLOW_TTL};
use crate::hooks::{OAuthScope, RemoteTarget};
use std::time::Instant;

const EXPIRED: &str = "这次登录已经过期，重新开始";

struct Pending {
    address: String,
    redirect: String,
    verifier: String,
    scope: Option<DesktopScope>,
}
enum Step {
    /// Gone to Microsoft and not back yet.
    Waiting(Pending),
    /// Back with a code; Microsoft and its mail servers are being asked whether it works.
    Checking,
    Done(Result<(), String>),
}
pub(crate) struct Attempt {
    island: String,
    step: Step,
}
/// Sign-ins on their way, by the one-time state Microsoft carries there and back. Each person's
/// own: a way back that reaches someone else finds nothing to finish.
#[derive(Default)]
pub struct Attempts(TimedStateMap<Attempt>);

fn start(
    a: &App,
    island: &str,
    address: &str,
    origin: &str,
    scope: Option<DesktopScope>,
) -> Result<Value, String> {
    let address = address.trim();
    if !address.contains('@')
        || address.len() > 320
        || address.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err("邮箱地址不对".into());
    }
    // Microsoft matches a desktop app's redirect by the name `localhost` and ignores its port.
    let redirect = api_oauth_redirect(origin, true);
    let (url, state, verifier) = a.connectors.microsoft_page(&redirect, address)?;
    // Trying again ends the earlier try, one whose code is still being checked too: only the
    // newest page may sign this mailbox in.
    a.mail_attempts.0.insert_pruned(
        state.clone(),
        Attempt {
            island: island.to_owned(),
            step: Step::Waiting(Pending {
                address: address.to_owned(),
                redirect,
                verifier,
                scope,
            }),
        },
        |try_| try_.island != island || matches!(try_.step, Step::Done(_)),
    );
    Ok(json!({"url": url, "state": state}))
}

/// The browser is back from Microsoft, with a code unless the owner said no there. `None` when
/// the state is not a mailbox's sign-in at all; otherwise whether the mailbox is now signed in.
pub async fn finish(
    a: &App,
    code: Option<&str>,
    state: &str,
    scope: Option<&OAuthScope>,
) -> Option<bool> {
    let expected = scope.map(DesktopScope::from_oauth);
    let (island, pending) = {
        let mut attempts = a.mail_attempts.0.lock();
        let (attempt, until) = attempts.get_mut(state)?;
        // Once, in time, and from the session that began it. Anything else leaves it waiting.
        if Instant::now() >= *until
            || !matches!(&attempt.step, Step::Waiting(p) if p.scope == expected)
        {
            return Some(false);
        }
        let Step::Waiting(pending) = std::mem::replace(&mut attempt.step, Step::Checking) else {
            return Some(false);
        };
        *until = Instant::now() + OAUTH_FLOW_TTL;
        (attempt.island.clone(), pending)
    };
    let result = match code {
        Some(code) => {
            let current = || scope.is_none_or(|scope| scope.current(a));
            complete(a, &island, state, pending, code, current).await
        }
        None => Err("Microsoft 那边没有同意这次登录".into()),
    };
    let signed_in = result.is_ok();
    if let Some((attempt, until)) = a.mail_attempts.0.lock().get_mut(state) {
        attempt.step = Step::Done(result);
        *until = Instant::now() + OAUTH_FLOW_TTL;
    }
    Some(signed_in)
}

/// Kept only after Microsoft has traded the code and both mail servers have taken its token.
async fn complete(
    a: &App,
    island: &str,
    state: &str,
    pending: Pending,
    code: &str,
    current: impl Fn() -> bool,
) -> Result<(), String> {
    let hub = &a.connectors;
    let tokens = hub
        .microsoft_grant(code, &pending.redirect, &pending.verifier)
        .await?;
    let [incoming, outgoing] = hub.microsoft_servers();
    let mut fields: BTreeMap<String, String> = [
        ("protocol", "imap"),
        ("address", pending.address.as_str()),
        ("microsoft", "1"),
        ("password", ""),
        ("in_host", incoming.0.as_str()),
        ("in_port", incoming.1.to_string().as_str()),
        ("out_host", outgoing.0.as_str()),
        ("out_port", outgoing.1.to_string().as_str()),
    ]
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .into();
    fields.extend(tokens);
    let address = check(a, hub, &fields).await?;
    // The owner may have signed out of Genmubot, or deleted the mailbox, while at Microsoft.
    if !current() {
        return Err(EXPIRED.into());
    }
    let c = a.db.lock().unwrap();
    mail_exists(&c, island).map_err(|error| error.1)?;
    // Or begun again while this try was being checked. Held until the tokens are kept, so a
    // newer try either ended this one before now or begins once it is through.
    let attempts = a.mail_attempts.0.lock();
    if !attempts.contains_key(state) {
        return Err(EXPIRED.into());
    }
    keep(&hub.store, island, fields, &address)?;
    c.execute(
        "UPDATE islands SET name=?2 WHERE id=?1",
        params![island, address.chars().take(24).collect::<String>()],
    )
    .map_err(|error| error.to_string())?;
    a.sync.bump_islands();
    Ok(())
}

#[derive(Deserialize)]
pub(super) struct Start {
    address: String,
}
/// Where to send the owner's browser. The answer comes back to `/api/oauth/callback`.
pub(super) async fn start_route(
    State(a): State<App>,
    Path(island): Path<String>,
    headers: HeaderMap,
    target: Option<axum::Extension<RemoteTarget>>,
    forwarded: Option<axum::Extension<OAuthScope>>,
    Json(body): Json<Start>,
) -> ApiResult {
    mail_exists(&a.db.lock().unwrap(), &island)?;
    let scope = OAuthScope::resolve(&a, forwarded, target)?;
    let origin = OAuthScope::origin_or_headers(scope.as_ref(), &headers);
    start(
        &a,
        &island,
        &body.address,
        &origin,
        scope.as_ref().map(DesktopScope::from_oauth),
    )
    .map(Json)
    .map_err(bad)
}
/// Asked every couple of seconds while the owner is at Microsoft: `pending` until the browser is
/// back and the mailbox checked, then the islands as a password sign-in answers, or what went wrong.
pub(super) async fn wait_route(
    State(a): State<App>,
    Path((island, state)): Path<(String, String)>,
) -> ApiResult {
    let result = {
        a.mail_attempts.0.prune();
        let mut attempts = a.mail_attempts.0.lock();
        let Some((attempt, _)) = attempts.get(&state).filter(|(a, _)| a.island == island) else {
            return Err(bad(EXPIRED));
        };
        let Step::Done(result) = &attempt.step else {
            return Ok(Json(json!({"pending": true})));
        };
        let result = result.clone();
        attempts.remove(&state);
        result
    };
    result.map_err(bad)?;
    Ok(Json(islands::list(&a, &a.db.lock().unwrap(), None)?))
}

#[cfg(test)]
mod tests {
    use super::super::tests::{imap_server, smtp_server};
    use super::*;
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};

    type Forms = Arc<Mutex<Vec<HashMap<String, String>>>>;

    /// A mail island on a server whose Microsoft is all on this machine.
    struct Fixture {
        a: App,
        island: String,
        /// What the IMAP server was told, the SMTP server was sent, and the token endpoint was asked.
        heard: Arc<Mutex<Vec<String>>>,
        sent: Arc<Mutex<String>>,
        forms: Forms,
        /// The code `slow` and the refresh token `refresh-slow` wait here: entered, then let go.
        slow: (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>),
    }
    /// Microsoft's token endpoint. A code is worth the access token of the same name and
    /// `refresh-1`, which is worth `second` and `refresh-2`. Nothing else is worth anything.
    async fn fixture(a: &crate::App) -> Fixture {
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        c.execute_batch("INSERT INTO bots(id,name,provider,project) VALUES('m','m','codex','/');INSERT INTO bot_metadata(bot_id,is_main) VALUES('m',1);").unwrap();
        let island = islands::add(a, &c, "m", "邮箱", Some("mail")).unwrap();
        let a = app(c);
        let heard = Arc::new(Mutex::new(Vec::new()));
        let sent = Arc::new(Mutex::new(String::new()));
        a.connectors.mail_test_ports(
            imap_server(heard.clone()).await,
            smtp_server(sent.clone()).await,
        );
        let forms = Forms::default();
        let slow = (
            Arc::new(tokio::sync::Notify::new()),
            Arc::new(tokio::sync::Notify::new()),
        );
        let token = {
            let (forms, slow) = (forms.clone(), slow.clone());
            post(
                move |axum::extract::Form(form): axum::extract::Form<HashMap<String, String>>| {
                    let (forms, slow) = (forms.clone(), slow.clone());
                    async move {
                        forms.lock().unwrap().push(form.clone());
                        let worth = |token: &str, refresh: Option<&str>| {
                            (
                                StatusCode::OK,
                                Json(
                                    json!({"access_token": token, "expires_in": 3600, "refresh_token": refresh}),
                                ),
                            )
                        };
                        match (form.get("code"), form.get("refresh_token")) {
                            (Some(code), _) if code == "denied" => (
                                StatusCode::BAD_REQUEST,
                                Json(json!({"error": "invalid_grant"})),
                            ),
                            (Some(code), _) if code == "short" => worth("short", None),
                            (Some(code), _) if code == "slow" => {
                                slow.0.notify_one();
                                slow.1.notified().await;
                                worth("slow", Some("refresh-1"))
                            }
                            (Some(code), _) => worth(code, Some("refresh-1")),
                            (_, Some(refresh)) if refresh == "refresh-1" => {
                                worth("second", Some("refresh-2"))
                            }
                            (_, Some(refresh)) if refresh == "refresh-slow" => {
                                slow.0.notify_one();
                                slow.1.notified().await;
                                worth("late", Some("refresh-late"))
                            }
                            _ => (
                                StatusCode::BAD_REQUEST,
                                Json(json!({"error": "invalid_grant"})),
                            ),
                        }
                    }
                },
            )
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        a.connectors
            .oauth_test_base(format!("http://{}", listener.local_addr().unwrap()));
        tokio::spawn(async move {
            axum::serve(listener, Router::new().route("/token", token))
                .await
                .unwrap()
        });
        Fixture {
            a,
            island,
            heard,
            sent,
            forms,
            slow,
        }
    }
    impl Fixture {
        /// The owner leaves for Microsoft: the page they are sent to, and its state.
        fn begin(&self) -> (BTreeMap<String, String>, String) {
            let next = start(
                &self.a,
                &self.island,
                " me@outlook.test ",
                "http://127.0.0.1:48761",
                None,
            )
            .unwrap();
            let url = reqwest::Url::parse(next["url"].as_str().unwrap()).unwrap();
            assert_eq!(
                url.as_str().split('?').next(),
                Some("https://login.microsoftonline.com/common/oauth2/v2.0/authorize")
            );
            (
                url.query_pairs().into_owned().collect(),
                next["state"].as_str().unwrap().to_owned(),
            )
        }
        async fn wait(&self, state: &str) -> Result<Value, String> {
            wait_route(
                State(self.a.clone()),
                Path((self.island.clone(), state.to_owned())),
            )
            .await
            .map(|Json(reply)| reply)
            .map_err(|error| error.1)
        }
        fn kept(&self) -> BTreeMap<String, String> {
            self.a
                .connectors
                .store
                .get(&key(&self.island))
                .unwrap_or_default()
                .fields
        }
        async fn ask(
            &self,
            method: &str,
            path: &str,
            body: Option<Value>,
        ) -> Result<Value, String> {
            let r = Request {
                connector: CONNECTOR.into(),
                method: method.into(),
                path: format!("/{}/{path}", self.island),
                query: BTreeMap::new(),
                body,
            };
            request(&self.a, &self.a.connectors, &r).await
        }
        /// The access token has run out; the next request has to refresh it.
        fn expire(&self, refresh: &str) {
            self.a
                .connectors
                .store
                .update(&key(&self.island), |e| {
                    e.fields.insert("expires_at".into(), "1".into());
                    e.fields.insert("refresh_token".into(), refresh.into());
                })
                .unwrap();
        }
    }

    #[tokio::test]
    async fn a_mailbox_signs_in_at_microsoft_then_reads_and_sends_with_its_own_tokens() {
        let a = crate::solo_app();
        let f = fixture(&a).await;
        let (page, state) = f.begin();
        assert_eq!(page["state"], state);
        assert_eq!(page["client_id"], "synthetic-app");
        assert_eq!(page["response_type"], "code");
        assert_eq!(page["code_challenge_method"], "S256");
        assert_eq!(page["login_hint"], "me@outlook.test");
        // The name and path Microsoft has on file; the port is the desktop listener's own.
        assert_eq!(
            page["redirect_uri"],
            "http://localhost:48761/api/oauth/callback"
        );
        assert_eq!(
            page["scope"].split(' ').collect::<Vec<_>>(),
            [
                "https://outlook.office.com/IMAP.AccessAsUser.All",
                "https://outlook.office.com/SMTP.Send",
                "offline_access"
            ]
        );
        assert!(!page.contains_key("client_secret"));
        assert_eq!(f.wait(&state).await.unwrap(), json!({"pending": true}));
        // A state nobody here is waiting on belongs to a connector, or to nobody.
        assert_eq!(
            finish(&f.a, Some("first"), "not-a-mailbox", None).await,
            None
        );
        assert!(f.kept().is_empty());

        let announced = f.a.sync.islands_revision();
        assert_eq!(finish(&f.a, Some("first"), &state, None).await, Some(true));
        assert!(f.a.sync.islands_revision() > announced);
        {
            let forms = f.forms.lock().unwrap();
            assert_eq!(forms.len(), 1);
            let form = &forms[0];
            assert_eq!(form["grant_type"], "authorization_code");
            assert_eq!(form["client_id"], "synthetic-app");
            assert_eq!(form["code"], "first");
            assert_eq!(form["redirect_uri"], page["redirect_uri"]);
            // PKCE: what the token endpoint is shown hashes to what the browser carried.
            assert_eq!(
                URL_SAFE_NO_PAD.encode(Sha256::digest(form["code_verifier"].as_bytes())),
                page["code_challenge"]
            );
            assert!(!form.contains_key("client_secret"));
        }
        let kept = f.kept();
        for (key, value) in [
            ("address", "me@outlook.test"),
            ("microsoft", "1"),
            ("password", ""),
            ("protocol", "imap"),
            ("access_token", "first"),
            ("refresh_token", "refresh-1"),
            ("in_host", "127.0.0.1"),
        ] {
            assert_eq!(kept[key], value, "{key}");
        }
        assert!(kept["expires_at"].parse::<u64>().unwrap() > 3000);
        let said = "XOAUTH2 user=me@outlook.test|auth=Bearer first||";
        assert!(f.heard.lock().unwrap().iter().any(|line| line == said));
        assert!(f.sent.lock().unwrap().contains(said));
        // The way back works once.
        assert_eq!(finish(&f.a, Some("first"), &state, None).await, Some(false));
        let islands = f.wait(&state).await.unwrap();
        assert!(islands["islands"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["id"] == f.island.as_str() && i["name"] == "me@outlook.test"));
        assert_eq!(f.wait(&state).await.unwrap_err(), EXPIRED);
        let told = status(&f.a.connectors.store, &f.island);
        assert_eq!(
            (told["address"].as_str(), told["microsoft"].as_bool()),
            (Some("me@outlook.test"), Some(true))
        );

        let listed = f.ask("GET", "messages", None).await.unwrap();
        assert_eq!(listed["data"]["messages"][0]["subject"], "周报");
        assert_eq!(f.forms.lock().unwrap().len(), 1);
        // An hour on: one refresh, and the new refresh token replaces the old.
        f.expire("refresh-1");
        f.ask("GET", "messages", None).await.unwrap();
        {
            let forms = f.forms.lock().unwrap();
            assert_eq!(forms.len(), 2);
            assert_eq!(forms[1]["grant_type"], "refresh_token");
            assert_eq!(forms[1]["refresh_token"], "refresh-1");
            assert_eq!(forms[1]["client_id"], "synthetic-app");
            assert!(!forms[1].contains_key("client_secret"));
        }
        let kept = f.kept();
        assert_eq!(
            (
                kept["access_token"].as_str(),
                kept["refresh_token"].as_str()
            ),
            ("second", "refresh-2")
        );
        assert!(f
            .heard
            .lock()
            .unwrap()
            .iter()
            .any(|line| line == "XOAUTH2 user=me@outlook.test|auth=Bearer second||"));

        f.heard.lock().unwrap().clear();
        let body = json!({"to": "zhang@example.test", "subject": "hello", "text": "hi"});
        f.ask("POST", "send", Some(body)).await.unwrap();
        let sent = f.sent.lock().unwrap().clone();
        assert!(sent.contains("XOAUTH2 user=me@outlook.test|auth=Bearer second||"));
        assert!(sent.contains("Subject: hello"), "{sent}");
        // Microsoft files what it sends by itself; a second copy would show twice.
        assert!(!f
            .heard
            .lock()
            .unwrap()
            .iter()
            .any(|line| line.starts_with("APPEND")));

        // Microsoft no longer honours the sign-in: the owner is told, and nothing is thrown away.
        f.expire("refresh-dead");
        let error = f.ask("GET", "messages", None).await.unwrap_err();
        assert!(error.contains("重新登录这个邮箱"), "{error}");
        assert_eq!(f.kept()["refresh_token"], "refresh-dead");
    }

    #[tokio::test]
    async fn a_refresh_that_outlives_the_sign_in_leaves_no_token_behind() {
        let a = crate::solo_app();
        let f = fixture(&a).await;
        let (_, state) = f.begin();
        assert_eq!(finish(&f.a, Some("first"), &state, None).await, Some(true));
        f.expire("refresh-slow");
        let (a, island) = (f.a.clone(), f.island.clone());
        let asking = tokio::spawn(async move { a.connectors.microsoft_mail(&key(&island)).await });
        f.slow.0.notified().await;
        // Signed out while Microsoft was still answering.
        f.a.connectors.store.remove(&[&key(&f.island)]).unwrap();
        f.slow.1.notify_one();
        asking.await.unwrap().unwrap();
        assert!(f.kept().is_empty());
    }

    #[tokio::test]
    async fn a_closed_tab_or_a_stopped_request_loses_no_token_microsoft_has_handed_out() {
        use tower::ServiceExt;
        let a = crate::solo_app();
        let f = fixture(&a).await;
        let (_, state) = f.begin();
        let back = axum::http::Request::builder()
            .uri(format!("/api/oauth/callback?code=slow&state={state}"))
            .header("host", format!("localhost:{}", crate::port()))
            .body(axum::body::Body::empty())
            .unwrap();
        let tab = tokio::spawn(crate::router(f.a.clone()).oneshot(back));
        f.slow.0.notified().await;
        tab.abort();
        assert!(tab.await.unwrap_err().is_cancelled());
        f.slow.1.notify_one();
        let checked = async {
            loop {
                match f.wait(&state).await {
                    Ok(reply) if reply == json!({"pending": true}) => {
                        tokio::task::yield_now().await
                    }
                    done => break done,
                }
            }
        };
        let checked = tokio::time::timeout(Duration::from_secs(20), checked).await;
        assert!(checked.unwrap().is_ok());
        assert_eq!(f.kept()["access_token"], "slow");

        f.expire("refresh-slow");
        let (a, vault) = (f.a.clone(), key(&f.island));
        let asking = tokio::spawn(async move { a.connectors.microsoft_mail(&vault).await });
        f.slow.0.notified().await;
        asking.abort();
        assert!(asking.await.unwrap_err().is_cancelled());
        f.slow.1.notify_one();
        let next = f.a.connectors.microsoft_mail(&key(&f.island)).await;
        assert_eq!(next.unwrap(), "late");
        assert_eq!(f.kept()["refresh_token"], "refresh-late");
    }

    #[tokio::test]
    async fn a_try_still_being_checked_when_the_owner_begins_again_keeps_nothing() {
        let a = crate::solo_app();
        let f = fixture(&a).await;
        let (_, earlier) = f.begin();
        let (a, state) = (f.a.clone(), earlier.clone());
        let checking = tokio::spawn(async move { finish(&a, Some("slow"), &state, None).await });
        // Microsoft is still answering the first try when the owner begins again and gets through.
        f.slow.0.notified().await;
        let (_, newer) = f.begin();
        assert_eq!(finish(&f.a, Some("second"), &newer, None).await, Some(true));
        assert_eq!(f.kept()["access_token"], "second");
        f.slow.1.notify_one();
        // The slower answer does not put the mailbox back on the sign-in it replaced.
        assert_eq!(checking.await.unwrap(), Some(false));
        assert_eq!(f.kept()["access_token"], "second");
        assert_eq!(f.wait(&earlier).await.unwrap_err(), EXPIRED);
        assert!(f.wait(&newer).await.is_ok());
    }

    #[tokio::test]
    async fn a_microsoft_sign_in_that_fails_keeps_nothing_and_says_why() {
        let a = crate::solo_app();
        let f = fixture(&a).await;
        for (code, why) in [
            (Some("denied"), "Microsoft 没有完成这次登录，重新试一次"),
            (Some("short"), "Microsoft 没有给出长期登录"),
            (Some("refused"), MICROSOFT_REFUSED),
            (Some("no-smtp"), "没有开放 SMTP 发信"),
            (Some("wrong"), "没有接受这次登录"),
            (Some("asked"), "没有接受这次登录"),
            (None, "Microsoft 那边没有同意这次登录"),
        ] {
            let (_, state) = f.begin();
            assert_eq!(finish(&f.a, code, &state, None).await, Some(false), "{why}");
            let error = f.wait(&state).await.unwrap_err();
            assert!(error.contains(why), "{error}");
            assert!(f.kept().is_empty(), "{why}");
        }
        // Another desktop session, or none where one began it, cannot bring the answer back,
        // and trying does not spend it.
        let other = Some(DesktopScope::new("o", ("a", "b", "c")));
        let next = start(
            &f.a,
            &f.island,
            "me@outlook.test",
            "http://127.0.0.1:1",
            other,
        )
        .unwrap();
        let state = next["state"].as_str().unwrap();
        assert_eq!(finish(&f.a, Some("first"), state, None).await, Some(false));
        assert_eq!(f.wait(state).await.unwrap(), json!({"pending": true}));
        assert!(f
            .forms
            .lock()
            .unwrap()
            .iter()
            .all(|form| form["code"] != "first"));
        // Trying again ends the earlier try.
        let (_, newer) = f.begin();
        assert_eq!(finish(&f.a, Some("first"), state, None).await, None);
        assert_eq!(f.wait(state).await.unwrap_err(), EXPIRED);
        // Asked about under another mailbox, a sign-in is nobody's, and stays where it was.
        let elsewhere = wait_route(
            State(f.a.clone()),
            Path(("another".to_owned(), newer.clone())),
        )
        .await
        .unwrap_err();
        assert_eq!(elsewhere.1, EXPIRED);
        // Ten minutes at Microsoft is too long.
        f.a.mail_attempts.0.expire_for_test(&newer);
        assert_eq!(finish(&f.a, Some("first"), &newer, None).await, Some(false));
        assert_eq!(f.wait(&newer).await.unwrap_err(), EXPIRED);
        // The owner signed out of Genmubot while at Microsoft.
        let pending = || Pending {
            address: "me@outlook.test".into(),
            redirect: "http://localhost:48761/api/oauth/callback".into(),
            verifier: "v".into(),
            scope: None,
        };
        let ended = complete(&f.a, &f.island, "gone", pending(), "first", || false).await;
        assert_eq!(ended.unwrap_err(), EXPIRED);
        // The mailbox was deleted while its owner was at Microsoft.
        let (_, state) = f.begin();
        f.a.db
            .lock()
            .unwrap()
            .execute("DELETE FROM islands WHERE id=?1", [&f.island])
            .unwrap();
        assert_eq!(finish(&f.a, Some("first"), &state, None).await, Some(false));
        assert!(f.kept().is_empty());
        for address in ["nobody", "two words@outlook.test", ""] {
            let refused = start(&f.a, &f.island, address, "http://127.0.0.1:1", None);
            assert_eq!(refused.unwrap_err(), "邮箱地址不对", "{address}");
        }
    }
}
