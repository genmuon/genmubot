//! Sign-in, device tokens, and public author profiles.
use super::*;

// ---- Who is asking ----

pub(super) fn cookie(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .find_map(|part| part.trim().strip_prefix("market=").map(str::to_owned))
}
pub(super) fn signed_in(m: &Market, headers: &HeaderMap) -> Result<Option<String>, Failure> {
    if m.accounts == Accounts::Owner {
        return Ok(Some("owner".into()));
    }
    let Some(token) = cookie(headers) else {
        return Ok(None);
    };
    Ok(m.read_db()
        .query_row(
            "SELECT account FROM sessions WHERE hash=?1 AND expires_at>?2",
            params![sha(&token), now()],
            |r| r.get(0),
        )
        .optional()?)
}
pub(super) fn to_sign_in(m: &Market, next: &str) -> Response {
    Redirect::to(&format!(
        "{}?next={}",
        m.at("/signin"),
        next.replace('%', "%25").replace('&', "%26")
    ))
    .into_response()
}
/// The pages are the one thing a bot's token can't reach, so nothing may post to them from afar.
pub(super) fn same_site(headers: &HeaderMap) -> Result<(), Failure> {
    let site = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok());
    if site == Some("same-origin") {
        Ok(())
    } else {
        Err(refused("只能在市场页面提交"))
    }
}
pub(super) fn acting(m: &Market, headers: &HeaderMap) -> Result<String, Failure> {
    same_site(headers)?;
    signed_in(m, headers)?.ok_or_else(|| refused("请先登录"))
}
pub(super) fn operator(m: &Market, headers: &HeaderMap) -> Result<String, Failure> {
    let account = acting(m, headers)?;
    if m.admin(&account) {
        Ok(account)
    } else {
        Err(refused("只有平台管理员能操作"))
    }
}
pub(super) fn device(m: &Market, headers: &HeaderMap) -> Result<String, Failure> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or_else(|| Failure(StatusCode::UNAUTHORIZED, "先连接市场".into()))?;
    m.read_db()
        .query_row(
            "SELECT account FROM tokens WHERE hash=?1",
            [sha(token)],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(|| Failure(StatusCode::UNAUTHORIZED, "先连接市场".into()))
}
#[derive(Deserialize)]
pub(super) struct Next {
    next: Option<String>,
}
/// Anyone can be anyone here, which is what a test market is for.
pub(super) fn test_account(c: &Connection, name: &str) -> Result<String, Failure> {
    let name = name.trim();
    if name.is_empty() || name.len() > 40 {
        return Err(invalid("请填写名字"));
    }
    let account = format!("test:{name}");
    c.execute(
        "INSERT OR IGNORE INTO accounts(id,name) VALUES(?1,?2)",
        params![account, name],
    )?;
    Ok(account)
}
pub(super) async fn sign_in_page(
    State(m): State<Market>,
    Query(q): Query<Next>,
    headers: HeaderMap,
) -> Response {
    let language = settings::browser_language(&headers);
    let t = |key| settings::translated(language, "ui", key);
    if m.accounts != Accounts::Test {
        return page(
            language,
            "登录",
            &format!("<p>{}</p>", e(t("Genmu Account 登录还没接入。"))),
        );
    }
    let next = q.next.unwrap_or_default();
    page(
        language, "测试登录",
        &format!(
            "<form method=\"post\"><input type=\"hidden\" name=\"next\" value=\"{}\"><input name=\"name\" aria-label=\"{name}\" placeholder=\"{name}\" required maxlength=\"40\"><button>{sign_in}</button></form>",
            e(&next), name = e(t("名字")), sign_in = e(t("登录")),
        ),
    )
}
pub(super) async fn sign_in(
    State(m): State<Market>,
    headers: HeaderMap,
    Form(f): Form<HashMap<String, String>>,
) -> Page {
    same_site(&headers)?;
    if m.accounts != Accounts::Test {
        return Err(refused("Genmu Account 登录未接入"));
    }
    let token = secret();
    {
        let c = m.db();
        let account = test_account(&c, f.get("name").map_or("", String::as_str))?;
        c.execute("DELETE FROM sessions WHERE expires_at<=?1", [now()])?;
        c.execute(
            "INSERT INTO sessions(hash,account,expires_at) VALUES(?1,?2,?3)",
            params![sha(&token), account, now() + SESSION_SECONDS],
        )?;
    }
    // Only a path of this site: a sign-in link must not be a way off it.
    let next = f
        .get("next")
        .filter(|n| n.starts_with('/') && !n.starts_with("//") && !n.contains('\\'))
        .cloned()
        .unwrap_or_else(|| m.at("/admin"));
    let mut reply = Redirect::to(&next).into_response();
    let path = if m.base.is_empty() { "/" } else { &m.base };
    reply.headers_mut().insert(
        header::SET_COOKIE,
        format!("market={token}; Path={path}; HttpOnly; SameSite=Lax; Max-Age={SESSION_SECONDS}")
            .parse()
            .expect("A token is a valid header"),
    );
    Ok(reply)
}

