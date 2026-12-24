//! Mailbox access control, bot connector dispatch, and HTTP endpoints.
use super::*;

/// Signed-in mailboxes, by the island that holds each.
pub fn accounts(store: &Store) -> Vec<Value> {
    store
        .ids("mail:")
        .into_iter()
        .filter_map(|k| {
            let id = k.strip_prefix("mail:")?;
            let a = saved(store, id).ok()?;
            Some(
                json!({"id": id, "address": a.address, "protocol": if a.pop {"pop"} else {"imap"}}),
            )
        })
        .collect()
}
/// Who is signed in on an island and how its owner set it up. Null address: nobody yet.
pub(super) fn status(store: &Store, island: &str) -> Value {
    let Some(e) = store
        .get(&key(island))
        .filter(|e| e.fields.contains_key("password"))
    else {
        return json!({"address": null, "google": google_connected(store), "rich_text": true, "attachments": true});
    };
    let get = |k: &str| e.fields.get(k).cloned().unwrap_or_default();
    json!({
        "address": get("address"),
        "login_id": get("login_id"),
        "protocol": if get("protocol") == "pop" { "pop" } else { "imap" },
        "name": get("name"),
        "signature": get("signature"),
        "rich_text": true,
        // Takes `attachments` on send and drafts; an older server would drop them unsaid.
        "attachments": true,
        "folders": e.fields.get("folders").map(|f| f.split(',').filter(|r| !r.is_empty()).collect::<Vec<_>>()),
        // Folders the owner keeps as tabs of their own, by the server's name for each.
        "pins": serde_json::from_str::<Vec<String>>(&get("pins")).unwrap_or_default(),
        "unread_only": get("unread_only") == "1",
        "bot": e.fields.get("bot"),
        "google": google_connected(store),
        "microsoft": get("microsoft") == "1",
    })
}
/// Gmail has been connected in Settings, so a mail island can sign in with it instead of a password.
pub(super) fn google_connected(store: &Store) -> bool {
    store.with_entry("google", |e| {
        e.is_some_and(|e| e.fields.contains_key("refresh_token"))
    })
}
/// Which bots may use this mailbox. Until the owner says, the Main Bot and the mailbox's own
/// mail assistant: a bot made for something else has no business in the owner's mail.
pub(super) fn grantees(c: &Connection, store: &Store, island: &str) -> Vec<String> {
    let Some(fields) = store.get(&key(island)).map(|e| e.fields) else {
        return Vec::new();
    };
    if let Some(bots) = explicit_grantees(&fields) {
        return bots.map(str::to_owned).collect();
    }
    bot_config::main_bot(c)
        .ok()
        .flatten()
        .into_iter()
        .chain(fields.get("bot").cloned())
        .collect()
}
pub(super) fn explicit_grantees(
    fields: &BTreeMap<String, String>,
) -> Option<impl Iterator<Item = &str>> {
    fields
        .get("bots")
        .map(|list| list.split(',').filter(|bot| !bot.is_empty()))
}
/// Read, unread, starred or not: tidying the owner does all day, so it needs no approval.
/// Nor does a new draft, which goes nowhere. Moving, deleting, replacing a draft and sending
/// still wait for it.
pub fn marks_only(r: &Request) -> bool {
    let body = r.body.as_ref().and_then(Value::as_object);
    r.connector == CONNECTOR
        && match r.method.as_str() {
            "PATCH" => body
                .is_some_and(|b| !b.is_empty() && b.keys().all(|k| k == "seen" || k == "flagged")),
            "POST" => {
                r.path.trim_matches('/').split('/').nth(1) == Some("drafts")
                    && body.is_none_or(|b| {
                        ["draft", "files"]
                            .iter()
                            .all(|k| b.get(*k).is_none_or(Value::is_null))
                    })
            }
            _ => false,
        }
}
pub(super) fn mail_html(body: &Value) -> Option<&Value> {
    body.get("html").filter(|html| !html.is_null())
}
/// The mailbox list and withheld count shared by discovery and the accounts route.
pub fn accounts_for_bot(
    _a: &crate::App,
    c: &Connection,
    store: &Store,
    bot: &str,
) -> (Vec<Value>, usize) {
    let mut visible = accounts(store);
    let total = visible.len();
    visible.retain(|mailbox| {
        mailbox["id"]
            .as_str()
            .is_some_and(|id| grantees(c, store, id).iter().any(|grantee| grantee == bot))
    });
    let withheld = total - visible.len();
    (visible, withheld)
}

