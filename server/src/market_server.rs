//! The market everyone shares. Each Genmubot is on its owner's own machine and can't reach the
//! others, so listings, licenses, authors and reviews live here. The Assistants market panel is the
//! storefront: everything an owner does goes through `/v1` with their Genmubot's token, so a
//! token can do all its owner can: a machine can't tell a bot from its owner. The only pages are
//! for whoever runs the market.
pub use crate::{
    bot_package::{self as package, Package},
    settings,
};
pub use axum::{
    extract::{DefaultBodyLimit, Form, Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    middleware,
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
    Json, Router,
};
pub use ring::signature::{Ed25519KeyPair, KeyPair};
pub use rusqlite::{params, Connection, OptionalExtension};
pub use serde::Deserialize;
pub use serde_json::{json, Value};
pub use sha2::{Digest, Sha256};
pub use std::{
    collections::HashMap,
    path::Path as FsPath,
    sync::{Arc, Mutex},
};
pub use uuid::Uuid;

mod accounts;
mod admin;
mod catalog;
mod orders;

use accounts::*;
use admin::*;
use catalog::*;
pub use orders::signed_text;
use orders::*;

/// Who may sign in. `Genmu` is what a public market runs: Genmu Account, once the GenmuSDK
/// settings are given. `Owner` is the market built into a Genmubot, whose guard already knows the owner.
#[derive(Clone, Copy, PartialEq)]
pub enum Accounts {
    Owner,
    Test,
    Genmu,
}
pub const SESSION_SECONDS: i64 = 30 * 24 * 3600;
const AVATAR_LIMIT: usize = 48 * 1024;
const REVIEW_LIMIT: usize = 500;
/// Who an author can point to, and where each one lives.
const NETWORKS: [(&str, &str, &[&str]); 4] = [
    ("linkedin", "LinkedIn", &["linkedin.com"]),
    ("facebook", "Facebook", &["facebook.com", "fb.com"]),
    ("x", "X", &["x.com", "twitter.com"]),
    ("github", "GitHub", &["github.com"]),
];

/// Extension hooks for commercial/enterprise market behavior.
/// OSS uses `NoopMarketHooks`; enterprise registers `EnterpriseMarketHooks`.
pub trait MarketHooks: Send + Sync + 'static {
    fn init_db(&self, _c: &Connection) -> rusqlite::Result<()> {
        Ok(())
    }

    fn extra_routes(&self) -> Router<Market> {
        Router::new()
    }

    fn verify_signin<'a>(
        &'a self,
        _m: &'a Market,
        _genmu_token: Option<&'a str>,
    ) -> crate::hooks::BoxFuture<'a, Result<Option<String>, Failure>> {
        Box::pin(async { Err(refused("Genmu Account 登录未接入")) })
    }

    fn state(&self) -> Option<&(dyn std::any::Any + Send + Sync)> {
        None
    }

    fn state_mut(&mut self) -> Option<&mut (dyn std::any::Any + Send + Sync)> {
        None
    }

    fn fork_fresh(&self) -> Arc<dyn MarketHooks> {
        Arc::new(NoopMarketHooks)
    }
}

/// Default OSS market hooks (no enterprise routes, no GenmuSDK verification).
#[allow(dead_code)]
#[derive(Clone, Default)]
pub struct NoopMarketHooks;

impl MarketHooks for NoopMarketHooks {}

