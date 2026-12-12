//! Usage → Storage: how much of the disk Genmubot's own data takes, by kind, and what the disk has
//! left. The CLIs' own records (`~/.codex`, `~/.claude`) are not counted: not all of them are
//! Genmubot's.
use crate::{ApiError, ApiResult, App};
use axum::{
    extract::{Request, State},
    http::StatusCode,
    Json,
};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::watch;

pub const ROUTE: &str = "/api/usage/storage";
// Give large workbenches time to finish while leaving room for the client's 30-second wait.
const TIME_LIMIT: Duration = Duration::from_secs(25);
const MAX_OPEN_DIRECTORIES: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScanError {
    Limit,
    Failed,
}

impl From<ScanError> for ApiError {
    fn from(error: ScanError) -> Self {
        match error {
            ScanError::Limit => ApiError(
                StatusCode::SERVICE_UNAVAILABLE,
                "存储统计超过扫描限制，请稍后重试".into(),
            ),
            ScanError::Failed => ApiError(
                StatusCode::INTERNAL_SERVER_ERROR,
                "存储统计未完成，请稍后重试".into(),
            ),
        }
    }
}

type ScanResult<T> = Result<T, ScanError>;

#[derive(Clone)]
struct InFlight {
    deadline: tokio::time::Instant,
    result: watch::Receiver<Option<ScanResult<Arc<Value>>>>,
}

impl InFlight {
    async fn read(mut self) -> ScanResult<Arc<Value>> {
        let result = tokio::time::timeout_at(self.deadline, self.result.wait_for(Option::is_some))
            .await
            .map_err(|_| ScanError::Limit)?
            .map_err(|_| ScanError::Failed)?;
        result.as_ref().cloned().ok_or(ScanError::Failed)?
    }
}

/// All authorized requests to this workbench share one scan until its worker actually exits.
#[derive(Default)]
pub struct Scans {
    active: Mutex<Option<InFlight>>,
}

impl Scans {
    fn start(
        self: &Arc<Self>,
        limit: Duration,
        measure: impl FnOnce(Instant) -> ScanResult<Value> + Send + 'static,
    ) -> InFlight {
        let mut active = self.active.lock().unwrap();
        if let Some(scan) = active.as_ref() {
            return scan.clone();
        }
        let deadline = tokio::time::Instant::now() + limit;
        let (done, result) = watch::channel(None);
        let scan = InFlight { deadline, result };
        *active = Some(scan.clone());

        let scans = self.clone();
        tokio::spawn(async move {
            let result = tokio::task::spawn_blocking(move || measure(deadline.into_std()))
                .await
                .unwrap_or(Err(ScanError::Failed))
                .map(Arc::new);
            // A filesystem call can outlast the HTTP deadline. Only the worker frees this slot.
            let mut active = scans.active.lock().unwrap();
            *active = None;
            done.send_replace(Some(result));
        });
        scan
    }
}

/// Where each kind is: the data folder, the Bots' folders, the space and the backups.
struct Places {
    data: PathBuf,
    bots: PathBuf,
    space: PathBuf,
    backups: PathBuf,
}

fn time_left(deadline: Instant) -> ScanResult<()> {
    if Instant::now() >= deadline {
        return Err(ScanError::Limit);
    }
    Ok(())
}

/// Keep only the open ancestors of the current entry and check the deadline before filesystem
/// calls. Links encountered underneath a configured root are counted as links.
fn size(path: &Path, skip: &[&Path], deadline: Instant) -> ScanResult<u64> {
    let mut total = 0u64;
    use crate::attachments::workspace_files::PinnedPath;
    let mut parents: Vec<(PathBuf, fs::ReadDir, PinnedPath)> = Vec::new();
    let mut pending = vec![path.to_owned()];
    loop {
        time_left(deadline)?;
        let next = if let Some((path, dir, _)) = parents.last_mut() {
            match dir.next() {
                Some(Ok(entry)) => path.join(entry.file_name()),
                Some(Err(_)) => continue,
                None => {
                    parents.pop();
                    continue;
                }
            }
        } else if let Some(path) = pending.pop() {
            path
        } else {
            return Ok(total);
        };
        if skip.contains(&next.as_path()) {
            continue;
        }
        time_left(deadline)?;
        let Ok(entry) = PinnedPath::entry(&next) else {
            continue;
        };
        let Ok(meta) = fs::symlink_metadata(entry.as_path()) else {
            continue;
        };
        if meta.is_dir() && !meta.file_type().is_symlink() {
            if parents.len() >= MAX_OPEN_DIRECTORIES {
                // Open this directory after closing the current ancestors.
                pending.push(next);
                continue;
            }
            time_left(deadline)?;
            if let Ok(pinned) = PinnedPath::directory(&next) {
                if let Ok(dir) = fs::read_dir(pinned.as_path()) {
                    parents.push((next, dir, pinned));
                }
            }
        } else {
            total = total.saturating_add(meta.len());
        }
    }
}