/// What a bot gets before its request reaches a mailbox: its own list of mailboxes, or a no.
pub fn mailbox_permitted(
    _a: &crate::App,
    c: &Connection,
    store: &Store,
    bot: &str,
    path: &str,
) -> Result<(), String> {
    let island = path.trim_matches('/').split('/').next().unwrap_or_default();
    if island == "accounts" || grantees(c, store, island).iter().any(|b| b == bot) {
        Ok(())
    } else {
        Err(
            "主人没让这个 Bot 用这个邮箱。要用的话，请主人到这个 Bot 的设置、权限和连接里打开"
                .into(),
        )
    }
}

pub fn gate(
    a: &crate::App,
    c: &Connection,
    store: &Store,
    bot: &str,
    r: &Request,
) -> Result<Option<Value>, String> {
    // The approval card shows the words; a page the owner never saw must not ride along.
    if r.body.as_ref().and_then(mail_html).is_some() {
        return Err("Bot 写的邮件只能是纯文本，不能带 html".into());
    }
    // Files by their path, which the approval card shows; not bytes the owner cannot see.
    if r.body
        .as_ref()
        .and_then(|body| body.get("attachments"))
        .is_some_and(|files| !files.is_null())
    {
        return Err("Bot 要带附件，在 files 里写文件在这台电脑上的完整路径".into());
    }
    if r.path
        .trim_matches('/')
        .split('/')
        .next()
        .unwrap_or_default()
        == "accounts"
    {
        let (mine, kept) = accounts_for_bot(a, c, store, bot);
        let mut reply = json!({"status": 200, "data": mine, "truncated": false});
        // A list with the owner's mailboxes left out reads as nobody being signed in: say
        // that they are there, not whose they are.
        if kept > 0 {
            reply["note"] = format!(
                "主人还登录着 {kept} 个邮箱，但没让这个 Bot 用，所以不在这份名单里。要用的话，请主人到这个 Bot 的设置、权限和连接里打开"
            )
            .into();
        }
        return Ok(Some(reply));
    }
    mailbox_permitted(a, c, store, bot, &r.path).map(|()| None)
}
#[derive(Deserialize)]
pub struct Grant {
    pub(super) on: bool,
}
/// Every signed-in mailbox and whether this bot may use it.
pub(super) async fn grants_route(
    State(a): State<App>,
    Path(bot): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    if a.hooks.policy().shared(&a) && !a.hooks.policy().central_bot_allowed(&headers, &bot) {
        return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个 Bot".into()));
    }
    let c = a.db.lock().unwrap();
    let store = &a.connectors.store;
    Ok(Json(json!(accounts(store)
        .into_iter()
        .map(|m| {
            let island = m["id"].as_str().unwrap_or_default();
            json!({"island": island, "address": m["address"], "on": grantees(&c, store, island).contains(&bot)})
        })
        .collect::<Vec<_>>())))
}
pub(super) async fn grant_route(
    State(a): State<App>,
    Path((bot, island)): Path<(String, String)>,
    headers: HeaderMap,
    Json(g): Json<Grant>,
) -> ApiResult {
    if a.hooks.policy().shared(&a) && !a.hooks.policy().central_bot_allowed(&headers, &bot) {
        return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个 Bot".into()));
    }
    {
        let c = a.db.lock().unwrap();
        mail_exists(&c, &island)?;
        bot_workbench::bot(&a, &c, &bot)?;
        let store = &a.connectors.store;
        saved(store, &island).map_err(bad)?;
        let mut list = grantees(&c, store, &island);
        list.retain(|b| b != &bot);
        if g.on {
            list.push(bot.clone());
        }
        store
            .update(&key(&island), |e| {
                e.fields.insert("bots".into(), list.join(","));
            })
            .map_err(bad)?;
        if !g.on {
            approvals::revoke_connector_writes(&a, &c)?;
        }
    }
    if !g.on {
        a.sync.bump_chat(&bot);
    }
    grants_route(State(a), Path(bot), headers).await
}
/// Tests ask as the owner; every request in the product names its Bot ([`request_for_bot`]).
#[cfg(test)]
pub async fn request(a: &crate::App, hub: &Hub, r: &Request) -> Result<Value, String> {
    dispatch(a, hub, r, Caller::Owner(a)).await
}
pub async fn request_for_bot(a: &App, bot: &str, r: &Request) -> Result<Value, String> {
    dispatch(a, &a.connectors, r, Caller::Bot(a, bot)).await
}
pub(super) async fn dispatch(
    a: &crate::App,
    hub: &Hub,
    r: &Request,
    caller: Caller<'_>,
) -> Result<Value, String> {
    let store = &hub.store;
    let parts: Vec<&str> = r.path.trim_matches('/').split('/').collect();
    let folder = r
        .query
        .get("folder")
        .and_then(Value::as_str)
        .filter(|f| !f.is_empty())
        .unwrap_or("INBOX");
    let body = r.body.as_ref().unwrap_or(&Value::Null);
    let data = match (r.method.as_str(), parts.as_slice()) {
        ("GET", ["accounts"]) => json!(accounts(store)),
        ("GET", [id, "status"]) => status(store, id),
        ("GET", [id, "folders"]) => folders(&account(a, hub, id).await?).await?,
        ("GET", [id, "messages"]) if r.query.get("ids").is_some_and(|v| v.is_string()) => {
            let ids = r.query["ids"].as_str().unwrap_or_default();
            picked(&account(a, hub, id).await?, folder, ids).await?
        }
        ("GET", [id, "messages"]) => {
            let q = r
                .query
                .get("q")
                .and_then(Value::as_str)
                .filter(|q| !q.trim().is_empty());
            let on = |key: &str| {
                r.query
                    .get(key)
                    .is_some_and(|v| v == "1" || v == 1 || v == true)
            };
            let seen = if on("unseen") {
                Some(false)
            } else {
                on("seen").then_some(true)
            };
            let skip = r
                .query
                .get("skip")
                .and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()))
                .unwrap_or(0) as usize;
            list(a, &account(a, hub, id).await?, folder, q, seen, skip).await?
        }
        ("GET", [id, "messages", m]) => {
            let account = account(a, hub, id).await?;
            let owner_opens = matches!(caller, Caller::Owner(_));
            let identify = folder == "INBOX"
                && !account.pop
                && owner_opens
                && a.hooks.policy().member(a).is_some()
                && !a.hooks.policy().shared(a);
            let (mut letter, validity) =
                read(a, &account, folder, m, identify, owner_opens).await?;
            if owner_opens {
                changed(a, &account);
            }
            if let Some(validity) = validity {
                let fingerprint = watch_fingerprint(&account);
                if current_inbox_account(a, id, &fingerprint).is_some() {
                    letter["identity"] = json!(format!("{validity}.{fingerprint}"));
                }
            }
            // A draft read to be written on brings its own formatting along.
            if r.query.get("draft").and_then(Value::as_str) == Some("1") {
                letter["draft_html"] = draft_html(&account, folder, m).await?;
            }
            letter
        }
        ("POST", [id, "messages", m, "attachments", n, "save"]) => {
            save(a, caller, &account(a, hub, id).await?, folder, m, n).await?
        }
        ("POST", [id, action @ ("send" | "drafts")]) => {
            let acct = account(a, hub, id).await?;
            let result = if *action == "send" {
                send(&acct, folder, body, caller).await?
            } else {
                draft(&acct, folder, body, caller).await?
            };
            changed(a, &acct);
            result
        }
        ("PATCH", [id, "messages", m]) => {
            let acct = account(a, hub, id).await?;
            let result = change(a, &acct, folder, m, body).await?;
            changed(a, &acct);
            result
        }
        ("DELETE", [id, "messages", m]) => {
            let acct = account(a, hub, id).await?;
            let result = remove(&acct, folder, m).await?;
            if acct.pop {
                // The upstream deletion already succeeded, so a local cleanup failure must not invite a repeat.
                let _ = mark_pop(a, &acct, &m.split(',').collect::<Vec<_>>(), false);
            }
            changed(a, &acct);
            result
        }
        _ => return Err(format!("邮箱不支持这个请求。{HINT}")),
    };
    let mut response = json!({"status": 200, "truncated": false});
    response["data"] = data;
    Ok(response)
}

