//! Shared billing, redemption, and Ed25519 signing kernel for the relay / market daemon.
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

pub const SESSION_SECONDS: i64 = 30 * 24 * 3600;

/// Extension hooks for commercial/enterprise market behavior.
/// OSS uses `NoopMarketHooks`; enterprise registers `EnterpriseMarketHooks`.
pub trait MarketHooks: Send + Sync + 'static {
    fn init_db(&self, _c: &Connection) -> rusqlite::Result<()> {
        Ok(())
    }

    fn extra_routes(&self) -> Router<Market> {
        Router::new()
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

/// Default OSS market hooks (no enterprise routes).
#[allow(dead_code)]
#[derive(Clone, Default)]
pub struct NoopMarketHooks;

impl MarketHooks for NoopMarketHooks {}

#[derive(Clone)]
pub struct Market {
    pub db: Arc<Mutex<Connection>>,
    pub read_db: crate::db_pool::ReadDbPool,
    pub key: Arc<Ed25519KeyPair>,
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

pub fn remote_url() -> Option<String> {
    std::env::var("GENMUBOT_MARKET_URL")
        .ok()
        .map(|url| url.trim_end_matches('/').to_owned())
        .filter(|url| !url.is_empty())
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

pub fn open(dir: &FsPath) -> Result<Market, Box<dyn std::error::Error>> {
    std::fs::create_dir_all(dir)?;
    let c = Connection::open(dir.join("market.sqlite3"))?;
    c.set_prepared_statement_cache_capacity(128);
    c.busy_timeout(std::time::Duration::from_secs(5))?;
    c.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA busy_timeout=5000; PRAGMA foreign_keys=ON; PRAGMA cache_size=-8192; PRAGMA temp_store=MEMORY; PRAGMA mmap_size=67108864;
CREATE TABLE IF NOT EXISTS genmu_spaces(player TEXT PRIMARY KEY,space TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS genmu_test_checkouts(space TEXT PRIMARY KEY,price TEXT NOT NULL,checkout_key TEXT NOT NULL,opened_at INTEGER NOT NULL,confirmed INTEGER NOT NULL DEFAULT 0,order_id TEXT,replaces TEXT);
CREATE TABLE IF NOT EXISTS genmu_passes(checkout_key TEXT PRIMARY KEY,player TEXT NOT NULL,plan TEXT NOT NULL,product_code TEXT NOT NULL,opened_at INTEGER NOT NULL,order_id TEXT UNIQUE,expires_at INTEGER NOT NULL DEFAULT 0,ends_at INTEGER,revoked INTEGER NOT NULL DEFAULT 0,terms TEXT);
CREATE INDEX IF NOT EXISTS genmu_passes_player ON genmu_passes(player);
CREATE TABLE IF NOT EXISTS redeem_codes(code TEXT PRIMARY KEY,plans TEXT NOT NULL,days INTEGER NOT NULL,uses INTEGER NOT NULL,created_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS redemptions(code TEXT NOT NULL REFERENCES redeem_codes(code),player TEXT NOT NULL,ends_at INTEGER NOT NULL,PRIMARY KEY(code,player));
CREATE TABLE IF NOT EXISTS redeem_tries(player TEXT PRIMARY KEY,hour INTEGER NOT NULL,wrong INTEGER NOT NULL);")?;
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
    pub fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn read_db(&self) -> crate::db_pool::ReadGuard<'_> {
        self.read_db.acquire(&self.db)
    }
}

pub fn router(m: Market) -> Router {
    Router::new()
        .route(
            "/v1/key",
            get(|State(m): State<Market>| async move { Json(json!({ "key": m.key_text() })) }),
        )
        .merge(m.hooks.extra_routes())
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
mod tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    #[test]
    fn open_persists_signing_key_and_only_billing_tables() {
        let dir = tempfile::tempdir().unwrap();
        let m = open(dir.path()).unwrap();
        let key_bytes = m.verifying_key();
        let payload = b"genmu-pass-receipt";
        let sig = m.sign(payload);
        ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key_bytes)
            .verify(payload, &sig)
            .unwrap();

        let tables: Vec<String> = {
            let c = m.read_db();
            let mut stmt = c
                .prepare("SELECT name FROM sqlite_schema WHERE type='table' ORDER BY name")
                .unwrap();
            stmt.query_map([], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        };
        assert_eq!(
            tables,
            [
                "genmu_passes",
                "genmu_spaces",
                "genmu_test_checkouts",
                "redeem_codes",
                "redeem_tries",
                "redemptions",
            ]
        );

        let reopened = open(dir.path()).unwrap();
        assert_eq!(reopened.verifying_key(), key_bytes);
    }

    #[test]
    fn remote_url_trims_trailing_slashes_and_ignores_empty_values() {
        static ENV_LOCK: Mutex<()> = Mutex::new(());
        let _guard = ENV_LOCK.lock().unwrap();
        let prev = std::env::var_os("GENMUBOT_MARKET_URL");

        std::env::remove_var("GENMUBOT_MARKET_URL");
        assert_eq!(remote_url(), None);

        std::env::set_var("GENMUBOT_MARKET_URL", "///");
        assert_eq!(remote_url(), None);

        std::env::set_var("GENMUBOT_MARKET_URL", "https://market.example.test///");
        assert_eq!(remote_url().as_deref(), Some("https://market.example.test"));

        match prev {
            Some(val) => std::env::set_var("GENMUBOT_MARKET_URL", val),
            None => std::env::remove_var("GENMUBOT_MARKET_URL"),
        }
    }

    #[tokio::test]
    async fn key_route_serves_encoded_verifying_key() {
        let dir = tempfile::tempdir().unwrap();
        let m = open(dir.path()).unwrap();
        let expected = m.key_text();
        let res = router(m)
            .oneshot(Request::get("/v1/key").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body, json!({ "key": expected }));
    }
}
