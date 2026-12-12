//! Copies of the data in ~/.genmubot/backups: one a day, and one before the data is upgraded.
//! They live outside the data folder, so replacing that folder keeps them. A daily copy, or the
//! one an old primary hands over, is what a new primary is set up from (`restore`).
use crate::attachments::workspace_files as workspace_fs;
use crate::service;
use rusqlite::Connection;
use std::{
    collections::HashMap,
    error::Error,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, MutexGuard, TryLockError},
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
const MIN_FREE_HEADROOM: u64 = 16 * 1024 * 1024;
const MAX_DIR_DEPTH: usize = 64;
const DIR_SIZE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_SIZE_CACHE: usize = 256;
pub const ROUTE: &str = "/api/backups";

static BACKUP_LOCK: Mutex<()> = Mutex::new(());
type DirSizeCache = HashMap<PathBuf, (Option<SystemTime>, u64)>;
static DIR_SIZE_CACHE: LazyLock<Mutex<DirSizeCache>> = LazyLock::new(Default::default);
type ListSnapshot = Arc<Vec<BackupEntry>>;
#[allow(clippy::type_complexity)]
static LIST_IN_FLIGHT: LazyLock<
    Mutex<Option<tokio::sync::watch::Receiver<Option<Result<ListSnapshot, ()>>>>>,
> = LazyLock::new(Default::default);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// A restart loop on a failing upgrade asks again every few seconds; a failed upgrade rolls
/// back, so a copy from within the hour does if nothing was written since it was started.
const SAME_UPGRADE: Duration = Duration::from_secs(60 * 60);
/// The market key is not copied: it never changes, and it stays in the data folder.
const FILES: [&str; 2] = ["genmubot.sqlite3", "market/market.sqlite3"];
const PARTIAL: &str = ".partial-";

/// Usage records: a moved primary keeps them, a daily copy can do without.
const USAGE: &str = "usage.sqlite3";
const WORKSPACES: &str = "bot-workspaces";
const CREDENTIALS: &str = "credentials.json";
const MARKET_KEY: &str = "market/market.key";
const SPACE: &str = "space";
const MANUAL_LABEL: &str = "manual";
const MANUAL_FULL_LABEL: &str = "manual-full";
/// The space's earlier versions and trash (`space::keep`), which go with it.
const SPACE_KEEP: &str = "space-keep";
/// Where the copied Bot folders were, so a restore can point their Bots at the new place.
const WORKSPACES_AT: &str = "workspaces-at";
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

/// What a copy holds besides the two databases.
#[derive(Clone, Copy)]
pub enum Scope<'a> {
    /// Before an upgrade: what an older release would be restored from.
    Databases,
    /// Once a day: also the Bots' folders, the connector sign-ins and the market key, so another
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

pub fn is_route(path: &str) -> bool {
    path == ROUTE || path.starts_with("/api/backups/")
}

pub fn forbidden() -> crate::ApiError {
    crate::ApiError(
        axum::http::StatusCode::FORBIDDEN,
        "只有主控电脑支持本地备份管理".into(),
    )
}

