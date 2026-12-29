//! Lightweight bounded pool of read-only SQLite connections for WAL-mode databases.
//!
//! File-backed `App` databases run in WAL mode (`PRAGMA journal_mode=WAL`), which allows
//! readers to execute concurrently with an active writer without contending on the single
//! writer `Mutex<Connection>`. In-memory databases (used in unit tests) cannot be shared
//! across separate connections and fall back transparently to locking the writer mutex.

use rusqlite::{Connection, OpenFlags};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard};

const MAX_IDLE_READERS_SERVER: usize = 4;
const MAX_IDLE_READERS_DESKTOP: usize = 2;

#[derive(Clone, Default)]
pub struct ReadDbPool {
    inner: Arc<ReadDbPoolInner>,
}

struct ReadDbPoolInner {
    path: RwLock<Option<PathBuf>>,
    max_idle: usize,
    generation: AtomicU64,
    idle: Mutex<Vec<Connection>>,
    /// Dedicated read-only connection used only for O(1) `PRAGMA data_version` checks on WAL DBs.
    version_conn: Mutex<Option<Connection>>,
    fallback_seq: AtomicU64,
    checkpointing: AtomicBool,
}

impl Default for ReadDbPoolInner {
    fn default() -> Self {
        Self {
            path: RwLock::new(None),
            max_idle: MAX_IDLE_READERS_SERVER,
            generation: AtomicU64::new(0),
            idle: Mutex::new(Vec::new()),
            version_conn: Mutex::new(None),
            fallback_seq: AtomicU64::new(1),
            checkpointing: AtomicBool::new(false),
        }
    }
}