#[derive(Deserialize)]
pub(super) struct SignIn {
    name: String,
    /// A Genmu Account session, which a public market checks with GenmuSDK.
    genmu_token: Option<String>,
}
/// A Genmubot's token. A public market wants a live Genmu Account behind it; the name is only
/// what the author is shown as, and stays as first given.
pub(super) async fn token_for(State(m): State<Market>, Json(who): Json<SignIn>) -> Api {
    let genmu = match m.accounts {
        Accounts::Test => None,
        Accounts::Genmu => {
            m.hooks
                .verify_signin(&m, who.genmu_token.as_deref())
                .await?
        }
        Accounts::Owner => return Err(refused("Genmu Account 登录未接入")),
    };
    let token = secret();
    let c = m.db();
    let account = match genmu {
        None => test_account(&c, &who.name)?,
        Some(player) => {
            let name = who.name.trim();
            if name.is_empty() || name.chars().count() > 40 {
                return Err(invalid("请填写名字"));
            }
            let account = format!("genmu:{player}");
            c.execute(
                "INSERT OR IGNORE INTO accounts(id,name) VALUES(?1,?2)",
                params![account, name],
            )?;
            account
        }
    };
    c.execute(
        "INSERT INTO tokens(hash,account) VALUES(?1,?2)",
        params![sha(&token), account],
    )?;
    Ok(Json(json!({"token":token})))
}
/// A Genmubot that leaves gives its token up.
pub(super) async fn sign_out_device(State(m): State<Market>, headers: HeaderMap) -> Api {
    if let Some(token) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
    {
        m.db()
            .execute("DELETE FROM tokens WHERE hash=?1", [sha(token)])?;
    }
    done()
}
pub(super) async fn me(State(m): State<Market>, headers: HeaderMap) -> Api {
    let account = device(&m, &headers)?;
    let c = m.read_db();
    let (name, avatar, links): (String, String, String) = c.query_row(
        "SELECT name,avatar,links FROM accounts WHERE id=?1",
        [&account],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let mut q = c.prepare(
        "SELECT x.id,l.id,l.name,l.status,l.version,a.name,o.installed,v.manifest FROM licenses x JOIN listings l ON l.id=x.listing JOIN accounts a ON a.id=l.seller JOIN orders o ON o.id=x.order_id LEFT JOIN versions v ON v.id=l.version WHERE x.account=?1 AND x.revoked=0 ORDER BY x.rowid DESC",
    )?;
    let licenses = q
        .query_map([&account], |r| {
            Ok(json!({
                "id": r.get::<_, String>(0)?,
                "listing": r.get::<_, String>(1)?,
                "name": r.get::<_, String>(2)?,
                "blocked": r.get::<_, String>(3)? == "blocked",
                "version": r.get::<_, Option<String>>(4)?,
                "seller": r.get::<_, String>(5)?,
                "installed": r.get::<_, bool>(6)?,
                "manifest": serde_json::from_str::<Value>(&r.get::<_, Option<String>>(7)?.unwrap_or_default()).unwrap_or_default(),
            }))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut q = c.prepare(
        "SELECT l.id,l.name,l.source,l.status,l.summary,(SELECT v.status FROM versions v WHERE v.listing=l.id ORDER BY v.created_at DESC,v.rowid DESC LIMIT 1),(SELECT v.reason FROM versions v WHERE v.listing=l.id ORDER BY v.created_at DESC,v.rowid DESC LIMIT 1),(SELECT count(*) FROM licenses x WHERE x.listing=l.id AND x.revoked=0) FROM listings l WHERE l.seller=?1 ORDER BY l.rowid DESC",
    )?;
    let selling = q
        .query_map([&account], |r| {
            Ok(json!({
                "id": r.get::<_, String>(0)?,
                "name": r.get::<_, String>(1)?,
                "source": r.get::<_, String>(2)?,
                "status": r.get::<_, String>(3)?,
                "summary": r.get::<_, String>(4)?,
                "review": r.get::<_, Option<String>>(5)?,
                "reason": r.get::<_, Option<String>>(6)?,
                "holders": r.get::<_, i64>(7)?,
            }))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Json(json!({
        "account": {
            "id": account,
            "name": name,
            "avatar": avatar,
            "links": serde_json::from_str::<Value>(&links).unwrap_or_default(),
        },
        "licenses": licenses,
        "listings": selling,
    })))
}
/// Links end up in a page someone trusts, so each must really be that network, over https.
pub(super) fn social(network: &str, text: &str) -> Result<String, Failure> {
    let (_, label, hosts) = NETWORKS
        .iter()
        .find(|(name, ..)| *name == network)
        .ok_or_else(|| invalid("不支持这个社交媒体"))?;
    let wrong = || invalid(format!("{label} 链接无效"));
    let text = text.trim();
    let full = if text.contains("://") {
        text.to_owned()
    } else {
        format!("https://{text}")
    };
    let url = reqwest::Url::parse(&full).map_err(|_| wrong())?;
    let host = url.host_str().unwrap_or("");
    if full.len() > 200
        || url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || !hosts
            .iter()
            .any(|h| host == *h || host.ends_with(&format!(".{h}")))
    {
        return Err(wrong());
    }
    Ok(url.to_string())
}
/// A small picture kept with the account. SVG stays out: it's a document, not an image.
pub(super) fn picture(text: &str) -> Result<(), Failure> {
    use base64::Engine;
    let decodes = ["image/png", "image/jpeg", "image/webp"]
        .iter()
        .any(|kind| {
            text.strip_prefix("data:")
                .and_then(|t| t.strip_prefix(kind))
                .and_then(|t| t.strip_prefix(";base64,"))
                .is_some_and(|data| {
                    base64::engine::general_purpose::STANDARD
                        .decode(data)
                        .is_ok()
                })
        });
    if text.is_empty() || (decodes && text.len() <= AVATAR_LIMIT) {
        Ok(())
    } else {
        Err(invalid("头像要是不大于 48KB 的 PNG、JPEG 或 WebP"))
    }
}
#[derive(Deserialize)]
pub(super) struct Profile {
    avatar: String,
    links: HashMap<String, String>,
}
pub(super) async fn set_profile(
    State(m): State<Market>,
    headers: HeaderMap,
    Json(new): Json<Profile>,
) -> Api {
    let account = device(&m, &headers)?;
    picture(&new.avatar)?;
    let mut links = serde_json::Map::new();
    for (network, text) in &new.links {
        if !text.trim().is_empty() {
            links.insert(network.clone(), social(network, text)?.into());
        }
    }
    m.db().execute(
        "UPDATE accounts SET avatar=?2,links=?3 WHERE id=?1",
        params![account, new.avatar, Value::Object(links).to_string()],
    )?;
    done()
}
