//! Copies of the data in ~/.genmubot/backups: one a day, and one before the data is upgraded.
//! They live outside the data folder, so replacing that folder keeps them. A daily copy, or the
//! one an old primary hands over, is what a new primary is set up from (`restore`).
use crate::attachments::workspace_files as workspace_fs;
use crate::service;
use rusqlite::Connection;
use std::{
    collections::{HashMap, HashSet},
    error::Error,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, LazyLock, Mutex},
    time::{Duration, Instant, SystemTime},
};

/// Seven daily copies, and separately the last seven taken before an upgrade: those are what
/// going back to an older release restores, so daily copies never push them out.
pub const KEEP: usize = 7;
/// Daily copies hold the Bots' folders. Only macOS clones them; elsewhere (a NAS, Windows)
/// each copy takes their full size again, so fewer are kept.
const KEEP_DAILY: usize = if cfg!(target_os = "macos") { KEEP } else { 3 };
/// Keep manual backups bounded so repeated manual snapshots cannot exhaust disk space.
pub const MAX_MANUAL_BACKUPS: usize = 20;
/// Copies of the data that imports replaced. Nothing lists them, so nobody would delete them.
const KEEP_REPLACED: usize = 5;
const MIN_FREE_HEADROOM: u64 = 16 * 1024 * 1024;
const MAX_DIR_DEPTH: usize = 64;
const DIR_SIZE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_SIZE_CACHE: usize = 256;
pub const ROUTE: &str = "/api/backups";
pub const ARCHIVE_LIMIT: usize = 512 * 1024 * 1024;
const MAX_ARCHIVE_ENTRIES: usize = 65_536;
pub(crate) mod transfer;
pub use transfer::Transfers;
pub(crate) const WORK_ELSEWHERE: &str = "computer-folders";

static BACKUP_LOCK: LazyLock<(Mutex<HashSet<PathBuf>>, Condvar)> = LazyLock::new(Default::default);
type DirSizeCache = HashMap<PathBuf, (Option<SystemTime>, u64)>;
static DIR_SIZE_CACHE: LazyLock<Mutex<DirSizeCache>> = LazyLock::new(Default::default);
type ListSnapshot = Arc<Vec<BackupEntry>>;
type ListWatchMap =
    HashMap<PathBuf, tokio::sync::watch::Receiver<Option<Result<ListSnapshot, ()>>>>;
static LIST_IN_FLIGHT: LazyLock<Mutex<ListWatchMap>> = LazyLock::new(Default::default);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// A restart loop on a failing upgrade asks again every few seconds; a failed upgrade rolls
/// back, so a copy from within the hour does if nothing was written since it was started.
const SAME_UPGRADE: Duration = Duration::from_secs(60 * 60);
const FILES: [&str; 1] = ["genmubot.sqlite3"];
const PARTIAL: &str = ".partial-";
/// Folders an import works in: where a backup is unpacked, and beside what it replaces.
const IMPORTING: &str = ".import-";
/// In the data folder until an import is over (`Import`).
const UNFINISHED: &str = "import-unfinished";

/// Usage records: a moved primary keeps them, a daily copy can do without.
const USAGE: &str = "usage.sqlite3";
const WORKSPACES: &str = "bot-workspaces";
const CREDENTIALS: &str = "credentials.json";
const LIVE_FILES: [&str; 2] = [FILES[0], USAGE];
const SPACE: &str = "space";
const MANUAL_LABEL: &str = "manual";
const MANUAL_FULL_LABEL: &str = "manual-full";
/// The space's earlier versions and trash (`space::keep`), which go with it.
const SPACE_KEEP: &str = "space-keep";
/// Where the copied Bot folders were, so a restore can point their Bots at the new place.
const WORKSPACES_AT: &str = "workspaces-at";
/// The names of the Bots' folders a daily copy could not read, for `prune`.
const LEFT_OUT: &str = "left-out";
/// Sign-ins that belong to this computer, not to the data: the GenmuID session, this
/// computer's host and device keys, its primary role and its team entry. They stay put.
pub const MACHINE: [&str; 12] = [
    "genmu",
    "desktop-moved",
    "genmu-remote-host",
    "desktop-primary",
    "desktop-profile",
    "desktop-remote-pins",
    "desktop-remote-device",
    "team-host",
    "team-keys",
    "team-lan",
    "team-session",
    "admin-device",
];

/// What a copy holds besides the main database.
#[derive(Clone, Copy)]
pub enum Scope<'a> {
    /// Before an upgrade: what an older release would be restored from.
    Databases,
    /// Once a day: also the Bots' folders and the connector sign-ins, so another
    /// computer can take over if this one is gone.
    Daily,
    /// Before replacing local data: keep the usage records too. Restore sets the space aside.
    BeforeMove,
    /// Handing the primary over: all of it, with the usage records and this space folder.
    Move(&'a Path),
}

pub fn dir() -> PathBuf {
    service::home().join(".genmubot/backups")
}

pub fn app_dir(a: &crate::App) -> PathBuf {
    if !a.profile.home.as_os_str().is_empty() {
        a.profile.home.join(".genmubot/backups")
    } else {
        dir()
    }
}

pub fn is_route(path: &str) -> bool {
    path == ROUTE || path.starts_with("/api/backups/")
}

pub fn forbidden() -> crate::ApiError {
    crate::ApiError(
        axum::http::StatusCode::FORBIDDEN,
        "只有主控电脑支持本地备份管理".into(),
    )
}

struct BackupGuard(PathBuf);

impl Drop for BackupGuard {
    fn drop(&mut self) {
        let (active, cvar) = &*BACKUP_LOCK;
        active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
        cvar.notify_all();
    }
}

fn lock_backup(into: &Path) -> BackupGuard {
    let key = into.to_path_buf();
    let (active, cvar) = &*BACKUP_LOCK;
    let mut set = active.lock().unwrap_or_else(|e| e.into_inner());
    while !set.insert(key.clone()) {
        set = cvar.wait(set).unwrap_or_else(|e| e.into_inner());
    }
    BackupGuard(key)
}

fn try_lock_backup(into: &Path) -> Option<BackupGuard> {
    let key = into.to_path_buf();
    let (active, _) = &*BACKUP_LOCK;
    let inserted = active
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key.clone());
    inserted.then(|| BackupGuard(key))
}

fn is_manual_label(label: &str) -> bool {
    matches!(label, MANUAL_LABEL | MANUAL_FULL_LABEL)
}

fn local_stamp() -> rusqlite::Result<String> {
    Connection::open_in_memory()?.query_row(
        "SELECT strftime('%Y%m%d-%H%M%S','now','localtime')",
        [],
        |r| r.get(0),
    )
}

fn backup_name(stamp: &str, label: &str) -> String {
    if label.is_empty() {
        stamp.to_owned()
    } else {
        format!("{stamp}-{label}")
    }
}

fn unique_backup_name(into: &Path, stamp: &str, label: &str) -> String {
    let base = backup_name(stamp, label);
    if fs::symlink_metadata(into.join(&base)).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
        return base;
    }
    for n in 2u32.. {
        let candidate = format!("{stamp}-{n}-{label}");
        if fs::symlink_metadata(into.join(&candidate))
            .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        {
            return candidate;
        }
    }
    unreachable!()
}

/// Copies what `scope` names from `data` and the Bots' folders in `workspaces` into a new folder
/// under `into`, then prunes. The folder only appears under its real name once every copy is
/// complete.
pub fn take(
    data: &Path,
    workspaces: &Path,
    into: &Path,
    label: &str,
    scope: Scope,
) -> Result<PathBuf, Box<dyn Error>> {
    let guard = lock_backup(into);
    take_locked(&guard, data, workspaces, into, label, scope)
}

fn take_locked(
    _lock: &BackupGuard,
    data: &Path,
    workspaces: &Path,
    into: &Path,
    label: &str,
    scope: Scope,
) -> Result<PathBuf, Box<dyn Error>> {
    if !label.is_empty() && !is_manual_label(label) && !matches!(scope, Scope::BeforeMove) {
        let recent = backups(into, true).into_iter().rev().find(|p| {
            p.to_string_lossy().ends_with(&format!("-{label}"))
                && age(p).is_some_and(|age| age < SAME_UPGRADE)
                && unchanged_since(data, p)
        });
        if let Some(done) = recent {
            return Ok(done);
        }
    }
    // Left by a copy that was killed or lost power half way; safe to sweep while holding the lock.
    for entry in fs::read_dir(into).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().starts_with(PARTIAL) {
            let _ = remove_tree(&entry.path());
        }
    }
    let stamp = local_stamp()?;
    let name = if is_manual_label(label) || matches!(scope, Scope::BeforeMove) {
        unique_backup_name(into, &stamp, label)
    } else {
        backup_name(&stamp, label)
    };
    let partial = into.join(format!("{PARTIAL}{name}"));
    let copied = (|| -> Result<(), Box<dyn Error>> {
        let _ = fs::remove_dir_all(&partial);
        service::private_dir(fs::DirBuilder::new().recursive(true)).create(&partial)?;
        let usage = [USAGE];
        let databases = FILES.iter().chain(match scope {
            Scope::BeforeMove | Scope::Move(_) => &usage[..],
            _ => &[],
        });
        for file in databases {
            let source = data.join(file);
            if !source.try_exists()? {
                continue;
            }
            let copy = partial.join(Path::new(file).file_name().unwrap_or_default());
            // A consistent copy even while the server writes; plain file copies can catch a half write.
            let conn = Connection::open(&source)?;
            conn.busy_timeout(Duration::from_secs(5))?;
            conn.execute("VACUUM INTO ?1", [copy.to_string_lossy()])?;
        }
        if matches!(scope, Scope::Databases) {
            return Ok(());
        }
        copy_personal_vault(data, &partial)?;
        copy_tree_with(
            workspaces,
            &partial.join(WORKSPACES),
            matches!(scope, Scope::Daily),
        )?;
        let left_out: Vec<_> = folder_names(workspaces)
            .filter(|name| !present(&partial.join(WORKSPACES).join(name)))
            .collect();
        if !left_out.is_empty() {
            fs::write(partial.join(LEFT_OUT), serde_json::to_vec(&left_out)?)?;
        }
        if (matches!(scope, Scope::Daily) || is_manual_label(label)) && !workspaces.try_exists()? {
            fs::create_dir(partial.join(WORKSPACES))?;
        }
        // The Bots' folders on the owner's other desktops, as last fetched (work computers): in
        // the daily backup, to a primary taking this one's place, and kept before a move replaces
        // them.
        let elsewhere = WORK_ELSEWHERE;
        if matches!(scope, Scope::BeforeMove) && data.join(elsewhere).exists() {
            copy_tree(&data.join(elsewhere), &partial.join(elsewhere))?;
        }
        if matches!(scope, Scope::Daily | Scope::Move(_)) {
            // Not worth this backup: a folder being fetched right now changes under the copy.
            if let Err(e) = copy_tree(&data.join(elsewhere), &partial.join(elsewhere)) {
                eprintln!("backup: the folders on other computers were left out: {e}");
            }
        }
        if let Ok(at) = workspaces.canonicalize() {
            fs::write(
                partial.join(WORKSPACES_AT),
                crate::space::root::shown(&at).as_bytes(),
            )?;
        }
        if let Ok(bytes) = fs::read(data.join(CREDENTIALS)) {
            let mut entries: serde_json::Map<String, serde_json::Value> =
                serde_json::from_slice(&bytes)?;
            entries.retain(|id, _| !MACHINE.contains(&id.as_str()));
            let mut file = fs::OpenOptions::new();
            file.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut file, 0o600);
            std::io::Write::write_all(
                &mut file.open(partial.join(CREDENTIALS))?,
                &serde_json::to_vec(&entries)?,
            )?;
        }
        if let Scope::Move(space) = scope {
            if space_directory(space)? {
                let copy = partial.join(SPACE);
                fs::create_dir(&copy)?;
                fs::set_permissions(&copy, fs::metadata(space)?.permissions())?;
                // The Bots' folders in it are copied above already.
                let workspaces_real = workspaces.canonicalize().ok();
                for entry in fs::read_dir(space)? {
                    let entry = entry?;
                    let path = entry.path();
                    let is_workspaces = path == workspaces
                        || workspaces_real
                            .as_deref()
                            .is_some_and(|w| path.canonicalize().ok().as_deref() == Some(w));
                    if !is_workspaces {
                        copy_tree(&path, &copy.join(entry.file_name()))?;
                    }
                }
                if !space_directory(&copy)? {
                    return Err("资料文件夹在备份时已不可用".into());
                }
            }
            copy_tree(&data.join(SPACE_KEEP), &partial.join(SPACE_KEEP))?;
        }
        Ok(())
    })();
    if let Err(e) = copied {
        let _ = remove_tree(&partial);
        return Err(e);
    }
    let target = into.join(&name);
    fs::rename(&partial, &target)?;
    invalidate_size_cache(&target);
    // An import prunes once it worked: one that fails must not push out an older copy.
    if !matches!(scope, Scope::BeforeMove) {
        prune(into);
    }
    Ok(target)
}