fn lock_backup() -> MutexGuard<'static, ()> {
    BACKUP_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn try_lock_backup() -> Option<MutexGuard<'static, ()>> {
    match BACKUP_LOCK.try_lock() {
        Ok(guard) => Some(guard),
        Err(TryLockError::Poisoned(e)) => Some(e.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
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

fn unique_manual_name(into: &Path, stamp: &str, label: &str) -> String {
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
    let guard = lock_backup();
    take_locked(&guard, data, workspaces, into, label, scope)
}

fn take_locked(
    _lock: &MutexGuard<'_, ()>,
    data: &Path,
    workspaces: &Path,
    into: &Path,
    label: &str,
    scope: Scope,
) -> Result<PathBuf, Box<dyn Error>> {
    if !label.is_empty() && !is_manual_label(label) {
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
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    let stamp = local_stamp()?;
    let name = if is_manual_label(label) {
        unique_manual_name(into, &stamp, label)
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
        copy_tree(workspaces, &partial.join(WORKSPACES))?;
        // The Bots' folders on the owner's other desktops, as last fetched (work computers): in
        // the daily backup, to a primary taking this one's place, and kept before a move replaces
        // them.
        let elsewhere = crate::hooks::WORK_ELSEWHERE;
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
        if data.join(MARKET_KEY).exists() {
            fs::copy(data.join(MARKET_KEY), partial.join("market.key"))?;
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
        let _ = fs::remove_dir_all(&partial);
        return Err(e);
    }
    let target = into.join(&name);
    fs::rename(&partial, &target)?;
    invalidate_size_cache(&target);
    prune(into)?;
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
/// macOS clones files, so even a large folder takes little time and room there.
pub fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    if workspace_fs::shared_fs() {
        let target = workspace_fs::PinnedPath::entry(to)?;
        return copy_tree_to_pinned(from, target.as_path());
    }
    let meta = match fs::symlink_metadata(from) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let kind = meta.file_type();
    if workspace_fs::is_link(&meta) {
        #[cfg(unix)]
        if kind.is_symlink() {
            std::os::unix::fs::symlink(fs::read_link(from)?, to)?;
        }
        return Ok(());
    }
    if !kind.is_dir() {
        return fs::copy(from, to).map(drop);
    }
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        copy_tree(&entry.path(), &to.join(entry.file_name()))?;
    }
    fs::set_permissions(to, meta.permissions())
}

#[cfg(target_os = "linux")]
pub fn copy_tree_to_pinned(from: &Path, target: &Path) -> std::io::Result<()> {
    use std::io::ErrorKind;
    let source = match workspace_fs::PinnedPath::entry(from) {
        Ok(source) => source,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let meta = match fs::symlink_metadata(source.as_path()) {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if meta.is_dir() {
        let source = workspace_fs::PinnedPath::directory(from)?;
        match fs::create_dir(target) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        let destination = workspace_fs::PinnedPath::open_pinned_directory(target)?;
        for entry in fs::read_dir(source.as_path())? {
            let name = entry?.file_name();
            copy_tree_to_pinned(&from.join(&name), &destination.as_path().join(&name))?;
        }
        return fs::set_permissions(destination.as_path(), meta.permissions());
    }
    if meta.is_symlink() {
        return std::os::unix::fs::symlink(fs::read_link(source.as_path())?, target);
    }
    let mut input = workspace_fs::open_pinned_regular(source.as_path())?;
    let mut output =
        tempfile::NamedTempFile::new_in(target.parent().ok_or(ErrorKind::InvalidInput)?)?;
    std::io::copy(&mut input, output.as_file_mut())?;
    output
        .as_file()
        .set_permissions(input.metadata()?.permissions())?;
    output.persist(target).map_err(|e| e.error)?;
    Ok(())
}

/// What `restore` replaced, so `put_back` can undo it if the switch is refused.
pub struct Kept {
    /// The copy made before replacing this computer's databases and workspaces, if any existed.
    pub copy: Option<PathBuf>,
    /// A newly installed vault has no archived payload for `put_back` to restore.
    /// The value records whether its key was already there before the move.
    new_vault_had_key: Option<bool>,
    /// Whether `restore` wrote a new space folder, and what was there before.
    space_replaced: bool,
    aside_space: Option<PathBuf>,
    had_empty_space: bool,
    /// Whether `restore` replaced `space-keep`, and where this computer's own was set aside.
    space_keep_replaced: bool,
    aside_space_keep: Option<PathBuf>,
}

/// Puts the data in the copy at `from` in place of this computer's, which a copy labelled
/// `before-move` under `backups` keeps first; what was replaced is returned for `put_back`. Bot
/// folders under the old data folder are pointed at this one's. Sign-ins are left to the caller,
/// which holds the credentials store (`credentials`).
pub fn restore(
    from: &Path,
    data: &Path,
    space: &Path,
    workspaces: &Path,
    backups: &Path,
) -> Result<Kept, Box<dyn Error>> {
    restore_into(from, data, space, workspaces, Some(backups))
}

/// Puts back what `restore` kept, or clears what it wrote when this computer had no local data.
pub fn put_back(
    kept: &Kept,
    data: &Path,
    space: &Path,
    workspaces: &Path,
) -> Result<(), Box<dyn Error>> {
    let restore_space = || -> Result<(), Box<dyn Error>> {
        if kept.space_replaced {
            match fs::remove_dir_all(space) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
            if let Some(aside) = &kept.aside_space {
                fs::rename(aside, space)?;
            } else if kept.had_empty_space {
                fs::create_dir(space)?;
            }
        }
        Ok(())
    };
    match &kept.copy {
        // Put the space back before restoring workspaces, which may live under `space` (`Bot/`).
        Some(copy) => {
            restore_space()?;
            restore_into(copy, data, space, workspaces, None)?;
            // It had none of its own: the incoming ones go.
            if !copy.join(crate::hooks::WORK_ELSEWHERE).exists() {
                remove_elsewhere(data)?;
            }
        }
        // Clear restored files before putting back any pre-existing `space` folder.
        None => {
            remove_restored_files(data, workspaces)?;
            restore_space()?;
        }
    }
    if let Some(had_key) = kept.new_vault_had_key {
        let extensions: &[_] = if had_key { &["bin"] } else { &["bin", "key"] };
        for extension in extensions {
            if let Some(path) = regular_vault_file(data, extension)? {
                fs::remove_file(path)?;
            }
        }
    }
    if kept.space_keep_replaced {
        let keep = data.join(SPACE_KEEP);
        match fs::remove_dir_all(&keep) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        if let Some(aside) = &kept.aside_space_keep {
            fs::rename(aside, &keep)?;
        }
    }
    Ok(())
}

fn remove_elsewhere(data: &Path) -> Result<(), Box<dyn Error>> {
    match fs::remove_dir_all(data.join(crate::hooks::WORK_ELSEWHERE)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

fn remove_restored_files(data: &Path, workspaces: &Path) -> Result<(), Box<dyn Error>> {
    for file in FILES.iter().chain(&[USAGE, MARKET_KEY]) {
        let target = data.join(file);
        for leftover in ["", "-wal", "-shm"] {
            match fs::remove_file(format!("{}{leftover}", target.display())) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
    }
    let _ = fs::remove_dir(data.join("market"));
    remove_elsewhere(data)?;
    match fs::remove_dir_all(workspaces) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    Ok(())
}

fn restore_into(
    from: &Path,
    data: &Path,
    space: &Path,
    workspaces: &Path,
    backups: Option<&Path>,
) -> Result<Kept, Box<dyn Error>> {
    let vault = incoming_personal_vault(from)?;
    let has_local_vault = vault.is_some() && regular_vault_file(data, "bin")?.is_some();
    let new_vault_had_key = if vault.is_some() {
        let had_key = regular_vault_file(data, "key")?.is_some();
        (!has_local_vault).then_some(had_key)
    } else {
        None
    };
    let incoming_space = from.join(SPACE);
    let has_space = space_directory(&incoming_space)?;
    // Check both ends before replacing any local databases or workspaces.
    let has_local_space = has_space && space_directory(space)?;
    let mut copy = None;
    if let Some(backups) = backups {
        if has_local_vault || data.join(FILES[0]).try_exists()? || data.join(USAGE).try_exists()? {
            copy = Some(take(
                data,
                workspaces,
                backups,
                "before-move",
                Scope::BeforeMove,
            )?);
        }
    }
    let vault = if let Some(vault) = vault {
        service::private_dir(fs::DirBuilder::new().recursive(true)).create(data)?;
        Some(
            vault
                .prepare_personal_restore(data)
                .map_err(|_| io::Error::other("Cannot restore personal vault backup"))?,
        )
    } else {
        None
    };
    for file in FILES.iter().chain(&[USAGE, MARKET_KEY]) {
        let target = data.join(file);
        for leftover in ["", "-wal", "-shm"] {
            let _ = fs::remove_file(format!("{}{leftover}", target.display()));
        }
        let source = from.join(Path::new(file).file_name().unwrap_or_default());
        if source.exists() {
            fs::create_dir_all(target.parent().unwrap_or(data))?;
            fs::copy(source, &target)?;
            #[cfg(unix)]
            if *file == MARKET_KEY {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&target, fs::Permissions::from_mode(0o600))?;
            }
        }
    }
    let stamp = || -> rusqlite::Result<String> {
        Connection::open_in_memory()?.query_row(
            "SELECT strftime('%Y%m%d-%H%M%S','now','localtime')",
            [],
            |r| r.get(0),
        )
    };
    let mut aside_space = None;
    let mut had_empty_space = false;
    if has_space {
        // A space already on this computer is set aside under a dated name, never mixed in.
        if has_local_space {
            if fs::read_dir(space)?.next().transpose()?.is_some() {
                let name = space.file_name().unwrap_or_default().to_string_lossy();
                let aside = space.with_file_name(format!("{name}-{}", stamp()?));
                fs::rename(space, &aside)?;
                aside_space = Some(aside);
            } else {
                fs::remove_dir(space)?;
                had_empty_space = true;
            }
        }
        fs::create_dir(space)?;
        copy_tree(&incoming_space, space)?;
    }
    // The space's history and trash come with it, or with the Bots' own pages when it never
    // was; this computer's are set aside the same way, never deleted.
    let space_keep_replaced = has_space || from.join(SPACE_KEEP).exists();
    let mut aside_space_keep = None;
    if space_keep_replaced {
        let keep = data.join(SPACE_KEEP);
        if keep.exists() {
            let aside = data.join(format!("{SPACE_KEEP}-{}", stamp()?));
            fs::rename(&keep, &aside)?;
            aside_space_keep = Some(aside);
        }
        copy_tree(&from.join(SPACE_KEEP), &keep)?;
    }
    // After the space, which may hold them (`space::root`).
    match fs::remove_dir_all(workspaces) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    copy_tree(&from.join(WORKSPACES), workspaces)?;
    let elsewhere = from.join(crate::hooks::WORK_ELSEWHERE);
    if elsewhere.exists() {
        let here = data.join(crate::hooks::WORK_ELSEWHERE);
        match fs::remove_dir_all(&here) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        copy_tree(&elsewhere, &here)?;
    }
    // A copy fetched from the old primary has its folders made anew; Bots need them private.
    #[cfg(unix)]
    if workspaces.exists() {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(workspaces, fs::Permissions::from_mode(0o700))?;
        for entry in fs::read_dir(workspaces)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                fs::set_permissions(entry.path(), fs::Permissions::from_mode(0o700))?;
            }
        }
    }
    let database = data.join(FILES[0]);
    if database.exists() {
        let canonical = workspaces
            .canonicalize()
            .map(|p| PathBuf::from(crate::space::root::shown(&p)))
            .unwrap_or_else(|_| PathBuf::from(crate::space::root::shown(workspaces)));
        let at = fs::read_to_string(from.join(WORKSPACES_AT)).ok();
        let conn = Connection::open(database)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        repoint(&conn, at.as_deref().map(Path::new), &canonical)?;
    }
    if let Some(vault) = vault {
        vault
            .persist(crate::vault::personal_path(data).with_extension("bin"))
            .map_err(|error| error.error)?;
    }
    Ok(Kept {
        copy,
        new_vault_had_key,
        space_replaced: has_space,
        aside_space,
        had_empty_space,
        space_keep_replaced,
        aside_space_keep,
    })
}

/// The sign-ins in the copy at `from`, without this computer's own.
pub fn credentials(from: &Path) -> Result<Vec<(String, serde_json::Value)>, Box<dyn Error>> {
    let Ok(bytes) = fs::read(from.join(CREDENTIALS)) else {
        return Ok(Vec::new());
    };
    let entries: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(&bytes)?;
    Ok(entries
        .into_iter()
        .filter(|(id, _)| !MACHINE.contains(&id.as_str()))
        .collect())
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

/// Every Bot folder `moved` names a new place for, in each table that keeps one. Engine sessions
/// stay with the old path, so those Bots (or `all`) resume none: the next run takes the history
/// over.
pub fn rewrite(
    c: &Connection,
    moved: impl Fn(&str) -> Option<String>,
    all: bool,
) -> rusqlite::Result<()> {
    let tx = c.unchecked_transaction()?;
    let mut bots = Vec::new();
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
    tx.commit()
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
    let mut found: Vec<PathBuf> = fs::read_dir(into)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            is_real_dir(p)
                && stamped(&name)
                && if upgrades {
                    is_upgrade_suffix(&name[15..])
                } else {
                    name.len() == 15
                }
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

fn prune(into: &Path) -> std::io::Result<()> {
    for upgrades in [false, true] {
        let found = backups(into, upgrades);
        let keep = if upgrades { KEEP } else { KEEP_DAILY };
        for old in &found[..found.len().saturating_sub(keep)] {
            fs::remove_dir_all(old)?;
            invalidate_size_cache(old);
        }
    }
    let manual = manual_backups(into);
    for old in &manual[..manual.len().saturating_sub(MAX_MANUAL_BACKUPS)] {
        fs::remove_dir_all(old)?;
        invalidate_size_cache(old);
    }
    Ok(())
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
    for rel in FILES.iter().chain(&[USAGE, CREDENTIALS, MARKET_KEY]) {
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
    lock: &MutexGuard<'_, ()>,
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
    let guard = try_lock_backup().ok_or(ManualBackupError::Busy)?;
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
    let guard = lock_backup();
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
    let _guard = lock_backup();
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
    fs::remove_dir_all(&target).map_err(|_| {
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
        if let Some(existing) = active.as_ref() {
            existing.clone()
        } else {
            let (tx, rx) = tokio::sync::watch::channel(None);
            *active = Some(rx.clone());
            tokio::spawn(async move {
                let result = tokio::task::spawn_blocking(move || Arc::new(list_all(&into)))
                    .await
                    .map_err(|_| ());
                let mut active = LIST_IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
                *active = None;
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
    let into = dir();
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
    let into = dir();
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
            "请求过于频繁，请稍后重试。".into(),
        ),
        ManualBackupError::NoSpace(msg) => {
            eprintln!("manual backup skipped: {msg}");
            crate::ApiError(
                axum::http::StatusCode::INSUFFICIENT_STORAGE,
                "创建备份失败".into(),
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
    if !is_managed_backup_name(&id) {
        return Err(crate::ApiError(
            axum::http::StatusCode::BAD_REQUEST,
            "无效的备份名称".into(),
        ));
    }
    let into = dir();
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

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    #[test]
    fn shared_backup_never_copies_from_below_a_linked_ancestor() {
        let disk = tempfile::tempdir().unwrap();
        let source = disk.path().join("source");
        let outside = disk.path().join("unrelated");
        let target = disk.path().join("copy");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("file"), "unrelated").unwrap();
        std::os::unix::fs::symlink(&outside, &source).unwrap();
        workspace_fs::with_shared_fs(|| copy_tree(&source.join("file"), &target)).unwrap();
        assert!(!target.exists());
    }

    use super::*;

    fn data() -> tempfile::TempDir {
        let data = tempfile::tempdir().unwrap();
        fs::create_dir(data.path().join("market")).unwrap();
        for (file, value) in [
            ("genmubot.sqlite3", "chat"),
            ("market/market.sqlite3", "order"),
        ] {
            write_value(data.path().join(file), value);
        }
        data
    }

    fn write_value(file: PathBuf, value: &str) {
        let c = Connection::open(file).unwrap();
        c.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE t(v TEXT);")
            .unwrap();
        c.execute("INSERT INTO t VALUES(?1)", [value]).unwrap();
    }

    fn read_value(file: PathBuf) -> String {
        Connection::open_with_flags(file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap()
            .query_row("SELECT v FROM t", [], |row| row.get(0))
            .unwrap()
    }

    fn names(into: &Path) -> Vec<String> {
        let mut all: Vec<String> = fs::read_dir(into)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        all.sort();
        all
    }

    #[test]
    fn copies_both_databases_and_keeps_seven_of_each_kind() {
        let data = data();
        let into = tempfile::tempdir().unwrap();
        assert!(due(into.path()));
        let daily = take(
            data.path(),
            &data.path().join("bot-workspaces"),
            into.path(),
            "",
            Scope::Databases,
        )
        .unwrap();
        assert!(!due(into.path()));
        let before = take(
            data.path(),
            &data.path().join("bot-workspaces"),
            into.path(),
            "before-v2-from-v1",
            Scope::Databases,
        )
        .unwrap();
        for (file, value) in [("genmubot.sqlite3", "chat"), ("market.sqlite3", "order")] {
            let copy = Connection::open(before.join(file)).unwrap();
            let got: String = copy.query_row("SELECT v FROM t", [], |r| r.get(0)).unwrap();
            assert_eq!(got, value);
        }
        // A restart loop on the same failing upgrade does not copy again.
        assert_eq!(
            take(
                data.path(),
                &data.path().join("bot-workspaces"),
                into.path(),
                "before-v2-from-v1",
                Scope::Databases
            )
            .unwrap(),
            before
        );
        for n in 0..8 {
            let old = into.path().join(format!("2000010{n}-000000"));
            fs::create_dir(&old).unwrap();
            dated(&old, SystemTime::now() - DAY * (10 - n));
        }
        // Folders someone else put here are not backups.
        let others = ["notes", "20261104-archive", "20261104-120000-manual"];
        for other in others {
            fs::create_dir(into.path().join(other)).unwrap();
        }
        prune(into.path()).unwrap();
        let left = backups(into.path(), false);
        assert_eq!(left.len(), KEEP_DAILY);
        assert_eq!(left.last(), Some(&daily));
        // Daily copies never push out the one an older release would be restored from.
        assert_eq!(backups(into.path(), true), vec![before]);
        for other in others {
            assert!(into.path().join(other).exists(), "{other}");
        }
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    fn save_vault_item(data: &Path, title: &str) {
        let item = crate::vault::Item::parse(
            &serde_json::to_vec(&serde_json::json!({
                "kind": "key", "title": title, "value": "synthetic-fixture"
            }))
            .unwrap(),
        )
        .unwrap();
        crate::vault::Vault::open_personal(data)
            .unwrap()
            .put("owner", "item", item, |_, _| Ok(()))
            .unwrap();
    }

    fn vault_title(data: &Path) -> serde_json::Value {
        crate::vault::Vault::open_personal(data)
            .unwrap()
            .list("owner")[0]["title"]
            .clone()
    }

    #[test]
    fn a_personal_vault_survives_backup_handover_and_rollback() {
        let source = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        let backups = tempfile::tempdir().unwrap();
        let space = tempfile::tempdir().unwrap();
        let target = destination.path();
        let source = source.path();
        let workspaces = target.join("bot-workspaces");
        let key = crate::vault::personal_path(target).with_extension("key");
        save_vault_item(source, "Incoming");
        save_vault_item(target, "Local");
        let kept_key = fs::read(&key).unwrap();

        let daily = take(
            source,
            &source.join("bot-workspaces"),
            backups.path(),
            "",
            Scope::Daily,
        )
        .unwrap();
        assert_eq!(vault_title(&daily), "Incoming");
        #[cfg(unix)]
        for extension in ["bin", "key"] {
            assert_eq!(
                mode(&crate::vault::personal_path(&daily).with_extension(extension)),
                0o600
            );
        }
        let handover = take(
            source,
            &source.join("bot-workspaces"),
            backups.path(),
            "move",
            Scope::Move(space.path()),
        )
        .unwrap();
        let kept = restore(&handover, target, space.path(), &workspaces, backups.path()).unwrap();
        assert_eq!(vault_title(target), "Incoming");
        assert!(fs::read(&key).unwrap() == kept_key);
        put_back(&kept, target, space.path(), &workspaces).unwrap();
        assert_eq!(vault_title(target), "Local");
        assert!(fs::read(&key).unwrap() == kept_key);
    }

    #[test]
    fn personal_vault_restore_validates_the_pair_and_undoes_a_first_install() {
        let source = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        let backups = tempfile::tempdir().unwrap();
        let source = source.path();
        let target = destination.path();
        let space = target.join("space");
        let workspaces = target.join("bot-workspaces");
        let local_vault = crate::vault::personal_path(target);
        let db = target.join(FILES[0]);

        save_vault_item(source, "Incoming");
        let source_key = crate::vault::personal_path(source).with_extension("key");
        let key = fs::read(&source_key).unwrap();
        fs::remove_file(&source_key).unwrap();
        write_value(db.clone(), "Original");
        assert!(restore(source, target, &space, &workspaces, backups.path()).is_err());
        assert_eq!(read_value(db), "Original");
        fs::write(source_key, key).unwrap();

        let kept = restore(source, target, &space, &workspaces, backups.path()).unwrap();
        assert_eq!(vault_title(target), "Incoming");
        put_back(&kept, target, &space, &workspaces).unwrap();
        for extension in ["key", "bin"] {
            assert!(!local_vault.with_extension(extension).exists());
        }
        assert_eq!(read_value(target.join(FILES[0])), "Original");
    }

    #[test]
    fn a_handed_over_copy_takes_the_old_computers_place() {
        let old = tempfile::tempdir().unwrap();
        let data = data();
        write_value(data.path().join(USAGE), "incoming usage");
        let workspace = data.path().join("bot-workspaces/main");
        fs::create_dir_all(&workspace).unwrap();
        fs::write(workspace.join("MEMORY.md"), "remember").unwrap();
        #[cfg(unix)]
        fs::set_permissions(
            &workspace,
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .unwrap();
        fs::write(data.path().join("market/market.key"), "key").unwrap();
        fs::write(
            data.path().join(CREDENTIALS),
            r#"{"genmu":{"fields":{"token":"this-computer"}},"github":{"fields":{"token":"moves"}}}"#,
        )
        .unwrap();
        let c = Connection::open(data.path().join("genmubot.sqlite3")).unwrap();
        c.execute_batch(
            "CREATE TABLE bots(id TEXT PRIMARY KEY, project TEXT);
             CREATE TABLE tasks(id TEXT PRIMARY KEY, bot_id TEXT);
             INSERT INTO tasks VALUES('t', NULL);",
        )
        .unwrap();
        crate::task_context::init(&c).unwrap();
        let away = old.path().join(".genmubot/data/bot-workspaces/main");
        c.execute(
            "INSERT INTO bots VALUES('main',?1),('own','/Users/me/code')",
            [away.to_string_lossy()],
        )
        .unwrap();
        c.execute(
            "INSERT INTO task_context VALUES('t','codex','C:\\Users\\me\\.genmubot\\data\\bot-workspaces\\main',0)",
            [],
        )
        .unwrap();
        drop(c);
        let space = tempfile::tempdir().unwrap();
        fs::write(space.path().join("plan.md"), "plan").unwrap();
        fs::create_dir_all(data.path().join("space-keep/history")).unwrap();
        fs::write(data.path().join("space-keep/history/v"), "old plan").unwrap();
        let folders = data.path().join(crate::hooks::WORK_ELSEWHERE).join("mac-1");
        fs::create_dir_all(&folders).unwrap();
        fs::write(folders.join("Helper.gz"), "fetched").unwrap();
        let into = tempfile::tempdir().unwrap();
        let copy = take(
            data.path(),
            &data.path().join("bot-workspaces"),
            into.path(),
            "move",
            Scope::Move(space.path()),
        )
        .unwrap();
        assert!(copy.join("space/plan.md").exists());
        assert_eq!(
            credentials(&copy).unwrap(),
            vec![(
                "github".to_owned(),
                serde_json::json!({"fields":{"token":"moves"}})
            )]
        );
        // A daily copy leaves out the space and the usage records.
        let daily = take(
            data.path(),
            &data.path().join("bot-workspaces"),
            into.path(),
            "",
            Scope::Daily,
        )
        .unwrap();
        assert!(daily.join("bot-workspaces/main/MEMORY.md").exists());
        #[cfg(unix)]
        assert_eq!(mode(&daily.join("bot-workspaces/main")), 0o700);
        assert!(daily.join("market.key").exists());
        assert!(!daily.join(SPACE).exists());
        assert!(!daily.join(USAGE).exists());

        let home = tempfile::tempdir().unwrap();
        let here = home.path().join(".genmubot/data");
        fs::create_dir_all(here.join("bot-workspaces/stale")).unwrap();
        let mine = home.path().join("Genmubot");
        fs::create_dir_all(&mine).unwrap();
        fs::write(mine.join("mine.md"), "mine").unwrap();
        write_value(here.join(FILES[0]), "here");
        write_value(here.join(USAGE), "local usage");
        fs::create_dir_all(here.join("space-keep/history")).unwrap();
        fs::write(here.join("space-keep/history/local"), "local").unwrap();
        let own = here.join(crate::hooks::WORK_ELSEWHERE).join("mac-2");
        fs::create_dir_all(&own).unwrap();
        fs::write(own.join("Own.gz"), "mine there").unwrap();
        let kept = tempfile::tempdir().unwrap();
        // Simulate a copy fetched over the tunnel, whose directories and key were made with default modes.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(
                copy.join("bot-workspaces/main"),
                fs::Permissions::from_mode(0o755),
            )
            .unwrap();
            fs::set_permissions(copy.join("market.key"), fs::Permissions::from_mode(0o644))
                .unwrap();
        }
        let returned = restore_into(
            &copy,
            &here,
            &mine,
            &here.join("bot-workspaces"),
            Some(kept.path()),
        )
        .unwrap();
        // The Bots' folders last fetched from the other desktops come along.
        assert_eq!(
            fs::read_to_string(
                here.join(crate::hooks::WORK_ELSEWHERE)
                    .join("mac-1/Helper.gz")
            )
            .unwrap(),
            "fetched"
        );
        // What this computer had is kept before anything is replaced.
        let before = names(kept.path());
        assert!(
            before.len() == 1 && before[0].ends_with("-before-move"),
            "{before:?}"
        );
        let before = kept.path().join(&before[0]);
        assert_eq!(returned.copy.as_deref(), Some(before.as_path()));
        assert_eq!(read_value(before.join(USAGE)), "local usage");
        assert_eq!(read_value(before.join(FILES[0])), "here");
        assert!(before.join("bot-workspaces/stale").is_dir());
        assert!(!before.join(SPACE).exists());
        assert!(before
            .join(crate::hooks::WORK_ELSEWHERE)
            .join("mac-2/Own.gz")
            .exists());
        assert!(!own.exists());
        assert_eq!(read_value(here.join(USAGE)), "incoming usage");
        assert!(!here.join("bot-workspaces/stale").exists());
        // The copy's folders and market key are made private on restore.
        #[cfg(unix)]
        {
            assert_eq!(mode(&here.join("bot-workspaces")), 0o700);
            assert_eq!(mode(&here.join("bot-workspaces/main")), 0o700);
            assert_eq!(mode(&here.join(MARKET_KEY)), 0o600);
        }
        assert_eq!(
            fs::read_to_string(here.join("bot-workspaces/main/MEMORY.md")).unwrap(),
            "remember"
        );
        assert_eq!(fs::read_to_string(here.join(MARKET_KEY)).unwrap(), "key");
        assert_eq!(fs::read_to_string(mine.join("plan.md")).unwrap(), "plan");
        assert_eq!(
            fs::read_to_string(here.join("space-keep/history/v")).unwrap(),
            "old plan"
        );
        // This computer's history is set aside, not deleted.
        let history: Vec<_> = names(&here)
            .into_iter()
            .filter(|name| name.starts_with("space-keep-"))
            .collect();
        assert_eq!(
            fs::read_to_string(here.join(&history[0]).join("history/local")).unwrap(),
            "local"
        );
        let aside: Vec<_> = fs::read_dir(home.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("Genmubot-"))
            .collect();
        assert_eq!(aside.len(), 1);
        assert_eq!(
            fs::read_to_string(home.path().join(&aside[0]).join("mine.md")).unwrap(),
            "mine"
        );
        let c = Connection::open(here.join("genmubot.sqlite3")).unwrap();
        let projects: Vec<String> = c
            .prepare("SELECT project FROM bots UNION ALL SELECT project FROM task_context")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let main = here
            .join("bot-workspaces/main")
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert_eq!(projects, [main.clone(), "/Users/me/code".into(), main]);
        // Every Bot is a generation on from its earlier runs, so none of their sessions resumes.
        let generations: Vec<i64> = c
            .prepare("SELECT generation FROM bot_execution_versions ORDER BY bot_id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(generations, [1, 1]);
        drop(c);

        // A switch that the relay then refuses puts back what this computer had.
        put_back(&returned, &here, &mine, &here.join("bot-workspaces")).unwrap();
        assert_eq!(read_value(here.join(FILES[0])), "here");
        assert_eq!(read_value(here.join(USAGE)), "local usage");
        assert!(here.join("bot-workspaces/stale").is_dir());
        assert!(!here.join("bot-workspaces/main").exists());
        assert_eq!(fs::read_to_string(mine.join("mine.md")).unwrap(), "mine");
        assert!(!mine.join("plan.md").exists());
        assert_eq!(
            fs::read_to_string(here.join("space-keep/history/local")).unwrap(),
            "local"
        );
        assert!(!here.join("space-keep/history/v").exists());
        assert_eq!(names(kept.path()).len(), 1);
        assert_eq!(
            fs::read_to_string(own.join("Own.gz")).unwrap(),
            "mine there"
        );
        assert!(!here
            .join(crate::hooks::WORK_ELSEWHERE)
            .join("mac-1")
            .exists());
    }

    #[test]
    fn move_backup_skips_an_unused_space_but_rejects_a_file_at_its_root() {
        let home = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let into = tempfile::tempdir().unwrap();
        let root = home.path().join("Genmubot");
        let copy = take(
            data.path(),
            &data.path().join("bot-workspaces"),
            into.path(),
            "move",
            Scope::Move(&root),
        )
        .unwrap();
        assert!(!copy.join(SPACE).exists());

        fs::write(&root, "keep").unwrap();
        let next = tempfile::tempdir().unwrap();
        assert!(take(
            data.path(),
            &data.path().join("bot-workspaces"),
            next.path(),
            "move",
            Scope::Move(&root)
        )
        .is_err());
        assert!(names(next.path()).is_empty());
        assert_eq!(fs::read_to_string(&root).unwrap(), "keep");
    }

    #[cfg(unix)]
    #[test]
    fn move_backup_keeps_existing_storage_links_online_and_offline() {
        let home = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let into = tempfile::tempdir().unwrap();
        let root = home.path().join("Genmubot");
        let disk = home.path().join("disk");
        fs::create_dir(&disk).unwrap();
        fs::write(disk.join("plan.md"), "plan").unwrap();
        std::os::unix::fs::symlink(&disk, &root).unwrap();
        let rejected = || {
            assert!(take(
                data.path(),
                &data.path().join("bot-workspaces"),
                into.path(),
                "move",
                Scope::Move(&root)
            )
            .is_err());
            assert!(names(into.path()).is_empty());
            assert_eq!(fs::read_link(&root).unwrap(), disk);
        };
        rejected();
        let offline = home.path().join("offline");
        fs::rename(&disk, &offline).unwrap();
        rejected();
        assert_eq!(fs::read_to_string(offline.join("plan.md")).unwrap(), "plan");
    }

    #[cfg(unix)]
    #[test]
    fn restore_rejects_linked_space_roots_before_replacing_local_data() {
        let data = data();
        let incoming = tempfile::tempdir().unwrap();
        let local = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        let root = local.path().join("Genmubot");
        let old = incoming.path().join(SPACE);
        std::os::unix::fs::symlink(external.path(), &old).unwrap();
        assert!(restore_into(
            incoming.path(),
            data.path(),
            &root,
            &data.path().join("bot-workspaces"),
            None
        )
        .is_err());
        assert_eq!(read_value(data.path().join(FILES[0])), "chat");
        assert_eq!(fs::read_link(&old).unwrap(), external.path());
        assert!(names(local.path()).is_empty());

        fs::remove_file(&old).unwrap();
        fs::create_dir(&old).unwrap();
        fs::write(old.join("incoming.md"), "from the old primary").unwrap();
        std::os::unix::fs::symlink(external.path(), &root).unwrap();
        assert!(restore_into(
            incoming.path(),
            data.path(),
            &root,
            &data.path().join("bot-workspaces"),
            None
        )
        .is_err());
        assert_eq!(read_value(data.path().join(FILES[0])), "chat");
        assert_eq!(fs::read_link(&root).unwrap(), external.path());
        assert!(names(external.path()).is_empty());
    }

    #[test]
    fn empty_move_saves_usage_only_with_uncheckpointed_writes() {
        let local = tempfile::tempdir().unwrap();
        let incoming = tempfile::tempdir().unwrap();
        let kept = tempfile::tempdir().unwrap();
        let db = Connection::open(local.path().join(USAGE)).unwrap();
        db.set_db_config(
            rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
            true,
        )
        .unwrap();
        db.execute_batch(
            "CREATE TABLE t(v TEXT);
             PRAGMA journal_mode=WAL;
             PRAGMA wal_autocheckpoint=0;
             INSERT INTO t VALUES('only in WAL');",
        )
        .unwrap();
        drop(db);
        let wal = local.path().join("usage.sqlite3-wal");
        assert!(fs::metadata(&wal).unwrap().len() > 0);

        restore_into(
            incoming.path(),
            local.path(),
            &local.path().join(SPACE),
            &local.path().join("bot-workspaces"),
            Some(kept.path()),
        )
        .unwrap();

        let snapshots = names(kept.path());
        assert!(
            snapshots.len() == 1 && snapshots[0].ends_with("-before-move"),
            "{snapshots:?}"
        );
        let snapshot = kept.path().join(&snapshots[0]);
        assert_eq!(names(&snapshot), [USAGE]);
        assert_eq!(read_value(snapshot.join(USAGE)), "only in WAL");
        assert!(!local.path().join(USAGE).exists());
        assert!(!wal.exists());
    }

    #[test]
    fn unreadable_usage_aborts_move_before_replacing_local_data() {
        let local = data();
        let incoming = tempfile::tempdir().unwrap();
        let kept = tempfile::tempdir().unwrap();
        let earlier = kept.path().join("20000101-000000-before-move");
        fs::create_dir(&earlier).unwrap();
        write_value(earlier.join(USAGE), "previous snapshot");
        fs::write(local.path().join(USAGE), b"damaged local usage").unwrap();

        assert!(restore_into(
            incoming.path(),
            local.path(),
            &local.path().join(SPACE),
            &local.path().join("bot-workspaces"),
            Some(kept.path())
        )
        .is_err());

        assert_eq!(
            fs::read(local.path().join(USAGE)).unwrap(),
            b"damaged local usage"
        );
        assert_eq!(read_value(local.path().join(FILES[0])), "chat");
        assert_eq!(names(kept.path()), ["20000101-000000-before-move"]);
        assert_eq!(read_value(earlier.join(USAGE)), "previous snapshot");
    }

    #[cfg(unix)]
    #[test]
    fn restore_repoints_bot_workspaces_to_canonical_paths_through_symlinks() {
        let source = tempfile::tempdir().unwrap();
        fs::create_dir_all(source.path().join("bot-workspaces/main")).unwrap();
        let c = Connection::open(source.path().join("genmubot.sqlite3")).unwrap();
        c.execute_batch(
            "CREATE TABLE bots(id TEXT PRIMARY KEY, project TEXT);
             CREATE TABLE tasks(id TEXT PRIMARY KEY, bot_id TEXT);
             CREATE TABLE managed_bot_workspaces(bot_id TEXT, project TEXT);
             INSERT INTO tasks VALUES('t', NULL);",
        )
        .unwrap();
        crate::task_context::init(&c).unwrap();
        let old = "/old/.genmubot/data/bot-workspaces/main";
        c.execute("INSERT INTO bots VALUES('main', ?1)", [old])
            .unwrap();
        c.execute(
            "INSERT INTO managed_bot_workspaces VALUES('main', ?1)",
            [old],
        )
        .unwrap();
        c.execute(
            "INSERT INTO task_context VALUES('t', 'codex', ?1, 0)",
            [old],
        )
        .unwrap();
        drop(c);

        let real_home = tempfile::tempdir().unwrap();
        let link_parent = tempfile::tempdir().unwrap();
        let linked_home = link_parent.path().join("home-link");
        std::os::unix::fs::symlink(real_home.path(), &linked_home).unwrap();
        let data = linked_home.join(".genmubot/data");
        let space = linked_home.join("Genmubot");
        restore_into(
            source.path(),
            &data,
            &space,
            &data.join("bot-workspaces"),
            None,
        )
        .unwrap();

        let expected = data
            .join("bot-workspaces")
            .canonicalize()
            .unwrap()
            .join("main")
            .to_string_lossy()
            .into_owned();
        assert_ne!(expected, data.join("bot-workspaces/main").to_string_lossy());
        let c = Connection::open(data.join("genmubot.sqlite3")).unwrap();
        for table in ["bots", "managed_bot_workspaces", "task_context"] {
            let got: String = c
                .query_row(&format!("SELECT project FROM {table}"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(got, expected, "{table}");
        }
    }

    fn dated(p: &Path, at: SystemTime) {
        fs::File::open(p).unwrap().set_modified(at).unwrap();
    }

    #[test]
    fn data_written_after_an_upgrade_copy_gets_a_new_one() {
        let data = data();
        let into = tempfile::tempdir().unwrap();
        // Open the way the server keeps it while it upgrades.
        let server = Connection::open(data.path().join("genmubot.sqlite3")).unwrap();
        server
            .query_row("SELECT count(*) FROM t", [], |r| r.get::<_, i64>(0))
            .unwrap();
        let first = take(
            data.path(),
            &data.path().join("bot-workspaces"),
            into.path(),
            "before-v2-from-v1",
            Scope::Databases,
        )
        .unwrap();
        assert_eq!(
            take(
                data.path(),
                &data.path().join("bot-workspaces"),
                into.path(),
                "before-v2-from-v1",
                Scope::Databases
            )
            .unwrap(),
            first
        );
        // The upgrade failed, the older release kept running and wrote more.
        std::thread::sleep(Duration::from_millis(20));
        server.execute("INSERT INTO t VALUES('later')", []).unwrap();
        // Folder names go by the second.
        std::thread::sleep(Duration::from_secs(1));
        let second = take(
            data.path(),
            &data.path().join("bot-workspaces"),
            into.path(),
            "before-v2-from-v1",
            Scope::Databases,
        )
        .unwrap();
        assert_ne!(second, first);
        let copy = Connection::open(second.join("genmubot.sqlite3")).unwrap();
        let rows: i64 = copy
            .query_row("SELECT count(*) FROM t", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 2);
    }

    #[test]
    fn copies_dated_ahead_go_first_and_half_copies_are_cleared() {
        let data = data();
        let into = tempfile::tempdir().unwrap();
        for n in 0..KEEP_DAILY {
            let ahead = into.path().join(format!("2099010{n}-000000"));
            fs::create_dir(&ahead).unwrap();
            dated(&ahead, SystemTime::now() + DAY * 30);
        }
        let stale = into.path().join(format!("{PARTIAL}20261101-000000"));
        fs::create_dir(&stale).unwrap();
        let daily = take(
            data.path(),
            &data.path().join("bot-workspaces"),
            into.path(),
            "",
            Scope::Databases,
        )
        .unwrap();
        assert!(daily.exists());
        assert!(!due(into.path()));
        assert!(!stale.exists());
        assert_eq!(backups(into.path(), false).len(), KEEP_DAILY);
    }

    #[test]
    fn a_failed_copy_leaves_nothing_and_is_tried_again() {
        let data = data();
        fs::write(data.path().join("genmubot.sqlite3"), "not a database").unwrap();
        let into = tempfile::tempdir().unwrap();
        assert!(take(
            data.path(),
            &data.path().join("bot-workspaces"),
            into.path(),
            "",
            Scope::Databases
        )
        .is_err());
        assert!(names(into.path()).is_empty(), "{:?}", names(into.path()));
        assert!(due(into.path()));
    }

    #[test]
    fn a_copy_dated_ahead_of_the_clock_does_not_stop_the_daily_one() {
        let into = tempfile::tempdir().unwrap();
        let ahead = into.path().join("20991231-000000");
        fs::create_dir(&ahead).unwrap();
        fs::File::open(&ahead)
            .unwrap()
            .set_modified(SystemTime::now() + DAY * 30)
            .unwrap();
        assert!(due(into.path()));
        let data = data();
        take(
            data.path(),
            &data.path().join("bot-workspaces"),
            into.path(),
            "",
            Scope::Databases,
        )
        .unwrap();
        assert!(!due(into.path()));
    }

    #[test]
    fn put_back_keeps_workspaces_nested_inside_space() {
        let local = tempfile::tempdir().unwrap();
        let data = local.path().join("data");
        let space = local.path().join("Genmubot");
        let workspaces = space.join("Bot");
        let backups = local.path().join("backups");
        fs::create_dir_all(workspaces.join("LocalBot")).unwrap();
        fs::write(space.join("mine.md"), "local-mine").unwrap();
        fs::write(workspaces.join("LocalBot/MEMORY.md"), "local-bot").unwrap();
        fs::create_dir_all(&data).unwrap();
        let db = Connection::open(data.join("genmubot.sqlite3")).unwrap();
        db.execute("CREATE TABLE t (v TEXT)", []).unwrap();
        db.execute("INSERT INTO t VALUES('local')", []).unwrap();
        drop(db);

        let remote = tempfile::tempdir().unwrap();
        let r_data = remote.path().join("data");
        let r_space = remote.path().join("Genmubot");
        let r_ws = r_space.join("Bot");
        fs::create_dir_all(r_ws.join("RemoteBot")).unwrap();
        fs::write(r_space.join("mine.md"), "remote-mine").unwrap();
        fs::write(r_ws.join("RemoteBot/MEMORY.md"), "remote-bot").unwrap();
        fs::create_dir_all(&r_data).unwrap();
        let r_db = Connection::open(r_data.join("genmubot.sqlite3")).unwrap();
        r_db.execute("CREATE TABLE t (v TEXT)", []).unwrap();
        r_db.execute("INSERT INTO t VALUES('remote')", []).unwrap();
        drop(r_db);

        let bundle = take(
            &r_data,
            &r_ws,
            &remote.path().join("out"),
            "move",
            Scope::Move(&r_space),
        )
        .unwrap();
        let kept = restore(&bundle, &data, &space, &workspaces, &backups).unwrap();
        assert_eq!(
            fs::read_to_string(space.join("mine.md")).unwrap(),
            "remote-mine"
        );
        assert_eq!(
            fs::read_to_string(workspaces.join("RemoteBot/MEMORY.md")).unwrap(),
            "remote-bot"
        );

        put_back(&kept, &data, &space, &workspaces).unwrap();
        assert_eq!(
            fs::read_to_string(space.join("mine.md")).unwrap(),
            "local-mine"
        );
        assert_eq!(
            fs::read_to_string(workspaces.join("LocalBot/MEMORY.md")).unwrap(),
            "local-bot"
        );
        assert!(!workspaces.join("RemoteBot").exists());
    }

    #[test]
    fn list_all_orders_newest_first_classifies_kinds_and_detects_space() {
        let into = tempfile::tempdir().unwrap();
        let now = SystemTime::now();

        let daily = into.path().join("20261201-080000");
        fs::create_dir(&daily).unwrap();
        fs::write(daily.join("genmubot.sqlite3"), vec![1u8; 100]).unwrap();
        dated(&daily, now - Duration::from_secs(300));

        let upgrade = into.path().join("20261202-080000-before-v12");
        fs::create_dir(&upgrade).unwrap();
        fs::write(upgrade.join("genmubot.sqlite3"), vec![2u8; 250]).unwrap();
        dated(&upgrade, now - Duration::from_secs(200));

        let manual = into.path().join("20261203-080000-manual");
        fs::create_dir(&manual).unwrap();
        fs::write(manual.join("genmubot.sqlite3"), vec![3u8; 50]).unwrap();
        dated(&manual, now - Duration::from_secs(100));

        let manual_full = into.path().join("20261204-080000-manual-full");
        fs::create_dir_all(manual_full.join(SPACE)).unwrap();
        fs::write(manual_full.join(SPACE).join("doc.md"), vec![4u8; 400]).unwrap();
        dated(&manual_full, now - Duration::from_secs(10));

        // Ignored entries: unrelated folders, partial folders, and symlinks.
        fs::create_dir(into.path().join("notes")).unwrap();
        fs::create_dir(into.path().join(format!("{PARTIAL}20261205-000000-manual"))).unwrap();
        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            fs::write(outside.path().join("big.bin"), vec![9u8; 10_000]).unwrap();
            // Symlink inside a backup must not inflate size or loop.
            std::os::unix::fs::symlink(outside.path(), manual.join("escape")).unwrap();
            dated(&manual, now - Duration::from_secs(100));
            // Symlink at backup root with a managed name must be ignored by list_all.
            std::os::unix::fs::symlink(outside.path(), into.path().join("20261206-080000-manual"))
                .unwrap();
        }

        let listed = list_all(into.path());
        let ids: Vec<&str> = listed.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "20261204-080000-manual-full",
                "20261203-080000-manual",
                "20261202-080000-before-v12",
                "20261201-080000",
            ]
        );
        assert_eq!(listed[0].kind, "manual");
        assert!(listed[0].includes_space);
        assert_eq!(listed[0].size, 400);

        assert_eq!(listed[1].kind, "manual");
        assert!(!listed[1].includes_space);
        assert_eq!(listed[1].size, 50);

        assert_eq!(listed[2].kind, "upgrade");
        assert!(!listed[2].includes_space);
        assert_eq!(listed[2].size, 250);

        assert_eq!(listed[3].kind, "daily");
        assert!(!listed[3].includes_space);
        assert_eq!(listed[3].size, 100);
    }

    #[test]
    fn manual_backup_supports_with_and_without_space_and_skips_upgrade_dedup() {
        let data = data();
        let workspaces = data.path().join("bot-workspaces");
        fs::create_dir_all(workspaces.join("alpha")).unwrap();
        fs::write(workspaces.join("alpha/MEMORY.md"), "hello").unwrap();
        let space = tempfile::tempdir().unwrap();
        fs::write(space.path().join("note.md"), "space-note").unwrap();
        let into = tempfile::tempdir().unwrap();

        let basic =
            create_manual_backup(data.path(), &workspaces, space.path(), into.path(), false)
                .unwrap();
        assert_eq!(basic.kind, "manual");
        assert!(basic.id.ends_with("-manual"));
        assert!(!basic.includes_space);
        assert!(basic.size > 0);
        assert!(!into.path().join(&basic.id).join(SPACE).exists());

        let full = create_manual_backup(data.path(), &workspaces, space.path(), into.path(), true)
            .unwrap();
        assert_eq!(full.kind, "manual");
        assert!(full.id.ends_with("-manual-full"));
        assert!(full.includes_space);
        assert_eq!(
            fs::read_to_string(into.path().join(&full.id).join(SPACE).join("note.md")).unwrap(),
            "space-note"
        );

        // A missing space dir does not fail a full manual backup.
        let missing_space = into.path().join("nonexistent-space");
        let full_empty =
            create_manual_backup(data.path(), &workspaces, &missing_space, into.path(), true)
                .unwrap();
        assert!(full_empty.id.ends_with("-manual-full"));
        assert!(full_empty.includes_space);
        assert_ne!(full_empty.id, full.id);
    }

    #[test]
    fn delete_backup_rejects_traversal_symlinks_invalid_ids_and_deletes_valid_dir() {
        let into = tempfile::tempdir().unwrap();
        let valid = into.path().join("20261205-090000-manual");
        fs::create_dir(&valid).unwrap();
        fs::write(valid.join("genmubot.sqlite3"), b"db").unwrap();

        let arbitrary = into.path().join("notes");
        fs::create_dir(&arbitrary).unwrap();

        let partial = into.path().join(format!("{PARTIAL}20261205-090000-manual"));
        fs::create_dir(&partial).unwrap();

        let regular_file = into.path().join("20261205-090001-manual");
        fs::write(&regular_file, b"not-a-dir").unwrap();

        for bad_id in [
            "",
            "..",
            "../other",
            "20261205-090000-manual/..",
            "20261205-090000-before-v1/../../etc",
            "20261205-090000-before-v1\\..\\etc",
            "20261205-090000-manual\0",
            "notes",
            ".partial-20261205-090000-manual",
            "20261205-090000-other",
        ] {
            let err = delete_backup_in(into.path(), bad_id).unwrap_err();
            assert_eq!(err.0, axum::http::StatusCode::BAD_REQUEST, "{bad_id:?}");
            assert_eq!(err.1, "无效的备份名称");
        }

        // Missing managed backup -> 404.
        let missing = delete_backup_in(into.path(), "20261205-099999-manual").unwrap_err();
        assert_eq!(missing.0, axum::http::StatusCode::NOT_FOUND);
        assert_eq!(missing.1, "找不到该备份");

        // Regular file with managed name -> 400.
        let file_err = delete_backup_in(into.path(), "20261205-090001-manual").unwrap_err();
        assert_eq!(file_err.0, axum::http::StatusCode::BAD_REQUEST);
        assert_eq!(file_err.1, "无效的备份名称");
        assert!(regular_file.exists());

        // Symlink with managed name -> 400 and never deletes target.
        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            fs::write(outside.path().join("keep.txt"), "safe").unwrap();
            let link = into.path().join("20261205-090002-manual");
            std::os::unix::fs::symlink(outside.path(), &link).unwrap();
            let sym_err = delete_backup_in(into.path(), "20261205-090002-manual").unwrap_err();
            assert_eq!(sym_err.0, axum::http::StatusCode::BAD_REQUEST);
            assert_eq!(sym_err.1, "无效的备份名称");
            assert!(outside.path().join("keep.txt").exists());
        }

        // Valid backup -> deleted cleanly, unrelated dirs untouched.
        delete_backup_in(into.path(), "20261205-090000-manual").unwrap();
        assert!(!valid.exists());
        assert!(arbitrary.exists());
        assert!(partial.exists());
    }

    #[test]
    fn manual_backups_avoid_overwrite_and_try_lock_reports_busy() {
        let data = data();
        let workspaces = data.path().join("bot-workspaces");
        let space = tempfile::tempdir().unwrap();
        let into = tempfile::tempdir().unwrap();

        // Pre-seed two folders with the same stamp to force collision suffix generation.
        let stamp = "20261208-120000";
        let first = into
            .path()
            .join(unique_manual_name(into.path(), stamp, MANUAL_LABEL));
        assert_eq!(
            first.file_name().unwrap().to_string_lossy(),
            "20261208-120000-manual"
        );
        fs::create_dir(&first).unwrap();
        let second = into
            .path()
            .join(unique_manual_name(into.path(), stamp, MANUAL_LABEL));
        assert_eq!(
            second.file_name().unwrap().to_string_lossy(),
            "20261208-120000-2-manual"
        );
        fs::create_dir(&second).unwrap();
        let third = into
            .path()
            .join(unique_manual_name(into.path(), stamp, MANUAL_LABEL));
        assert_eq!(
            third.file_name().unwrap().to_string_lossy(),
            "20261208-120000-3-manual"
        );
        fs::create_dir(&third).unwrap();

        // Both base and suffixed names are recognized, listed, and deletable.
        assert_eq!(backup_kind("20261208-120000-2-manual"), Some("manual"));
        assert_eq!(backup_kind("20261208-120000-2-manual-full"), Some("manual"));
        assert_eq!(backup_kind("20261208-120000-1-manual"), None);
        assert_eq!(backup_kind("20261208-120000-02-manual"), None);
        assert_eq!(list_all(into.path()).len(), 3);
        delete_backup_in(into.path(), "20261208-120000-2-manual").unwrap();
        assert!(first.exists());
        assert!(!second.exists());
        assert!(third.exists());

        // Holding the backup lock causes try_create_manual_backup to fail fast with Busy.
        let _held = lock_backup();
        let busy =
            try_create_manual_backup(data.path(), &workspaces, space.path(), into.path(), false);
        assert!(matches!(busy, Err(ManualBackupError::Busy)));
    }

    #[test]
    fn prune_caps_manual_backups_and_free_space_guard_rejects_low_disk() {
        let into = tempfile::tempdir().unwrap();
        let now = SystemTime::now();
        for n in 0..(MAX_MANUAL_BACKUPS + 3) {
            let dir = into.path().join(format!("20261201-{n:06}-manual"));
            fs::create_dir(&dir).unwrap();
            dated(
                &dir,
                now - Duration::from_secs(((MAX_MANUAL_BACKUPS + 5 - n) * 60) as u64),
            );
        }
        prune(into.path()).unwrap();
        let left = manual_backups(into.path());
        assert_eq!(left.len(), MAX_MANUAL_BACKUPS);
        assert!(!into.path().join("20261201-000000-manual").exists());
        assert!(into
            .path()
            .join(format!("20261201-{:06}-manual", MAX_MANUAL_BACKUPS + 2))
            .exists());

        assert!(has_sufficient_free_space(1024, None));
        assert!(has_sufficient_free_space(
            1024,
            Some(MIN_FREE_HEADROOM + 1024)
        ));
        assert!(!has_sufficient_free_space(1024, Some(MIN_FREE_HEADROOM)));
        assert!(!has_sufficient_free_space(u64::MAX, Some(u64::MAX - 1)));
    }

    #[test]
    fn dir_size_is_iterative_depth_bounded_and_upgrade_suffix_is_strict() {
        let root = tempfile::tempdir().unwrap();
        let mut cursor = root.path().to_path_buf();
        for i in 0..(MAX_DIR_DEPTH + 4) {
            cursor = cursor.join(format!("d{i}"));
            fs::create_dir(&cursor).unwrap();
            fs::write(cursor.join("f"), vec![1u8; 10]).unwrap();
        }
        let sized = dir_size_bounded(root.path(), Instant::now() + DIR_SIZE_TIMEOUT);
        // Depth 0..=MAX_DIR_DEPTH directories are traversed; deeper ones are skipped cleanly.
        assert_eq!(sized, (MAX_DIR_DEPTH as u64) * 10);
        // Expired deadline exits immediately without traversing.
        assert_eq!(dir_size_bounded(root.path(), Instant::now()), 0);

        for good in [
            "20261202-080000-before-v12",
            "20261202-080000-before-v2-from-v1",
            "20261202-080000-before-v0.8.0-from-v0.7.17",
        ] {
            assert_eq!(backup_kind(good), Some("upgrade"), "{good}");
        }
        for bad in [
            "20261202-080000-before-v",
            "20261202-080000-before-v1-evil",
            "20261202-080000-before-v1-from-v",
            "20261202-080000-before-v1..2",
            "20261202-080000-before-v.1",
            "20261202-080000-before-v1.",
            "20261202-080000-before-v1-from-v2-extra",
        ] {
            assert_eq!(backup_kind(bad), None, "{bad}");
        }
    }
}