/// How often each mailbox has been changed through this backend, by the owner on any device
/// or by a Bot. The widget list carries it, so a mailbox open on another device reads its list
/// again when the number moves. It starts at the clock, so a restart reads as a change too.
pub(super) static CHANGES: std::sync::LazyLock<std::sync::Mutex<HashMap<String, u64>>> =
    std::sync::LazyLock::new(Default::default);

pub(super) fn changed(a: &App, account: &Account) {
    *CHANGES
        .lock()
        .unwrap()
        .entry(watch_fingerprint(account))
        .or_insert_with(crate::connectors::now) += 1;
    // Only then: whoever this wakes reads the count.
    a.sync.bump_islands();
}

pub fn changes(store: &Store, island: &str) -> u64 {
    let Ok(account) = saved(store, island) else {
        return 0;
    };
    CHANGES
        .lock()
        .unwrap()
        .get(&watch_fingerprint(&account))
        .copied()
        .unwrap_or(0)
}

/// Asks both servers whether they take this sign-in. Nothing is kept yet.
pub(super) async fn check(
    a: &App,
    hub: &Hub,
    fields: &BTreeMap<String, String>,
) -> Result<String, String> {
    let mut acct = from_fields(fields)?;
    acct.allow_loopback_plain = allow_loopback_plain(a);
    if acct.google {
        acct.password = hub.google_mail(a).await?;
    } else if acct.microsoft {
        // Minutes old, straight from Microsoft: nothing is kept yet to refresh it from.
        acct.password = fields.get("access_token").cloned().unwrap_or_default();
    } else if acct.password.is_empty() {
        return Err("缺少 password".into());
    }
    // Both servers at once; what the incoming one said is told first.
    let incoming = async {
        if acct.pop {
            Pop::open(&acct).await?.quit().await
        } else {
            let _ = login(&acct).await?.logout().await;
            Ok(())
        }
    };
    let outgoing = smtp(&acct)?;
    let (incoming, outgoing) = tokio::join!(incoming, outgoing.test_connection());
    incoming?;
    match outgoing {
        Ok(true) => {}
        Ok(false) => return Err(UNREACHABLE.into()),
        Err(e) if e.to_string().contains("authentication") || e.is_permanent() => {
            // Microsoft says which switch is off (sending over SMTP often is), so its words go on.
            return Err(if acct.microsoft {
                format!("Outlook 的发信服务器拒绝了这次登录：{e}")
            } else {
                OUTGOING.into()
            });
        }
        Err(_) => return Err(UNREACHABLE.into()),
    }
    Ok(acct.address)
}
/// The sign-in replaces the last one; what the owner set in Settings stays.
pub(super) fn keep(
    store: &Store,
    island: &str,
    fields: BTreeMap<String, String>,
    address: &str,
) -> Result<(), String> {
    store.update(&key(island), |e| {
        let kept: Vec<_> = std::mem::take(&mut e.fields)
            .into_iter()
            .filter(|(k, _)| SETTINGS.contains(&k.as_str()))
            .collect();
        e.fields = fields;
        e.fields.extend(kept);
        // A new login can use the same address as a pending deletion.
        e.fields
            .insert("login_id".into(), Uuid::new_v4().to_string());
        e.account = Some(address.to_owned());
    })
}