fn regular_vault_file(data: &Path, extension: &str) -> io::Result<Option<PathBuf>> {
    let path = crate::vault::personal_path(data).with_extension(extension);
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() => Ok(Some(path)),
        Ok(_) => Err(io::Error::other("Invalid personal vault file")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn copy_personal_vault(data: &Path, backup: &Path) -> io::Result<()> {
    // The first write may have created a key without publishing a payload yet.
    let Some(payload) = regular_vault_file(data, "bin")? else {
        return Ok(());
    };
    let key = regular_vault_file(data, "key")?
        .ok_or_else(|| io::Error::other("Missing personal vault key"))?;
    for (extension, source) in [("key", key), ("bin", payload)] {
        let destination = crate::vault::personal_path(backup).with_extension(extension);
        let mut output = service::private_file(fs::OpenOptions::new().write(true).create_new(true))
            .open(destination)?;
        io::copy(&mut fs::File::open(source)?, &mut output)?;
    }
    Ok(())
}

fn incoming_personal_vault(from: &Path) -> io::Result<Option<crate::vault::Vault>> {
    match (
        regular_vault_file(from, "bin")?,
        regular_vault_file(from, "key")?,
    ) {
        (None, None) => Ok(None),
        (Some(_), Some(_)) => crate::vault::Vault::open_personal(from)
            .map(Some)
            .map_err(|_| io::Error::other("Cannot read personal vault backup")),
        _ => Err(io::Error::other("Incomplete personal vault backup")),
    }
}

/// An unused space may be absent. A link (including one to an offline disk) cannot be handed
/// over as a space, since the server cannot establish ownership of its target.
fn space_directory(path: &Path) -> std::io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !workspace_fs::is_link(&meta) && meta.file_type().is_dir() => Ok(true),
        Ok(_) => Err(std::io::Error::other("资料根目录须为普通文件夹")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Copies a folder with everything in it; links are copied as links. Nothing to copy is fine.
/// macOS clones files, so even a large folder takes little time and room there. Sockets, pipes
/// and devices hold nothing to copy and are left out.
pub fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    copy_tree_with(from, to, false)
}

/// `skip_unreadable` leaves out what this account may not read, with its path in the log. Never
/// for a copy whose source is then replaced or removed.
fn copy_tree_with(from: &Path, to: &Path, skip_unreadable: bool) -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    if workspace_fs::shared_fs() {
        let target = workspace_fs::PinnedPath::entry(to)?;
        return copy_to_pinned(from, target.as_path(), skip_unreadable);
    }
    let meta = match fs::symlink_metadata(from) {
        Ok(meta) => meta,
        Err(e) => return left_out(from, e, skip_unreadable),
    };
    let kind = meta.file_type();
    if workspace_fs::is_link(&meta) {
        #[cfg(unix)]
        if kind.is_symlink() {
            std::os::unix::fs::symlink(fs::read_link(from)?, to)?;
        }
        return Ok(());
    }
    if workspace_fs::is_special(kind) {
        return Ok(());
    }
    if !kind.is_dir() {
        return match fs::File::open(from) {
            Ok(_) => fs::copy(from, to).map(drop),
            Err(e) => left_out(from, e, skip_unreadable),
        };
    }
    let entries = match fs::read_dir(from) {
        Ok(entries) => entries,
        Err(e) => return left_out(from, e, skip_unreadable),
    };
    fs::create_dir_all(to)?;
    for entry in entries {
        let entry = entry?;
        copy_tree_with(&entry.path(), &to.join(entry.file_name()), skip_unreadable)?;
    }
    fs::set_permissions(to, meta.permissions())
}

/// `error` opening `from` for a copy: deleted meanwhile is as good as never there.
fn left_out(from: &Path, error: io::Error, skip_unreadable: bool) -> io::Result<()> {
    match error.kind() {
        io::ErrorKind::NotFound => Ok(()),
        io::ErrorKind::PermissionDenied if skip_unreadable => {
            eprintln!("backup: left out {}: {error}", from.display());
            Ok(())
        }
        _ => Err(error),
    }
}

#[cfg(target_os = "linux")]
pub fn copy_tree_to_pinned(from: &Path, target: &Path) -> std::io::Result<()> {
    copy_to_pinned(from, target, false)
}

#[cfg(target_os = "linux")]
fn copy_to_pinned(from: &Path, target: &Path, skip_unreadable: bool) -> std::io::Result<()> {
    use std::io::ErrorKind;
    let source = match workspace_fs::PinnedPath::entry(from) {
        Ok(source) => source,
        Err(e) => return left_out(from, e, skip_unreadable),
    };
    let meta = match fs::symlink_metadata(source.as_path()) {
        Ok(meta) => meta,
        Err(e) => return left_out(from, e, skip_unreadable),
    };
    if meta.is_dir() {
        // Not through `directory`, which says "not found" for one that may not be read.
        let source = match workspace_fs::PinnedPath::open_pinned_directory(source.as_path()) {
            Ok(source) => source,
            Err(e) => return left_out(from, e, skip_unreadable),
        };
        let entries = match fs::read_dir(source.as_path()) {
            Ok(entries) => entries,
            Err(e) => return left_out(from, e, skip_unreadable),
        };
        match fs::create_dir(target) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        let destination = workspace_fs::PinnedPath::open_pinned_directory(target)?;
        for entry in entries {
            let name = entry?.file_name();
            copy_to_pinned(
                &from.join(&name),
                &destination.as_path().join(&name),
                skip_unreadable,
            )?;
        }
        return fs::set_permissions(destination.as_path(), meta.permissions());
    }
    if meta.is_symlink() {
        return std::os::unix::fs::symlink(fs::read_link(source.as_path())?, target);
    }
    if workspace_fs::is_special(meta.file_type()) {
        return Ok(());
    }
    let mut input = match workspace_fs::open_pinned_regular(source.as_path()) {
        Ok(input) => input,
        Err(e) => return left_out(from, e, skip_unreadable),
    };
    let mut output =
        tempfile::NamedTempFile::new_in(target.parent().ok_or(ErrorKind::InvalidInput)?)?;
    std::io::copy(&mut input, output.as_file_mut())?;
    output
        .as_file()
        .set_permissions(input.metadata()?.permissions())?;
    output.persist(target).map_err(|e| e.error)?;
    Ok(())
}

/// One thing an import replaces. What comes in waits in `staging` on the same disk, so both ways
/// are renames, and which of them happened shows on disk: `undo` works from any point and may
/// run again.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct Swap {
    live: PathBuf,
    staging: PathBuf,
    aside: PathBuf,
    /// Whether anything comes in. It has left `waiting` exactly while it is the live one.
    incoming: bool,
}

impl Swap {
    fn waiting(&self) -> PathBuf {
        staged(&self.staging, "new", &self.live)
    }

    fn run(&self) -> io::Result<()> {
        if present(&self.live) {
            rename(&self.live, &self.aside)?;
        }
        if self.incoming {
            rename(&self.waiting(), &self.live)?;
        }
        Ok(())
    }

    fn undo(&self) -> io::Result<()> {
        let (waiting, replaced) = (self.waiting(), present(&self.aside));
        let waits = present(&waiting);
        if !replaced && (waits || !self.incoming) {
            return Ok(()); // Never replaced, or back already.
        }
        // The replaced database was moved as one file (`fold`), so these are the new one's.
        if LIVE_FILES.iter().any(|file| self.live.ends_with(file)) {
            remove_side_files(&self.live)?;
        }
        if present(&self.live) {
            let out = if waits {
                waiting.with_file_name(uuid::Uuid::new_v4().to_string())
            } else {
                waiting
            };
            rename(&self.live, &out)?;
        }
        if replaced {
            rename(&self.aside, &self.live)?;
        }
        Ok(())
    }
}

/// An import under way, as kept in the data folder (`UNFINISHED`). It is written before anything
/// is staged and again before the first rename. Without swaps the folders in `staging` are only
/// left to delete.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct Import {
    staging: Vec<PathBuf>,
    swaps: Vec<Swap>,
    /// Whether the server has started without the disk that holds `swaps`. Once that is back,
    /// what came in may be written to before it is undone (`keep_used`).
    #[serde(default)]
    used: bool,
}

impl Import {
    fn read(data: &Path) -> io::Result<Self> {
        match fs::read(data.join(UNFINISHED)) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    fn write(&self, data: &Path) -> io::Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(data)?;
        serde_json::to_writer(&mut file, self)?;
        file.as_file().sync_all()?;
        file.persist(data.join(UNFINISHED)).map_err(|e| e.error)?;
        sync_dir(data);
        Ok(())
    }

    /// Puts back all it can reach, and returns what is on a disk that is away.
    fn undo(&self) -> io::Result<Vec<Swap>> {
        let (mut away, mut failed) = (Vec::new(), None);
        for swap in self.swaps.iter().rev() {
            if !present(&swap.staging) {
                eprintln!("backup: {} is not reachable", swap.live.display());
                away.insert(0, swap.clone());
            } else if let Err(e) = swap.undo() {
                eprintln!("backup: could not put back {}: {e}", swap.live.display());
                failed = failed.or(Some(e));
            }
        }
        failed.map_or(Ok(away), Err)
    }

    /// From here on what is live stays: no later start undoes it.
    fn settle(&self, data: &Path) -> io::Result<()> {
        for swap in &self.swaps {
            sync_dir(swap.live.parent().unwrap_or(data));
        }
        let left = Self {
            staging: self.staging.clone(),
            ..Self::default()
        };
        // On a full disk the list of what to delete is given up, never the outcome.
        left.write(data)
            .or_else(|_| fs::remove_file(data.join(UNFINISHED)))?;
        sync_dir(data);
        Ok(())
    }

    /// After `settle`, with the staging folders of `swaps` no longer listed, so that nothing
    /// deletes them: what undoing took out of use stays, dated, beside what is back.
    fn keep_used(&self) {
        for swap in &self.swaps {
            let new = swap.staging.join("new");
            for entry in fs::read_dir(&new).into_iter().flatten().flatten() {
                let kept = dated(&swap.live).and_then(|to| Ok(rename(&entry.path(), &to)?));
                if let Err(e) = kept {
                    eprintln!("backup: {} was left: {e}", entry.path().display());
                }
            }
            // Only empty ones go.
            for dir in [&new, &swap.staging.join("old"), &swap.staging] {
                let _ = fs::remove_dir(dir);
            }
        }
    }

    /// After `settle`. A folder that will not go stays listed for the next start.
    fn clean(mut self, data: &Path) -> io::Result<()> {
        self.swaps.clear();
        self.staging.retain(|dir| match remove_tree(dir) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                eprintln!("backup: could not remove {}: {e}", dir.display());
                true
            }
            _ => false,
        });
        if !self.staging.is_empty() {
            return self.write(data);
        }
        match fs::remove_file(data.join(UNFINISHED)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

fn staged(staging: &Path, side: &str, live: &Path) -> PathBuf {
    staging
        .join(side)
        .join(live.file_name().unwrap_or_default())
}

fn present(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

#[cfg(test)]
thread_local! {
    /// How many more renames succeed: a test's stand-in for the process being killed.
    static RENAMES_LEFT: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
}

fn rename(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(test)]
    RENAMES_LEFT.with(|left| {
        left.set(
            left.get()
                .checked_sub(1)
                .ok_or(io::ErrorKind::Interrupted)?,
        );
        io::Result::Ok(())
    })?;
    fs::rename(from, to)
}

/// Best effort: some file systems cannot, and Windows does not need it.
fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    let _ = fs::File::open(dir).and_then(|dir| dir.sync_all());
    #[cfg(not(unix))]
    let _ = dir;
}

