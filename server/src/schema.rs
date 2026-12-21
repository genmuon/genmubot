//! The data's format version, kept in SQLite's user_version, and the steps that bring data
//! written by an older release up to this one.
use rusqlite::{ffi, Connection};

/// The first format real users have. Older formats only ever held test data and are refused.
const FIRST: i64 = 3;
type Step = fn(&Connection) -> rusqlite::Result<()>;

pub const RETAIN_SENT_ATTACHMENT_TRIGGER: &str = "CREATE TRIGGER IF NOT EXISTS retain_sent_attachment BEFORE DELETE ON attachments WHEN OLD.status='sent' BEGIN SELECT RAISE(ABORT,'Sent attachment cannot be deleted'); END";

pub fn table_exists(conn: &Connection, name: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
        [name],
        |r| r.get(0),
    )
}

pub fn table_exists_in(conn: &Connection, schema: &str, name: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        &format!(
            "SELECT EXISTS(SELECT 1 FROM {schema}.sqlite_schema WHERE type='table' AND name=?1)"
        ),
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
/// changes a table added after format 3 starts with that table's CREATE TABLE IF NOT EXISTS
/// as it was then.
const STEPS: &[Step] = &[
    // 4: who wrote each message in the team Bots' workbench.
    |c| {
        c.execute_batch("ALTER TABLE bot_messages ADD COLUMN author TEXT; ALTER TABLE bot_messages ADD COLUMN author_name TEXT;")
    },
    // 5: pairing is gone (a GenmuID sign-in is the only gate): its device list, code and switch.
    |c| {
        c.execute_batch(
            "DROP TABLE IF EXISTS paired_devices;
     CREATE TABLE IF NOT EXISTS app_settings(key TEXT PRIMARY KEY,value TEXT NOT NULL);
     DELETE FROM app_settings WHERE key IN ('pairing_code','devices_open');",
        )
    },
    // 6: reserved for the retired shared-copy chat cursor.
    |_| Ok(()),
    // 7: a run's chat entries are found and deleted by its task.
    |c| {
        c.execute_batch("CREATE TABLE IF NOT EXISTS bot_chat_entries(id INTEGER PRIMARY KEY AUTOINCREMENT,bot_id TEXT NOT NULL REFERENCES bots(id),task_id TEXT NOT NULL REFERENCES tasks(id),source_key TEXT NOT NULL UNIQUE,kind TEXT NOT NULL,content TEXT,event_id INTEGER UNIQUE REFERENCES events(id),created_at TEXT NOT NULL);
     CREATE INDEX IF NOT EXISTS bot_chat_task ON bot_chat_entries(task_id);")
    },
    // 8: a robot avatar in glass or felt.
    |c| {
        c.execute_batch("CREATE TABLE IF NOT EXISTS bot_metadata(bot_id TEXT PRIMARY KEY REFERENCES bots(id),avatar_shape TEXT NOT NULL DEFAULT 'shape_05',pinned INTEGER NOT NULL DEFAULT 0,group_id TEXT REFERENCES bot_groups(id),unread INTEGER NOT NULL DEFAULT 0,hidden INTEGER NOT NULL DEFAULT 0,avatar_emoji TEXT,access TEXT,connectors TEXT,deleted_at TEXT,avatar_angle INTEGER NOT NULL DEFAULT -20,avatar_body TEXT NOT NULL DEFAULT '',avatar_face TEXT NOT NULL DEFAULT '',computer_use INTEGER NOT NULL DEFAULT 0,is_main INTEGER NOT NULL DEFAULT 0,model TEXT,effort TEXT,speed TEXT,vendor TEXT,daily_tokens INTEGER);
     ALTER TABLE bot_metadata ADD COLUMN avatar_material TEXT NOT NULL DEFAULT '';")
    },
    // 9: was a team-only archive of old chats; team data now moves by hand.
    |_| Ok(()),
    // 10: each Bot can be denied use of widgets.
    |c| {
        c.execute_batch(
            "ALTER TABLE bot_metadata ADD COLUMN widgets_enabled INTEGER NOT NULL DEFAULT 1;",
        )
    },
    // 11: Telegram's links move in with Slack's and Discord's (channels.rs). `seen` is the last
    // update taken, one before the offset Telegram was asked for; none was taken at offset 0.
    |c| {
        c.execute_batch("CREATE TABLE IF NOT EXISTS channel_links(bot_id TEXT NOT NULL REFERENCES bots(id),kind TEXT NOT NULL,id TEXT NOT NULL,account TEXT NOT NULL,name TEXT NOT NULL,open TEXT,code TEXT,chat TEXT,seen TEXT,event_cursor INTEGER NOT NULL DEFAULT 0,error TEXT,PRIMARY KEY(bot_id,kind),UNIQUE(kind,account));
     ALTER TABLE channel_links ADD COLUMN look TEXT;
     CREATE TABLE IF NOT EXISTS telegram_links(bot_id TEXT PRIMARY KEY REFERENCES bots(id),id TEXT NOT NULL,username TEXT NOT NULL UNIQUE,code TEXT,chat_id INTEGER,update_offset INTEGER NOT NULL DEFAULT 0,event_cursor INTEGER NOT NULL DEFAULT 0,error TEXT,look TEXT);
     INSERT INTO channel_links(bot_id,kind,id,account,name,code,chat,seen,event_cursor,error,look)
     SELECT bot_id,'telegram',id,username,username,code,CAST(chat_id AS TEXT),CASE WHEN update_offset>0 THEN CAST(update_offset-1 AS TEXT) END,event_cursor,error,look FROM telegram_links;
     DROP TABLE telegram_links;")
    },
    // 12: the start-work → review step is gone, and what it kept with it. Its reviewer turns read
    // untrusted GitHub content in a read-only run, and their results came back as
    // `origin='review'` turns: both are forgotten first, so an ordinary turn neither resumes nor
    // hands off from them.
    |c| {
        if table_exists(c, "tasks")? {
            c.execute_batch(
                "CREATE TABLE IF NOT EXISTS forgotten_turns(task_id TEXT PRIMARY KEY REFERENCES tasks(id),bot_id TEXT NOT NULL);",
            )?;
            if table_exists(c, "bot_review_flows")? {
                c.execute(
                    "INSERT OR IGNORE INTO forgotten_turns(task_id,bot_id)
                     SELECT t.id,t.bot_id FROM bot_review_flows f JOIN tasks t ON t.id=f.reviewer_task",
                    [],
                )?;
            }
            if table_exists(c, "bot_messages")? {
                c.execute(
                    "INSERT OR IGNORE INTO forgotten_turns(task_id,bot_id)
                     SELECT t.id,t.bot_id FROM bot_messages m JOIN tasks t ON t.id=m.task_id
                     WHERE m.origin='review'",
                    [],
                )?;
            }
        }
        c.execute_batch(
            "DROP TABLE IF EXISTS bot_review_development_runs; DROP TABLE IF EXISTS bot_review_flows;",
        )
    },
    // 13: Google AI Studio moves from legacy OpenCode to the built-in native Gemini runtime.
    // Migrate existing opencode + vendor='google' bots, thread overrides, vendor rows, and
    // preferred choices to provider='gemini' and strip any leading `google/` model prefix.
    |c| {
        if column_exists(c, "model_vendors", "engine")? {
            c.execute(
                "UPDATE model_vendors SET engine='gemini' WHERE id='google' AND engine='opencode'",
                [],
            )?;
        }
        if column_exists(c, "bots", "provider")?
            && column_exists(c, "bot_metadata", "vendor")?
            && column_exists(c, "bot_metadata", "model")?
        {
            if table_exists(c, "bot_execution_versions")? {
                c.execute(
                    "INSERT INTO bot_execution_versions(bot_id,generation)
                     SELECT b.id,1 FROM bots b JOIN bot_metadata m ON m.bot_id=b.id
                     WHERE b.provider='opencode' AND m.vendor='google'
                     ON CONFLICT(bot_id) DO UPDATE SET generation=generation+1",
                    [],
                )?;
            }
            c.execute(
                "UPDATE bots SET provider='gemini'
                 WHERE provider='opencode'
                   AND id IN (SELECT bot_id FROM bot_metadata WHERE vendor='google')",
                [],
            )?;
            c.execute(
                "UPDATE bot_metadata SET model=substr(model,8)
                 WHERE vendor='google' AND model LIKE 'google/%'",
                [],
            )?;
        }
        if column_exists(c, "thread_models", "provider")?
            && column_exists(c, "thread_models", "vendor")?
            && column_exists(c, "thread_models", "model")?
        {
            c.execute(
                "UPDATE thread_models
                 SET provider='gemini',
                     model=CASE WHEN model LIKE 'google/%' THEN substr(model,8) ELSE model END
                 WHERE vendor='google' AND provider='opencode'",
                [],
            )?;
            c.execute(
                "UPDATE thread_models SET model=substr(model,8)
                 WHERE vendor='google' AND model LIKE 'google/%'",
                [],
            )?;
        }
        if column_exists(c, "bot_fallbacks", "vendor")?
            && column_exists(c, "bot_fallbacks", "provider")?
        {
            if column_exists(c, "bot_fallbacks", "model")? {
                c.execute(
                    "UPDATE bot_fallbacks
                     SET provider='gemini',
                         model=CASE WHEN model LIKE 'google/%' THEN substr(model,8) ELSE model END
                     WHERE vendor='google' AND provider='opencode'",
                    [],
                )?;
            } else {
                c.execute(
                    "UPDATE bot_fallbacks SET provider='gemini'
                     WHERE vendor='google' AND provider='opencode'",
                    [],
                )?;
            }
        }
        if column_exists(c, "provider_choices", "preferred")? {
            c.execute(
                "UPDATE provider_choices SET preferred=substr(preferred,8)
                 WHERE id='google' AND preferred LIKE 'google/%'",
                [],
            )?;
        }
        Ok(())
    },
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
    fn format_5_drops_what_pairing_kept_and_nothing_else() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE bots(id TEXT PRIMARY KEY); CREATE TABLE bot_messages(id TEXT,author TEXT,author_name TEXT);
             CREATE TABLE paired_devices(key TEXT PRIMARY KEY,name TEXT NOT NULL,paired_at INTEGER NOT NULL);
             INSERT INTO paired_devices VALUES('phone','iPhone',1);
             CREATE TABLE app_settings(key TEXT PRIMARY KEY,value TEXT NOT NULL);
             INSERT INTO app_settings VALUES('pairing_code','{}'),('devices_open','1'),('keep_awake','1');",
        )
        .unwrap();
        c.pragma_update(None, "user_version", 4).unwrap();
        upgrade(&c, |_| Ok(())).unwrap();
        assert_eq!(version(&c), CURRENT);
        let tables: i64 = c
            .query_row(
                "SELECT count(*) FROM sqlite_schema WHERE name='paired_devices'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tables, 0);
        let kept: Vec<String> = c
            .prepare("SELECT key FROM app_settings")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(kept, ["keep_awake"]);
    }

    #[test]
    fn format_8_draws_every_existing_robot_plain() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE bots(id TEXT PRIMARY KEY);
             CREATE TABLE bot_metadata(bot_id TEXT PRIMARY KEY,avatar_face TEXT NOT NULL DEFAULT '');
             INSERT INTO bot_metadata(bot_id) VALUES('b');",
        )
        .unwrap();
        c.pragma_update(None, "user_version", 7).unwrap();
        upgrade(&c, |from| {
            assert_eq!(from, 7);
            Ok(())
        })
        .unwrap();
        let material: String = c
            .query_row("SELECT avatar_material FROM bot_metadata", [], |r| r.get(0))
            .unwrap();
        assert_eq!(material, "");
    }

    #[test]
    fn format_10_preserves_existing_bots_and_their_widget_access() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE bots(id TEXT PRIMARY KEY);
             CREATE TABLE bot_metadata(bot_id TEXT PRIMARY KEY, connectors TEXT);
             INSERT INTO bot_metadata VALUES('b','[]');",
        )
        .unwrap();
        c.pragma_update(None, "user_version", 9).unwrap();
        upgrade(&c, |from| {
            assert_eq!(from, 9);
            Ok(())
        })
        .unwrap();
        assert!(crate::bot_config::widgets_enabled(&c, "b"));
        assert_eq!(
            c.query_row(
                "SELECT connectors FROM bot_metadata WHERE bot_id='b'",
                [],
                |r| { r.get::<_, String>(0) }
            )
            .unwrap(),
            "[]"
        );
    }

    #[test]
    fn format_4_keeps_each_message_s_author_after_a_backup() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE bots(id TEXT PRIMARY KEY); CREATE TABLE bot_messages(id TEXT);",
        )
        .unwrap();
        c.pragma_update(None, "user_version", FIRST).unwrap();
        let mut backed_up = false;
        upgrade(&c, |_| {
            backed_up = true;
            Ok(())
        })
        .unwrap();
        assert!(backed_up);
        assert_eq!(version(&c), CURRENT);
        c.execute(
            "INSERT INTO bot_messages(id,author,author_name) VALUES('m','tanaka','田中')",
            [],
        )
        .unwrap();
    }

    #[test]
    fn format_7_indexes_chat_entries_by_task() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE bots(id TEXT PRIMARY KEY);
             CREATE TABLE app_settings(key TEXT PRIMARY KEY,value TEXT NOT NULL);",
        )
        .unwrap();
        c.pragma_update(None, "user_version", 6).unwrap();
        upgrade(&c, |from| {
            assert_eq!(from, 6);
            Ok(())
        })
        .unwrap();
        assert_eq!(version(&c), CURRENT);
        let plan: String = c
            .query_row(
                "EXPLAIN QUERY PLAN SELECT id FROM bot_chat_entries WHERE task_id='t'",
                [],
                |r| r.get(3),
            )
            .unwrap();
        assert!(plan.contains("bot_chat_task"), "{plan}");
    }

    #[test]
    fn format_12_drops_the_review_flows() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE bots(id TEXT PRIMARY KEY);
             CREATE TABLE bot_review_flows(id TEXT PRIMARY KEY);
             CREATE TABLE bot_review_development_runs(task_id TEXT PRIMARY KEY,flow_id TEXT);",
        )
        .unwrap();
        c.pragma_update(None, "user_version", 11).unwrap();
        upgrade(&c, |_| Ok(())).unwrap();
        assert_eq!(version(&c), CURRENT);
        let left: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM sqlite_schema WHERE name LIKE 'bot_review%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(left, 0);
    }

    /// A reviewer turn read untrusted GitHub content read-only: an ordinary turn must not resume
    /// it once the flow that kept it apart is gone, nor the review result it sent back.
    #[test]
    fn format_12_forgets_the_reviewer_turns_and_their_results() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE bots(id TEXT PRIMARY KEY);
             CREATE TABLE tasks(id TEXT PRIMARY KEY,bot_id TEXT);
             CREATE TABLE bot_messages(task_id TEXT,origin TEXT);
             CREATE TABLE bot_review_flows(id TEXT PRIMARY KEY,reviewer_task TEXT);
             INSERT INTO tasks VALUES('reviewer','b'),('result','a'),('chat','a');
             INSERT INTO bot_messages VALUES('reviewer','user'),('result','review'),('chat','user');
             INSERT INTO bot_review_flows VALUES('f','reviewer'),('g',NULL);",
        )
        .unwrap();
        c.pragma_update(None, "user_version", 11).unwrap();
        upgrade(&c, |_| Ok(())).unwrap();
        let forgotten: Vec<(String, String)> = c
            .prepare("SELECT task_id,bot_id FROM forgotten_turns ORDER BY task_id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            forgotten,
            [
                ("result".into(), "a".into()),
                ("reviewer".into(), "b".into())
            ]
        );
    }

    #[test]
    fn format_13_migrates_legacy_opencode_google_bots_and_threads() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE bots(id TEXT PRIMARY KEY,name TEXT NOT NULL,provider TEXT NOT NULL,project TEXT NOT NULL);
             CREATE TABLE bot_metadata(bot_id TEXT PRIMARY KEY REFERENCES bots(id),vendor TEXT,model TEXT);
             CREATE TABLE bot_execution_versions(bot_id TEXT PRIMARY KEY REFERENCES bots(id),generation INTEGER NOT NULL);
             CREATE TABLE thread_models(thread_id TEXT PRIMARY KEY,provider TEXT NOT NULL,vendor TEXT,model TEXT);
             CREATE TABLE model_vendors(id TEXT PRIMARY KEY,name TEXT NOT NULL,engine TEXT NOT NULL,base_url TEXT NOT NULL,models TEXT NOT NULL);
             CREATE TABLE provider_choices(id TEXT PRIMARY KEY,preferred TEXT);
             INSERT INTO model_vendors VALUES('google','Google','opencode','https://generativelanguage.googleapis.com/v1beta','[]');
             INSERT INTO bots VALUES('g-bot','Gemini Bot','opencode','/tmp/g'),('o-bot','OpenCode Bot','opencode','/tmp/o');
             INSERT INTO bot_metadata VALUES('g-bot','google','google/gemini-2.5-pro'),('o-bot',NULL,'deepseek-free');
             INSERT INTO thread_models VALUES('t1','opencode','google','google/gemini-2.5-flash'),('t2','opencode',NULL,'deepseek-free');
             INSERT INTO provider_choices VALUES('google','google/gemini-2.5-pro');",
        )
        .unwrap();
        c.pragma_update(None, "user_version", 12).unwrap();
        upgrade(&c, |from| {
            assert_eq!(from, 12);
            Ok(())
        })
        .unwrap();
        assert_eq!(version(&c), CURRENT);

        let g_provider: String = c
            .query_row("SELECT provider FROM bots WHERE id='g-bot'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(g_provider, "gemini");
        let g_model: String = c
            .query_row(
                "SELECT model FROM bot_metadata WHERE bot_id='g-bot'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(g_model, "gemini-2.5-pro");
        let g_gen: i64 = c
            .query_row(
                "SELECT generation FROM bot_execution_versions WHERE bot_id='g-bot'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(g_gen, 1);

        // Non-Google OpenCode bots stay untouched.
        let o_provider: String = c
            .query_row("SELECT provider FROM bots WHERE id='o-bot'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(o_provider, "opencode");
        let o_model: String = c
            .query_row(
                "SELECT model FROM bot_metadata WHERE bot_id='o-bot'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(o_model, "deepseek-free");

        let (t1_provider, t1_model): (String, String) = c
            .query_row(
                "SELECT provider,model FROM thread_models WHERE thread_id='t1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(t1_provider, "gemini");
        assert_eq!(t1_model, "gemini-2.5-flash");

        let (t2_provider, t2_model): (String, String) = c
            .query_row(
                "SELECT provider,model FROM thread_models WHERE thread_id='t2'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(t2_provider, "opencode");
        assert_eq!(t2_model, "deepseek-free");

        let vendor_engine: String = c
            .query_row(
                "SELECT engine FROM model_vendors WHERE id='google'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(vendor_engine, "gemini");
        let preferred: String = c
            .query_row(
                "SELECT preferred FROM provider_choices WHERE id='google'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(preferred, "gemini-2.5-pro");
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
        c.execute_batch("CREATE TABLE bots(id TEXT PRIMARY KEY); PRAGMA user_version=11;")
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
