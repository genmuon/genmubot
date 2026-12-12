//! This Genmubot's side of the market. A bot from here runs someone else's instructions on the
//! owner's machine, so unlike every other bot it starts with nothing: no connectors, no computer,
//! no network and no home folder. Only the owner hands those out, in the app. No bot tool
//! touches any of this, and the market's own pages hold everything that spends or publishes.
use super::*;
use crate::bot_package::{self as package, Package};
use crate::market_server::{self, Accounts};
use base64::Engine;
use rusqlite::OptionalExtension;
use std::path::Path as FsPath;

mod installation;
pub use installation::{
    import, install_license, resume, set_network, spawn_watcher, update, update_preview,
};

const BLOCK_CHECK_SECONDS: u64 = 3600;
const IMPORTED: &str = "file";
/// Written over whatever the bot left, because a Claude `@` import reads past every sandbox.
const CLAUDE_ENTRY: &str = "Read AGENTS.md in this folder before anything else and follow it.\n";

pub fn init(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS market_state(key TEXT PRIMARY KEY,value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS market_bots(bot_id TEXT PRIMARY KEY REFERENCES bots(id),listing_id TEXT NOT NULL,version TEXT NOT NULL,license TEXT,files TEXT NOT NULL,network INTEGER NOT NULL DEFAULT 0,paused INTEGER NOT NULL DEFAULT 0,resumed INTEGER NOT NULL DEFAULT 0,installed_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),expires_at INTEGER);",
    )
}

// ---- What running one means ----

/// `None` for the owner's own bots; for a market-installed one, what it may do this run.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Traded {
    pub network: bool,
    pub paused: bool,
}
pub fn traded(c: &Connection, bot: &str) -> Option<Traded> {
    c.query_row(
        "SELECT network,paused FROM market_bots WHERE bot_id=?1",
        [bot],
        |r| {
            Ok(Traded {
                network: r.get(0)?,
                paused: r.get(1)?,
            })
        },
    )
    .optional()
    .ok()
    .flatten()
}
pub fn summary(c: &Connection, bot: &str) -> rusqlite::Result<Value> {
    Ok(c.prepare_cached(
        "SELECT listing_id,version,network,paused FROM market_bots WHERE bot_id=?1",
    )?
    .query_row([bot], |r| {
        Ok(json!({
            "listing": r.get::<_, String>(0)?,
            "version": r.get::<_, String>(1)?,
            "network": r.get::<_, bool>(2)?,
            "paused": r.get::<_, bool>(3)?,
        }))
    })
    .optional()?
    .unwrap_or(Value::Null))
}

pub fn summaries_all(c: &Connection) -> rusqlite::Result<HashMap<String, Value>> {
    let mut stmt =
        c.prepare_cached("SELECT bot_id,listing_id,version,network,paused FROM market_bots")?;
    let mut out = HashMap::new();
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let bot_id: String = r.get(0)?;
        out.insert(
            bot_id,
            json!({
                "listing": r.get::<_, String>(1)?,
                "version": r.get::<_, String>(2)?,
                "network": r.get::<_, bool>(3)?,
                "paused": r.get::<_, bool>(4)?,
            }),
        );
    }
    Ok(out)
}
fn remove(path: &FsPath) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}
/// A CLI runs what these files say before its sandbox starts, and the bot can write them,
/// so each run starts from a folder that has none.
pub fn scrub(project: &FsPath) -> std::io::Result<()> {
    for name in [".claude", ".codex", ".cursor", ".agents", ".mcp.json"] {
        remove(&project.join(name))?;
    }
    let entry = project.join("CLAUDE.md");
    remove(&entry)?;
    std::fs::write(entry, CLAUDE_ENTRY)
}

// ---- Talking to the market ----