fn remove_side_files(database: &Path) -> io::Result<()> {
    for side in ["-wal", "-shm"] {
        match fs::remove_file(format!("{}{side}", database.display())) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

/// Gathers a closed database into its one file, which a single rename can then move.
fn fold(database: &Path) -> Result<(), Box<dyn Error>> {
    if !database.try_exists()? {
        return Ok(());
    }
    let conn = Connection::open(database)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    let busy: i64 = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
    if busy != 0 {
        return Err("the database is still in use".into());
    }
    conn.close().map_err(|(_, e)| e)?;
    Ok(remove_side_files(database)?)
}

/// Whether an import was cut off while it was replacing things (`recover`).
pub(crate) fn unfinished(data: &Path) -> bool {
    Import::read(data).map_or(true, |import| !import.swaps.is_empty())
}

/// At start, before the database is opened: puts back what an import that was cut off had
/// replaced. What is on a disk that is away stays noted and goes back at a start that has it.
pub(crate) fn recover(data: &Path) -> io::Result<()> {
    let mut import = Import::read(data)?;
    let away = import.undo()?;
    if !away.is_empty() {
        (import.swaps, import.used) = (away, true);
        return import.write(data);
    }
    if import.used {
        let swaps = &import.swaps;
        import
            .staging
            .retain(|dir| !swaps.iter().any(|swap| swap.staging == *dir));
    }
    import.settle(data)?;
    if import.used {
        import.keep_used();
    }
    Ok(())
}

/// Deletes what interrupted imports left, in the background. They are listed here, before a new
/// import can begin.
pub(crate) fn sweep_imports(data: PathBuf, into: PathBuf) -> std::thread::JoinHandle<()> {
    let unpacked: Vec<PathBuf> = fs::read_dir(&into)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(IMPORTING))
        .map(|e| e.path())
        .collect();
    std::thread::spawn(move || {
        for dir in unpacked {
            if let Err(e) = remove_tree(&dir) {
                eprintln!("backup: could not remove {}: {e}", dir.display());
            }
        }
        let _lock = lock_backup(&into);
        if !unfinished(&data) {
            if let Err(e) = Import::read(&data).and_then(|import| import.clean(&data)) {
                eprintln!("backup: could not clean up after an import: {e}");
            }
        }
    })
}

/// What `restore` replaced, so `put_back` can undo it if the import fails later.
#[derive(Debug)]
struct Kept {
    /// Whether `restore` made the vault's key here.
    new_vault_key: bool,
    /// The copy of what was replaced, of no use once that is back.
    copy: Option<PathBuf>,
    import: Import,
}

/// Puts back what `restore` replaced. If that fails, the next start tries again (`recover`).
fn put_back(kept: Kept, data: &Path) -> Result<(), Box<dyn Error>> {
    if !kept.import.undo()?.is_empty() {
        return Err("a disk went away during the import".into());
    }
    if kept.new_vault_key && regular_vault_file(data, "bin")?.is_none() {
        if let Some(key) = regular_vault_file(data, "key")? {
            fs::remove_file(key)?;
        }
    }
    kept.import.settle(data)?;
    kept.import.clean(data)?;
    if let Some(Err(e)) = kept.copy.map(|copy| remove_tree(&copy)) {
        eprintln!("backup: a copy of what is back in place was left: {e}");
    }
    Ok(())
}

/// Puts the data in the copy at `from` in place of this computer's, which a copy labelled
/// `before-move` under `backups` keeps first; what was replaced is returned for `put_back`, or
/// for the caller to settle once the new data works. Bot folders under the old data folder are
/// pointed at this one's. Sign-ins are left to the caller, which holds the credentials store
/// (`archived_credentials`).
fn restore(
    from: &Path,
    data: &Path,
    space: &Path,
    workspaces: &Path,
    backups: Option<(&BackupGuard, &Path)>,
) -> Result<Kept, Box<dyn Error>> {
    let vault = incoming_personal_vault(from)?;
    let new_vault_key = vault.is_some() && regular_vault_file(data, "key")?.is_none();
    let has_local_vault = vault.is_some() && regular_vault_file(data, "bin")?.is_some();
    let has_space = space_directory(&from.join(SPACE))?;
    // Check both ends before replacing any local databases or workspaces.
    if has_space {
        space_directory(space)?;
    }
    let import = Import::read(data)?;
    if !import.swaps.is_empty() {
        return Err("an earlier import is not undone yet".into());
    }
    let mut copy = None;
    if let Some((lock, backups)) = backups {
        if has_local_vault || data.join(FILES[0]).try_exists()? || data.join(USAGE).try_exists()? {
            copy = Some(take_locked(
                lock,
                data,
                workspaces,
                backups,
                "before-move",
                Scope::BeforeMove,
            )?);
        }
    }
    let mut kept = Kept {
        new_vault_key,
        copy,
        import,
    };
    let installed = stage(
        from,
        data,
        space,
        workspaces,
        has_space,
        vault,
        &mut kept.import,
    )
    .and_then(|()| Ok(kept.import.swaps.iter().try_for_each(Swap::run)?));
    if let Err(err) = installed {
        if let Err(e) = put_back(kept, data) {
            eprintln!("backup: the import was not all undone: {e}");
        }
        return Err(err);
    }
    Ok(kept)
}

/// Makes everything that comes in ready beside what it replaces, and notes in `import` and on
/// disk what the renames will be. Nothing live is touched.
fn stage(
    from: &Path,
    data: &Path,
    space: &Path,
    workspaces: &Path,
    has_space: bool,
    vault: Option<crate::vault::Vault>,
    import: &mut Import,
) -> Result<(), Box<dyn Error>> {
    let private =
        |dir: &Path| service::private_dir(fs::DirBuilder::new().recursive(true)).create(dir);
    let name = format!("{IMPORTING}{}", uuid::Uuid::new_v4());
    let beside = |live: &Path| live.with_file_name(&name);
    let coming = |live: &Path| staged(&beside(live), "new", live);
    // The space may hold the Bots' folders (`space::root`): then they come in with it.
    let inside = workspaces.strip_prefix(space).ok().filter(|_| has_space);
    let mut places = vec![data.join(&name)];
    places.extend(has_space.then(|| beside(space)));
    places.extend(inside.is_none().then(|| beside(workspaces)));
    private(data)?;
    import.staging.extend(places.iter().cloned());
    import.write(data)?;
    for place in &places {
        private(&place.join("new"))?;
        private(&place.join("old"))?;
    }

    if has_space {
        copy_tree(&from.join(SPACE), &coming(space))?;
    }
    let folders = inside.map_or_else(|| coming(workspaces), |rest| coming(space).join(rest));
    match remove_tree(&folders) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    copy_tree(&from.join(WORKSPACES), &folders)?;
    // A copy fetched from the old primary has its folders made anew; Bots need them private.
    #[cfg(unix)]
    if folders.exists() {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&folders, fs::Permissions::from_mode(0o700))?;
        for entry in fs::read_dir(&folders)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                fs::set_permissions(entry.path(), fs::Permissions::from_mode(0o700))?;
            }
        }
    }
    let (keep, elsewhere) = (data.join(SPACE_KEEP), data.join(WORK_ELSEWHERE));
    copy_tree(&from.join(SPACE_KEEP), &coming(&keep))?;
    copy_tree(&from.join(WORK_ELSEWHERE), &coming(&elsewhere))?;
    let vault_file = crate::vault::personal_path(data).with_extension("bin");
    if let Some(vault) = vault {
        vault
            .prepare_personal_restore(data)
            .map_err(|_| io::Error::other("Cannot restore personal vault backup"))?
            .persist(coming(&vault_file))
            .map_err(|error| error.error)?;
    }
    for file in LIVE_FILES {
        fold(&data.join(file))?;
        if from.join(file).exists() {
            fs::copy(from.join(file), coming(&data.join(file)))?;
        }
    }
    let database = coming(&data.join(FILES[0]));
    let mut without_folders = false;
    if database.exists() {
        let at = fs::read_to_string(from.join(WORKSPACES_AT)).ok();
        let conn = Connection::open(&database)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        let canonical = crate::space::root::shown(&canonical_once_there(workspaces));
        repoint(&conn, at.as_deref().map(Path::new), Path::new(&canonical))?;
        // Made while the disk with the Bots' folders was away. The ones here stay.
        without_folders = !holds_folders(from)
            && crate::schema::table_exists(&conn, "managed_bot_workspaces")?
            && conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM managed_bot_workspaces)",
                [],
                |r| r.get(0),
            )?;
        conn.close().map_err(|(_, e)| e)?;
        fs::OpenOptions::new()
            .write(true)
            .open(&database)?
            .sync_all()?;
    }

    let mut swap = |live: &Path, dated_aside: bool| -> Result<(), Box<dyn Error>> {
        let (staging, incoming) = (beside(live), present(&coming(live)));
        if incoming || present(live) {
            let aside = if dated_aside {
                dated(live)?
            } else {
                staged(&staging, "old", live)
            };
            import.swaps.push(Swap {
                live: live.to_owned(),
                staging,
                aside,
                incoming,
            });
        }
        Ok(())
    };
    // This computer's space, with its history and trash, is set aside under a dated name, never
    // mixed in or deleted. The history comes with the space, or with the Bots' own pages when
    // it never was.
    if has_space {
        let used = present(space) && fs::read_dir(space)?.next().transpose()?.is_some();
        swap(space, used)?;
    }
    if has_space || from.join(SPACE_KEEP).exists() {
        swap(&keep, true)?;
    }
    if inside.is_none() && !without_folders {
        swap(workspaces, false)?;
    }
    if from.join(WORK_ELSEWHERE).exists() {
        swap(&elsewhere, false)?;
    }
    if present(&coming(&vault_file)) {
        swap(&vault_file, false)?;
    }
    for file in LIVE_FILES.iter().rev() {
        swap(&data.join(file), false)?;
    }
    Ok(import.write(data)?)
}

/// A free name beside `path`, with the time in it.
fn dated(path: &Path) -> Result<PathBuf, Box<dyn Error>> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let base = format!("{name}-{}", local_stamp()?);
    let candidate = path.with_file_name(&base);
    match fs::symlink_metadata(&candidate) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(candidate),
        Err(e) => Err(e.into()),
        Ok(_) => Ok(path.with_file_name(format!("{base}-{}", uuid::Uuid::new_v4()))),
    }
}

/// The real path `path` will have as a folder of its own, whatever is there now.
fn canonical_once_there(path: &Path) -> PathBuf {
    path.ancestors()
        .skip(1)
        .find_map(|up| Some(up.canonicalize().ok()?.join(path.strip_prefix(up).ok()?)))
        .unwrap_or_else(|| path.to_owned())
}

/// The sign-ins in the copy at `from`, without this computer's own.
fn archived_credentials(
    from: &Path,
) -> Result<Option<serde_json::Map<String, serde_json::Value>>, Box<dyn Error>> {
    let bytes = match fs::read(from.join(CREDENTIALS)) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    let mut entries: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(&bytes)?;
    entries.retain(|id, _| !MACHINE.contains(&id.as_str()));
    Ok(Some(entries))
}

