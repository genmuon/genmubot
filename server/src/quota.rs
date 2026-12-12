//! Local workbench entitlement cache for Supporter / appearance unlocks.
//! Personal workbenches have no local Bot, group, or widget quantity caps.
use super::*;
use rusqlite::OptionalExtension;
use std::future::Future;

/// The appearance plan (Supporter), listed among the looks an account keeps.
pub const APPEARANCE: &str = "plan:appearance";
pub const STOPPED: &str = "套餐额度变更，本次运行已停止。";

pub fn init(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS workbench_quota (
             id INTEGER PRIMARY KEY CHECK(id=1), owner TEXT, expires_at INTEGER NOT NULL DEFAULT 0,
             paid_owner TEXT, kept TEXT, grant_periods TEXT
         );
         INSERT OR IGNORE INTO workbench_quota(id) VALUES(1);
         CREATE TABLE IF NOT EXISTS workbench_system_bot (
             id INTEGER PRIMARY KEY CHECK(id=1), bot_id TEXT NOT NULL REFERENCES bots(id)
         );
         CREATE TABLE IF NOT EXISTS workbench_items (owner TEXT PRIMARY KEY, items TEXT NOT NULL);",
    )
}

pub fn system_bot(c: &Connection, id: &str) -> rusqlite::Result<()> {
    c.execute(
        "INSERT OR IGNORE INTO workbench_system_bot(id,bot_id) VALUES(1,?1)",
        [id],
    )?;
    Ok(())
}

pub fn builtin(c: &Connection, id: &str) -> rusqlite::Result<bool> {
    Ok(cat::is(c, id)?
        || c.prepare_cached("SELECT EXISTS(SELECT 1 FROM workbench_system_bot WHERE bot_id=?1)")?
            .query_row([id], |row| row.get(0))?)
}

/// Tracks the currently signed-in owner so `workbench_items` shows only that account's looks.
pub fn owner(c: &Connection, owner: Option<&str>) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE workbench_quota SET owner=?1,expires_at=0,grant_periods=NULL WHERE owner IS NOT ?1",
        [owner],
    )?;
    Ok(())
}

/// Retained for backward compatibility with authoritative plan sync.
pub fn verified(
    c: &Connection,
    owner: &str,
    expiry: Option<i64>,
    periods: Option<&str>,
) -> rusqlite::Result<()> {
    let expiry = expiry.unwrap_or(0);
    let paid = expiry > crate::time_util::now();
    c.execute(
        "UPDATE workbench_quota SET expires_at=?2,paid_owner=CASE WHEN ?3 THEN owner ELSE paid_owner END,
             kept=CASE WHEN ?3 THEN NULL ELSE kept END, grant_periods=?4 WHERE owner=?1",
        params![owner, expiry, paid, periods],
    )?;
    Ok(())
}

/// The looks an account keeps, as its authoritative plan lists them. They stay beside the
/// account's name, so signing in again finds them before the next plan read.
pub fn owned(c: &Connection, owner: &str, items: &[Value]) -> rusqlite::Result<()> {
    c.execute(
        "INSERT OR REPLACE INTO workbench_items(owner,items) VALUES(?1,?2)",
        params![owner, json!(items).to_string()],
    )?;
    Ok(())
}

pub fn verified_periods(c: &Connection, owner: &str) -> rusqlite::Result<Option<String>> {
    c.query_row(
        "SELECT grant_periods FROM workbench_quota WHERE owner=?1",
        [owner],
        |row| row.get(0),
    )
    .optional()
    .map(Option::flatten)
}

#[derive(Clone, Copy)]
pub enum Kind {
    Bot,
    Group,
    Island,
}

impl Kind {
    fn ids(self, c: &Connection) -> rusqlite::Result<Vec<String>> {
        let sql = match self {
            Self::Bot => {
                "SELECT b.id FROM bots b LEFT JOIN bot_metadata m ON m.bot_id=b.id
                 WHERE b.provider<>'room' AND m.deleted_at IS NULL
                   AND b.id<>COALESCE((SELECT bot_id FROM workbench_system_bot WHERE id=1),'')
                   AND b.id<>COALESCE((SELECT value FROM app_settings WHERE key='cat_bot'),'')
                 ORDER BY b.created_at,b.rowid"
            }
            Self::Group => {
                "SELECT b.id FROM bots b LEFT JOIN bot_metadata m ON m.bot_id=b.id
                 WHERE b.provider='room' AND m.deleted_at IS NULL ORDER BY b.created_at,b.rowid"
            }
            Self::Island => "SELECT id FROM islands WHERE kind IS NULL ORDER BY created_at,rowid",
        };
        let mut query = c.prepare(sql)?;
        let rows = query.query_map([], |row| row.get(0))?;
        rows.collect()
    }
}