/// The market built into this Genmubot, until `GENMUBOT_MARKET_URL` names a shared one.
pub fn remote() -> Option<String> {
    std::env::var("GENMUBOT_MARKET_URL")
        .ok()
        .map(|url| url.trim_end_matches('/').to_owned())
        .filter(|url| !url.is_empty())
}
pub fn base() -> String {
    remote().unwrap_or_else(|| format!("http://127.0.0.1:{}/market", port()))
}
pub fn embedded(a: &App, dir: &FsPath) -> Result<Router, Box<dyn std::error::Error>> {
    let market = market_server::open(dir, "/market", Accounts::Owner, Vec::new())?;
    if remote().is_none() {
        let c = a.db.lock().unwrap();
        if state(&c, "token")?.is_none() {
            remember(&c, "token", &market.owner_token()?)?;
        }
        remember(&c, "key", &market.key_text())?;
    }
    Ok(
        market_server::router(market).layer(middleware::from_fn_with_state(
            a.clone(),
            |State(a): State<App>, req: Request, next: Next| async move {
                match reachable(&a, &req) {
                    Some(refused) => refused,
                    None => next.run(req).await,
                }
            },
        )),
    )
}
fn state(c: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    c.query_row("SELECT value FROM market_state WHERE key=?1", [key], |r| {
        r.get(0)
    })
    .optional()
}
fn remember(c: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO market_state(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![key, value],
    )?;
    Ok(())
}
fn token(a: &App) -> Result<String, ApiError> {
    state(&a.db.lock().unwrap(), "token")?.ok_or_else(|| conflict("先连接市场"))
}
pub async fn call(
    method: reqwest::Method,
    path: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> ApiResult {
    let unreachable = |_| ApiError(StatusCode::BAD_GATEWAY, "连不上市场".into());
    // The built-in market is this server; a system proxy would not reach it.
    let client = if remote().is_some() {
        crate::http_client::shared()
    } else {
        crate::http_client::no_proxy_no_redirect()
    };
    let mut request = client
        .request(method, format!("{}{path}", base()))
        .timeout(std::time::Duration::from_secs(30));
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    if let Some(body) = body {
        request = request.json(&body);
    }
    let reply = request.send().await.map_err(unreachable)?;
    let status = reply.status();
    let value: Value = reply.json().await.unwrap_or_default();
    if status.is_success() {
        return Ok(Json(value));
    }
    Err(ApiError(
        status,
        value["error"].as_str().unwrap_or("市场拒绝了请求").into(),
    ))
}
fn query(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'-' | b'_' | b'.' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

// ---- Connecting ----

pub async fn status(State(a): State<App>) -> ApiResult {
    let c = a.db.lock().unwrap();
    Ok(Json(json!({
        "connected": state(&c, "token")?.is_some(),
        "shared": remote().is_some(),
    })))
}
pub async fn sign_in(State(a): State<App>, Json(mut who): Json<Value>) -> ApiResult {
    // A shared market knows its people by Genmu Account, when this Genmubot is signed in to one.
    if remote().is_some() {
        // Cloud being away only means this sign-in goes without it.
        if let Some(token) = a.hooks.lifecycle().genmu_access(&a).await.ok().flatten() {
            who["genmu_token"] = json!(token);
        }
    }
    let (Json(key), Json(reply)) = tokio::try_join!(
        call(reqwest::Method::GET, "/v1/key", None, None),
        call(reqwest::Method::POST, "/v1/signin", None, Some(who)),
    )?;
    let (Some(key), Some(token)) = (
        key["key"].as_str().filter(|k| !k.is_empty()),
        reply["token"].as_str().filter(|t| !t.is_empty()),
    ) else {
        return Err(ApiError(StatusCode::BAD_GATEWAY, "连不上市场".into()));
    };
    let c = a.db.lock().unwrap();
    // Known limit: the key is trusted on first sight; build it in once a public market exists.
    remember(&c, "key", key)?;
    remember(&c, "token", token)?;
    Ok(Json(json!({})))
}
/// Leaving the Genmu Account leaves the shared market too: its token stood for that account.
pub fn sign_out(a: &App) -> rusqlite::Result<()> {
    if remote().is_none() {
        return Ok(());
    }
    let token = {
        let c = a.db.lock().unwrap();
        let token = state(&c, "token")?;
        c.execute("DELETE FROM market_state WHERE key='token'", [])?;
        token
    };
    if let Some(token) = token {
        tokio::spawn(async move {
            let _ = call(
                reqwest::Method::POST,
                "/v1/signout",
                Some(&token),
                Some(json!({})),
            )
            .await;
        });
    }
    Ok(())
}
/// What the owner does in the panel. The market decides what a token may do.
pub async fn act(
    State(a): State<App>,
    Path(path): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult {
    if !path
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'/')
    {
        return Err(bad("地址无效"));
    }
    call(
        reqwest::Method::POST,
        &format!("/v1/{path}"),
        Some(&token(&a)?),
        Some(body),
    )
    .await
}
#[derive(Deserialize)]
pub struct Search {
    q: Option<String>,
}
pub async fn listings(Query(s): Query<Search>) -> ApiResult {
    let q = query(s.q.as_deref().unwrap_or(""));
    call(
        reqwest::Method::GET,
        &format!("/v1/listings?q={q}"),
        None,
        None,
    )
    .await
}
/// What a user sees before installing, with whether this owner can review it.
pub async fn listing(State(a): State<App>, Path(id): Path<String>) -> ApiResult {
    let token = state(&a.db.lock().unwrap(), "token")?;
    call(
        reqwest::Method::GET,
        &format!("/v1/listings/{}", query(&id)),
        token.as_deref(),
        None,
    )
    .await
}
pub async fn me(State(a): State<App>) -> ApiResult {
    let token = token(&a)?;
    let Json(mut me) = call(reqwest::Method::GET, "/v1/me", Some(&token), None).await?;
    let c = a.db.lock().unwrap();
    for license in me["licenses"].as_array_mut().into_iter().flatten() {
        let id = license["id"].as_str().unwrap_or("").to_owned();
        let bot: Option<(String, String)> = c
            .query_row(
                "SELECT m.bot_id,m.version FROM market_bots m JOIN bot_metadata b ON b.bot_id=m.bot_id WHERE m.license=?1 AND b.deleted_at IS NULL",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        license["update"] = json!(bot.as_ref().is_some_and(|(_, v)| license["version"] != *v));
        license["bot"] = json!(bot.map(|(id, _)| id));
    }
    Ok(Json(me))
}

#[derive(Deserialize)]
pub struct Install {
    #[serde(default)]
    network: bool,
    provider: Option<String>,
}
#[derive(Deserialize)]
pub struct Import {
    package: String,
    #[serde(default)]
    network: bool,
    provider: Option<String>,
}
#[derive(Deserialize)]
pub struct Network {
    network: bool,
}

// ---- Sending one out ----

#[derive(Deserialize)]
pub struct Outgoing {
    bot: String,
    #[serde(default)]
    memory: bool,
    #[serde(default)]
    network: bool,
}
/// Only a bot made here, in its own folder. A main bot's folder is its owner's life, and one
/// that was bought is someone else's to sell. Inside a company (`main`) the main Bot may go to a
/// colleague too.
fn definition(c: &Connection, out: &Outgoing, main: bool) -> Result<Package, ApiError> {
    let (name, is_main): (String, bool) = c.query_row(
        "SELECT b.name,COALESCE(m.is_main,0) FROM bots b LEFT JOIN bot_metadata m ON m.bot_id=b.id WHERE b.id=?1 AND m.deleted_at IS NULL",
        [&out.bot],
        |r| Ok((r.get(0)?, r.get(1)?)),
    ).optional()?.ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "找不到这个 Bot".into()))?;
    if is_main && !main {
        return Err(conflict("主 Bot 不能上架"));
    }
    if special::is(c, &out.bot)? {
        return Err(conflict("特殊 Bot 不能上架"));
    }
    if traded(c, &out.bot).is_some() {
        return Err(conflict("从市场获取的 Bot 不能上架"));
    }
    let project: String = c
        .query_row(
            "SELECT project FROM managed_bot_workspaces WHERE bot_id=?1",
            [&out.bot],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(|| conflict("用你自己文件夹的 Bot 不能上架"))?;
    let (emoji, shape): (String, String) = c.query_row(
        "SELECT COALESCE(avatar_emoji,''),avatar_shape FROM bot_metadata WHERE bot_id=?1",
        [&out.bot],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let mut q = c.prepare("SELECT name,schedule,prompt,quiet FROM routines WHERE bot_id=?1 AND id NOT IN (SELECT routine_id FROM routine_watch)")?;
    let routines = q
        .query_map([&out.bot], |r| {
            Ok(package::Routine {
                name: r.get(0)?,
                schedule: r.get(1)?,
                prompt: r.get(2)?,
                quiet: r.get(3)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut q = c.prepare("SELECT name,code FROM islands WHERE bot_id=?1 AND kind IS NULL")?;
    let islands = q
        .query_map([&out.bot], |r| {
            Ok(package::Island {
                name: r.get(0)?,
                code: r.get(1)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Package {
        format: package::FORMAT,
        name,
        emoji,
        shape,
        // `pack` fills them in.
        requests: Default::default(),
        files: package::read_files(FsPath::new(&project), out.memory).map_err(bad)?,
        routines,
        islands,
    })
}
fn pack(c: &Connection, out: &Outgoing, main: bool) -> Result<Package, ApiError> {
    let mut package = definition(c, out, main)?;
    let (_, connectors) = bot_config::run_settings(c, &out.bot)?;
    package.requests = package::Requests {
        network: out.network,
        computer: bot_config::computer_use(c, &out.bot),
        connectors: connectors.unwrap_or_default(),
        provider: c.query_row("SELECT provider FROM bots WHERE id=?1", [&out.bot], |r| {
            r.get(0)
        })?,
    };
    Ok(package)
}

pub async fn preview(State(a): State<App>, Json(out): Json<Outgoing>) -> ApiResult {
    let package = pack(&a.db.lock().unwrap(), &out, false)?;
    let problem = package::validate(&package).err();
    let secrets: Vec<_> = package::secrets(&package)
        .into_iter()
        .map(|(place, kind)| json!({"place":place,"kind":kind}))
        .collect();
    Ok(Json(json!({
        "name": package.name,
        "files": package.files,
        "routines": package.routines,
        "islands": package.islands.iter().map(|i| &i.name).collect::<Vec<_>>(),
        "requests": package.requests,
        "secrets": secrets,
        "problem": problem,
    })))
}
/// A Bot for another workbench of the company: the market's package without the memory, the
/// main Bot included. Its engine is only a request the other side never follows, so one the
/// format does not take is named as Claude.
pub fn team_package(c: &Connection, bot: &str) -> Result<Package, ApiError> {
    let out = Outgoing {
        bot: bot.to_owned(),
        memory: false,
        network: false,
    };
    let mut package = pack(c, &out, true)?;
    if !runner::walled(&package.requests.provider) {
        package.requests.provider = "claude".into();
    }
    package::validate(&package).map_err(bad)?;
    Ok(package)
}
fn packed(a: &App, out: &Outgoing) -> Result<(Package, String), ApiError> {
    let package = pack(&a.db.lock().unwrap(), out, false)?;
    let text = package::encode(&package);
    package::decode(&text).map_err(bad)?;
    Ok((package, text))
}
#[derive(Deserialize)]
pub struct Publishing {
    #[serde(flatten)]
    out: Outgoing,
    summary: String,
}
pub async fn publish(State(a): State<App>, Json(p): Json<Publishing>) -> ApiResult {
    let (_, text) = packed(&a, &p.out)?;
    let token = token(&a)?;
    call(
        reqwest::Method::POST,
        "/v1/publish",
        Some(&token),
        Some(json!({"source":p.out.bot,"package":text,"summary":p.summary})),
    )
    .await
}
pub async fn export(State(a): State<App>, Json(out): Json<Outgoing>) -> ApiResult {
    let (package, text) = packed(&a, &out)?;
    Ok(Json(json!({"name":package.name,"package":text})))
}