/// Bots keep their folder's full path. One under another computer's data folder, or where it
/// kept them (`WORKSPACES_AT`), is the same folder in this one's `workspaces`.
fn repoint(c: &Connection, at: Option<&Path>, workspaces: &Path) -> rusqlite::Result<()> {
    let moved = |path: &str| -> Option<String> {
        // Copied from wherever that computer kept them (`take`), maybe on another system.
        let kept = at.map(|at| at.to_string_lossy()).and_then(|at| {
            let at = at.strip_prefix(r"\\?\").unwrap_or(&at);
            let plain_path = path.strip_prefix(r"\\?\").unwrap_or(path);
            let trimmed = at.trim_end_matches(['/', '\\']);
            let rest = if let Some(rest) = plain_path.strip_prefix(trimmed) {
                rest
            } else if plain_path.len() >= trimmed.len()
                && plain_path.is_char_boundary(trimmed.len())
                && plain_path[..trimmed.len()].eq_ignore_ascii_case(trimmed)
            {
                &plain_path[trimmed.len()..]
            } else {
                return None;
            };
            rest.starts_with(['/', '\\'])
                .then_some(path.len() - rest.len())
        });
        let at = match kept {
            Some(at) => at,
            None => ["data/bot-workspaces/", "data\\bot-workspaces\\"]
                .iter()
                .filter_map(|marker| path.rfind(marker).map(|at| at + marker.len()))
                .max()?,
        };
        let mut new = workspaces.to_path_buf();
        new.extend(
            path[at..]
                .split(['/', '\\'])
                .filter(|part| !part.is_empty()),
        );
        Some(new.to_string_lossy().into_owned()).filter(|new| new != path)
    };
    // Every engine session stayed on the other computer, a Bot on its own folder's too.
    rewrite(c, moved, true)
}

/// Every Bot folder `moved` names a new place for, in each table that keeps one and in what each
/// run changed, whose earlier contents (`checkpoints`) follow. Engine sessions stay with the old
/// path, so those Bots (or `all`) resume none: the next run takes the history over.
pub fn rewrite(
    c: &Connection,
    moved: impl Fn(&str) -> Option<String>,
    all: bool,
) -> rusqlite::Result<()> {
    let tx = c.unchecked_transaction()?;
    let mut bots = Vec::new();
    let mut folders = HashSet::new();
    for table in ["bots", "managed_bot_workspaces", "task_context"] {
        if !crate::schema::table_exists(&tx, table)? {
            continue;
        }
        let rows = tx
            .prepare(&format!(
                "SELECT rowid, project FROM {table} WHERE project IS NOT NULL"
            ))?
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        for (row, project) in rows {
            if let Some(new) = moved(&project) {
                // A run's context refuses updates (task_context.rs), so it is written anew.
                let write = if table == "task_context" {
                    "INSERT OR REPLACE INTO task_context(task_id,provider,project,generation) \
                     SELECT task_id,provider,?1,generation FROM task_context WHERE rowid=?2"
                        .to_owned()
                } else {
                    format!("UPDATE {table} SET project=?1 WHERE rowid=?2")
                };
                tx.execute(&write, rusqlite::params![new, row])?;
                if table == "bots" {
                    bots.push(row);
                }
                folders.insert((project, new));
            }
        }
    }
    crate::bot_config::move_aside_records(&tx, &moved)?;
    if crate::schema::table_exists(&tx, "events")? {
        let roots = tx
            .prepare(
                "SELECT id,CASE WHEN json_valid(data) THEN json_extract(data,'$.root') END
                 FROM events WHERE kind='file_changes'",
            )?
            .query_map([], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut write =
            tx.prepare("UPDATE events SET data=json_set(data,'$.root',?1) WHERE id=?2")?;
        for (id, root) in roots {
            let Some(root) = root else { continue };
            if let Some(new) = moved(&root) {
                // Compared with the canonical path, which has this prefix on Windows.
                let verbatim = r"\\?\";
                let new = if root.starts_with(verbatim) && !new.starts_with(verbatim) {
                    format!("{verbatim}{new}")
                } else {
                    new
                };
                write.execute(rusqlite::params![new, id])?;
            }
        }
    }
    let versions = crate::schema::table_exists(&tx, "bot_execution_versions")?;
    if versions && all {
        tx.execute(
            "INSERT INTO bot_execution_versions SELECT id,1 FROM bots WHERE true
             ON CONFLICT(bot_id) DO UPDATE SET generation=generation+1",
            [],
        )?;
    } else if versions {
        for row in bots {
            tx.execute(
                "INSERT INTO bot_execution_versions SELECT id,1 FROM bots WHERE rowid=?1
                 ON CONFLICT(bot_id) DO UPDATE SET generation=generation+1",
                [row],
            )?;
        }
    }
    tx.commit()?;
    let data = c.path().map(Path::new).and_then(Path::parent);
    for (old, new) in &folders {
        if let Some(Err(e)) = data.map(|data| crate::checkpoints::follow(data, old, new)) {
            eprintln!("The earlier contents of {new}'s files stayed behind: {e}");
        }
    }
    Ok(())
}

/// Whether no database was written after the copy at `backup` was started. Its folder is made
/// before copying begins, so its creation time is when the copy was taken; without creation
/// times, the folder's last change is close enough. An empty write-ahead log is only one the
/// server opened.
fn unchanged_since(data: &Path, backup: &Path) -> bool {
    let Ok(taken) = backup
        .metadata()
        .and_then(|m| m.created().or_else(|_| m.modified()))
    else {
        return false;
    };
    FILES
        .iter()
        .flat_map(|file| [data.join(file), data.join(format!("{file}-wal"))])
        .filter_map(|p| p.metadata().ok())
        .filter(|m| m.len() > 0)
        .all(|m| m.modified().is_ok_and(|changed| changed <= taken))
}

/// `YYYYMMDD-HHMMSS`, as `take` names them.
fn stamped(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() >= 15 && b[8] == b'-' && b[..8].iter().chain(&b[9..15]).all(u8::is_ascii_digit)
}

fn is_version_digits(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 32
        && !s.starts_with('.')
        && !s.ends_with('.')
        && !s.contains("..")
        && s.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

fn is_upgrade_suffix(suffix: &str) -> bool {
    let Some(rest) = suffix.strip_prefix("-before-v") else {
        return false;
    };
    match rest.split_once("-from-v") {
        Some((to, from)) => is_version_digits(to) && is_version_digits(from),
        None => is_version_digits(rest),
    }
}

fn manual_collision_seq(suffix: &str) -> Option<u32> {
    if suffix == "-manual" || suffix == "-manual-full" {
        return Some(1);
    }
    let rest = suffix.strip_prefix('-')?;
    let digits = rest
        .strip_suffix("-manual-full")
        .or_else(|| rest.strip_suffix("-manual"))?;
    if digits.is_empty()
        || digits.len() > 6
        || digits.starts_with('0')
        || !digits.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    digits.parse::<u32>().ok().filter(|&n| n >= 2)
}

fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| !workspace_fs::is_link(&m) && m.file_type().is_dir())
}

/// Finished copies of one kind, oldest first: daily ones, or the ones taken before upgrades.
/// Only names `take` makes count, so other folders someone put here are left alone. Copies
/// dated ahead of the clock were made under a wrong clock, so they count as the oldest.
fn backups(into: &Path, upgrades: bool) -> Vec<PathBuf> {
    copies(into, |suffix| {
        if upgrades {
            is_upgrade_suffix(suffix)
        } else {
            suffix.is_empty()
        }
    })
}

/// Whether an import kept this copy, named `-before-move`, or `-2-before-move` within a second.
fn is_replaced_suffix(suffix: &str) -> bool {
    suffix.strip_suffix("-before-move").is_some_and(|n| {
        n.is_empty()
            || n.strip_prefix('-')
                .is_some_and(|n| n.parse::<u32>().is_ok_and(|seq| n == seq.to_string()))
    })
}

fn copies(into: &Path, of_kind: impl Fn(&str) -> bool) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(into)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            is_real_dir(p) && stamped(&name) && of_kind(&name[15..])
        })
        .collect();
    found.sort_by_key(|p| std::cmp::Reverse(age(p).unwrap_or(Duration::MAX)));
    found
}

fn manual_backups(into: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(into)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            is_real_dir(p) && backup_kind(&name) == Some("manual")
        })
        .collect();
    found.sort_by(|a, b| {
        let ord = std::cmp::Reverse(age(a).unwrap_or(Duration::MAX))
            .cmp(&std::cmp::Reverse(age(b).unwrap_or(Duration::MAX)));
        ord.then_with(|| {
            let a_name = a.file_name().unwrap_or_default().to_string_lossy();
            let b_name = b.file_name().unwrap_or_default().to_string_lossy();
            let a_key = (
                a_name.get(..15).unwrap_or(""),
                a_name.get(15..).and_then(manual_collision_seq).unwrap_or(0),
            );
            let b_key = (
                b_name.get(..15).unwrap_or(""),
                b_name.get(15..).and_then(manual_collision_seq).unwrap_or(0),
            );
            a_key.cmp(&b_key)
        })
    });
    found
}

/// `remove_dir_all`, through folders their owner may not write to and files locked in Finder as
/// well: a copy keeps its source's modes and flags, and Go's module cache for one is read-only.
pub fn remove_tree(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fn clear_flags(path: &Path) {
        #[cfg(target_os = "macos")]
        if let Ok(path) =
            std::ffi::CString::new(std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str()))
        {
            // SAFETY: `path` is a NUL-terminated string that outlives the call.
            unsafe { libc::lchflags(path.as_ptr(), 0) };
        }
        #[cfg(not(target_os = "macos"))]
        let _ = path;
    }
    #[cfg(unix)]
    fn unlock(dir: &Path) -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        clear_flags(dir);
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                unlock(&entry.path())?;
            } else {
                clear_flags(&entry.path());
            }
        }
        Ok(())
    }
    match fs::remove_dir_all(path) {
        #[cfg(unix)]
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied && is_real_dir(path) => {
            unlock(path)?;
            fs::remove_dir_all(path)
        }
        removed => removed,
    }
}

/// Best effort: a copy that will not go must not fail the one just finished.
fn prune(into: &Path) {
    let remove = |old: &Path| {
        if let Err(e) = remove_tree(old) {
            eprintln!("backup: could not remove {}: {e}", old.display());
        }
        invalidate_size_cache(old);
    };
    // Daily copies made while the disk with the Bots' folders is away hold none of them. They
    // are counted apart, so they never push out the ones that do. So are those that left out a
    // Bot's folder another one holds.
    let daily = backups(into, false);
    let lacks = |copy: &Path| {
        let left_out: Vec<String> = fs::read(copy.join(LEFT_OUT))
            .ok()
            .and_then(|names| serde_json::from_slice(&names).ok())
            .unwrap_or_default();
        left_out.iter().any(|name| {
            let held = |other: &PathBuf| present(&other.join(WORKSPACES).join(name));
            daily.iter().any(held)
        })
    };
    let (full, bare): (Vec<_>, Vec<_>) = daily
        .iter()
        .cloned()
        .partition(|copy| holds_folders(copy) && !lacks(copy));
    for (found, keep) in [
        (full, KEEP_DAILY),
        (bare, KEEP_DAILY),
        (backups(into, true), KEEP),
        (manual_backups(into), MAX_MANUAL_BACKUPS),
        (copies(into, is_replaced_suffix), KEEP_REPLACED),
    ] {
        for old in &found[..found.len().saturating_sub(keep)] {
            remove(old);
        }
    }
}

fn holds_folders(copy: &Path) -> bool {
    fs::read_dir(copy.join(WORKSPACES)).is_ok_and(|mut folders| folders.next().is_some())
}

fn folder_names(workspaces: &Path) -> impl Iterator<Item = String> {
    let entries = fs::read_dir(workspaces).into_iter().flatten().flatten();
    entries
        .filter(|entry| is_real_dir(&entry.path()))
        .filter_map(|entry| entry.file_name().into_string().ok())
}

/// How long ago it was made; none for a time ahead of the clock, so a clock set back
/// cannot leave a copy that always looks new.
fn age(p: &Path) -> Option<Duration> {
    SystemTime::now()
        .duration_since(p.metadata().ok()?.modified().ok()?)
        .ok()
}

fn due(into: &Path) -> bool {
    backups(into, false)
        .iter()
        .filter_map(|p| age(p))
        .min()
        .is_none_or(|age| age >= DAY)
}

pub struct Daily {
    wake: std::sync::Arc<tokio::sync::Notify>,
    task: tokio::task::JoinHandle<()>,
}

impl Daily {
    /// Wake an idle worker and let any in-progress copy finish before moving its data.
    pub async fn stop(self) {
        self.wake.notify_one();
        if let Err(error) = self.task.await {
            eprintln!("Daily backup worker ended unexpectedly: {error}");
        }
    }
}

/// Checks every hour, so a computer that sleeps or restarts still gets its daily copy.
pub fn spawn_daily(
    data: PathBuf,
    workspaces: PathBuf,
    into: PathBuf,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Daily {
    let wake = std::sync::Arc::new(tokio::sync::Notify::new());
    let woken = wake.clone();
    let task = tokio::spawn(async move {
        while !stop.load(std::sync::atomic::Ordering::SeqCst) {
            let into = into.clone();
            if due(&into) {
                let (data, workspaces) = (data.clone(), workspaces.clone());
                match tokio::task::spawn_blocking(move || {
                    take(&data, &workspaces, &into, "", Scope::Daily).map_err(|e| e.to_string())
                })
                .await
                {
                    Ok(Err(e)) => eprintln!("Daily backup failed: {e}"),
                    Err(e) => eprintln!("Daily backup failed: {e}"),
                    Ok(Ok(_)) => {}
                }
            }
            tokio::select! {
                () = woken.notified() => break,
                () = tokio::time::sleep(Duration::from_secs(60 * 60)) => {}
            }
        }
    });
    Daily { wake, task }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct BackupEntry {
    pub id: String,
    pub created_at: i64,
    pub size: u64,
    pub kind: &'static str,
    pub includes_space: bool,
}

#[derive(Debug, Default, serde::Deserialize)]
pub struct CreateBackupRequest {
    #[serde(default)]
    pub include_space: bool,
}

fn backup_kind(name: &str) -> Option<&'static str> {
    if !stamped(name)
        || name.contains(['/', '\\', '\0'])
        || name.contains("..")
        || name.chars().any(char::is_control)
    {
        return None;
    }
    let suffix = &name[15..];
    if suffix.is_empty() {
        Some("daily")
    } else if is_upgrade_suffix(suffix) {
        Some("upgrade")
    } else if manual_collision_seq(suffix).is_some() {
        Some("manual")
    } else {
        None
    }
}

pub fn is_managed_backup_name(name: &str) -> bool {
    !name.is_empty() && backup_kind(name).is_some()
}

fn parse_stamp_ms(id: &str) -> Option<i64> {
    if !stamped(id) {
        return None;
    }
    let local = format!(
        "{}-{}-{} {}:{}:{}",
        &id[0..4],
        &id[4..6],
        &id[6..8],
        &id[9..11],
        &id[11..13],
        &id[13..15],
    );
    Connection::open_in_memory()
        .ok()
        .and_then(|c| {
            c.query_row(
                "SELECT CAST(strftime('%s', ?1, 'utc') AS INTEGER) * 1000",
                [&local],
                |r| r.get::<_, Option<i64>>(0),
            )
            .ok()
            .flatten()
        })
        .or_else(|| {
            let iso = format!(
                "{}-{}-{}T{}:{}:{}.000Z",
                &id[0..4],
                &id[4..6],
                &id[6..8],
                &id[9..11],
                &id[11..13],
                &id[13..15],
            );
            crate::usage::millis(&iso)
        })
}

fn entry_created_at(modified: Option<SystemTime>, id: &str) -> i64 {
    modified
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .or_else(|| parse_stamp_ms(id))
        .unwrap_or(0)
}

fn invalidate_size_cache(path: &Path) {
    DIR_SIZE_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(path);
}

fn dir_size_bounded(root: &Path, deadline: Instant) -> u64 {
    let Ok(meta) = fs::symlink_metadata(root) else {
        return 0;
    };
    if workspace_fs::is_link(&meta) {
        return 0;
    }
    let ft = meta.file_type();
    if ft.is_file() {
        return meta.len();
    }
    if !ft.is_dir() {
        return 0;
    }
    let mut total: u64 = 0;
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_owned(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        if Instant::now() >= deadline {
            break;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if Instant::now() >= deadline {
                return total;
            }
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if workspace_fs::is_link(&meta) {
                continue;
            }
            let ft = meta.file_type();
            if ft.is_file() {
                total = total.saturating_add(meta.len());
            } else if ft.is_dir() && depth < MAX_DIR_DEPTH {
                stack.push((path, depth + 1));
            }
        }
    }
    total
}

fn cached_dir_size(path: &Path, modified: Option<SystemTime>, deadline: Instant) -> u64 {
    {
        let cache = DIR_SIZE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&(cached_mtime, cached_size)) = cache.get(path) {
            if cached_mtime == modified {
                return cached_size;
            }
        }
    }
    let size = dir_size_bounded(path, deadline);
    if Instant::now() < deadline {
        let mut cache = DIR_SIZE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if cache.len() >= MAX_SIZE_CACHE {
            cache.clear();
        }
        cache.insert(path.to_owned(), (modified, size));
    }
    size
}

