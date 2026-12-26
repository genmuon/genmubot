//! The data's format version, kept in SQLite's user_version, and the steps that bring data
//! written by an older release up to this one.
use rusqlite::{ffi, Connection};

/// The first format a public release (1.0.2) wrote. Older data is refused.
const FIRST: i64 = 13;
type Step = fn(&Connection) -> rusqlite::Result<()>;

pub const RETAIN_SENT_ATTACHMENT_TRIGGER: &str = "CREATE TRIGGER IF NOT EXISTS retain_sent_attachment BEFORE DELETE ON attachments WHEN OLD.status='sent' BEGIN SELECT RAISE(ABORT,'Sent attachment cannot be deleted'); END";

// Only cross-task readers need a time index. Per-task readers use events_task_cursor.
// Match the report and card predicates below to their queries. SQLite can reuse the
// parsed JSON for these checks. Never scan a streaming chunk for a finished card.
pub(super) const EVENT_INDEXES: &str = r"
CREATE INDEX IF NOT EXISTS events_kind_created ON events(kind,created_at)
 WHERE kind='failed' OR kind='file_changes' OR kind='delegation_held'
    OR kind IN ('connector_action_started','connector_action_finished')
    OR CASE WHEN kind='output' AND json_valid(data,2) THEN json_type(data,'$.usage') END='object';
CREATE INDEX IF NOT EXISTS events_reply_cards ON events(id) WHERE kind='output'
    AND CASE WHEN json_valid(data,2) THEN json_extract(data,'$.type') END IS NOT 'stream_event'
    AND instr(data,'genmubot-card')>0;
CREATE INDEX IF NOT EXISTS events_run_start ON events(task_id,id)
 WHERE kind='running' OR kind='fallback';";

pub fn table_exists(conn: &Connection, name: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
        [name],
        |r| r.get(0),
    )
}

pub fn trigger_exists(conn: &Connection, name: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='trigger' AND name=?1)",
        [name],
        |r| r.get(0),
    )
}

fn column_exists(conn: &Connection, table: &str, column: &str) -> rusqlite::Result<bool> {
    if !table_exists(conn, table)? {
        return Ok(false);
    }
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        if row.get::<_, String>(1)? == column {
            return Ok(true);
        }
    }
    Ok(false)
}

/// One step per released format change, run once and in order on older data.
/// Keep the shipped format numbers stable. Add changes to existing data at the end, with a test.
/// New tables need no step, since each module creates its own when missing; changed columns,
/// indexes and data do. Steps run before the modules create missing tables, so a step that
/// changes a table added after format 13 starts with that table's CREATE TABLE IF NOT EXISTS
/// as it was then.
const STEPS: &[Step] = &[
    // 14: find each Bot's queued tasks in order and its forgotten turns by Bot.
    |c| {
        if column_exists(c, "tasks", "bot_id")?
            && column_exists(c, "tasks", "created_at")?
            && column_exists(c, "tasks", "status")?
        {
            c.execute_batch(
                "CREATE INDEX IF NOT EXISTS tasks_queued ON tasks(bot_id,created_at) WHERE status='queued';",
            )?;
        }
        c.execute_batch(
            "CREATE TABLE IF NOT EXISTS forgotten_turns(task_id TEXT PRIMARY KEY REFERENCES tasks(id),bot_id TEXT NOT NULL);
             CREATE INDEX IF NOT EXISTS forgotten_by_bot ON forgotten_turns(bot_id);",
        )
    },
    // 15: look up Bot files by file or Bot and active runs by node.
    |c| {
        if table_exists(c, "events")? {
            c.execute_batch(
                "CREATE INDEX IF NOT EXISTS idx_events_bot_file_id ON events(json_extract(data,'$.file.id')) WHERE kind='bot_file';
                 CREATE INDEX IF NOT EXISTS idx_events_bot_file_bot ON events(json_extract(data,'$.file.bot_id')) WHERE kind='bot_file';",
            )?;
        }
        if table_exists(c, "runs")? {
            c.execute_batch("CREATE INDEX IF NOT EXISTS idx_runs_node ON runs(node);")?;
        }
        Ok(())
    },
    // 16: find recent interactive replies without reading every chat payload.
    |c| {
        if column_exists(c, "events", "id")? {
            c.execute_batch(
                "CREATE INDEX IF NOT EXISTS events_reply_cards ON events(id) WHERE kind='output' AND instr(data,'genmubot-card')>0;",
            )?;
        }
        Ok(())
    },
    // 17: retain the owner's pause when the marketplace stops guarding scheduled runs.
    |c| {
        if column_exists(c, "market_bots", "paused")? && table_exists(c, "routines")? {
            c.execute(
                "UPDATE routines SET enabled=0 WHERE enabled=1
                 AND bot_id IN (SELECT bot_id FROM market_bots WHERE paused=1)",
                [],
            )?;
        }
        Ok(())
    },
    // 18: keep deltas out of the reporting index. Rebuild only the derived
    // FTS table for the new tokenizer and tail marker, in the usual batches.
    |c| {
        if column_exists(c, "events", "created_at")? {
            c.execute_batch(
                "DROP INDEX IF EXISTS events_kind_created;
                 DROP INDEX IF EXISTS events_reply_cards;",
            )?;
            c.execute_batch(EVENT_INDEXES)?;
        }
        if table_exists(c, "chat_search_fts")? {
            c.execute_batch("DROP TABLE chat_search_fts;")?;
            crate::search::init(c)?;
        }
        if column_exists(c, "chat_search_state", "last_entry_id")? {
            c.execute("UPDATE chat_search_state SET last_entry_id=0", [])?;
        }
        Ok(())
    },
];
pub const CURRENT: i64 = FIRST + STEPS.len() as i64;