pub fn status(_a: &crate::App, c: &Connection) -> rusqlite::Result<Value> {
    let bots = Kind::Bot.ids(c)?;
    let groups = Kind::Group.ids(c)?;
    let islands = Kind::Island.ids(c)?;
    let counts = json!({"bots":bots.len(),"groups":groups.len(),"islands":islands.len()});
    let items: Option<String> = c
        .query_row(
            "SELECT i.items FROM workbench_items i JOIN workbench_quota q ON q.owner=i.owner WHERE q.id=1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let items: Vec<String> = items
        .and_then(|items| serde_json::from_str(&items).ok())
        .unwrap_or_default();
    Ok(json!({
        "unlimited": true,
        "items": items,
        "can_choose": false,
        "limits": {"bots": null, "groups": null, "islands": null},
        "counts": counts,
        "sleeping_bots": [],
        "sleeping_groups": [],
        "frozen_islands": [],
    }))
}

pub fn inactive(_a: &crate::App, _c: &Connection, _kind: Kind) -> rusqlite::Result<Vec<String>> {
    Ok(Vec::new())
}

pub fn sleeping(_a: &crate::App, _c: &Connection) -> rusqlite::Result<Vec<String>> {
    Ok(Vec::new())
}

pub fn create(_a: &crate::App, _c: &Connection, _kind: Kind) -> Result<(), ApiError> {
    Ok(())
}

pub fn execution(
    _a: &crate::App,
    _c: &Connection,
    _bot: &str,
    _room: Option<&str>,
) -> Result<(), ApiError> {
    Ok(())
}

pub fn task(_a: &crate::App, _c: &Connection, _bot: &str, _task: &str) -> Result<(), ApiError> {
    Ok(())
}

pub async fn guard_run(
    _a: &App,
    _bot: &str,
    _id: &str,
    run: impl Future<Output = Result<(), String>>,
) -> Result<(), String> {
    run.await
}

pub fn stop_queued(c: &Connection, task: &str, reason: &str) -> rusqlite::Result<()> {
    let tx = c.unchecked_transaction()?;
    let changed = tx.execute(
        "UPDATE tasks SET status='stopped',updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
         WHERE id=?1 AND status='queued'",
        [task],
    )?;
    if changed == 1 {
        event(&tx, task, "stopped", json!({"message":reason}))?;
    }
    tx.commit()
}

pub fn island(_a: &crate::App, _c: &Connection, _id: &str) -> Result<(), ApiError> {
    Ok(())
}

async fn keep() -> ApiResult {
    Err(conflict(
        "这次套餐到期的保留名单已经确定，或暂时不需要选择。",
    ))
}

pub fn routes() -> Router<App> {
    Router::new().route("/api/entitlements/keep", post(keep))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        crate::init_db(&c).unwrap();
        c.execute_batch(
            "INSERT INTO bots(id,name,provider,project) VALUES('seed','system','codex',''),
                  ('cat','cat','codex',''),('g1','group','room',''),
                  ('g2','group','room',''),('g3','group','room','');
             INSERT INTO app_settings(key,value) VALUES('cat_bot','cat');",
        )
        .unwrap();
        system_bot(&c, "seed").unwrap();
        for n in 1..=12 {
            let id = format!("b{n}");
            c.execute(
                "INSERT INTO bots(id,name,provider,project,created_at)
                 VALUES(?1,?1,'codex','','2026-01-01T00:00:00Z')",
                [&id],
            )
            .unwrap();
        }
        for n in 1..=6 {
            let id = format!("i{n}");
            c.execute(
                "INSERT INTO islands(id,bot_id,name,code,version) VALUES(?1,'seed',?1,'','1')",
                [&id],
            )
            .unwrap();
        }
        c
    }

    #[test]
    fn personal_workbench_has_no_local_quantity_caps() {
        let a = crate::solo_app();
        let c = fixture();
        let free = status(&a, &c).unwrap();
        assert_eq!(free["unlimited"], true);
        assert_eq!(free["can_choose"], false);
        assert_eq!(free["counts"], json!({"bots":12,"groups":3,"islands":6}));
        assert_eq!(free["sleeping_bots"], json!([]));
        assert_eq!(free["sleeping_groups"], json!([]));
        assert_eq!(free["frozen_islands"], json!([]));
        assert!(create(&a, &c, Kind::Bot).is_ok());
        assert!(create(&a, &c, Kind::Group).is_ok());
        assert!(create(&a, &c, Kind::Island).is_ok());
        assert!(execution(&a, &c, "b12", None).is_ok());
        assert!(execution(&a, &c, "b1", Some("g3")).is_ok());
        assert!(island(&a, &c, "i6").is_ok());
        assert!(sleeping(&a, &c).unwrap().is_empty());
        assert!(inactive(&a, &c, Kind::Island).unwrap().is_empty());
    }

    #[test]
    fn oss_quota_lifts_free_tier_limits() {
        let a = crate::solo_app();
        let c = fixture();
        let info = status(&a, &c).unwrap();
        assert_eq!(info["unlimited"], true);
        assert_eq!(info["sleeping_bots"], json!([]));
        assert_eq!(info["sleeping_groups"], json!([]));
        assert_eq!(info["frozen_islands"], json!([]));
        assert!(create(&a, &c, Kind::Bot).is_ok());
        assert!(create(&a, &c, Kind::Group).is_ok());
        assert!(create(&a, &c, Kind::Island).is_ok());
        assert!(execution(&a, &c, "b12", None).is_ok());
    }
}