fn entry_for_dir(path: &Path, deadline: Instant) -> Option<BackupEntry> {
    let meta = fs::symlink_metadata(path).ok()?;
    if workspace_fs::is_link(&meta) || !meta.file_type().is_dir() {
        return None;
    }
    let id = path.file_name()?.to_string_lossy().into_owned();
    let kind = backup_kind(&id)?;
    let modified = meta.modified().ok();
    let includes_space = fs::symlink_metadata(path.join(SPACE))
        .is_ok_and(|m| !workspace_fs::is_link(&m) && m.file_type().is_dir())
        || id.ends_with("-manual-full");
    Some(BackupEntry {
        created_at: entry_created_at(modified, &id),
        size: cached_dir_size(path, modified, deadline),
        kind,
        includes_space,
        id,
    })
}

pub fn list_all(into: &Path) -> Vec<BackupEntry> {
    let deadline = Instant::now() + DIR_SIZE_TIMEOUT;
    let mut entries: Vec<BackupEntry> = fs::read_dir(into)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| entry_for_dir(&e.path(), deadline))
        .collect();
    entries.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| b.id.cmp(&a.id))
    });
    entries
}

#[derive(Debug)]
enum ManualBackupError {
    Busy,
    NoSpace(String),
    Failed(String),
}

fn estimate_manual_backup_bytes(
    data: &Path,
    workspaces: &Path,
    space: Option<&Path>,
    deadline: Instant,
) -> u64 {
    let mut total = 0u64;
    for rel in FILES.iter().chain(&[USAGE, CREDENTIALS]) {
        if let Ok(meta) = fs::symlink_metadata(data.join(rel)) {
            if !workspace_fs::is_link(&meta) && meta.file_type().is_file() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    if !cfg!(target_os = "macos") {
        total = total.saturating_add(dir_size_bounded(workspaces, deadline));
        if let Some(space) = space {
            total = total.saturating_add(dir_size_bounded(space, deadline));
            total = total.saturating_add(dir_size_bounded(&data.join(SPACE_KEEP), deadline));
        }
    }
    total
}

fn has_sufficient_free_space(needed: u64, available: Option<u64>) -> bool {
    available.is_none_or(|avail| avail >= needed.saturating_add(MIN_FREE_HEADROOM))
}

fn check_free_space(into: &Path, needed: u64) -> Result<(), ManualBackupError> {
    let probe = into.ancestors().find(|p| p.exists()).unwrap_or(into);
    let available = crate::storage::free(probe);
    if !has_sufficient_free_space(needed, available) {
        return Err(ManualBackupError::NoSpace(format!(
            "insufficient disk space: need {} bytes, available {:?} bytes",
            needed.saturating_add(MIN_FREE_HEADROOM),
            available,
        )));
    }
    Ok(())
}

fn create_manual_backup_locked(
    lock: &BackupGuard,
    data: &Path,
    workspaces: &Path,
    space: &Path,
    into: &Path,
    include_space: bool,
) -> Result<BackupEntry, ManualBackupError> {
    let needed = estimate_manual_backup_bytes(
        data,
        workspaces,
        include_space.then_some(space),
        Instant::now() + Duration::from_secs(5),
    );
    check_free_space(into, needed)?;
    let (label, scope) = if include_space {
        (MANUAL_FULL_LABEL, Scope::Move(space))
    } else {
        (MANUAL_LABEL, Scope::Daily)
    };
    let path = take_locked(lock, data, workspaces, into, label, scope)
        .map_err(|e| ManualBackupError::Failed(e.to_string()))?;
    entry_for_dir(&path, Instant::now() + DIR_SIZE_TIMEOUT)
        .ok_or_else(|| ManualBackupError::Failed("backup entry missing".into()))
}

fn try_create_manual_backup(
    data: &Path,
    workspaces: &Path,
    space: &Path,
    into: &Path,
    include_space: bool,
) -> Result<BackupEntry, ManualBackupError> {
    let guard = try_lock_backup(into).ok_or(ManualBackupError::Busy)?;
    create_manual_backup_locked(&guard, data, workspaces, space, into, include_space)
}

#[cfg(test)]
fn create_manual_backup(
    data: &Path,
    workspaces: &Path,
    space: &Path,
    into: &Path,
    include_space: bool,
) -> Result<BackupEntry, Box<dyn Error>> {
    let guard = lock_backup(into);
    create_manual_backup_locked(&guard, data, workspaces, space, into, include_space).map_err(
        |err| match err {
            ManualBackupError::Busy => io::Error::other("backup busy").into(),
            ManualBackupError::NoSpace(msg) | ManualBackupError::Failed(msg) => {
                io::Error::other(msg).into()
            }
        },
    )
}

fn delete_backup_in(into: &Path, id: &str) -> Result<(), crate::ApiError> {
    if !is_managed_backup_name(id) {
        return Err(crate::ApiError(
            axum::http::StatusCode::BAD_REQUEST,
            "无效的备份名称".into(),
        ));
    }
    let _guard = lock_backup(into);
    let target = into.join(id);
    let meta = match fs::symlink_metadata(&target) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Err(crate::ApiError(
                axum::http::StatusCode::NOT_FOUND,
                "找不到该备份".into(),
            ));
        }
        Err(_) => {
            return Err(crate::ApiError(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "删除备份失败".into(),
            ));
        }
    };
    if workspace_fs::is_link(&meta) || !meta.file_type().is_dir() {
        return Err(crate::ApiError(
            axum::http::StatusCode::BAD_REQUEST,
            "无效的备份名称".into(),
        ));
    }
    remove_tree(&target).map_err(|_| {
        crate::ApiError(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "删除备份失败".into(),
        )
    })?;
    invalidate_size_cache(&target);
    Ok(())
}

fn ensure_backup_allowed(a: &crate::App) -> Result<(), crate::ApiError> {
    if a.hooks.policy().member(a).is_some() || a.hooks.policy().shared(a) {
        return Err(forbidden());
    }
    Ok(())
}

async fn list_all_dedup(into: PathBuf) -> Result<ListSnapshot, ()> {
    let mut rx = {
        let mut active = LIST_IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = active.get(&into) {
            existing.clone()
        } else {
            let (tx, rx) = tokio::sync::watch::channel(None);
            active.insert(into.clone(), rx.clone());
            let key = into.clone();
            tokio::spawn(async move {
                let result = tokio::task::spawn_blocking(move || Arc::new(list_all(&into)))
                    .await
                    .map_err(|_| ());
                let mut active = LIST_IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
                active.remove(&key);
                tx.send_replace(Some(result));
            });
            rx
        }
    };
    let result = rx.wait_for(Option::is_some).await.map_err(|_| ())?;
    result.as_ref().cloned().ok_or(())?
}

pub async fn list_route(
    axum::extract::State(a): axum::extract::State<crate::App>,
) -> crate::ApiResult {
    ensure_backup_allowed(&a)?;
    let into = app_dir(&a);
    let backups = list_all_dedup(into.clone()).await.map_err(|_| {
        crate::ApiError(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "读取备份列表失败".into(),
        )
    })?;
    let last_backup_at = backups.first().map(|b| b.created_at);
    Ok(axum::Json(serde_json::json!({
        "directory": into.to_string_lossy(),
        "last_backup_at": last_backup_at,
        "auto_scope": "daily",
        "auto_includes_space": false,
        "backups": &*backups,
    })))
}

pub async fn create_route(
    axum::extract::State(a): axum::extract::State<crate::App>,
    body: Option<axum::Json<CreateBackupRequest>>,
) -> crate::ApiResult {
    ensure_backup_allowed(&a)?;
    let include_space = body
        .map(|axum::Json(req)| req.include_space)
        .unwrap_or(false);
    if include_space {
        a.space.live.flush();
    }
    let data = a.data_dir();
    let workspaces = (*a.workspace_root).clone();
    let space = a.space.root.clone();
    let into = app_dir(&a);
    let entry = tokio::task::spawn_blocking(move || {
        try_create_manual_backup(&data, &workspaces, &space, &into, include_space)
    })
    .await
    .map_err(|e| {
        eprintln!("manual backup join error: {e}");
        crate::ApiError(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "创建备份失败".into(),
        )
    })?
    .map_err(|e| match e {
        ManualBackupError::Busy => crate::ApiError(
            axum::http::StatusCode::CONFLICT,
            "另一项备份操作还没结束，稍后再试".into(),
        ),
        ManualBackupError::NoSpace(msg) => {
            eprintln!("manual backup skipped: {msg}");
            crate::ApiError(
                axum::http::StatusCode::INSUFFICIENT_STORAGE,
                "磁盘空间不够，腾出空间后再备份".into(),
            )
        }
        ManualBackupError::Failed(msg) => {
            eprintln!("manual backup failed: {msg}");
            crate::ApiError(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "创建备份失败".into(),
            )
        }
    })?;
    Ok(axum::Json(serde_json::json!({
        "backup": entry,
    })))
}

pub async fn delete_route(
    axum::extract::State(a): axum::extract::State<crate::App>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> crate::ApiResult {
    ensure_backup_allowed(&a)?;
    if let Some(error) = a.export_only_error() {
        return Err(error);
    }
    if !is_managed_backup_name(&id) {
        return Err(crate::ApiError(
            axum::http::StatusCode::BAD_REQUEST,
            "无效的备份名称".into(),
        ));
    }
    let into = app_dir(&a);
    let target_id = id.clone();
    tokio::task::spawn_blocking(move || delete_backup_in(&into, &target_id))
        .await
        .map_err(|_| {
            crate::ApiError(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "删除备份失败".into(),
            )
        })??;
    Ok(axum::Json(serde_json::json!({
        "deleted": id,
    })))
}

fn write_tar_octal(field: &mut [u8], value: u64) -> io::Result<()> {
    let width = field.len().saturating_sub(1);
    let octal = format!("{value:0width$o}");
    if octal.len() > width {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "tar numeric header field overflow",
        ));
    }
    field[..width].copy_from_slice(octal.as_bytes());
    field[width] = 0;
    Ok(())
}

fn split_ustar_path(path: &str) -> Option<(&str, &str)> {
    let bytes = path.as_bytes();
    if bytes.contains(&0) {
        return None;
    }
    if bytes.len() <= 100 {
        return Some(("", path));
    }
    if bytes.len() > 256 {
        return None;
    }
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'/' {
            let prefix = &path[..idx];
            let name = &path[idx + 1..];
            if !prefix.is_empty() && prefix.len() <= 155 && !name.is_empty() && name.len() <= 100 {
                return Some((prefix, name));
            }
        }
    }
    None
}

fn format_pax_record(key: &str, value: &str) -> Vec<u8> {
    let suffix = format!(" {key}={value}\n");
    let mut digits = 1usize;
    loop {
        let total = digits + suffix.len();
        let prefix = total.to_string();
        if prefix.len() == digits {
            let mut out = prefix.into_bytes();
            out.extend_from_slice(suffix.as_bytes());
            return out;
        }
        digits = prefix.len();
    }
}