fn refuse(message: String) -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(ffi::Error::new(ffi::SQLITE_SCHEMA), Some(message))
}

/// The version of existing data, or none for a new database.
fn version(c: &Connection) -> rusqlite::Result<Option<i64>> {
    if !table_exists(c, "bots")? {
        return Ok(None);
    }
    c.query_row("PRAGMA user_version", [], |r| r.get(0))
        .map(Some)
}

fn check_with(c: &Connection, latest: i64) -> rusqlite::Result<Option<i64>> {
    let version = version(c)?;
    match version {
        Some(v) if v < FIRST => Err(refuse("Unsupported database schema. This build requires a new, empty data directory. Existing bots, tasks and widgets are not migrated or deleted; the old directory stays unchanged and is not available in the new workspace.".into())),
        Some(v) if v > latest => Err(refuse(format!(
            "This data was written by a newer Genmubot (data version {v}, this program reads up to {latest}). Install the newer version, or restore a copy from ~/.genmubot/backups."
        ))),
        _ => Ok(version),
    }
}

/// Read-only: whether this build can open the data, upgrading it if needed. Run it before any
/// initialization or profile changes, including opening credentials.
pub fn check(c: &Connection) -> rusqlite::Result<()> {
    check_with(c, CURRENT).map(drop)
}

/// Brings older data up to `CURRENT` in one transaction, after `before` (the backup) succeeds.
/// A failed backup or step leaves the data as it was.
pub fn upgrade(
    c: &Connection,
    before: impl FnOnce(i64) -> Result<(), String>,
) -> rusqlite::Result<()> {
    upgrade_with(c, STEPS, before)
}

