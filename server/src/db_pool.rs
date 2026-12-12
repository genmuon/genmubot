//! Lightweight bounded pool of read-only SQLite connections for WAL-mode databases.
//!
//! File-backed `App` databases run in WAL mode (`PRAGMA journal_mode=WAL`), which allows
//! readers to execute concurrently with an active writer without contending on the single
//! writer `Mutex<Connection>`. In-memory databases (used in unit tests) cannot be shared
//! across separate connections and fall back transparently to locking the writer mutex.

use rusqlite::{Connection, OpenFlags};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

const MAX_IDLE_READERS_SERVER: usize = 4;
const MAX_IDLE_READERS_DESKTOP: usize = 2;

#[derive(Clone, Default)]
pub struct ReadDbPool {
    inner: Arc<ReadDbPoolInner>,
}

struct ReadDbPoolInner {
    path: Option<PathBuf>,
    max_idle: usize,
    idle: Mutex<(u64, Vec<Connection>)>,
}

impl Default for ReadDbPoolInner {
    fn default() -> Self {
        Self {
            path: None,
            max_idle: MAX_IDLE_READERS_SERVER,
            idle: Mutex::new((0, Vec::new())),
        }
    }
}

impl ReadDbPool {
    /// Builds a read-only pool matching `c`: WAL-mode file-backed connections get a lazy pool
    /// pointing at the same file; `:memory:`, unnamed, or non-WAL databases fall back to the
    /// writer lock.
    pub fn from_connection(c: &Connection) -> Self {
        Self::with_max_idle(c, MAX_IDLE_READERS_SERVER)
    }

    /// Desktop-tuned pool keeping fewer idle reader connections in memory.
    pub fn for_desktop(c: &Connection) -> Self {
        Self::with_max_idle(c, MAX_IDLE_READERS_DESKTOP)
    }

    fn with_max_idle(c: &Connection, max_idle: usize) -> Self {
        let is_wal = c
            .pragma_query_value(None, "journal_mode", |r| r.get::<_, String>(0))
            .map(|mode| mode.eq_ignore_ascii_case("wal"))
            .unwrap_or(false);
        let path = is_wal
            .then(|| {
                c.path()
                    .map(str::trim)
                    .filter(|p| !p.is_empty() && *p != ":memory:")
                    .map(PathBuf::from)
            })
            .flatten();
        Self {
            inner: Arc::new(ReadDbPoolInner {
                path,
                max_idle,
                idle: Mutex::new((0, Vec::new())),
            }),
        }
    }

    /// Acquires a read-only connection from the pool when backed by a WAL file, or falls back to
    /// locking `writer` for `:memory:` / non-WAL databases (or if opening the file fails).
    pub fn acquire<'a>(&'a self, writer: &'a Mutex<Connection>) -> ReadGuard<'a> {
        let Some(path) = self.inner.path.as_deref() else {
            return ReadGuard::Writer(lock_writer(writer));
        };
        let (generation, idle_conn) = self.take_idle();
        if let Some(conn) = idle_conn {
            return ReadGuard::Pooled {
                pool: self,
                generation,
                conn: Some(conn),
            };
        }
        match open_reader(path) {
            Ok(conn) => ReadGuard::Pooled {
                pool: self,
                generation,
                conn: Some(conn),
            },
            Err(_) => ReadGuard::Writer(lock_writer(writer)),
        }
    }

    /// Closes all idle read-only connections and invalidates in-flight guards so they drop
    /// instead of repopulating the idle cache (used on shutdown or DB replacement).
    pub fn reset(&self) {
        let mut state = self.lock_idle();
        state.0 = state.0.wrapping_add(1);
        state.1.clear();
    }

    fn lock_idle(&self) -> MutexGuard<'_, (u64, Vec<Connection>)> {
        self.inner.idle.lock().unwrap_or_else(|poisoned| {
            self.inner.idle.clear_poison();
            poisoned.into_inner()
        })
    }

    fn take_idle(&self) -> (u64, Option<Connection>) {
        let mut state = self.lock_idle();
        let generation = state.0;
        let conn = state.1.pop();
        (generation, conn)
    }

    fn release(&self, generation: u64, conn: Connection) {
        if !conn.is_autocommit() {
            return;
        }
        let mut state = self.lock_idle();
        if state.0 == generation && state.1.len() < self.inner.max_idle {
            state.1.push(conn);
        }
    }
}

pub enum ReadGuard<'a> {
    Pooled {
        pool: &'a ReadDbPool,
        generation: u64,
        conn: Option<Connection>,
    },
    Writer(MutexGuard<'a, Connection>),
}

impl Deref for ReadGuard<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        match self {
            Self::Pooled { conn, .. } => conn.as_ref().expect("pooled read connection present"),
            Self::Writer(guard) => guard,
        }
    }
}

impl Drop for ReadGuard<'_> {
    fn drop(&mut self) {
        if let Self::Pooled {
            pool,
            generation,
            conn,
        } = self
        {
            if let Some(conn) = conn.take() {
                if !std::thread::panicking() {
                    pool.release(*generation, conn);
                }
            }
        }
    }
}