fn build_ustar_header(
    prefix: &str,
    name: &str,
    mode: u32,
    size: u64,
    mtime: u64,
    typeflag: u8,
) -> io::Result<[u8; 512]> {
    let mut header = [0u8; 512];
    let name_bytes = name.as_bytes();
    let prefix_bytes = prefix.as_bytes();
    if name_bytes.len() > 100 || prefix_bytes.len() > 155 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "ustar header name overflow",
        ));
    }
    header[..name_bytes.len()].copy_from_slice(name_bytes);
    write_tar_octal(&mut header[100..108], u64::from(mode & 0o7777))?;
    write_tar_octal(&mut header[108..116], 0)?;
    write_tar_octal(&mut header[116..124], 0)?;
    write_tar_octal(&mut header[124..136], size)?;
    write_tar_octal(&mut header[136..148], mtime)?;
    header[148..156].fill(b' ');
    header[156] = typeflag;
    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");
    header[329..337].copy_from_slice(b"0000000\0");
    header[337..345].copy_from_slice(b"0000000\0");
    header[345..345 + prefix_bytes.len()].copy_from_slice(prefix_bytes);
    let sum: u32 = header.iter().map(|&b| u32::from(b)).sum();
    let chk = format!("{sum:06o}\0 ");
    header[148..156].copy_from_slice(chk.as_bytes());
    Ok(header)
}

fn write_tar_padding(out: &mut impl io::Write, size: u64) -> io::Result<()> {
    let rem = (size % 512) as usize;
    if rem != 0 {
        let zeros = [0u8; 512];
        out.write_all(&zeros[..512 - rem])?;
    }
    Ok(())
}

fn write_tar_entry_header(
    out: &mut impl io::Write,
    rel_path: &str,
    mode: u32,
    size: u64,
    mtime: u64,
    typeflag: u8,
) -> io::Result<()> {
    // The ustar size field has eleven octal digits. Use the reader's PAX
    // size override for an individual file of 8 GiB or more.
    let large = size >= 1 << 33;
    if !large {
        if let Some((prefix, name)) = split_ustar_path(rel_path) {
            let header = build_ustar_header(prefix, name, mode, size, mtime, typeflag)?;
            return out.write_all(&header);
        }
    }
    let mut pax_payload = format_pax_record("path", rel_path);
    if large {
        pax_payload.extend(format_pax_record("size", &size.to_string()));
    }
    let pax_header = build_ustar_header(
        "",
        "PaxHeaders/entry",
        0o644,
        pax_payload.len() as u64,
        mtime,
        b'x',
    )?;
    out.write_all(&pax_header)?;
    out.write_all(&pax_payload)?;
    write_tar_padding(out, pax_payload.len() as u64)?;
    let fallback_end = rel_path.floor_char_boundary(99.min(rel_path.len()));
    let fallback = if fallback_end == 0 {
        "entry"
    } else {
        &rel_path[..fallback_end]
    };
    let header = build_ustar_header(
        "",
        fallback,
        mode,
        if large { 0 } else { size },
        mtime,
        typeflag,
    )?;
    out.write_all(&header)
}

fn entry_mtime_secs(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs().min(0o77_777_777_777))
}

fn entry_mode(meta: &fs::Metadata, is_dir: bool) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let raw = meta.permissions().mode() & 0o777;
        if is_dir {
            if raw == 0 {
                0o700
            } else {
                raw
            }
        } else if raw & 0o111 != 0 {
            0o700
        } else {
            0o600
        }
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        if is_dir {
            0o700
        } else {
            0o600
        }
    }
}

/// Legacy snapshots may still contain market sign-ins. Redact only a private
/// copy outside the archive so the source snapshot stays intact.
fn portable_database(path: &Path) -> io::Result<fs::File> {
    let source = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(io::Error::other)?;
    if !crate::schema::table_exists(&source, "market_state").map_err(io::Error::other)?
        || !source
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM market_state WHERE key IN ('token','key'))",
                [],
                |row| row.get::<_, bool>(0),
            )
            .map_err(io::Error::other)?
    {
        return fs::File::open(path);
    }
    let dir = path
        .parent()
        .and_then(Path::parent)
        .ok_or(io::ErrorKind::InvalidInput)?;
    let copy = tempfile::NamedTempFile::new_in(dir)?;
    source
        .execute("VACUUM INTO ?1", [copy.path().to_string_lossy()])
        .map_err(io::Error::other)?;
    {
        let db = Connection::open(copy.path()).map_err(io::Error::other)?;
        db.execute_batch(
            "PRAGMA trusted_schema=OFF;
            PRAGMA journal_mode=DELETE;
            PRAGMA secure_delete=ON;
            DELETE FROM market_state WHERE key IN ('token','key');",
        )
        .map_err(io::Error::other)?;
    }
    Ok(copy.into_file())
}

fn write_tar_gz(
    source_dir: &Path,
    writer: impl io::Write,
    include_secrets: bool,
) -> io::Result<()> {
    use std::io::Write;
    let vault = crate::vault::personal_path(source_dir);
    let mut encoder = flate2::write::GzEncoder::new(writer, flate2::Compression::fast());
    let mut remaining_entries = MAX_ARCHIVE_ENTRIES;
    let mut remaining_size = transfer::MAX_SIZE;
    let mut stack = vec![(source_dir.to_path_buf(), String::new())];
    while let Some((dir, rel_prefix)) = stack.pop() {
        let mut entries: Vec<(String, PathBuf)> = Vec::new();
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "non-UTF-8 filename"))?;
            if name.is_empty() || name.contains(['/', '\\', '\0']) {
                continue;
            }
            entries.push((name, entry.path()));
        }
        // Push in reverse so pop() visits entries in deterministic ascending lexicographic order.
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        let mut subdirs = Vec::new();
        for (name, path) in entries {
            if !include_secrets
                && rel_prefix.is_empty()
                && (name == CREDENTIALS
                    || name == "market.key"
                    || name == "market.sqlite3"
                    || path == vault.with_extension("key")
                    || path == vault.with_extension("bin"))
            {
                continue;
            }
            let meta = match fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            if workspace_fs::is_link(&meta) {
                continue;
            }
            let rel = if rel_prefix.is_empty() {
                name
            } else {
                format!("{rel_prefix}/{name}")
            };
            let ft = meta.file_type();
            let mtime = entry_mtime_secs(&meta);
            if !ft.is_dir() && !ft.is_file() {
                continue;
            }
            remaining_entries = remaining_entries
                .checked_sub(1)
                .ok_or(io::ErrorKind::FileTooLarge)?;
            sanitize_archive_rel_path(&rel, ft.is_dir())
                .map_err(|message| io::Error::new(io::ErrorKind::InvalidInput, message))?;
            if ft.is_dir() {
                let dir_header_path = format!("{rel}/");
                write_tar_entry_header(
                    &mut encoder,
                    &dir_header_path,
                    entry_mode(&meta, true),
                    0,
                    mtime,
                    b'5',
                )?;
                subdirs.push((path, rel));
            } else {
                let mut file = if !include_secrets && rel == FILES[0] {
                    portable_database(&path)?
                } else {
                    fs::File::open(&path)?
                };
                let file_meta = file.metadata()?;
                let len = file_meta.len();
                remaining_size = remaining_size
                    .checked_sub(len)
                    .ok_or(io::ErrorKind::FileTooLarge)?;
                write_tar_entry_header(
                    &mut encoder,
                    &rel,
                    entry_mode(&file_meta, false),
                    len,
                    mtime,
                    b'0',
                )?;
                let copied = io::copy(&mut io::Read::take(&mut file, len), &mut encoder)?;
                if copied != len {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "file truncated while packing backup archive",
                    ));
                }
                write_tar_padding(&mut encoder, len)?;
            }
        }
        for sub in subdirs.into_iter().rev() {
            stack.push(sub);
        }
    }
    encoder.write_all(&[0u8; 1024])?;
    let mut inner = encoder.finish()?;
    inner.flush()?;
    Ok(())
}

fn pack_backup_in(
    into: &Path,
    id: &str,
    passphrase: age::secrecy::SecretString,
    include_secrets: bool,
) -> Result<transfer::Archive, crate::ApiError> {
    if !matches!(backup_kind(id), Some("manual" | "daily")) {
        return Err(crate::ApiError(
            axum::http::StatusCode::BAD_REQUEST,
            "无效的备份名称".into(),
        ));
    }
    let _guard = lock_backup(into);
    let target = into.join(id);
    let meta = match fs::symlink_metadata(&target) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Err(crate::ApiError(
                axum::http::StatusCode::NOT_FOUND,
                "找不到该备份".into(),
            ));
        }
        Err(_) => {
            return Err(crate::ApiError(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "导出备份失败".into(),
            ));
        }
    };
    if workspace_fs::is_link(&meta) || !meta.file_type().is_dir() {
        return Err(crate::ApiError(
            axum::http::StatusCode::BAD_REQUEST,
            "无效的备份名称".into(),
        ));
    }
    transfer::encrypt(&target, passphrase, include_secrets)
}

struct StreamCapReader<R> {
    inner: R,
    seen: u64,
    limit: u64,
}

impl<R: io::Read> io::Read for StreamCapReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.seen = self.seen.saturating_add(n as u64);
        if self.seen > self.limit {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "decompressed tar stream exceeds the archive limit",
            ));
        }
        Ok(n)
    }
}

fn read_exact_or_eof(reader: &mut impl io::Read, buf: &mut [u8]) -> io::Result<bool> {
    let mut offset = 0;
    while offset < buf.len() {
        match reader.read(&mut buf[offset..]) {
            Ok(0) if offset == 0 => return Ok(false),
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated tar block",
                ));
            }
            Ok(n) => offset += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

fn parse_tar_octal(field: &[u8]) -> Option<u64> {
    if field.first().is_some_and(|&b| b & 0x80 != 0) {
        if field.first().copied() != Some(0x80) {
            return None;
        }
        let mut acc = 0u64;
        for &b in &field[1..] {
            acc = acc.checked_shl(8)?.checked_add(u64::from(b))?;
        }
        return Some(acc);
    }
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    let text = std::str::from_utf8(&field[..end]).ok()?.trim();
    if text.is_empty() {
        return Some(0);
    }
    u64::from_str_radix(text, 8).ok()
}

fn verify_tar_checksum(header: &[u8; 512]) -> bool {
    let Some(expected) = parse_tar_octal(&header[148..156]) else {
        return false;
    };
    let mut unsigned_sum = 0u32;
    let mut signed_sum = 0i32;
    for (idx, &b) in header.iter().enumerate() {
        let byte = if (148..156).contains(&idx) { b' ' } else { b };
        unsigned_sum += u32::from(byte);
        signed_sum += i32::from(byte as i8);
    }
    expected == u64::from(unsigned_sum)
        || (signed_sum >= 0 && expected == u64::try_from(signed_sum).unwrap_or(u64::MAX))
}

fn decode_cstr_utf8(field: &[u8]) -> Option<&str> {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    std::str::from_utf8(&field[..end]).ok()
}

fn ustar_path(header: &[u8; 512]) -> Option<String> {
    let name = decode_cstr_utf8(&header[..100])?;
    let is_ustar = &header[257..262] == b"ustar";
    if is_ustar {
        let prefix = decode_cstr_utf8(&header[345..500])?;
        if !prefix.is_empty() {
            return Some(format!("{prefix}/{name}"));
        }
    }
    Some(name.to_owned())
}

fn parse_pax_headers(
    bytes: &[u8],
    is_global: bool,
) -> Result<(Option<String>, Option<u64>), &'static str> {
    let text = std::str::from_utf8(bytes).map_err(|_| "无效的备份归档文件")?;
    let mut cursor = text;
    let mut path_override = None;
    let mut size_override = None;
    while !cursor.is_empty() {
        let (len_str, rest) = cursor.split_once(' ').ok_or("无效的备份归档文件")?;
        let record_len: usize = len_str.parse().map_err(|_| "无效的备份归档文件")?;
        if record_len <= len_str.len() + 2 || record_len > cursor.len() {
            return Err("无效的备份归档文件");
        }
        let body_len = record_len - len_str.len() - 1;
        let record_body = rest.get(..body_len).ok_or("无效的备份归档文件")?;
        let line = record_body.strip_suffix('\n').ok_or("无效的备份归档文件")?;
        let (key, val) = line.split_once('=').ok_or("无效的备份归档文件")?;
        if key == "linkpath" {
            return Err("备份归档包含不安全的链接条目");
        }
        if key == "path" {
            if is_global {
                return Err("备份归档包含不安全的全局路径头");
            }
            path_override = Some(val.to_owned());
        } else if key == "size" && !is_global {
            let sz: u64 = val.parse().map_err(|_| "无效的备份归档文件")?;
            size_override = Some(sz);
        }
        cursor = &cursor[record_len..];
    }
    Ok((path_override, size_override))
}