/// A configured place may name the same directory as another place through a link.
fn real(path: &Path, deadline: Instant) -> ScanResult<PathBuf> {
    time_left(deadline)?;
    if crate::attachments::workspace_files::shared_fs() {
        return Ok(path.to_path_buf());
    }
    Ok(path.canonicalize().unwrap_or_else(|_| path.to_path_buf()))
}

fn measure(places: &Places, deadline: Instant) -> ScanResult<Value> {
    let data = real(&places.data, deadline)?;
    let bots = real(&places.bots, deadline)?;
    let space = real(&places.space, deadline)?;
    let backups = real(&places.backups, deadline)?;
    let keep = data.join("space-keep");
    let kinds = ["bots", "space", "chats", "usage", "backups", "other"];
    let mut bytes = [0u64; 6];
    let mut databases = Vec::new();
    for (database, kind) in [("genmubot.sqlite3", 2), ("usage.sqlite3", 3)] {
        for end in ["", "-wal", "-shm"] {
            time_left(deadline)?;
            let path = data.join(format!("{database}{end}"));
            if let Ok(meta) = fs::symlink_metadata(&path) {
                if !meta.is_dir() {
                    bytes[kind] = bytes[kind].saturating_add(meta.len());
                    databases.push(path);
                }
            }
        }
    }

    // Count each location once, with app data taking priority over an identical configured
    // root. When one location contains another, the more specific location owns its bytes.
    let mut roots: Vec<(&Path, usize)> = Vec::new();
    for (root, kind) in [
        (&data, 5),
        (&bots, 0),
        (&backups, 4),
        (&space, 1),
        (&keep, 1),
    ] {
        if !roots.iter().any(|(seen, _)| *seen == root) {
            roots.push((root, kind));
        }
    }
    for &(root, kind) in &roots {
        let skip: Vec<&Path> = roots
            .iter()
            .filter_map(|(other, _)| (*other != root).then_some(*other))
            .chain(databases.iter().map(PathBuf::as_path))
            .collect();
        bytes[kind] = bytes[kind].saturating_add(size(root, &skip, deadline)?);
    }
    time_left(deadline)?;
    let free = free(&data);
    time_left(deadline)?;
    Ok(json!({
        "kinds": std::array::from_fn::<_, 6, _>(|i| json!({"id": kinds[i], "bytes": bytes[i]})),
        "free": free,
    }))
}

/// What the disk holding `path` has left for this user.
#[cfg(unix)]
pub fn free(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: statvfs is a plain C struct of integers, for which all-zero bytes are valid.
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: a NUL-ended path and a statvfs to fill.
    (unsafe { libc::statvfs(path.as_ptr(), &mut stat) } == 0)
        .then(|| stat.f_bavail as u64 * stat.f_frsize as u64)
}

#[cfg(windows)]
pub fn free(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut available = 0u64;
    // SAFETY: a NUL-ended path; the two totals not asked for are left null.
    (unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    } != 0)
        .then_some(available)
}

pub fn forbidden() -> ApiError {
    ApiError(StatusCode::FORBIDDEN, "当前工作台不可查看存储用量".into())
}