#[derive(Clone)]
pub struct Market {
    pub db: Arc<Mutex<Connection>>,
    pub read_db: crate::db_pool::ReadDbPool,
    pub key: Arc<Ed25519KeyPair>,
    /// Where these pages sit, seen from a browser: empty at the root, `/market` when built in.
    base: Arc<String>,
    pub accounts: Accounts,
    admins: Arc<Vec<String>>,
    hooks: Arc<dyn MarketHooks>,
}
pub use crate::time_util::now;
/// Full-width ASCII, as an input method types it, read as the half-width letter.
pub fn half_width(c: char) -> char {
    match c {
        '\u{ff01}'..='\u{ff5e}' => char::from_u32(c as u32 - 0xfee0).unwrap_or(c),
        c => c,
    }
}
pub fn secret() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}
pub fn sha(text: &str) -> String {
    format!("{:x}", Sha256::digest(text))
}
pub fn id() -> String {
    Uuid::new_v4().to_string()
}
fn signing_key(path: &FsPath) -> std::io::Result<Ed25519KeyPair> {
    match std::fs::read(path) {
        Ok(bytes) => {
            let seed = <[u8; 32]>::try_from(bytes).map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "Market signing key is invalid",
                )
            })?;
            return Ed25519KeyPair::from_seed_unchecked(&seed).map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "Market signing key is invalid",
                )
            });
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let mut seed = [0u8; 32];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut seed)
        .map_err(|_| std::io::Error::other("No system randomness"))?;
    let key = Ed25519KeyPair::from_seed_unchecked(&seed)
        .map_err(|_| std::io::Error::other("Market signing key is invalid"))?;
    let mut file =
        crate::service::private_file(std::fs::OpenOptions::new().create_new(true).write(true))
            .open(path)?;
    std::io::Write::write_all(&mut file, &seed)?;
    Ok(key)
}
pub fn open(
    dir: &FsPath,
    base: &str,
    accounts: Accounts,
    admins: Vec<String>,
) -> Result<Market, Box<dyn std::error::Error>> {
    std::fs::create_dir_all(dir)?;
    let c = Connection::open(dir.join("market.sqlite3"))?;
    c.set_prepared_statement_cache_capacity(128);
    c.busy_timeout(std::time::Duration::from_secs(5))?;
    c.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA busy_timeout=5000; PRAGMA foreign_keys=ON; PRAGMA cache_size=-8192; PRAGMA temp_store=MEMORY; PRAGMA mmap_size=67108864;
CREATE TABLE IF NOT EXISTS accounts(id TEXT PRIMARY KEY,name TEXT NOT NULL,avatar TEXT NOT NULL DEFAULT '',links TEXT NOT NULL DEFAULT '{}');
CREATE TABLE IF NOT EXISTS sessions(hash TEXT PRIMARY KEY,account TEXT NOT NULL REFERENCES accounts(id),expires_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS tokens(hash TEXT PRIMARY KEY,account TEXT NOT NULL REFERENCES accounts(id));
CREATE TABLE IF NOT EXISTS listings(id TEXT PRIMARY KEY,seller TEXT NOT NULL REFERENCES accounts(id),source TEXT NOT NULL,name TEXT NOT NULL,summary TEXT NOT NULL,price_jpy INTEGER NOT NULL,status TEXT NOT NULL DEFAULT 'live',version TEXT,plan TEXT NOT NULL DEFAULT 'buyout',UNIQUE(seller,source));
CREATE TABLE IF NOT EXISTS versions(id TEXT PRIMARY KEY,listing TEXT NOT NULL REFERENCES listings(id),package TEXT NOT NULL,manifest TEXT NOT NULL,hash TEXT NOT NULL,agents_hash TEXT NOT NULL,status TEXT NOT NULL DEFAULT 'pending',reason TEXT,created_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS orders(id TEXT PRIMARY KEY,account TEXT NOT NULL REFERENCES accounts(id),listing TEXT NOT NULL REFERENCES listings(id),price_jpy INTEGER NOT NULL,fee_jpy INTEGER NOT NULL,net_jpy INTEGER NOT NULL,status TEXT NOT NULL,gift INTEGER NOT NULL DEFAULT 0,installed INTEGER NOT NULL DEFAULT 0,created_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS licenses(id TEXT PRIMARY KEY,account TEXT NOT NULL REFERENCES accounts(id),listing TEXT NOT NULL REFERENCES listings(id),order_id TEXT NOT NULL REFERENCES orders(id),revoked INTEGER NOT NULL DEFAULT 0,expires_at INTEGER,UNIQUE(account,listing));
CREATE TABLE IF NOT EXISTS gifts(code TEXT PRIMARY KEY,listing TEXT NOT NULL REFERENCES listings(id),claimed_by TEXT);
CREATE TABLE IF NOT EXISTS reports(id TEXT PRIMARY KEY,account TEXT NOT NULL REFERENCES accounts(id),listing TEXT NOT NULL REFERENCES listings(id),text TEXT NOT NULL,open INTEGER NOT NULL DEFAULT 1);
CREATE INDEX IF NOT EXISTS versions_listing ON versions(listing);
CREATE INDEX IF NOT EXISTS orders_account ON orders(account);
CREATE INDEX IF NOT EXISTS orders_listing ON orders(listing);
CREATE TABLE IF NOT EXISTS reviews(account TEXT NOT NULL REFERENCES accounts(id),listing TEXT NOT NULL REFERENCES listings(id),good INTEGER NOT NULL,text TEXT NOT NULL,at INTEGER NOT NULL,PRIMARY KEY(account,listing));
CREATE INDEX IF NOT EXISTS licenses_listing ON licenses(listing);
CREATE INDEX IF NOT EXISTS reviews_listing ON reviews(listing);
CREATE TABLE IF NOT EXISTS genmu_spaces(player TEXT PRIMARY KEY,space TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS genmu_test_checkouts(space TEXT PRIMARY KEY,price TEXT NOT NULL,checkout_key TEXT NOT NULL,opened_at INTEGER NOT NULL,confirmed INTEGER NOT NULL DEFAULT 0,order_id TEXT,replaces TEXT);
CREATE TABLE IF NOT EXISTS genmu_passes(checkout_key TEXT PRIMARY KEY,player TEXT NOT NULL,plan TEXT NOT NULL,product_code TEXT NOT NULL,opened_at INTEGER NOT NULL,order_id TEXT UNIQUE,expires_at INTEGER NOT NULL DEFAULT 0,ends_at INTEGER,revoked INTEGER NOT NULL DEFAULT 0,terms TEXT);
CREATE INDEX IF NOT EXISTS genmu_passes_player ON genmu_passes(player);
CREATE TABLE IF NOT EXISTS redeem_codes(code TEXT PRIMARY KEY,plans TEXT NOT NULL,days INTEGER NOT NULL,uses INTEGER NOT NULL,created_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS redemptions(code TEXT NOT NULL REFERENCES redeem_codes(code),player TEXT NOT NULL,ends_at INTEGER NOT NULL,PRIMARY KEY(code,player));
CREATE TABLE IF NOT EXISTS redeem_tries(player TEXT PRIMARY KEY,hour INTEGER NOT NULL,wrong INTEGER NOT NULL);
INSERT OR IGNORE INTO accounts(id,name) VALUES('owner','我');")?;
    // These tables keep no upgrade steps. A database last opened before 0.6.46 is refused by the
    // name of a column it lacks. So is a pass still open without terms: every release saved them.
    c.execute_batch("SELECT order_id,replaces FROM genmu_test_checkouts LIMIT 0")?;
    if c.query_row(
        "SELECT EXISTS(SELECT 1 FROM genmu_passes
         WHERE terms IS NULL AND revoked=0 AND (ends_at IS NULL OR ends_at>?1))",
        [now()],
        |row| row.get(0),
    )? {
        return Err(
            "A pass in the market database was saved without its terms. This version cannot \
             settle it; keep the previous one running."
                .into(),
        );
    }
    let hooks = crate::default_market_hooks();
    hooks.init_db(&c)?;
    let read_db = crate::db_pool::ReadDbPool::from_connection(&c);
    Ok(Market {
        db: Arc::new(Mutex::new(c)),
        read_db,
        key: Arc::new(signing_key(&dir.join("market.key"))?),
        base: Arc::new(base.to_owned()),
        accounts,
        admins: Arc::new(admins),
        hooks,
    })
}
impl Market {
    pub fn hooks(&self) -> &Arc<dyn MarketHooks> {
        &self.hooks
    }
    pub fn hooks_mut(&mut self) -> &mut Arc<dyn MarketHooks> {
        &mut self.hooks
    }
    pub fn set_hooks(&mut self, hooks: Arc<dyn MarketHooks>) {
        self.hooks = hooks;
    }
    pub fn sign(&self, message: &[u8]) -> [u8; 64] {
        self.key
            .sign(message)
            .as_ref()
            .try_into()
            .expect("Ed25519 signature is 64 bytes")
    }
    pub fn verifying_key(&self) -> [u8; 32] {
        self.key
            .public_key()
            .as_ref()
            .try_into()
            .expect("Ed25519 public key is 32 bytes")
    }
    pub fn key_text(&self) -> String {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(self.verifying_key())
    }
    /// The built-in market's own Genmubot has nobody to sign in as but its owner.
    pub fn owner_token(&self) -> rusqlite::Result<String> {
        let token = secret();
        self.db().execute(
            "INSERT INTO tokens(hash,account) VALUES(?1,'owner')",
            [sha(&token)],
        )?;
        Ok(token)
    }
    fn at(&self, path: &str) -> String {
        match (path, self.base.as_str()) {
            ("/", base) if !base.is_empty() => base.to_owned(),
            (path, base) => format!("{base}{path}"),
        }
    }
    fn admin(&self, account: &str) -> bool {
        self.accounts == Accounts::Owner || self.admins.iter().any(|a| a == account)
    }
    pub fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn read_db(&self) -> crate::db_pool::ReadGuard<'_> {
        self.read_db.acquire(&self.db)
    }
}
pub fn router(m: Market) -> Router {
    let api = Router::new()
        .route("/v1/key", get(public_key))
        .route("/v1/listings", get(listings))
        .route("/v1/listings/{id}", get(listing))
        .route("/v1/blocked", get(blocked))
        .route("/v1/signin", post(token_for))
        .route("/v1/me", get(me))
        .route("/v1/signout", post(sign_out_device))
        .route("/v1/licenses/{id}/package", get(download))
        .route(
            "/v1/publish",
            post(publish).layer(DefaultBodyLimit::max(package::PACKAGE_LIMIT + 4096)),
        )
        .route("/v1/listings/{id}/buy", post(buy))
        .route("/v1/listings/{id}/status", post(set_status))
        .route("/v1/listings/{id}/report", post(report))
        .route("/v1/listings/{id}/review", post(review_listing))
        .route("/v1/profile", post(set_profile));
    let pages = Router::new()
        .route("/signin", get(sign_in_page).post(sign_in))
        .route("/admin", get(admin_page))
        .route("/admin/versions/{id}/{verdict}", post(review))
        .route("/admin/listings/{id}/block", post(block))
        .route("/admin/reports/{id}/close", post(close_report))
        .layer(middleware::map_response(readable));
    let api = api.merge(m.hooks.extra_routes());
    api.merge(pages)
        .layer(DefaultBodyLimit::max(64 * 1024))
        .with_state(m)
}

// ---- Replies ----

#[derive(Clone, Debug)]
pub struct Failure(pub StatusCode, pub String);
impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        let mut reply = (self.0, Json(json!({"error":self.1}))).into_response();
        reply.extensions_mut().insert(self);
        reply
    }
}
/// A Genmubot reads the JSON; the operator on one of the pages gets a page.
async fn readable(headers: HeaderMap, reply: Response) -> Response {
    let Some(Failure(status, text)) = reply.extensions().get::<Failure>().cloned() else {
        return reply;
    };
    let language = settings::browser_language(&headers);
    let message = settings::translated(language, "server", &text);
    let mut shown = page(language, "出错了", &format!("<p>{}</p>", e(message)));
    *shown.status_mut() = status;
    shown
}
impl From<rusqlite::Error> for Failure {
    fn from(error: rusqlite::Error) -> Self {
        eprintln!("market database error: {error}");
        Failure(StatusCode::INTERNAL_SERVER_ERROR, "数据库出错了".into())
    }
}
pub type Api = Result<Json<Value>, Failure>;
pub type Page = Result<Response, Failure>;
pub fn missing() -> Failure {
    Failure(StatusCode::NOT_FOUND, "没有找到".into())
}
pub fn refused(text: &str) -> Failure {
    Failure(StatusCode::FORBIDDEN, text.into())
}
pub fn invalid(text: impl Into<String>) -> Failure {
    Failure(StatusCode::BAD_REQUEST, text.into())
}

pub fn done() -> Api {
    Ok(Json(json!({})))
}

#[cfg(test)]
mod tests;