pub(super) fn mail_exists(c: &Connection, island: &str) -> Result<(), ApiError> {
    let kind: Option<String> = c
        .query_row("SELECT kind FROM islands WHERE id=?1", [island], |r| {
            r.get(0)
        })
        .optional()?
        .flatten();
    (kind.as_deref() == Some("mail"))
        .then_some(())
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "找不到这个邮箱挂件".into()))
}
pub(super) async fn connect_mailbox(
    a: &App,
    island: &str,
    fields: BTreeMap<String, String>,
) -> ApiResult {
    let provider_hint = fields
        .get("address")
        .or_else(|| fields.get("in_host"))
        .map(|s| {
            let lower = s.to_ascii_lowercase();
            if lower.contains("gmail") || lower.contains("googlemail") {
                "gmail"
            } else if lower.contains("outlook")
                || lower.contains("hotmail")
                || lower.contains("office365")
            {
                "outlook"
            } else if lower.contains("icloud") || lower.contains("me.com") {
                "icloud"
            } else {
                "imap"
            }
        })
        .unwrap_or("imap");
    let address = check(a, &a.connectors, &fields).await.map_err(bad)?;
    // Deleting a widget holds the same lock from checking its login through removing the row.
    let c = a.db.lock().unwrap();
    mail_exists(&c, island)?;
    keep(&a.connectors.store, island, fields, &address).map_err(bad)?;
    c.execute(
        "UPDATE islands SET name=?2 WHERE id=?1",
        params![island, address.chars().take(24).collect::<String>()],
    )?;
    a.sync.bump_islands();
    if a.hooks.telemetry().enabled(a) {
        a.hooks.telemetry().track(
            a,
            "connector.connected",
            json!({"category": "mail", "provider": provider_hint}),
        );
    }
    Ok(Json(islands::list(a, &c, None)?))
}
pub async fn login_route(
    State(a): State<App>,
    Path(island): Path<String>,
    Json(fields): Json<BTreeMap<String, String>>,
) -> ApiResult {
    mail_exists(&a.db.lock().unwrap(), &island)?;
    let keys = [
        "protocol", "address", "user", "password", "in_host", "in_port", "out_host", "out_port",
    ];
    if fields.keys().any(|k| !keys.contains(&k.as_str())) {
        return Err(bad("未知的字段"));
    }
    connect_mailbox(&a, &island, fields).await
}
/// The owner's own hand on the mailbox: same requests as a bot's, without waiting for approval.
pub async fn owner_route(
    State(a): State<App>,
    method: axum::http::Method,
    Path((island, rest)): Path<(String, String)>,
    Query(query): Query<BTreeMap<String, Value>>,
    body: Option<Json<Value>>,
) -> ApiResult {
    mail_exists(&a.db.lock().unwrap(), &island)?;
    let r = Request {
        connector: CONNECTOR.into(),
        method: method.to_string(),
        path: format!("/{island}/{rest}"),
        query,
        body: body.map(|Json(b)| b),
    };
    let mut reply = dispatch(&a, &a.connectors, &r, Caller::Owner(&a))
        .await
        .map_err(bad)?;
    let data = reply["data"].take();
    Ok(Json(if rest == "status" {
        living(
            &a,
            &a.db.lock().unwrap(),
            &a.connectors.store,
            &island,
            data,
        )
    } else {
        data
    }))
}
/// The owner deleted the mail assistant: the mailbox has none, so its icon offers a new one.
pub(super) fn living(
    a: &crate::App,
    c: &Connection,
    store: &Store,
    island: &str,
    mut status: Value,
) -> Value {
    if status["bot"]
        .as_str()
        .is_some_and(|b| bot_workbench::bot(a, c, b).is_err())
    {
        status["bot"] = Value::Null;
    }
    // Who may use it, for the owner's row of switches.
    if status["address"].is_string() {
        status["bots"] = json!(grantees(c, store, island));
    }
    status
}
pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/mail/{island}/google", post(google_route))
        .route("/api/mail/{island}/microsoft", post(microsoft::start_route))
        .route(
            "/api/mail/{island}/microsoft/wait/{state}",
            post(microsoft::wait_route),
        )
        .route("/api/mail/{island}/page/{id}", get(page_route))
        .route("/api/bots/{bot}/mailboxes", get(grants_route))
        .route("/api/bots/{bot}/mailboxes/{island}", post(grant_route))
}
/// Its own header sandboxes it too, so nothing in a letter runs even when opened by itself.
pub(super) async fn page_route(
    State(a): State<App>,
    Path((island, id)): Path<(String, String)>,
    Query(query): Query<BTreeMap<String, String>>,
) -> Result<Response, ApiError> {
    use axum::http::header;
    mail_exists(&a.db.lock().unwrap(), &island)?;
    let folder = query.get("folder").map_or("INBOX", String::as_str);
    let account = account(&a, &a.connectors, &island).await.map_err(bad)?;
    let page = page(&again(&account, folder, &id).await.map_err(bad)?)
        .ok_or_else(|| bad("这封邮件只有文字"))?;
    // Pictures from the letter or over HTTPS, nothing else. The apps check script-src,
    // object-src and frame-src by name, so those stay spelled out.
    let policy = "sandbox allow-same-origin allow-popups allow-popups-to-escape-sandbox; default-src 'none'; img-src https: data:; style-src 'unsafe-inline'; font-src data:; script-src 'none'; object-src 'none'; frame-src 'none'";
    Ok((
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CONTENT_SECURITY_POLICY, policy),
            // Said here, not left to a router: the page also leaves through the primary's
            // tunnel, and another desktop takes only HTML that says both.
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        page,
    )
        .into_response())
}
/// Signs in with the Gmail account connected in Settings: no app password.
pub(super) async fn google_route(State(a): State<App>, Path(island): Path<String>) -> ApiResult {
    mail_exists(&a.db.lock().unwrap(), &island)?;
    let profile = a
        .connectors
        .request(
            &a,
            &Request {
                connector: "gmail".into(),
                method: "GET".into(),
                path: "/users/me/profile".into(),
                query: BTreeMap::new(),
                body: None,
            },
        )
        .await
        .map_err(bad)?;
    let address = profile["data"]["emailAddress"]
        .as_str()
        .ok_or_else(|| bad("Gmail 没有给出邮箱地址，到「市场」→「应用」里重新连接 Gmail"))?;
    let fields = [
        ("protocol", "imap"),
        ("address", address),
        ("google", "1"),
        ("password", ""),
        ("in_host", "imap.gmail.com"),
        ("in_port", "993"),
        ("out_host", "smtp.gmail.com"),
        ("out_port", "465"),
    ]
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .into();
    connect_mailbox(&a, &island, fields).await
}
#[derive(Deserialize)]
pub struct Logout {
    expected: Option<ExpectedLogin>,
}
#[derive(Deserialize)]
pub(super) struct ExpectedLogin {
    address: String,
    login_id: String,
}
pub async fn logout_route(
    State(a): State<App>,
    Path(island): Path<String>,
    body: Option<Json<Logout>>,
) -> ApiResult {
    let c = a.db.lock().unwrap();
    mail_exists(&c, &island)?;
    let expected = body.and_then(|Json(body)| body.expected);
    let id = key(&island);
    let removed = a
        .connectors
        .store
        .update_entries(&id, |entries| {
            if let Some(login) = expected {
                let Some(entry) = entries.get(&id) else {
                    return Ok(false);
                };
                if !entry.fields.contains_key("password")
                    || entry.fields.get("address") != Some(&login.address)
                    || entry.fields.get("login_id").map_or("", String::as_str) != login.login_id
                {
                    return Ok(false);
                }
            }
            entries.remove(&id);
            Ok(true)
        })
        .map_err(bad)?;
    if !removed {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "邮箱账号已变化，请重新读取后操作。".into(),
        ));
    }
    READ.lock().unwrap().clear();
    IDLE.lock().unwrap().clear();
    c.execute("UPDATE islands SET name='邮箱' WHERE id=?1", [&island])?;
    a.sync.bump_islands();
    Ok(Json(islands::list(&a, &c, None)?))
}
#[derive(Deserialize)]
pub struct Setup {
    name: Option<String>,
    signature: Option<String>,
    folders: Option<Vec<String>>,
    pins: Option<Vec<String>>,
    unread_only: Option<bool>,
}
pub async fn settings_route(
    State(a): State<App>,
    Path(island): Path<String>,
    Json(s): Json<Setup>,
) -> ApiResult {
    mail_exists(&a.db.lock().unwrap(), &island)?;
    let store = &a.connectors.store;
    saved(store, &island).map_err(bad)?;
    let roles = ["inbox", "sent", "drafts", "junk", "archive", "trash"];
    if s.name.as_ref().is_some_and(|n| n.len() > 100)
        || s.signature.as_ref().is_some_and(|n| n.len() > 4000)
        || s.folders
            .as_ref()
            .is_some_and(|f| f.iter().any(|r| !roles.contains(&r.as_str())))
        || s.pins
            .as_ref()
            .is_some_and(|p| p.len() > 20 || p.iter().any(|n| n.is_empty() || n.len() > 255))
    {
        return Err(bad("邮箱设置无效"));
    }
    store
        .update(&key(&island), |e| {
            let mut put = |k: &str, v: Option<String>| {
                if let Some(v) = v {
                    e.fields.insert(k.into(), v);
                }
            };
            put("name", s.name.map(|n| n.trim().to_owned()));
            put("signature", s.signature);
            put("folders", s.folders.map(|f| f.join(",")));
            put("pins", s.pins.map(|p| json!(p).to_string()));
            put(
                "unread_only",
                s.unread_only.map(|u| if u { "1" } else { "" }.into()),
            );
        })
        .map_err(bad)?;
    Ok(Json(living(
        &a,
        &a.db.lock().unwrap(),
        store,
        &island,
        status(store, &island),
    )))
}
/// Raw bytes for the owner's client: to save, or to hand to a chat.
pub async fn attachment_route(
    State(a): State<App>,
    Path((island, id, n)): Path<(String, String, String)>,
    Query(query): Query<BTreeMap<String, String>>,
) -> Result<Response, ApiError> {
    mail_exists(&a.db.lock().unwrap(), &island)?;
    let folder = query.get("folder").map_or("INBOX", String::as_str);
    let account = account(&a, &a.connectors, &island).await.map_err(bad)?;
    let (_, bytes) = attachment(&account, folder, &id, &n).await.map_err(bad)?;
    Ok((
        [(axum::http::header::CONTENT_TYPE, "application/octet-stream")],
        bytes,
    )
        .into_response())
}