fn lock_writer(writer: &Mutex<Connection>) -> MutexGuard<'_, Connection> {
    writer.lock().unwrap_or_else(|poisoned| {
        writer.clear_poison();
        poisoned.into_inner()
    })
}

fn open_reader(path: &Path) -> rusqlite::Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags)?;
    conn.set_prepared_statement_cache_capacity(128);
    conn.execute_batch(
        "PRAGMA query_only = ON; PRAGMA busy_timeout = 5000; PRAGMA foreign_keys = ON; PRAGMA cache_size = -4096; PRAGMA temp_store = MEMORY; PRAGMA mmap_size = 67108864;",
    )?;
    Ok(conn)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wal_file_db_reads_concurrently_while_writer_lock_and_tx_are_held() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wal-test.sqlite3");
        let conn = Connection::open(&path).unwrap();
        crate::init_db(&conn).unwrap();
        conn.execute(
            "INSERT INTO app_settings(key, value) VALUES('probe', 'committed')",
            [],
        )
        .unwrap();

        let app = crate::app(conn);

        // Hold the writer Mutex AND an uncommitted write transaction simultaneously.
        let mut writer = app.db();
        let tx = writer.transaction().unwrap();
        tx.execute(
            "UPDATE app_settings SET value='uncommitted' WHERE key='probe'",
            [],
        )
        .unwrap();

        // A read_db() call from another thread (and on the same thread) must not block on
        // the writer Mutex and must observe the last committed WAL snapshot.
        let app_clone = app.clone();
        let observed = std::thread::spawn(move || {
            let reader = app_clone.read_db();
            assert!(
                matches!(reader, ReadGuard::Pooled { .. }),
                "file-backed DB should use pooled read-only connection"
            );
            reader
                .query_row(
                    "SELECT value FROM app_settings WHERE key='probe'",
                    [],
                    |r| r.get::<_, String>(0),
                )
                .unwrap()
        })
        .join()
        .unwrap();
        assert_eq!(observed, "committed");

        tx.commit().unwrap();
        drop(writer);

        // After commit, a pooled reader immediately sees the newly committed value.
        let updated: String = app
            .read_db()
            .query_row(
                "SELECT value FROM app_settings WHERE key='probe'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(updated, "uncommitted");

        // Reset clears idle handles cleanly and subsequent reads reopen transparently.
        app.read_db.reset();
        let after_reset: String = app
            .read_db()
            .query_row(
                "SELECT value FROM app_settings WHERE key='probe'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(after_reset, "uncommitted");
    }

    #[test]
    fn wal_read_db_enforces_query_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("readonly-test.sqlite3");
        let conn = Connection::open(&path).unwrap();
        crate::init_db(&conn).unwrap();

        let app = crate::app(conn);
        let reader = app.read_db();
        assert!(matches!(reader, ReadGuard::Pooled { .. }));
        let write_err = reader
            .execute(
                "INSERT INTO app_settings(key, value) VALUES('blocked', '1')",
                [],
            )
            .unwrap_err();
        let msg = write_err.to_string().to_ascii_lowercase();
        assert!(
            msg.contains("readonly"),
            "expected readonly error from query_only reader, got: {msg}"
        );
    }

    #[test]
    fn in_memory_db_falls_back_cleanly_and_reads_writer_data() {
        let conn = Connection::open_in_memory().unwrap();
        crate::init_db(&conn).unwrap();
        let app = crate::app(conn);

        app.db()
            .execute(
                "INSERT INTO app_settings(key, value) VALUES('mem-key', 'mem-val')",
                [],
            )
            .unwrap();

        let reader = app.read_db();
        assert!(
            matches!(reader, ReadGuard::Writer(_)),
            ":memory: DB should fall back to writer lock"
        );
        let val: String = reader
            .query_row(
                "SELECT value FROM app_settings WHERE key='mem-key'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(val, "mem-val");
    }

    #[test]
    fn reset_prevents_in_flight_guard_from_repopulating_idle() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("reset-gen-test.sqlite3");
        let conn = Connection::open(&path).unwrap();
        crate::init_db(&conn).unwrap();
        let app = crate::app(conn);

        let stale = app.read_db();
        assert!(matches!(stale, ReadGuard::Pooled { .. }));
        app.read_db.reset();
        drop(stale);

        assert!(
            app.read_db.inner.idle.lock().unwrap().1.is_empty(),
            "guard checked out before reset() must drop instead of repopulating idle"
        );

        let fresh = app.read_db();
        assert!(matches!(fresh, ReadGuard::Pooled { .. }));
        drop(fresh);
        assert_eq!(
            app.read_db.inner.idle.lock().unwrap().1.len(),
            1,
            "guard checked out after reset() should return to idle cache"
        );
    }

    #[test]
    fn non_wal_file_db_falls_back_to_writer_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("delete-journal.sqlite3");
        let conn = Connection::open(&path).unwrap();
        let mode: String = conn
            .pragma_query_value(None, "journal_mode", |r| r.get(0))
            .unwrap();
        assert!(!mode.eq_ignore_ascii_case("wal"));

        let pool = ReadDbPool::from_connection(&conn);
        let writer = Mutex::new(conn);
        assert!(
            matches!(pool.acquire(&writer), ReadGuard::Writer(_)),
            "non-WAL file DB should fall back to writer lock"
        );
    }
}