fn wal_path_for(c: &Connection) -> Option<PathBuf> {
    let is_wal = c
        .pragma_query_value(None, "journal_mode", |r| r.get::<_, String>(0))
        .map(|mode| mode.eq_ignore_ascii_case("wal"))
        .unwrap_or(false);
    is_wal
        .then(|| {
            c.path()
                .map(str::trim)
                .filter(|p| !p.is_empty() && *p != ":memory:")
                .map(PathBuf::from)
        })
        .flatten()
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
        let path = wal_path_for(c);
        Self {
            inner: Arc::new(ReadDbPoolInner {
                path: RwLock::new(path),
                max_idle,
                generation: AtomicU64::new(0),
                idle: Mutex::new(Vec::new()),
                version_conn: Mutex::new(None),
                fallback_seq: AtomicU64::new(1),
                checkpointing: AtomicBool::new(false),
            }),
        }
    }

    /// Start a passive checkpoint before SQLite's normal 1000-page backstop
    /// can put a disk sync on the next message's COMMIT. A busy DB can wait for
    /// another turn. Never change the writer's sync or auto-checkpoint settings.
    pub(crate) fn checkpoint_after_turn(
        &self,
        writer: &Connection,
    ) -> Option<tokio::task::JoinHandle<()>> {
        if self.inner.checkpointing.load(Ordering::Relaxed) || self.current_path().is_none() {
            return None;
        }
        // SQLite's auto-checkpoint counts the entire WAL. A reader can leave
        // just a few uncheckpointed frames in a log close to that threshold.
        let (frames, copied) = writer
            .prepare_cached("PRAGMA main.wal_checkpoint(NOOP)")
            .ok()?
            .query_row([], |row| Ok((row.get::<_, i64>(1)?, row.get::<_, i64>(2)?)))
            .ok()?;
        if frames < 640 || frames <= copied || self.inner.checkpointing.swap(true, Ordering::AcqRel)
        {
            return None;
        }
        let pool = self.clone();
        let generation = self.inner.generation.load(Ordering::SeqCst);
        Some(tokio::task::spawn_blocking(move || {
            // Keep the same file bound until the connection closes, just like a pooled reader.
            let binding = pool.current_path();
            if let Some(path) = binding
                .as_deref()
                .filter(|_| pool.inner.generation.load(Ordering::SeqCst) == generation)
            {
                if let Ok(c) = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)
                {
                    let _ = c.execute_batch("PRAGMA busy_timeout=0; PRAGMA synchronous=NORMAL; PRAGMA main.wal_checkpoint(PASSIVE);");
                }
            }
            pool.inner.checkpointing.store(false, Ordering::Release);
        }))
    }

    fn current_path(&self) -> RwLockReadGuard<'_, Option<PathBuf>> {
        self.inner.path.read().unwrap_or_else(|poisoned| {
            self.inner.path.clear_poison();
            poisoned.into_inner()
        })
    }

    pub fn acquire<'a>(&'a self, writer: &'a Mutex<Connection>) -> ReadGuard<'a> {
        let binding = self.current_path();
        let Some(path) = binding.as_deref() else {
            drop(binding);
            return ReadGuard::Writer(lock_writer(writer));
        };
        let (generation, idle_conn) = self.take_idle();
        match idle_conn.or_else(|| open_reader(path).ok()) {
            Some(conn) => ReadGuard::Pooled {
                pool: self,
                generation,
                conn: Some(conn),
                binding,
            },
            None => {
                drop(binding);
                ReadGuard::Writer(lock_writer(writer))
            }
        }
    }

    /// Closes all idle read-only connections and invalidates in-flight guards so they drop
    /// instead of repopulating the idle cache (used on shutdown or DB replacement).
    pub fn reset(&self) {
        self.inner.generation.fetch_add(1, Ordering::SeqCst);
        self.lock_idle().clear();
        let mut vc = self.inner.version_conn.lock().unwrap_or_else(|poisoned| {
            self.inner.version_conn.clear_poison();
            poisoned.into_inner()
        });
        *vc = None;
    }

    /// The caller holds the writer. Never wait for an active reader that may need it.
    pub(crate) fn try_pause(&self) -> bool {
        let Ok(mut binding) = self.inner.path.try_write() else {
            return false;
        };
        *binding = None;
        self.reset();
        true
    }

    pub(crate) fn rebind(&self, c: &Connection) {
        let mut binding = self.inner.path.write().unwrap_or_else(|poisoned| {
            self.inner.path.clear_poison();
            poisoned.into_inner()
        });
        self.reset();
        *binding = wal_path_for(c);
    }

    /// Returns a monotonic `(pool_generation, change_counter)` token that advances on every
    /// committed SQLite write without contending on the writer lock for WAL file databases.
    pub fn db_change_token(&self, writer: &Mutex<Connection>) -> (u64, u64) {
        let generation = self.inner.generation.load(Ordering::SeqCst);
        let binding = self.current_path();
        let Some(path) = binding.as_deref() else {
            drop(binding);
            let guard = lock_writer(writer);
            return (generation, guard.total_changes());
        };
        let mut slot = self.inner.version_conn.lock().unwrap_or_else(|poisoned| {
            self.inner.version_conn.clear_poison();
            poisoned.into_inner()
        });
        if slot.is_none() {
            if let Ok(conn) = open_version_reader(path) {
                *slot = Some(conn);
            }
        }
        if let Some(conn) = slot.as_ref() {
            if let Ok(version) =
                conn.pragma_query_value(None, "data_version", |r| r.get::<_, i64>(0))
            {
                let after_gen = self.inner.generation.load(Ordering::SeqCst);
                if after_gen == generation {
                    return (generation, version as u64);
                }
            } else {
                *slot = None;
            }
        }
        // On transient error or concurrent reset, return a unique token so callers never false-hit.
        let seq = self.inner.fallback_seq.fetch_add(1, Ordering::SeqCst);
        (u64::MAX, seq)
    }

    fn lock_idle(&self) -> MutexGuard<'_, Vec<Connection>> {
        self.inner.idle.lock().unwrap_or_else(|poisoned| {
            self.inner.idle.clear_poison();
            poisoned.into_inner()
        })
    }

    fn take_idle(&self) -> (u64, Option<Connection>) {
        let mut idle = self.lock_idle();
        let generation = self.inner.generation.load(Ordering::SeqCst);
        let conn = idle.pop();
        (generation, conn)
    }

    fn release(&self, generation: u64, conn: Connection) {
        if !conn.is_autocommit() {
            return;
        }
        let mut idle = self.lock_idle();
        if self.inner.generation.load(Ordering::SeqCst) == generation
            && idle.len() < self.inner.max_idle
        {
            idle.push(conn);
        }
    }
}