/// A bot that looks after this one mailbox. Made once; asked again, it is the same bot.
/// Once the owner deletes it, the next one starts fresh: new id, new workspace, no memory of it.
pub async fn bot_route(State(a): State<App>, Path(island): Path<String>) -> ApiResult {
    mail_exists(&a.db.lock().unwrap(), &island)?;
    let store = &a.connectors.store;
    let address = saved(store, &island).map_err(bad)?.address;
    let known = store
        .get(&key(&island))
        .and_then(|e| e.fields.get("bot").cloned());
    if let Some(id) = known {
        if let Ok(bot) = bot_workbench::bot(&a, &a.db.lock().unwrap(), &id) {
            return Ok(Json(bot));
        }
    }
    let local = address.split('@').next().unwrap_or_default();
    let Json(bot) = bot_config::create(
        a.clone(),
        NewBot {
            purpose: String::new(),
            idempotency_key: None,
            name: format!("邮件助手 · {local}").chars().take(40).collect(),
            provider: None,
            vendor: None,
            project: None,
            avatar_shape: "shape_11".into(),
            avatar_emoji: bot_config::emoji(),
            avatar_angle: bot_config::angle(),
            avatar_body: String::new(),
            avatar_face: String::new(),
            avatar_material: String::new(),
        },
    )
    .await?;
    let id = bot["id"].as_str().unwrap_or_default().to_owned();
    let soul = memory::file(&a.db.lock().unwrap(), &id, "AGENTS.md")?;
    let _ = std::fs::write(
        soul,
        format!("你是 {address} 的邮件助手。\n\n- 这个邮箱走连接器 mail，account 是 {island}，路径都以 /{island}/ 开头。\n- 主人让你查邮件、整理、回信时直接去做；发信、移动、删除会等主人点批准。\n- 回话简短，先说结论；提到邮件时写发件人和主题。\n"),
    );
    store
        .update(&key(&island), |e| {
            e.fields.insert("bot".into(), id.clone());
            // Its first look marks where the inbox stands, not where an earlier assistant stopped.
            e.fields.remove("watched");
            // Made for this mailbox, so it may use it whatever the owner picked before.
            if let Some(list) = e.fields.get_mut("bots") {
                list.push_str(&format!(",{id}"));
            }
        })
        .map_err(bad)?;
    Ok(Json(bot))
}
pub(super) const MAX_MAIL_ISLANDS: i64 = 8;

pub async fn create_route(State(a): State<App>) -> ApiResult {
    let c = a.db.lock().unwrap();
    let existing: i64 = c.query_row(
        "SELECT count(*) FROM islands WHERE kind='mail'",
        [],
        |row| row.get(0),
    )?;
    if existing >= MAX_MAIL_ISLANDS {
        return Err(bad("最多创建 8 个邮箱挂件"));
    }
    let bot = bot_config::main_bot(&c)?.ok_or_else(|| bad("没有主 Bot"))?;
    islands::add(&a, &c, &bot, "邮箱", Some("mail"))?;
    Ok(Json(islands::list(&a, &c, None)?))
}