fn sanitize_archive_rel_path(
    raw: &str,
    allow_empty_dir: bool,
) -> Result<Option<PathBuf>, &'static str> {
    if raw.is_empty() || raw.contains('\0') || raw.contains('\\') {
        return Err("备份归档包含非法路径");
    }
    if raw.starts_with('/') {
        return Err("备份归档包含非法路径");
    }
    if raw.as_bytes().get(1) == Some(&b':') {
        return Err("备份归档包含非法路径");
    }
    let mut clean = PathBuf::new();
    let mut depth = 0usize;
    for part in raw.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err("备份归档包含非法路径");
        }
        // Disallow Windows drive-colon tricks in later segments as well.
        if cfg!(windows) && part.contains(':') {
            return Err("备份归档包含非法路径");
        }
        depth += 1;
        if depth > MAX_DIR_DEPTH {
            return Err("备份归档目录层级过深");
        }
        clean.push(part);
    }
    if clean.as_os_str().is_empty() {
        if allow_empty_dir {
            return Ok(None);
        }
        return Err("备份归档包含非法路径");
    }
    Ok(Some(clean))
}

fn ensure_real_dir_tree(root: &Path, rel_dir: &Path) -> Result<(), &'static str> {
    let mut cur = root.to_path_buf();
    for component in rel_dir.components() {
        let std::path::Component::Normal(part) = component else {
            return Err("备份归档包含非法路径");
        };
        cur.push(part);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if workspace_fs::is_link(&meta) || !meta.file_type().is_dir() {
                    return Err("备份归档包含冲突的目录或链接");
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                service::private_dir(&mut fs::DirBuilder::new())
                    .create(&cur)
                    .map_err(|_| "解压备份失败")?;
            }
            Err(_) => return Err("解压备份失败"),
        }
    }
    Ok(())
}

fn skip_tar_padding(reader: &mut impl io::Read, size: u64) -> Result<(), crate::ApiError> {
    let rem = (size % 512) as usize;
    if rem != 0 {
        let mut pad = [0u8; 512];
        if !read_exact_or_eof(reader, &mut pad[..512 - rem]).map_err(map_extract_io_err)? {
            return Err(crate::bad("无效的备份归档文件"));
        }
    }
    Ok(())
}

fn map_extract_io_err(err: io::Error) -> crate::ApiError {
    if err.kind() == io::ErrorKind::FileTooLarge {
        crate::ApiError(
            axum::http::StatusCode::PAYLOAD_TOO_LARGE,
            "备份文件太大或磁盘空间不足。".into(),
        )
    } else {
        crate::bad("无效的备份归档文件")
    }
}

fn extract_limited(reader: impl io::Read, dest: &Path, limit: u64) -> Result<(), crate::ApiError> {
    let gz = flate2::read::GzDecoder::new(reader);
    let mut tar = StreamCapReader {
        inner: gz,
        seen: 0,
        limit: limit.saturating_add(64 * 1024 * 1024),
    };
    let mut total_payload = 0u64;
    let mut entries = 0usize;
    let mut saw_any_block = false;
    let mut pax_path: Option<String> = None;
    let mut pax_size: Option<u64> = None;
    let mut gnu_long_path: Option<String> = None;

    loop {
        let mut header = [0u8; 512];
        let got = read_exact_or_eof(&mut tar, &mut header).map_err(map_extract_io_err)?;
        if !got {
            if !saw_any_block {
                return Err(crate::bad("无效的备份归档文件"));
            }
            break;
        }
        saw_any_block = true;
        if header.iter().all(|&b| b == 0) {
            break;
        }
        if !verify_tar_checksum(&header) {
            return Err(crate::bad("无效的备份归档文件"));
        }
        if header[157..257].iter().any(|&b| b != 0) {
            return Err(crate::bad("备份归档包含不安全的链接条目"));
        }
        let header_size =
            parse_tar_octal(&header[124..136]).ok_or_else(|| crate::bad("无效的备份归档文件"))?;
        let typeflag = header[156];
        match typeflag {
            b'x' | b'g' => {
                if header_size > 64 * 1024 {
                    return Err(crate::bad("无效的备份归档文件"));
                }
                let mut buf = vec![0u8; header_size as usize];
                if !read_exact_or_eof(&mut tar, &mut buf).map_err(map_extract_io_err)? {
                    return Err(crate::bad("无效的备份归档文件"));
                }
                skip_tar_padding(&mut tar, header_size)?;
                let (p, s) = parse_pax_headers(&buf, typeflag == b'g').map_err(crate::bad)?;
                if typeflag == b'x' {
                    if p.is_some() {
                        pax_path = p;
                    }
                    if s.is_some() {
                        pax_size = s;
                    }
                }
                continue;
            }
            b'L' => {
                if header_size == 0 || header_size > 4096 {
                    return Err(crate::bad("无效的备份归档文件"));
                }
                let mut buf = vec![0u8; header_size as usize];
                if !read_exact_or_eof(&mut tar, &mut buf).map_err(map_extract_io_err)? {
                    return Err(crate::bad("无效的备份归档文件"));
                }
                skip_tar_padding(&mut tar, header_size)?;
                let decoded =
                    decode_cstr_utf8(&buf).ok_or_else(|| crate::bad("无效的备份归档文件"))?;
                gnu_long_path = Some(decoded.to_owned());
                continue;
            }
            b'0' | b'\0' | b'5' => {}
            b'1' | b'2' => {
                return Err(crate::bad("备份归档包含不安全的链接条目"));
            }
            _ => {
                return Err(crate::bad("备份归档包含不支持的条目类型"));
            }
        }

        entries += 1;
        if entries > MAX_ARCHIVE_ENTRIES {
            return Err(crate::bad("备份归档包含过多文件"));
        }

        let raw_path = pax_path
            .take()
            .or_else(|| gnu_long_path.take())
            .or_else(|| ustar_path(&header))
            .ok_or_else(|| crate::bad("无效的备份归档文件"))?;
        let size = pax_size.take().unwrap_or(header_size);
        let is_dir = typeflag == b'5' || (raw_path.ends_with('/') && size == 0);
        if is_dir && size != 0 {
            return Err(crate::bad("无效的备份归档文件"));
        }
        let Some(rel) = sanitize_archive_rel_path(&raw_path, is_dir).map_err(crate::bad)? else {
            continue;
        };
        total_payload = total_payload
            .checked_add(size)
            .filter(|&sum| sum <= limit)
            .ok_or_else(|| {
                crate::ApiError(
                    axum::http::StatusCode::PAYLOAD_TOO_LARGE,
                    "备份文件太大或磁盘空间不足。".into(),
                )
            })?;

        if is_dir {
            ensure_real_dir_tree(dest, &rel).map_err(crate::bad)?;
        } else {
            if let Some(parent) = rel.parent().filter(|p| !p.as_os_str().is_empty()) {
                ensure_real_dir_tree(dest, parent).map_err(crate::bad)?;
            }
            let target = dest.join(&rel);
            let mut out =
                service::private_file(fs::OpenOptions::new().write(true).create_new(true))
                    .open(&target)
                    .map_err(|e| {
                        if e.kind() == io::ErrorKind::AlreadyExists {
                            crate::bad("备份归档包含重复或冲突的文件路径")
                        } else {
                            crate::ApiError(
                                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                                "解压备份失败".into(),
                            )
                        }
                    })?;
            let copied = io::copy(&mut io::Read::take(&mut tar, size), &mut out)
                .map_err(map_extract_io_err)?;
            if copied != size {
                return Err(crate::bad("无效的备份归档文件"));
            }
            // The archive's other modes stay out: a restored file is its owner's alone.
            #[cfg(unix)]
            if parse_tar_octal(&header[100..108]).is_some_and(|mode| mode & 0o111 != 0) {
                use std::os::unix::fs::PermissionsExt;
                out.set_permissions(fs::Permissions::from_mode(0o700))
                    .map_err(map_extract_io_err)?;
            }
            skip_tar_padding(&mut tar, size)?;
        }
    }

    // Consume padding through EOF so the gzip decoder verifies the stream CRC and length.
    io::copy(&mut tar, &mut io::sink()).map_err(map_extract_io_err)?;
    if pax_path.is_some() || pax_size.is_some() || gnu_long_path.is_some() {
        return Err(crate::bad("无效的备份归档文件"));
    }
    Ok(())
}

fn resolve_staged_backup_root(staged: &Path) -> Result<PathBuf, crate::ApiError> {
    let has_main_db = |dir: &Path| -> bool {
        fs::symlink_metadata(dir.join(FILES[0]))
            .is_ok_and(|m| !workspace_fs::is_link(&m) && m.file_type().is_file())
    };
    if has_main_db(staged) {
        return Ok(staged.to_path_buf());
    }
    let mut single_dir: Option<PathBuf> = None;
    for entry in fs::read_dir(staged).map_err(|_| crate::bad("无效的备份归档文件"))? {
        let entry = entry.map_err(|_| crate::bad("无效的备份归档文件"))?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|_| crate::bad("无效的备份归档文件"))?;
        if workspace_fs::is_link(&meta) || !meta.file_type().is_dir() {
            return Err(crate::bad("备份归档缺少 genmubot.sqlite3"));
        }
        if single_dir.is_some() {
            return Err(crate::bad("备份归档缺少 genmubot.sqlite3"));
        }
        single_dir = Some(path);
    }
    if let Some(sub) = single_dir.filter(|sub| has_main_db(sub)) {
        return Ok(sub);
    }
    Err(crate::bad("备份归档缺少 genmubot.sqlite3"))
}

fn verify_sqlite_file(path: &Path, check_main_schema: bool) -> Result<(), crate::ApiError> {
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| crate::bad("备份中的数据库文件损坏或无效"))?;
    let quick: String = conn
        .query_row("PRAGMA quick_check(1)", [], |r| r.get(0))
        .map_err(|_| crate::bad("备份中的数据库文件损坏或无效"))?;
    if !quick.eq_ignore_ascii_case("ok") {
        return Err(crate::bad("备份中的数据库文件损坏或无效"));
    }
    if check_main_schema {
        if !crate::schema::table_exists(&conn, "bots")? {
            return Err(crate::bad("备份中的数据库文件损坏或无效"));
        }
        crate::schema::check(&conn).map_err(|e| {
            eprintln!("backup import schema check refused: {e}");
            crate::bad("备份来自不兼容的 Genmubot 版本，请先升级后再导入")
        })?;
    }
    Ok(())
}

type ImportedSignins = Vec<(String, crate::credentials::Entry)>;

fn validate_staged_backup(staged_root: &Path) -> Result<Option<ImportedSignins>, crate::ApiError> {
    verify_sqlite_file(&staged_root.join(FILES[0]), true)?;
    // Upgrade snapshots contain only databases. Importing one would erase all Bot folders.
    if !staged_root.join(WORKSPACES).is_dir() {
        return Err(crate::bad("无效的备份归档文件"));
    }
    // These small metadata files are parsed in memory. They do not inherit
    // the large streaming budget of a Bot's workspace or the main database.
    let vault = crate::vault::personal_path(staged_root);
    for (file, max) in [
        (staged_root.join(CREDENTIALS), 16 * 1024 * 1024),
        (staged_root.join(WORKSPACES_AT), 64 * 1024),
        (vault.with_extension("bin"), 64 * 1024 * 1024),
        (vault.with_extension("key"), 64 * 1024),
    ] {
        if fs::symlink_metadata(file).is_ok_and(|m| m.len() > max) {
            return Err(crate::bad("无效的备份归档文件"));
        }
    }
    for dir in [SPACE, SPACE_KEEP, WORKSPACES, WORK_ELSEWHERE] {
        space_directory(&staged_root.join(dir)).map_err(|_| crate::bad("无效的备份归档文件"))?;
    }
    match fs::symlink_metadata(staged_root.join(WORKSPACES_AT)) {
        Ok(meta) if meta.is_file() && !workspace_fs::is_link(&meta) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        _ => return Err(crate::bad("无效的备份归档文件")),
    }
    let usage_candidate = staged_root.join(USAGE);
    if fs::symlink_metadata(&usage_candidate).is_ok() {
        let meta = fs::symlink_metadata(&usage_candidate)
            .map_err(|_| crate::bad("备份中的数据库文件损坏或无效"))?;
        if workspace_fs::is_link(&meta) || !meta.file_type().is_file() {
            return Err(crate::bad("备份中的数据库文件损坏或无效"));
        }
        verify_sqlite_file(&usage_candidate, false)?;
    }
    incoming_personal_vault(staged_root)
        .map_err(|_| crate::bad("备份中的个人保险箱文件不完整或损坏"))?;
    let Some(raw_creds) =
        archived_credentials(staged_root).map_err(|_| crate::bad("备份中的连接器凭据格式无效"))?
    else {
        return Ok(None);
    };
    let mut signins = Vec::with_capacity(raw_creds.len());
    for (id, val) in raw_creds {
        let entry: crate::credentials::Entry =
            serde_json::from_value(val).map_err(|_| crate::bad("备份中的连接器凭据格式无效"))?;
        signins.push((id, entry));
    }
    Ok(Some(signins))
}