pub async fn route(State(a): State<App>, request: Request) -> ApiResult {
    use crate::hooks::TEAM_OWNER as OWNER;
    if let Some(member) = a.hooks.policy().member(&a) {
        if member.rsplit_once('/').map(|(_, user)| user) != Some(OWNER)
            || request
                .headers()
                .get(crate::hooks::TEAM_USER_HEADER)
                .is_none_or(|user| user != OWNER)
        {
            return Err(forbidden());
        }
    }
    let data = a.data_dir();
    let backups = data.with_file_name("backups");
    let places = Places {
        data,
        bots: (*a.workspace_root).clone(),
        space: a.space.root.clone(),
        backups,
    };
    let report = a
        .storage_scans
        .start(TIME_LIMIT, move |deadline| measure(&places, deadline));
    Ok(Json(report.read().await?.as_ref().clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(report: &Value, id: &str) -> u64 {
        report["kinds"]
            .as_array()
            .unwrap()
            .iter()
            .find(|kind| kind["id"] == id)
            .unwrap()["bytes"]
            .as_u64()
            .unwrap()
    }

    #[test]
    fn each_kind_is_counted_once_and_links_are_not_followed() {
        let home = tempfile::tempdir().unwrap();
        let write = |path: &str, len: usize| {
            let path = home.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, vec![0u8; len]).unwrap();
        };
        write(".genmubot/genmubot.sqlite3", 100);
        write(".genmubot/genmubot.sqlite3-wal", 10);
        write(".genmubot/usage.sqlite3", 50);
        write(".genmubot/space-keep/old.md", 7);
        write(".genmubot/logs/run.log", 3);
        write(".genmubot/backups/2026-11-26/genmubot.sqlite3", 1000);
        write("Genmubot/notes.md", 20);
        write("Genmubot/Bot/alpha/a.rs", 400);
        write("elsewhere/big.bin", 9999);
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            home.path().join("elsewhere"),
            home.path().join("Genmubot/Bot/alpha/link"),
        )
        .unwrap();
        let data = home.path().join(".genmubot");
        let report = measure(
            &Places {
                backups: data.join("backups"),
                data,
                bots: home.path().join("Genmubot/Bot"),
                space: home.path().join("Genmubot"),
            },
            Instant::now() + TIME_LIMIT,
        )
        .unwrap();
        let link = if cfg!(unix) {
            fs::symlink_metadata(home.path().join("Genmubot/Bot/alpha/link"))
                .unwrap()
                .len()
        } else {
            0
        };
        assert_eq!(bytes(&report, "chats"), 110);
        assert_eq!(bytes(&report, "usage"), 50);
        assert_eq!(bytes(&report, "bots"), 400 + link);
        assert_eq!(bytes(&report, "space"), 20 + 7);
        assert_eq!(bytes(&report, "backups"), 1000);
        assert_eq!(bytes(&report, "other"), 3);
        assert!(report["free"].as_u64().is_some_and(|free| free > 0));
    }

    #[test]
    fn configured_roots_may_nest_or_alias_without_counting_another_category_twice() {
        let home = tempfile::tempdir().unwrap();
        let space = home.path().join("configured");
        let write = |path: &str, length: usize| {
            let path = space.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, vec![0u8; length]).unwrap();
        };
        write("data/genmubot.sqlite3", 100);
        write("data/cache.bin", 4);
        write("data/space-keep/previous.md", 3);
        write("backups/old.sqlite3", 20);
        write("notes.md", 10);
        let data = space.join("data");
        let backups = space.join("backups");
        #[cfg(unix)]
        let space = {
            let alias = home.path().join("configured-link");
            std::os::unix::fs::symlink(space, &alias).unwrap();
            alias
        };
        let report = measure(
            &Places {
                bots: data.clone(),
                data,
                space,
                backups,
            },
            Instant::now() + TIME_LIMIT,
        )
        .unwrap();
        assert_eq!(bytes(&report, "bots"), 0);
        assert_eq!(bytes(&report, "space"), 13);
        assert_eq!(bytes(&report, "chats"), 100);
        assert_eq!(bytes(&report, "backups"), 20);
        assert_eq!(bytes(&report, "other"), 4);
    }

    #[test]
    fn deeply_nested_directories_still_contribute_to_the_total() {
        let home = tempfile::tempdir().unwrap();
        let mut directory = home.path().to_path_buf();
        for _ in 0..MAX_OPEN_DIRECTORIES + 2 {
            directory.push("d");
        }
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join("deep"), [0; 12]).unwrap();
        fs::write(home.path().join("shallow"), [0; 5]).unwrap();

        assert_eq!(size(home.path(), &[], Instant::now() + TIME_LIMIT), Ok(17));
    }

    #[test]
    fn an_expired_walk_does_not_return_a_partial_size() {
        let home = tempfile::tempdir().unwrap();
        fs::write(home.path().join("counted"), [0; 15]).unwrap();
        assert_eq!(
            size(home.path(), &[], Instant::now()),
            Err(ScanError::Limit)
        );
        assert_eq!(size(home.path(), &[], Instant::now() + TIME_LIMIT), Ok(15));
    }

    #[tokio::test]
    async fn concurrent_reads_share_the_same_worker_even_if_the_first_reader_leaves() {
        let scans = Arc::new(Scans::default());
        let (started, ready) = tokio::sync::oneshot::channel();
        let (finish, blocked) = std::sync::mpsc::channel();
        let first = scans.start(TIME_LIMIT, move |_| {
            started.send(()).unwrap();
            blocked.recv().unwrap();
            Ok(json!({"kinds":[],"free":7}))
        });
        ready.await.unwrap();
        let second = scans.start(TIME_LIMIT, |_| panic!("second scan"));
        let third = scans.start(TIME_LIMIT, |_| panic!("third scan"));
        drop(first);
        finish.send(()).unwrap();
        let (second, third) = tokio::join!(second.read(), third.read());
        assert!(Arc::ptr_eq(&second.unwrap(), &third.unwrap()));
    }

    #[tokio::test]
    async fn after_timeout_the_slot_stays_occupied_until_the_worker_exits_then_allows_retry() {
        let scans = Arc::new(Scans::default());
        let (started, ready) = tokio::sync::oneshot::channel();
        let (finish, blocked) = std::sync::mpsc::channel();
        let first = scans.start(Duration::from_millis(40), move |deadline| {
            started.send(()).unwrap();
            blocked.recv().unwrap();
            time_left(deadline)?;
            Ok(Value::Null)
        });
        ready.await.unwrap();
        assert_eq!(first.clone().read().await, Err(ScanError::Limit));
        let retry = scans.start(TIME_LIMIT, |_| panic!("old worker still blocked"));
        assert_eq!(first.deadline, retry.deadline);
        assert_eq!(retry.read().await, Err(ScanError::Limit));

        finish.send(()).unwrap();
        let mut complete = first.result;
        tokio::time::timeout(TIME_LIMIT, complete.wait_for(Option::is_some))
            .await
            .unwrap()
            .unwrap();
        let report = scans.start(TIME_LIMIT, |_| Ok(json!({"kinds":[],"free":11})));
        assert_eq!(report.read().await.unwrap()["free"], 11);
    }
}
