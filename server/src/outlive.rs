//! The desktop app's backend once the app is gone. The app holds its backend's standard input: a
//! byte there asks it to stop now, and the end of it says that the app quit or crashed. With work
//! under way the backend then stays until that work is done and stops by itself. An app opened
//! meanwhile finds the note left here, talks to this backend, and starts its own once it ends.
use crate::{service, App};
use serde_json::json;
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

/// The app's version, set by an app that can find this backend again.
const APP: &str = "GENMUBOT_DESKTOP_KEEP";
/// In the data folder while a backend works on without its app. Whoever holds the folder's lock
/// wrote it. Deleting it asks that backend to stop. `client-core/src/server.rs` reads it.
const NOTE: &str = "desktop-left.json";
const TICK: Duration = Duration::from_millis(500);
/// Messages the owner held stay queued for good, so a queue nothing works on is not waited for.
const QUIET: Duration = Duration::from_secs(30);
/// What the app itself gives a backend it asked to stop.
const STOP: Duration = Duration::from_secs(5);

/// A note from a backend that was killed names a token nothing answers to any more. Call it
/// holding the data folder's lock.
pub fn forget(data: &Path) {
    let _ = std::fs::remove_file(data.join(NOTE));
}

/// Returns when this backend should shut down.
pub async fn until_done(a: &App, port: u16) {
    use tokio::io::AsyncReadExt;
    // Don't race Tokio's blocking stdin read against another signal.
    let asked = matches!(tokio::io::stdin().read(&mut [0]).await, Ok(1..));
    let app = std::env::var(APP).ok().filter(|app| !app.is_empty());
    if let (false, Some(app)) = (asked, app) {
        if !finish(a, &app, port, QUIET).await {
            // The app waits this long for the data folder; a stuck run must not keep it.
            std::thread::spawn(|| {
                std::thread::sleep(STOP);
                std::process::exit(1);
            });
        }
    }
}

/// Whether it ended by itself rather than because an app asked it to stop.
async fn finish(a: &App, app: &str, port: u16, quiet: Duration) -> bool {
    // Nothing under way: the same check and stop as before an update.
    if retired(a) {
        return true;
    }
    let note = a.data_dir().join(NOTE);
    a.outlived.store(true, Ordering::SeqCst);
    let left = json!({"app":app,"port":port,"launch":a.launch,"pid":std::process::id()});
    if let Err(error) = write(&note, left.to_string().as_bytes()) {
        // No app could find this backend again, so it does not stay.
        eprintln!("Could not stay to finish the work under way: {error}");
        return true;
    }
    let mut worked = Instant::now();
    #[cfg(unix)]
    let ended = crate::shutdown_signal();
    // Windows ends a process without a console window outright.
    #[cfg(not(unix))]
    let ended = std::future::pending::<()>();
    tokio::pin!(ended);
    loop {
        tokio::select! {
            _ = &mut ended => break,
            _ = tokio::time::sleep(TICK) => {}
        }
        if !note.exists() {
            return false;
        }
        if !a.stops.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
            worked = Instant::now();
        }
        if worked.elapsed() >= quiet || retired(a) {
            break;
        }
    }
    let _ = std::fs::remove_file(note);
    true
}

fn retired(a: &App) -> bool {
    // A failed look is tried again; storage that stays broken stops the work itself.
    crate::retire_now(a).unwrap_or(false)
}

/// Whole or not there at all: the app reads it as soon as it appears.
fn write(note: &PathBuf, bytes: &[u8]) -> std::io::Result<()> {
    let new = note.with_extension("new");
    let _ = std::fs::remove_file(&new);
    let mut file = service::private_file(std::fs::OpenOptions::new().write(true).create_new(true))
        .open(&new)?;
    file.write_all(bytes)?;
    drop(file);
    std::fs::rename(new, note)
}

/// Whether the app quit and no window has come back, on this computer or another: a Bot must
/// not move a pointer nobody can see or take back.
pub async fn unwatched(a: &App) -> bool {
    if !a.outlived.load(Ordering::SeqCst) || a.sync.has_waiters() {
        return false;
    }
    // A window is between two reads for a moment.
    tokio::time::sleep(Duration::from_secs(2)).await;
    !a.sync.has_waiters()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// A Bot at work, in a data folder of its own.
    fn at_work(status: &str) -> (App, tempfile::TempDir, PathBuf) {
        let (mut a, folder) = crate::tests::with_bot();
        a.data = std::sync::Arc::new(folder.path().to_owned());
        a.launch = Some("token".into());
        a.db.lock()
            .unwrap()
            .execute(
                "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','hello',?1,'t')",
                [status],
            )
            .unwrap();
        let note = folder.path().join(NOTE);
        (a, folder, note)
    }

    async fn until(what: impl Fn() -> bool) {
        for _ in 0..500 {
            if what() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("did not happen in five seconds");
    }

    fn left(a: &App, quiet: Duration) -> tokio::task::JoinHandle<bool> {
        let a = a.clone();
        tokio::spawn(async move { finish(&a, "1.0", 4438, quiet).await })
    }

    #[tokio::test]
    async fn without_its_app_a_backend_stays_until_its_work_is_done() {
        let (a, _folder, note) = at_work("running");
        let left = left(&a, QUIET);
        until(|| note.exists()).await;
        let found: Value = serde_json::from_slice(&std::fs::read(&note).unwrap()).unwrap();
        assert_eq!(
            found,
            json!({"app":"1.0","port":4438,"launch":"token","pid":std::process::id()})
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&note).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        tokio::time::sleep(TICK * 2).await;
        assert!(!left.is_finished() && !a.shutting_down.load(Ordering::SeqCst));
        a.db.lock()
            .unwrap()
            .execute("UPDATE tasks SET status='completed'", [])
            .unwrap();
        assert!(left.await.unwrap());
        assert!(!note.exists() && a.shutting_down.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn a_backend_with_nothing_under_way_ends_with_its_app() {
        let (a, _folder, note) = at_work("completed");
        assert!(finish(&a, "1.0", 4438, QUIET).await);
        assert!(!note.exists() && !a.outlived.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn deleting_the_note_asks_a_working_backend_to_stop() {
        let (a, _folder, note) = at_work("running");
        let left = left(&a, QUIET);
        until(|| note.exists()).await;
        forget(note.parent().unwrap());
        assert!(!left.await.unwrap());
    }

    #[tokio::test]
    async fn a_queue_nothing_works_on_does_not_keep_the_backend() {
        let (a, _folder, note) = at_work("queued");
        assert!(finish(&a, "1.0", 4438, Duration::ZERO).await);
        assert!(!note.exists());
    }

    #[tokio::test]
    async fn the_screen_is_off_limits_only_while_nobody_can_see_it() {
        let (a, _folder, _note) = at_work("running");
        assert!(!unwatched(&a).await, "its app is there");
        a.outlived.store(true, Ordering::SeqCst);
        assert!(unwatched(&a).await);
        let _window = a.sync.try_acquire_waiter().unwrap();
        assert!(!unwatched(&a).await, "a window came back");
    }
}