fn import_staged_into_live_app(
    a: &crate::App,
    staged_root: &Path,
    signins: Option<ImportedSignins>,
    into: &Path,
) -> Result<(), crate::ApiError> {
    use std::sync::atomic::Ordering;

    let backup_guard = lock_backup(into);
    let mut db_guard = a.db();
    if a.shutting_down.load(Ordering::SeqCst) {
        return Err(crate::ApiError(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "工作台正在重新载入，请稍后再试".into(),
        ));
    }
    a.require_admission()?;
    let tasks_exist = crate::schema::table_exists(&db_guard, "tasks")?;
    let active_tasks = tasks_exist
        && db_guard.query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE status IN ('running','queued'))",
            [],
            |r| r.get(0),
        )?;
    if active_tasks || !a.stops.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
        return Err(crate::conflict("有 Bot 正在运行，请等待完成后再导入备份"));
    }

    let data = a.data_dir();
    if data.as_os_str().is_empty() {
        return Err(crate::ApiError(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "无法定位工作台数据目录".into(),
        ));
    }
    // Its disk is still away (`recover`). What it left is needed until that is back.
    if unfinished(&data) {
        return Err(crate::ApiError(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "导入备份失败".into(),
        ));
    }
    service::private_dir(fs::DirBuilder::new().recursive(true))
        .create(&data)
        .map_err(|_| {
            crate::ApiError(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "导入备份失败".into(),
            )
        })?;
    service::private_dir(fs::DirBuilder::new().recursive(true))
        .create(into)
        .map_err(|_| {
            crate::ApiError(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "导入备份失败".into(),
            )
        })?;

    let read_owner = |c: &Connection| -> rusqlite::Result<Option<String>> {
        if !crate::schema::table_exists(c, "app_settings")? {
            return Ok(None);
        }
        c.query_row(
            "SELECT (SELECT value FROM app_settings WHERE key='desktop_local_account')",
            [],
            |r| r.get(0),
        )
    };
    let passed = Passed::read(&db_guard).unwrap_or_else(|e| {
        eprintln!("backup import: the chats' positions were not read: {e}");
        Passed::default()
    });
    let owner = read_owner(&db_guard)?
        .or_else(|| a.desktop_primary.as_ref().map(|role| role.owner.clone()));
    if let Some(ref owner) = owner {
        let incoming = Connection::open_with_flags(
            staged_root.join(FILES[0]),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        if read_owner(&incoming)?
            .as_ref()
            .is_some_and(|other| other != owner)
        {
            return Err(crate::ApiError(
                axum::http::StatusCode::FORBIDDEN,
                "这台电脑的工作台已属于另一个 GenmuID".into(),
            ));
        }
    }
    let main_db_path = data.join(FILES[0]);
    let is_in_memory = db_guard
        .path()
        .is_none_or(|p| p.trim().is_empty() || p == ":memory:");
    if is_in_memory
        && !main_db_path.exists()
        && crate::schema::table_exists(&db_guard, "bots").unwrap_or(false)
    {
        db_guard
            .execute("VACUUM INTO ?1", [main_db_path.to_string_lossy()])
            .map_err(|_| {
                crate::ApiError(
                    axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                    "导入备份前保存当前数据失败".into(),
                )
            })?;
    }

    let space = a.space.root.clone();
    let workspaces = (*a.workspace_root).clone();

    // Suspend pooled WAL readers and close the active writer FD before unlinking or replacing
    // SQLite files on disk so `-wal` and `-shm` state is never corrupted.
    let placeholder = Connection::open_in_memory()?;
    let busy = || {
        crate::ApiError(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "工作台正在重新载入，请稍后再试".into(),
        )
    };
    let _usage = a.usage.try_pause_for_restore().ok_or_else(busy)?;
    if !a.read_db.try_pause() {
        return Err(busy());
    }
    let Some(_sessions) = a.space.live.try_pause_for_restore() else {
        a.read_db.rebind(&db_guard);
        return Err(busy());
    };
    *db_guard = placeholder;

    let reopen_existing = |db_guard: &mut Connection| {
        if main_db_path.exists() {
            if let Ok(conn) = Connection::open(&main_db_path) {
                let _ = crate::init_db(&conn);
                *db_guard = conn;
            }
        }
        a.read_db.rebind(db_guard);
        // The rollback failed too: nothing may work on the mix until a restart undoes it.
        if unfinished(&data) {
            a.storage_failed.store(true, Ordering::SeqCst);
            a.shutting_down.store(true, Ordering::SeqCst);
        }
    };

    let kept = match restore(
        staged_root,
        &data,
        &space,
        &workspaces,
        Some((&backup_guard, into)),
    ) {
        Ok(kept) => kept,
        Err(err) => {
            eprintln!("backup import restore failed: {err}");
            reopen_existing(&mut db_guard);
            return Err(crate::ApiError(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "导入备份失败".into(),
            ));
        }
    };

    let opened = (|| -> Result<Connection, String> {
        let conn = Connection::open(&main_db_path).map_err(|e| e.to_string())?;
        crate::schema::upgrade(&conn, |_from| Ok(())).map_err(|e| e.to_string())?;
        crate::init_db(&conn).map_err(|e| e.to_string())?;
        passed.keep(&conn).map_err(|e| e.to_string())?;
        if let Some(owner) = owner {
            crate::settings::set(&conn, "desktop_local_account", &owner)
                .map_err(|e| e.to_string())?;
        }
        if let Some((code, _)) = crate::settings::language(&conn) {
            let _ = crate::memory::localize(&conn, code);
        }
        kept.import.settle(&data).map_err(|e| e.to_string())?;
        // No start can undo these, so they come once none undoes the rest.
        if let Some(signins) = signins {
            let saved = a.connectors.store.update_entries("1password", |entries| {
                entries.retain(|id, _| MACHINE.contains(&id.as_str()));
                entries.extend(signins);
                Ok(true)
            });
            if let Err(e) = saved {
                // The rollback that follows may be cut off too.
                let _ = kept.import.write(&data);
                return Err(e);
            }
        }
        Ok(conn)
    })();

    let new_conn = match opened {
        Ok(conn) => conn,
        Err(err) => {
            eprintln!("backup import initialization failed, rolling back: {err}");
            let rolled_back = put_back(kept, &data);
            reopen_existing(&mut db_guard);
            return Err(crate::ApiError(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                if rolled_back.is_ok() {
                    "导入备份失败，已恢复原数据"
                } else {
                    "导入备份失败"
                }
                .into(),
            ));
        }
    };

    *db_guard = new_conn;
    a.read_db.rebind(&db_guard);
    *a.cached_language.write().unwrap_or_else(|e| e.into_inner()) = None;
    // Deleting the old folders can take long, and every request needs the database.
    drop((_usage, _sessions, db_guard));
    if let Err(e) = kept.import.clean(&data) {
        eprintln!("backup import: could not clean up: {e}");
    }
    prune(into);

    Ok(())
}

/// How far the outside had come with this computer's data. An older copy put in its place must
/// not go back behind it.
#[derive(Default)]
struct Passed {
    /// The last message heard in each linked chat, by Bot, service, account and chat: a reconnect
    /// fetches and runs all after it. Telegram numbers them per account, and people keep their
    /// chat ID with every bot there.
    heard: Vec<[String; 5]>,
    /// The last ID given out: other open devices only ask for entries after theirs.
    ids: Vec<(String, i64)>,
}

impl Passed {
    fn read(c: &Connection) -> rusqlite::Result<Self> {
        let mut passed = Self::default();
        if crate::schema::table_exists(c, "channel_links")? {
            passed.heard = c
                .prepare(
                    "SELECT bot_id,kind,account,chat,seen FROM channel_links
                     WHERE chat IS NOT NULL AND seen IS NOT NULL",
                )?
                .query_map([], |r| {
                    Ok([r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?])
                })?
                .collect::<Result<_, _>>()?;
        }
        if crate::schema::table_exists(c, "sqlite_sequence")? {
            passed.ids = c
                .prepare(
                    "SELECT name,seq FROM sqlite_sequence
                     WHERE name IN ('bot_chat_entries','events')",
                )?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?;
        }
        Ok(passed)
    }

    fn keep(&self, c: &Connection) -> rusqlite::Result<()> {
        for link in &self.heard {
            // Message IDs order by length first (`channels::newer`).
            c.execute(
                "UPDATE channel_links SET seen=?5
                 WHERE bot_id=?1 AND kind=?2 AND account=?3 AND chat=?4
                 AND (seen IS NULL OR (length(seen),seen)<(length(?5),?5))",
                rusqlite::params_from_iter(link),
            )?;
        }
        for (table, id) in &self.ids {
            let row = rusqlite::params![table, id];
            if c.execute(
                "UPDATE sqlite_sequence SET seq=MAX(seq,?2) WHERE name=?1",
                row,
            )? == 0
            {
                c.execute("INSERT INTO sqlite_sequence(name,seq) VALUES(?1,?2)", row)?;
            }
        }
        Ok(())
    }
}

pub async fn import_route(
    axum::extract::State(a): axum::extract::State<crate::App>,
    mut body: axum::body::Body,
) -> crate::ApiResult {
    use http_body_util::BodyExt;
    use std::io::{Seek, Write};

    ensure_backup_allowed(&a)?;
    a.require_admission()?;

    let mut uploaded = tempfile::tempfile().map_err(|_| {
        crate::ApiError(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "导入备份失败".into(),
        )
    })?;
    let mut received = 0usize;
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|_| crate::bad("读取上传的备份文件失败"))?;
        if let Ok(chunk) = frame.into_data() {
            received = received
                .checked_add(chunk.len())
                .filter(|&sum| sum <= ARCHIVE_LIMIT)
                .ok_or_else(|| {
                    crate::ApiError(
                        axum::http::StatusCode::PAYLOAD_TOO_LARGE,
                        "备份文件超过 512 MB 上限".into(),
                    )
                })?;
            uploaded.write_all(&chunk).map_err(|_| {
                crate::ApiError(
                    axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                    "导入备份失败".into(),
                )
            })?;
        }
    }
    if received == 0 {
        return Err(crate::bad("上传的备份文件为空"));
    }
    uploaded.seek(io::SeekFrom::Start(0)).map_err(|_| {
        crate::ApiError(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "导入备份失败".into(),
        )
    })?;

    restore_upload(a, uploaded, None, ARCHIVE_LIMIT as u64).await
}

async fn restore_upload(
    a: crate::App,
    uploaded: fs::File,
    passphrase: Option<age::secrecy::SecretString>,
    limit: u64,
) -> crate::ApiResult {
    ensure_backup_allowed(&a)?;
    a.require_admission()?;
    let into = app_dir(&a);
    let app_for_restore = a.clone();
    let staged_and_validated =
        tokio::task::spawn_blocking(move || -> Result<_, crate::ApiError> {
            service::private_dir(fs::DirBuilder::new().recursive(true))
                .create(&into)
                .map_err(|_| {
                    crate::ApiError(
                        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                        "导入备份失败".into(),
                    )
                })?;
            let staging = tempfile::Builder::new()
                .prefix(IMPORTING)
                .tempdir_in(&into)
                .map_err(|_| {
                    crate::ApiError(
                        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                        "导入备份失败".into(),
                    )
                })?;
            let buffered = io::BufReader::with_capacity(64 * 1024, uploaded);
            let available = crate::storage::free(staging.path())
                .unwrap_or(limit.saturating_add(MIN_FREE_HEADROOM));
            let limit = limit.min(available.saturating_sub(MIN_FREE_HEADROOM));
            transfer::unpack(buffered, staging.path(), passphrase, limit)?;
            let root = resolve_staged_backup_root(staging.path())?;
            let signins = validate_staged_backup(&root)?;
            Ok((staging, root, signins, into))
        })
        .await
        .map_err(|_| {
            crate::ApiError(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "导入备份失败".into(),
            )
        })??;

    // Flush live Space documents before acquiring the database writer lock.
    a.space.live.flush();

    let (staging, root, signins, into) = staged_and_validated;
    tokio::task::spawn_blocking(move || {
        let res = import_staged_into_live_app(&app_for_restore, &root, signins, &into);
        drop(staging);
        res
    })
    .await
    .map_err(|_| {
        crate::ApiError(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "导入备份失败".into(),
        )
    })??;

    let _ = crate::bot_config::ensure_main(&a).await;
    a.sync.bump_all();
    Ok(axum::Json(serde_json::json!({
        "restored": true,
    })))
}

#[cfg(test)]
mod tests;