pub enum ReadGuard<'a> {
    Pooled {
        pool: &'a ReadDbPool,
        generation: u64,
        conn: Option<Connection>,
        binding: RwLockReadGuard<'a, Option<PathBuf>>,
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
            ..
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

fn open_version_reader(path: &Path) -> rusqlite::Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags)?;
    conn.execute_batch("PRAGMA query_only = ON; PRAGMA busy_timeout = 5000;")?;
    Ok(conn)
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

    #[tokio::test]
    async fn checkpoint_after_a_turn_releases_backlog_without_reentering_the_writer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("turn.db");
        let writer = Connection::open(&path).unwrap();
        writer
            .execute_batch(
                "PRAGMA page_size=4096; PRAGMA journal_mode=WAL;
            PRAGMA synchronous=NORMAL; CREATE TABLE items (body BLOB);
            INSERT INTO items VALUES(zeroblob(3145728));",
            )
            .unwrap();
        let pool = ReadDbPool::from_connection(&writer);
        let backlog = || {
            writer
                .query_row("PRAGMA main.wal_checkpoint(NOOP)", [], |row| {
                    Ok(row.get::<_, i32>(1)? - row.get::<_, i32>(2)?)
                })
                .unwrap()
        };
        assert!(backlog() > 750);
        // A reader can pin a short tail even after the bulk of a large WAL is copied.
        let reader = Connection::open(&path).unwrap();
        reader
            .execute_batch("BEGIN; SELECT count(*) FROM items;")
            .unwrap();
        writer
            .execute_batch("INSERT INTO items VALUES(zeroblob(256));")
            .unwrap();
        pool.checkpoint_after_turn(&writer)
            .expect("large backlog remained on the commit path")
            .await
            .unwrap();
        assert!((1..640).contains(&backlog()));
        reader.execute_batch("COMMIT").unwrap();
        pool.checkpoint_after_turn(&writer)
            .expect("short tail should not keep an already large WAL growing")
            .await
            .unwrap();
        assert_eq!(backlog(), 0);
        assert!(pool.checkpoint_after_turn(&writer).is_none());
        assert_eq!(
            writer
                .query_row("PRAGMA wal_autocheckpoint", [], |r| r.get::<_, i32>(0))
                .unwrap(),
            1000
        );
        assert!(pool.try_pause());
        assert!(pool
            .checkpoint_after_turn(&Connection::open_in_memory().unwrap())
            .is_none());
    }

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
            app.read_db.inner.idle.lock().unwrap().is_empty(),
            "guard checked out before reset() must drop instead of repopulating idle"
        );

        let fresh = app.read_db();
        assert!(matches!(fresh, ReadGuard::Pooled { .. }));
        drop(fresh);
        assert_eq!(
            app.read_db.inner.idle.lock().unwrap().len(),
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

    #[test]
    fn db_change_token_tracks_wal_commits_and_resets_without_blocking_writer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("token-test.sqlite3");
        let conn = Connection::open(&path).unwrap();
        crate::init_db(&conn).unwrap();
        let app = crate::app(conn);

        let t1 = app.read_db.db_change_token(&app.db);
        let t1_again = app.read_db.db_change_token(&app.db);
        assert_eq!(t1, t1_again, "token must stay stable with no writes");

        // Holding writer lock must not block db_change_token on a WAL file DB.
        let writer = app.db();
        let app_clone = app.clone();
        let while_locked =
            std::thread::spawn(move || app_clone.read_db.db_change_token(&app_clone.db))
                .join()
                .unwrap();
        assert_eq!(while_locked, t1);

        writer
            .execute(
                "INSERT INTO app_settings(key, value) VALUES('tok', 'v1')",
                [],
            )
            .unwrap();
        drop(writer);

        let t2 = app.read_db.db_change_token(&app.db);
        assert_ne!(t1, t2, "committed WAL write must advance db_change_token");
        assert_eq!(t2, app.read_db.db_change_token(&app.db));

        app.read_db.reset();
        let t3 = app.read_db.db_change_token(&app.db);
        assert_ne!(t2, t3, "reset() must advance pool generation");
    }
}