fn upgrade_with(
    c: &Connection,
    steps: &[Step],
    before: impl FnOnce(i64) -> Result<(), String>,
) -> rusqlite::Result<()> {
    let latest = FIRST + steps.len() as i64;
    let Some(version) = check_with(c, latest)? else {
        return Ok(());
    };
    if version == latest {
        return Ok(());
    }
    before(version).map_err(|e| {
        refuse(format!(
            "Could not back up the data before upgrading it: {e}"
        ))
    })?;
    let tx = c.unchecked_transaction()?;
    for step in &steps[(version - FIRST) as usize..] {
        step(&tx)?;
    }
    tx.pragma_update(None, "user_version", latest)?;
    tx.commit()
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEPS: &[Step] = &[
        |c| c.execute_batch("ALTER TABLE bots ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;"),
        |c| c.execute_batch("UPDATE bots SET pinned=1 WHERE name='keep';"),
    ];

    fn old() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE bots(name TEXT); INSERT INTO bots VALUES('keep');")
            .unwrap();
        c.pragma_update(None, "user_version", FIRST).unwrap();
        c
    }

    fn version(c: &Connection) -> i64 {
        c.query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn old_data_is_backed_up_then_upgraded_in_order() {
        let c = old();
        let mut backed_up = None;
        upgrade_with(&c, STEPS, |v| {
            backed_up = Some(v);
            Ok(())
        })
        .unwrap();
        assert_eq!(backed_up, Some(FIRST));
        assert_eq!(version(&c), FIRST + 2);
        let pinned: i64 = c
            .query_row("SELECT pinned FROM bots", [], |r| r.get(0))
            .unwrap();
        assert_eq!(pinned, 1);
        // Already current: nothing runs and nothing is backed up.
        upgrade_with(&c, STEPS, |_| panic!("no backup needed")).unwrap();
        // Half way: only the missing step runs.
        let c = old();
        STEPS[0](&c).unwrap();
        c.pragma_update(None, "user_version", FIRST + 1).unwrap();
        upgrade_with(&c, STEPS, |v| {
            assert_eq!(v, FIRST + 1);
            Ok(())
        })
        .unwrap();
        assert_eq!(version(&c), FIRST + 2);
        // A new database has nothing to upgrade.
        let c = Connection::open_in_memory().unwrap();
        upgrade_with(&c, STEPS, |_| panic!("no backup needed")).unwrap();
    }

    #[test]
    fn format_14_indexes_queued_and_forgotten_turns_on_creation_and_upgrade() {
        let c = Connection::open_in_memory().unwrap();
        crate::init_db(&c).unwrap();
        c.execute_batch(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','Bot','codex','.');
             INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES
                ('q','b','next','queued','one'),('f','b','past','done','two');
             INSERT INTO forgotten_turns(task_id,bot_id) VALUES('f','b');",
        )
        .unwrap();
        let check_indexes = || {
            for (query, expected) in [
                ("SELECT id FROM tasks INDEXED BY tasks_queued
                  WHERE bot_id='b' AND status='queued' ORDER BY created_at", "q"),
                ("SELECT task_id FROM forgotten_turns INDEXED BY forgotten_by_bot WHERE bot_id='b'", "f"),
            ] {
                let found: String = c.query_row(query, [], |r| r.get(0)).unwrap();
                assert_eq!(found, expected);
            }
        };
        check_indexes();
        c.execute_batch(
            "DROP INDEX tasks_queued; DROP INDEX forgotten_by_bot; PRAGMA user_version=13;",
        )
        .unwrap();
        let mut backup = None;
        upgrade(&c, |from| {
            backup = Some(from);
            Ok(())
        })
        .unwrap();
        check_indexes();
        assert_eq!(backup, Some(13));
        assert_eq!(version(&c), CURRENT);
        upgrade(&c, |_| panic!("already upgraded")).unwrap();
    }

    #[test]
    fn format_14_allows_older_databases_missing_workbench_tables() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE bots(id TEXT PRIMARY KEY); PRAGMA user_version=13;")
            .unwrap();
        upgrade(&c, |_| Ok(())).unwrap();
        assert_eq!(version(&c), CURRENT);
    }

    #[test]
    fn format_15_indexes_existing_files_and_runs_only_after_backup() {
        for (events, runs) in [(true, true), (true, false), (false, true), (false, false)] {
            let c = old();
            c.pragma_update(None, "user_version", 14).unwrap();
            if events {
                c.execute_batch(
                    r#"CREATE TABLE events(kind TEXT, data TEXT);
                       INSERT INTO events VALUES('bot_file','{"file":{"id":"f","bot_id":"b"}}');"#,
                )
                .unwrap();
            }
            if runs {
                c.execute_batch("CREATE TABLE runs(node TEXT); INSERT INTO runs VALUES('server');")
                    .unwrap();
            }
            assert!(upgrade(&c, |_| Err("disk full".into())).is_err());
            let count = |sql| c.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap();
            assert_eq!(
                count("SELECT count(*) FROM sqlite_schema WHERE type='index'"),
                0
            );
            assert_eq!(version(&c), 14);
            let mut backup = None;
            upgrade(&c, |from| {
                backup = Some(from);
                Ok(())
            })
            .unwrap();
            assert_eq!(backup, Some(14));
            assert_eq!(version(&c), CURRENT);
            assert_eq!(table_exists(&c, "events").unwrap(), events);
            assert_eq!(table_exists(&c, "runs").unwrap(), runs);
            if events {
                for sql in [
                    "SELECT count(*) FROM events INDEXED BY idx_events_bot_file_id WHERE kind='bot_file' AND json_extract(data,'$.file.id')='f'",
                    "SELECT count(*) FROM events INDEXED BY idx_events_bot_file_bot WHERE kind='bot_file' AND json_extract(data,'$.file.bot_id')='b'",
                ] {
                    assert_eq!(count(sql), 1);
                }
            }
            if runs {
                assert_eq!(
                    count("SELECT count(*) FROM runs INDEXED BY idx_runs_node WHERE node='server'"),
                    1
                );
            }
            upgrade(&c, |_| panic!("already upgraded")).unwrap();
        }
    }

    #[test]
    fn usage_looks_up_results_and_starts_without_indexing_each_delta() {
        let c = Connection::open_in_memory().unwrap();
        crate::init_db(&c).unwrap();
        c.execute_batch(
            r#"INSERT INTO bots(id,name,provider,project) VALUES('b','Bot','codex','.');
               INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','p','completed','t');
               INSERT INTO events(task_id,kind,data) VALUES
                ('t','running','{}'),('t','output','{"type":"stream_event"}'),
                ('t','fallback','{}'),('t','output','{"usage":{}}'),
                ('t','output','{"\u0075sage":{}}'),('t','failed','{}'),
                ('t','output','{"type":"stream_event","text":"usage genmubot-card"}'),
                ('t','output','{"type":"assistant","text":"genmubot-card"}'),
                ('t','output','{"usage":');"#,
        ).unwrap();
        let check = || {
            let ids = |index, filter| {
                let query =
                    format!("SELECT id FROM events INDEXED BY {index} WHERE {filter} ORDER BY id");
                c.prepare(&query)
                    .unwrap()
                    .query_map([], |row| row.get::<_, i64>(0))
                    .unwrap()
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .unwrap()
            };
            assert_eq!(
                ids(
                    "events_run_start",
                    "task_id='t' AND (kind='running' OR kind='fallback')"
                ),
                [1, 3]
            );
            assert_eq!(
                ids(
                    "events_kind_created",
                    "kind='output' AND CASE WHEN kind='output' AND json_valid(data,2)
                        THEN json_type(data,'$.usage') END='object'"
                ),
                [4, 5]
            );
            assert_eq!(ids("events_kind_created", "kind='failed'"), [6]);
            assert_eq!(
                ids(
                    "events_reply_cards",
                    "kind='output' AND CASE WHEN json_valid(data,2) THEN
                        json_extract(data,'$.type') END IS NOT 'stream_event'
                        AND instr(data,'genmubot-card')>0",
                ),
                [8]
            );
            assert!(c
                .prepare(
                    "SELECT id FROM events INDEXED BY events_reply_cards
                          WHERE kind='output' AND instr(data,'genmubot-card')>0"
                )
                .is_err());
            assert!(ids(
                "events_kind_created",
                "kind IN ('connector_action_started','connector_action_finished')"
            )
            .is_empty());
            assert!(c
                .prepare("SELECT id FROM events INDEXED BY events_kind_created WHERE kind='output'")
                .is_err());
        };
        check();
        c.execute_batch(
            "DROP INDEX events_run_start; DROP INDEX events_kind_created; DROP INDEX events_reply_cards;
                CREATE INDEX events_reply_cards ON events(id) WHERE kind='output' AND instr(data,'genmubot-card')>0;
                CREATE INDEX events_kind_created ON events(kind,created_at);
                PRAGMA user_version=17;",
        )
        .unwrap();
        upgrade(&c, |_| Ok(())).unwrap();
        check();
    }

    #[test]
    fn format_16_finds_existing_reply_cards_only_after_backup() {
        let c = old();
        c.execute_batch(
            "PRAGMA user_version=15;
             CREATE TABLE events(id INTEGER PRIMARY KEY, kind TEXT, data TEXT);
             INSERT INTO events VALUES (1,'input','genmubot-card'),(2,'output','plain'),(3,'output','~~~genmubot-card');",
        ).unwrap();
        let sql = "SELECT id FROM events INDEXED BY events_reply_cards WHERE kind='output' AND instr(data,'genmubot-card')>0";
        assert!(upgrade(&c, |_| Err("no backup".into())).is_err());
        assert!(c.prepare(sql).is_err());
        upgrade(&c, |from| {
            assert_eq!(from, 15);
            Ok(())
        })
        .unwrap();
        assert_eq!(version(&c), CURRENT);
        let ids = c
            .prepare(sql)
            .unwrap()
            .query_map([], |row| row.get::<_, i64>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(ids, [3]);
    }

    #[test]
    fn format_17_keeps_paused_bots_routines_off_until_reenabled() {
        for market in [true, false] {
            let c = old();
            c.execute_batch(
                "PRAGMA user_version=16;
                 CREATE TABLE routines(id INTEGER PRIMARY KEY, bot_id TEXT, enabled INTEGER);
                 INSERT INTO routines VALUES
                    (1,'paused',1),(2,'paused',0),(3,'resumed',1),(4,'local',1);",
            )
            .unwrap();
            if market {
                c.execute_batch(
                    "CREATE TABLE market_bots(bot_id TEXT PRIMARY KEY, paused INTEGER);
                     INSERT INTO market_bots VALUES ('paused',1),('resumed',0);",
                )
                .unwrap();
            }
            let flags = || {
                c.prepare("SELECT enabled FROM routines ORDER BY id")
                    .unwrap()
                    .query_map([], |r| r.get::<_, bool>(0))
                    .unwrap()
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .unwrap()
            };
            let original = [true, false, true, true];
            upgrade(&c, |from| {
                assert_eq!(from, 16);
                assert_eq!(flags(), original);
                Ok(())
            })
            .unwrap();
            assert_eq!(flags(), [!market, false, true, true]);
            assert_eq!(version(&c), CURRENT);
            assert_eq!(table_exists(&c, "market_bots").unwrap(), market);
            c.execute("UPDATE routines SET enabled=1 WHERE id=1", [])
                .unwrap();
            upgrade(&c, |_| panic!("already upgraded")).unwrap();
            assert_eq!(flags(), original);
        }
    }

    #[test]
    fn format_17_skips_missing_routines_and_requires_a_backup() {
        let c = old();
        c.execute_batch(
            "PRAGMA user_version=16;
             CREATE TABLE market_bots(bot_id TEXT PRIMARY KEY, paused INTEGER);",
        )
        .unwrap();
        assert!(upgrade(&c, |_| Err("no backup".into())).is_err());
        assert_eq!(version(&c), 16);
        upgrade(&c, |_| Ok(())).unwrap();
        assert_eq!(version(&c), CURRENT);
        assert!(!table_exists(&c, "routines").unwrap());
    }

    #[test]
    fn test_newer_failed_backups_and_failed_steps_leave_the_data_alone() {
        for v in [0, FIRST - 1, FIRST + 3] {
            let c = old();
            c.pragma_update(None, "user_version", v).unwrap();
            upgrade_with(&c, STEPS, |_| panic!("refused before backing up")).unwrap_err();
            assert_eq!(version(&c), v);
        }
        let c = old();
        c.pragma_update(None, "user_version", FIRST + 3).unwrap();
        let e = check_with(&c, FIRST + 2).unwrap_err().to_string();
        assert!(e.contains("newer Genmubot"), "{e}");

        let c = old();
        let e = upgrade_with(&c, STEPS, |_| Err("disk full".into()))
            .unwrap_err()
            .to_string();
        assert!(e.contains("disk full"), "{e}");
        assert_eq!(version(&c), FIRST);

        let c = old();
        upgrade_with(
            &c,
            &[STEPS[0], |c| c.execute_batch("THIS IS NOT SQL")],
            |_| Ok(()),
        )
        .unwrap_err();
        assert_eq!(version(&c), FIRST);
        assert!(c.prepare("SELECT pinned FROM bots").is_err());
    }
}
