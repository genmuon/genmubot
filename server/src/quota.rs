//! Local workbench entitlement cache for Supporter / appearance unlocks.
//! Personal workbenches have no local Bot, group, or widget quantity caps.
use super::*;
use rusqlite::OptionalExtension;

/// The appearance plan (Supporter), listed among the looks an account keeps.
pub const APPEARANCE: &str = "plan:appearance";

pub fn init(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS workbench_quota (
             id INTEGER PRIMARY KEY CHECK(id=1), owner TEXT, expires_at INTEGER NOT NULL DEFAULT 0,
             paid_owner TEXT, kept TEXT, grant_periods TEXT
         );
         INSERT OR IGNORE INTO workbench_quota(id) VALUES(1);
         CREATE TABLE IF NOT EXISTS workbench_items (owner TEXT PRIMARY KEY, items TEXT NOT NULL);",
    )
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

pub fn status(_a: &crate::App, c: &Connection) -> rusqlite::Result<Value> {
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
    Ok(json!({"unlimited": true, "items": items}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_follow_the_signed_in_owner_only() {
        let a = crate::solo_app();
        let c = Connection::open_in_memory().unwrap();
        init(&c).unwrap();
        owned(&c, "first", &[json!(APPEARANCE)]).unwrap();
        for (id, expected) in [
            (Some("first"), json!([APPEARANCE])),
            (Some("second"), json!([])),
            (None, json!([])),
        ] {
            owner(&c, id).unwrap();
            assert_eq!(status(&a, &c).unwrap()["items"], expected);
        }
    }
}
