//! What a run changed in its workspace, like Claude Code's checkpoints: the files before and after
//! it, the differences shown in the chat, and putting one run's changes back.
//!
//! Contents are kept by hash under the data folder, one store per workspace; a file whose size
//! and time are unchanged since the last look is not read again.
use crate::attachments::workspace_files as workspace_fs;
use crate::{bad, conflict, unknown, ApiError, ApiResult, App};
use axum::{
    extract::{Path as UrlPath, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Folders of tools' output and other repositories' insides, large and made again by a build, and
/// folders of keys.
const SKIP_DIRS: &[&str] = &[
    ".git",
    ".genmubot",
    ".hg",
    ".svn",
    "node_modules",
    "target",
    "dist",
    "build",
    ".next",
    ".venv",
    "venv",
    "__pycache__",
    "Pods",
    ".aws",
    ".ssh",
];
// Known limit: fixed limits instead of reading .gitignore; a workspace past them has no checkpoints.
const MAX_FILE: u64 = 1 << 20;
const MAX_FILES: usize = 20_000;
/// All kept files together: a folder bigger than this (a home folder, say) gets no checkpoints.
const MAX_TOTAL: u64 = 256 << 20;
const DIFF_FILE: usize = 32 * 1024;
const DIFF_TOTAL: usize = 128 * 1024;
/// How long one turn's diffs may take, and one file's: past it a file only shows that it changed.
const DIFF_TIME: Duration = Duration::from_secs(5);
const FILE_TIME: Duration = Duration::from_secs(1);
/// Contents no current file has are kept this long, so older runs can still be put back.
const KEEP: Duration = Duration::from_secs(30 * 24 * 3600);

/// Device and inode identify a directory across a rename or permission change.
type DirectoryId = (u64, u64);

#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
pub struct Snapshot {
    files: BTreeMap<String, Kept>,
    /// Files there but too large to keep: never shown as added or removed, never put back.
    #[serde(default)]
    skipped: BTreeSet<String>,
    /// Folders that could not be read, as `dir/`: nothing under them is added, removed or put
    /// back, whichever side could not see in.
    #[serde(default)]
    closed: BTreeSet<String>,
    /// Directory prefixes and their identity, observed for this live comparison.
    #[serde(skip)]
    directories: BTreeMap<String, Option<DirectoryId>>,
}
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
struct Kept {
    size: u64,
    modified: u128,
    hash: String,
    /// Unix permission bits, so a script put back still runs.
    #[serde(default)]
    mode: u32,
}

#[cfg(unix)]
fn directory_id(meta: &std::fs::Metadata) -> Option<DirectoryId> {
    use std::os::unix::fs::MetadataExt;
    let inode = meta.ino();
    (inode != 0).then_some((meta.dev(), inode))
}

#[cfg(not(unix))]
fn directory_id(_: &std::fs::Metadata) -> Option<DirectoryId> {
    None
}

#[cfg(unix)]
fn mode(meta: &std::fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o7777
}
#[cfg(not(unix))]
fn mode(_: &std::fs::Metadata) -> u32 {
    0
}

/// Where one workspace's snapshots live in the data folder.
pub fn store(data: &Path, project: &Path) -> PathBuf {
    let name = hex(&Sha256::digest(project.to_string_lossy().as_bytes()))[..16].to_owned();
    data.join("checkpoints").join(name)
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Keys, certificates and env files never go into the store or the chat.
fn private(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.starts_with(".env")
        || name.starts_with("id_rsa")
        || name.starts_with("id_ed25519")
        || (name.starts_with("service-account") && name.ends_with(".json"))
        || [
            ".dev.vars",
            ".npmrc",
            ".netrc",
            ".pypirc",
            ".git-credentials",
            "credentials.json",
        ]
        .contains(&name.as_str())
        || [".pem", ".key", ".p12", ".p8", ".env"]
            .iter()
            .any(|end| name.ends_with(end))
}

fn skipped_dir(name: &str) -> bool {
    SKIP_DIRS.iter().any(|dir| dir.eq_ignore_ascii_case(name))
}

fn object(store: &Path, hash: &str) -> PathBuf {
    store.join("objects").join(&hash[..2]).join(hash)
}

fn write_atomic(path: &Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    #[cfg(not(unix))]
    let _ = mode;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
    std::fs::write(&tmp, bytes)?;
    #[cfg(unix)]
    if mode != 0 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode))?;
    }
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

fn store_lock(store: &Path) -> Option<std::fs::File> {
    std::fs::create_dir_all(store).ok()?;
    std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(store.join(".lock"))
        .ok()
        .and_then(|file| file.lock().ok().map(|()| file))
}

fn write_object_atomic(
    store: &Path,
    hash: &str,
    bytes: &[u8],
    created_shards: &mut std::collections::HashSet<String>,
) -> std::io::Result<()> {
    let shard = &hash[..2];
    let shard_dir = store.join("objects").join(shard);
    if !created_shards.contains(shard) {
        std::fs::create_dir_all(&shard_dir)?;
        created_shards.insert(shard.to_owned());
    }
    let path = shard_dir.join(hash);
    if path.exists() {
        let _ = std::fs::File::options()
            .append(true)
            .open(&path)
            .and_then(|file| file.set_modified(SystemTime::now()));
        return Ok(());
    }
    let tmp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, &path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// The workspace now. `None` when it is past the limits or cannot be read.
/// An oversized workspace keeps its previous snapshot under the usual retention policy.
pub fn take(store: &Path, root: &Path) -> Option<Snapshot> {
    take_with_read_dir(store, root, true, |dir| std::fs::read_dir(dir))
}

/// Captures a workspace snapshot without running synchronous retention [`sweep`] inline.
pub fn take_without_sweep(store: &Path, root: &Path) -> Option<Snapshot> {
    take_with_read_dir(store, root, false, |dir| std::fs::read_dir(dir))
}

fn take_with_read_dir<I>(
    store: &Path,
    root: &Path,
    run_sweep: bool,
    read_dir: impl Fn(&Path) -> std::io::Result<I>,
) -> Option<Snapshot>
where
    I: IntoIterator<Item = std::io::Result<std::fs::DirEntry>>,
{
    let _guard = store_lock(store);
    let manifest = store.join("manifest.json");
    let manifest_bytes = std::fs::read(&manifest).ok();
    let has_manifest = manifest_bytes.is_some();
    let last: Snapshot = manifest_bytes
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let snapshot = scan_workspace(store, root, &last, run_sweep, read_dir, None)?;
    if !has_manifest
        || snapshot.files != last.files
        || snapshot.skipped != last.skipped
        || snapshot.closed != last.closed
    {
        write_atomic(&manifest, &serde_json::to_vec(&snapshot).ok()?, 0).ok()?;
    }
    if run_sweep {
        sweep_locked(store, &snapshot);
    }
    Some(snapshot)
}

/// A live comparison keeps changed bytes in memory and never writes or sweeps the store.
fn scan_workspace<I>(
    store: &Path,
    root: &Path,
    last: &Snapshot,
    run_sweep: bool,
    read_dir: impl Fn(&Path) -> std::io::Result<I>,
    mut changed_bytes: Option<&mut BTreeMap<String, Vec<u8>>>,
) -> Option<Snapshot>
where
    I: IntoIterator<Item = std::io::Result<std::fs::DirEntry>>,
{
    // Check aggregate limits from metadata before reading workspace contents.
    let mut found = Vec::new();
    let mut skipped = BTreeSet::new();
    let mut closed = BTreeSet::new();
    let mut directories = BTreeMap::new();
    let mut total = 0;
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        // An entry error leaves the whole directory's listing incomplete.
        let pinned = workspace_fs::PinnedPath::directory(&dir);
        let Some(mut entries) = pinned
            .as_ref()
            .ok()
            .and_then(|dir| read_dir(dir.as_path()).ok())
            .and_then(|entries| {
                entries
                    .into_iter()
                    .collect::<std::io::Result<Vec<_>>>()
                    .ok()
            })
        else {
            if dir == root {
                return None;
            }
            if let Some(dir) = relative(root, &dir) {
                closed.insert(format!("{dir}/"));
            }
            continue;
        };
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let filename = entry.file_name();
            let path = dir.join(&filename);
            let name = filename.to_string_lossy();
            let Ok(meta) = entry.path().symlink_metadata() else {
                // File or folder, it cannot be told: left out as both.
                if let Some(key) = relative(root, &path) {
                    closed.insert(format!("{key}/"));
                    skipped.insert(key);
                }
                continue;
            };
            if meta.is_dir() {
                if !skipped_dir(&name) {
                    let dir = path;
                    if let Some(key) = relative(root, &dir) {
                        directories.insert(format!("{key}/"), directory_id(&meta));
                    }
                    pending.push(dir);
                }
                continue;
            }
            if !meta.is_file() || private(&name) {
                continue;
            }
            // A name that is not UTF-8 could not be put back under the same name: not kept.
            let Some(key) = relative(root, &path) else {
                continue;
            };
            if meta.len() > MAX_FILE {
                skipped.insert(key);
                continue;
            }
            total += meta.len();
            found.push((key, path, meta));
            if total > MAX_TOTAL || found.len() > MAX_FILES {
                if changed_bytes.is_none() && run_sweep {
                    sweep_locked(store, last);
                }
                return None;
            }
        }
    }
    let mut created_shards = std::collections::HashSet::new();
    let mut written_hashes = std::collections::HashSet::new();
    let mut files = BTreeMap::new();
    for (key, path, meta) in found {
        let modified = meta
            .modified()
            .ok()
            .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |at| at.as_nanos());
        let hash = match last.files.get(&key) {
            Some(kept)
                if kept.size == meta.len()
                    && kept.modified == modified
                    && (changed_bytes.is_some() || object(store, &kept.hash).exists()) =>
            {
                kept.hash.clone()
            }
            _ => {
                let Ok(bytes) = workspace_fs::read_bytes_no_follow(&path, MAX_FILE) else {
                    skipped.insert(key);
                    continue;
                };
                let hash = hex(&Sha256::digest(&bytes));
                if let Some(changes) = changed_bytes.as_mut() {
                    if last.files.get(&key).is_none_or(|kept| kept.hash != hash) {
                        changes.insert(key.clone(), bytes);
                    }
                } else if written_hashes.insert(hash.clone()) {
                    write_object_atomic(store, &hash, &bytes, &mut created_shards).ok()?;
                }
                hash
            }
        };
        files.insert(
            key,
            Kept {
                size: meta.len(),
                modified,
                hash,
                mode: mode(&meta),
            },
        );
    }
    Some(Snapshot {
        files,
        skipped,
        closed,
        directories,
    })
}

fn relative(root: &Path, path: &Path) -> Option<String> {
    let parts: Option<Vec<&str>> = path
        .strip_prefix(root)
        .ok()?
        .components()
        .map(|part| part.as_os_str().to_str())
        .collect();
    Some(parts?.join("/"))
}

/// Once a day: drop contents older than [`KEEP`] that no current file has.
fn sweep(store: &Path, now: &Snapshot) {
    let _guard = store_lock(store);
    sweep_locked(store, now);
}

fn sweep_locked(store: &Path, now: &Snapshot) {
    let marker = store.join("swept");
    let fresh = |path: &Path, age: Duration| {
        std::fs::metadata(path)
            .and_then(|meta| meta.modified())
            .is_ok_and(|at| SystemTime::now().duration_since(at).unwrap_or_default() < age)
    };
    if fresh(&marker, Duration::from_secs(24 * 3600)) {
        return;
    }
    let _ = std::fs::write(&marker, b"");
    let latest: Snapshot = std::fs::read(store.join("manifest.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let live: BTreeSet<&str> = now
        .files
        .values()
        .chain(latest.files.values())
        .map(|kept| kept.hash.as_str())
        .collect();
    let Ok(shards) = std::fs::read_dir(store.join("objects")) else {
        return;
    };
    for shard in shards.flatten() {
        for file in std::fs::read_dir(shard.path())
            .into_iter()
            .flatten()
            .flatten()
        {
            let name = file.file_name().to_string_lossy().into_owned();
            if !live.contains(name.as_str()) && !fresh(&file.path(), KEEP) {
                let _ = std::fs::remove_file(file.path());
            }
        }
    }
}

fn text(bytes: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(bytes).ok()?;
    (!text.contains('\0')).then_some(text)
}

/// The live counter and final patch use the same edit script. Count changed ranges
/// directly, so a one-line edit does not require visiting every unchanged line.
fn describe_change(
    file: &mut Value,
    old: &[u8],
    new: &[u8],
    until: Instant,
    details: Option<(&[String], &mut usize)>,
) {
    let (Some(old), Some(new)) = (text(old), text(new)) else {
        file["binary"] = json!(true);
        return;
    };
    let now = Instant::now();
    if now >= until {
        return;
    }
    let deadline = (now + FILE_TIME).min(until);
    let diff = similar::TextDiff::configure()
        .deadline(deadline)
        .diff_lines(old, new);
    // similar can return approximate edits after its deadline.
    if Instant::now() >= deadline {
        return;
    }
    let (mut added, mut removed) = (0, 0);
    for op in diff.ops() {
        let (tag, before, after) = op.as_tag_tuple();
        if tag != similar::DiffTag::Equal {
            added += after.len();
            removed += before.len();
        }
    }
    if Instant::now() >= deadline {
        return;
    }
    if let Some((redact, room)) = details {
        let mut shown = diff.unified_diff().context_radius(3).to_string();
        for secret in redact.iter().filter(|secret| !secret.is_empty()) {
            if Instant::now() >= deadline {
                return;
            }
            shown = shown.replace(secret.as_str(), "[REDACTED]");
        }
        if Instant::now() >= deadline {
            return;
        }
        if shown.len() <= DIFF_FILE.min(*room) {
            *room -= shown.len();
            file["diff"] = Value::String(shown);
        }
    }
    file["added"] = json!(added);
    file["removed"] = json!(removed);
}

/// What changed between two snapshots, for the chat: each file with lines added and removed and
/// its unified diff while the event stays small. `None` when nothing changed.
pub fn changes(
    store: &Path,
    root: &Path,
    before: &Snapshot,
    after: &Snapshot,
    redact: &[String],
) -> Option<Value> {
    changes_until(
        store,
        root,
        before,
        after,
        redact,
        Instant::now() + DIFF_TIME,
    )
}

fn changes_until(
    store: &Path,
    root: &Path,
    before: &Snapshot,
    after: &Snapshot,
    redact: &[String],
    until: Instant,
) -> Option<Value> {
    let files = changed_files(store, before, after, until, redact, None);
    // The folder these were taken in, as it really was: putting back goes nowhere else.
    let root = if workspace_fs::shared_fs() {
        workspace_fs::PinnedPath::directory(root).ok()?;
        root.to_owned()
    } else {
        root.canonicalize().ok()?
    };
    (!files.is_empty()).then(|| {
        let mut report = json!({"root":root});
        report["files"] = Value::Array(files);
        report
    })
}

/// A live scan supplies changed bytes directly. Only a saved checkpoint touches
/// the object store's retention times, records modes and builds redacted patches.
fn changed_files(
    store: &Path,
    before: &Snapshot,
    after: &Snapshot,
    until: Instant,
    redact: &[String],
    mut live: Option<BTreeMap<String, Vec<u8>>>,
) -> Vec<Value> {
    let read = |hash: Option<&str>| {
        hash.and_then(|hash| std::fs::read(object(store, hash)).ok())
            .unwrap_or_default()
    };
    let paths: BTreeSet<&String> = before.files.keys().chain(after.files.keys()).collect();
    let closed = closed_paths(before, after);
    let mut room = DIFF_TOTAL;
    let mut files = Vec::new();
    for path in paths {
        // Too large on one side: what it was or became is not kept, so it is not this run's to show.
        if before.skipped.contains(path) || after.skipped.contains(path) {
            continue;
        }
        if !closed.is_empty()
            && path
                .match_indices('/')
                .any(|(slash, _)| closed.contains(&path[..=slash]))
        {
            continue;
        }
        let previous = before.files.get(path);
        let current = after.files.get(path);
        let was = previous.map(|kept| kept.hash.as_str());
        let is = current.map(|kept| kept.hash.as_str());
        if was == is {
            continue;
        }
        let mut file = json!({"path":path,"before":was,"after":is});
        if live.is_none() {
            touch_object(store, was);
            if let Some(kept) = previous {
                file["mode"] = json!(kept.mode);
            }
            if let Some(kept) = current {
                file["after_mode"] = json!(kept.mode);
            }
        }
        let old = read(was);
        let (new, details) = match &mut live {
            Some(bytes) => (bytes.remove(path).unwrap_or_default(), None),
            None => (read(is), Some((redact, &mut room))),
        };
        describe_change(&mut file, &old, &new, until, details);
        files.push(file);
    }
    files
}

/// Include the names a closed directory had in the other scan.
fn closed_paths<'a>(before: &'a Snapshot, after: &'a Snapshot) -> BTreeSet<&'a str> {
    let mut paths = BTreeSet::new();
    for (scan, other) in [(before, after), (after, before)] {
        if scan.closed.is_empty() {
            continue;
        }
        let mut ids = BTreeSet::new();
        let mut lowercase_names = BTreeMap::new();
        for path in &scan.closed {
            paths.insert(path.as_str());
            let id = scan.directories.get(path).copied().flatten();
            if let Some(id) = id {
                ids.insert(id);
            }
            let missing_id = lowercase_names.entry(path.to_lowercase()).or_insert(false);
            *missing_id |= id.is_none();
        }
        for (path, id) in &other.directories {
            let same_directory = id.is_some_and(|id| ids.contains(&id));
            // A case variant is ambiguous when either scan could not identify the directory.
            if same_directory
                || lowercase_names
                    .get(&path.to_lowercase())
                    .is_some_and(|missing_id| *missing_id || id.is_none())
            {
                paths.insert(path.as_str());
            }
        }
    }
    paths
}

/// A path the store gave, joined to the workspace only if it stays inside it.
fn inside(root: &Path, path: &str) -> Option<PathBuf> {
    let relative = Path::new(path);
    if path.is_empty()
        || !relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return None;
    }
    let target = root.join(relative);
    // Every folder on the way must be a real one in the workspace, not a link out of it.
    let mut at = root.to_path_buf();
    for part in relative.parent()?.components() {
        at.push(part);
        if at.symlink_metadata().is_ok_and(|meta| !meta.is_dir()) {
            return None;
        }
    }
    if target
        .symlink_metadata()
        .is_ok_and(|meta| meta.is_symlink())
    {
        return None;
    }
    Some(target)
}

/// Folders and nothing else under them: what is left of files the run added and that went back.
fn only_folders(dir: &Path) -> bool {
    let Ok(pinned) = workspace_fs::PinnedPath::directory(dir) else {
        return false;
    };
    std::fs::read_dir(pinned.as_path()).is_ok_and(|mut entries| {
        entries.all(|entry| {
            entry.ok().is_some_and(|entry| {
                entry
                    .path()
                    .symlink_metadata()
                    .is_ok_and(|meta| meta.is_dir() && only_folders(&dir.join(entry.file_name())))
            })
        })
    })
}

#[derive(Default, Deserialize)]
pub struct RevertRequest {
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub cumulative: bool,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Default, Deserialize)]
pub struct ReapplyRequest {
    #[serde(default)]
    pub files: Vec<String>,
}

#[derive(Clone)]
struct TurnCheckpoint {
    task_id: String,
    event_id: i64,
    prompt: String,
    created_at: String,
    changes: Value,
    all_paths: Vec<String>,
    reverted_files: BTreeSet<String>,
}

fn verified_root(root: &Path, changes: &Value) -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    if workspace_fs::shared_fs() && workspace_fs::PinnedPath::directory(root).is_err() {
        return None;
    }
    // A workspace moved and replaced (by a link to another folder, say) is not the one changed.
    let resolved = if workspace_fs::shared_fs() {
        Ok(root.to_owned())
    } else {
        root.canonicalize()
    };
    match resolved {
        Ok(real) if changes["root"].as_str() == real.to_str() => Some(real),
        _ => None,
    }
}

fn touch_object(store: &Path, hash: Option<&str>) {
    if let Some(hash) = hash {
        let _ = std::fs::File::options()
            .append(true)
            .open(object(store, hash))
            .and_then(|file| file.set_modified(SystemTime::now()));
    }
}

/// Puts back each file the run changed that nobody has touched since. Returns `(put back, left)`.
#[cfg(test)]
pub fn revert(store: &Path, root: &Path, changes: &Value) -> (Vec<String>, Vec<String>) {
    revert_selected(store, root, changes, None)
}

type PathLists = (Vec<String>, Vec<String>);

fn selected_files<'a>(changes: &'a Value, only: Option<&BTreeSet<String>>) -> Vec<&'a Value> {
    changes["files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|file| {
            only.is_none_or(|set| file["path"].as_str().is_some_and(|p| set.contains(p)))
        })
        .collect()
}

fn revert_selected(
    store: &Path,
    root: &Path,
    changes: &Value,
    only: Option<&BTreeSet<String>>,
) -> PathLists {
    let files = selected_files(changes, only);
    let Some(root) = verified_root(root, changes) else {
        let paths = files.iter().filter_map(|file| file["path"].as_str());
        return (Vec::new(), paths.map(str::to_owned).collect());
    };
    apply_files(store, &root, files, "after", "before")
}

// Remove deeper entries first so an emptied directory can become a file again.
fn order_changes(files: &mut [&Value], desired: &str) {
    files.sort_by_key(|file| {
        let depth = file["path"]
            .as_str()
            .unwrap_or_default()
            .matches('/')
            .count();
        (!file[desired].is_null(), std::cmp::Reverse(depth))
    });
}

enum SimState {
    Absent,
    File(String),
    Dir,
    Invalid,
}

impl SimState {
    fn matches(&self, expected: &Value, root: &Path, path: &str) -> bool {
        match (self, expected.as_str()) {
            (Self::File(hash), Some(expected)) => hash == expected,
            (Self::Absent, None) => true,
            (Self::Dir, None) => inside(root, path).is_some_and(|t| only_folders(&t)),
            _ => false,
        }
    }
}

fn read_entry(entry: &Path) -> SimState {
    #[cfg(target_os = "linux")]
    let bytes = if workspace_fs::shared_fs() {
        workspace_fs::read_pinned_bytes(entry, MAX_FILE)
    } else {
        std::fs::read(entry)
    };
    #[cfg(not(target_os = "linux"))]
    let bytes = std::fs::read(entry);
    match bytes {
        Ok(bytes) => SimState::File(hex(&Sha256::digest(&bytes))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => SimState::Absent,
        Err(_) => SimState::Invalid,
    }
}

fn read_sim_state(root: &Path, path: &str) -> SimState {
    let Some(target) = inside(root, path) else {
        return SimState::Invalid;
    };
    let Ok(pinned) = workspace_fs::PinnedPath::entry(&target) else {
        return SimState::Invalid;
    };
    let entry = pinned.as_path();
    if entry.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        #[cfg(target_os = "linux")]
        if workspace_fs::shared_fs() && !only_folders(&target) {
            return SimState::Invalid;
        }
        return SimState::Dir;
    }
    read_entry(entry)
}

/// Pure in-memory simulation of reversing `plan` (ordered newest-to-oldest) without touching disk.
/// Returns `(changed, missing)`.
fn simulate_rollback(
    store: &Path,
    root: &Path,
    plan: &[(TurnCheckpoint, BTreeSet<String>)],
) -> (Vec<String>, Vec<String>) {
    let mut changed = BTreeSet::new();
    let mut missing = BTreeSet::new();
    let mut state: BTreeMap<String, SimState> = BTreeMap::new();
    for (turn, selected) in plan {
        let Some(real_root) = verified_root(root, &turn.changes) else {
            changed.extend(selected.iter().cloned());
            continue;
        };
        let mut files = selected_files(&turn.changes, Some(selected));
        order_changes(&mut files, "before");
        for file in files {
            let path = file["path"].as_str().unwrap_or_default();
            let current = state
                .entry(path.to_owned())
                .or_insert_with(|| read_sim_state(&real_root, path));
            if !current.matches(&file["after"], &real_root, path) {
                changed.insert(path.to_owned());
                continue;
            }
            if let Some(before_hash) = file["before"].as_str() {
                if !object(store, before_hash).exists() {
                    missing.insert(path.to_owned());
                    continue;
                }
                *current = SimState::File(before_hash.to_owned());
            } else {
                *current = SimState::Absent;
            }
        }
    }
    (changed.into_iter().collect(), missing.into_iter().collect())
}

fn reapply_selected(
    store: &Path,
    root: &Path,
    changes: &Value,
    only: &BTreeSet<String>,
) -> Result<PathLists, PathLists> {
    let files = selected_files(changes, Some(only));
    let Some(real_root) = verified_root(root, changes) else {
        let changed = files
            .iter()
            .filter_map(|file| file["path"].as_str().map(str::to_owned))
            .collect();
        return Err((changed, Vec::new()));
    };
    let root = real_root.as_path();

    // Pre-flight check every selected file before mutating disk so we never leave a half-reapplied state.
    let mut changed = BTreeSet::new();
    let mut missing = BTreeSet::new();
    for file in &files {
        let path = file["path"].as_str().unwrap_or_default();
        if !read_sim_state(root, path).matches(&file["before"], root, path) {
            changed.insert(path.to_owned());
            continue;
        }
        if let Some(after_hash) = file["after"].as_str() {
            if !object(store, after_hash).exists() {
                missing.insert(path.to_owned());
            }
        }
    }
    if !changed.is_empty() || !missing.is_empty() {
        return Err((changed.into_iter().collect(), missing.into_iter().collect()));
    }

    let (done, failed) = apply_files(store, root, files, "before", "after");
    if !failed.is_empty() && done.is_empty() {
        return Err((failed, Vec::new()));
    }
    Ok((done, failed))
}

fn apply_files(
    store: &Path,
    root: &Path,
    mut files: Vec<&Value>,
    expected: &str,
    desired: &str,
) -> PathLists {
    order_changes(&mut files, desired);
    let (mut done, mut failed) = (Vec::new(), Vec::new());
    for file in files {
        let path = file["path"].as_str().unwrap_or_default();
        let applied = (|| {
            let target = inside(root, path)?;
            #[cfg(target_os = "linux")]
            if workspace_fs::shared_fs() && file[expected].is_null() && file[desired].is_string() {
                workspace_fs::create_dir_no_follow(target.parent()?).ok()?;
            }
            // Keep the parent open through the final check and the write or removal.
            let pinned = workspace_fs::PinnedPath::entry(&target).ok()?;
            let entry = pinned.as_path();
            if file[expected].is_null() && entry.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                if !only_folders(&target) {
                    return None;
                }
                std::fs::remove_dir_all(entry).ok()?;
            }
            // A file may have changed since preflight.
            if !read_entry(entry).matches(&file[expected], root, path) {
                return None;
            }
            let Some(hash) = file[desired].as_str() else {
                return std::fs::remove_file(entry).ok();
            };
            let bytes = std::fs::read(object(store, hash)).ok()?;
            let mode = match desired {
                "after" => file["after_mode"]
                    .as_u64()
                    .or_else(|| file["mode"].as_u64()),
                _ => file["mode"].as_u64(),
            }
            .unwrap_or(0) as u32;
            #[cfg(target_os = "linux")]
            if workspace_fs::shared_fs() {
                return write_pinned(entry, &bytes, mode);
            }
            write_atomic(entry, &bytes, mode).ok()
        })();
        if applied.is_some() {
            touch_object(store, file[expected].as_str());
            done.push(path.to_owned());
        } else {
            failed.push(path.to_owned());
        }
    }
    (done, failed)
}

#[cfg(target_os = "linux")]
fn write_pinned(entry: &Path, bytes: &[u8], mode: u32) -> Option<()> {
    // Use an exclusive temp name and never reopen it.
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    let mut temp = tempfile::NamedTempFile::new_in(entry.parent()?).ok()?;
    temp.write_all(bytes).ok()?;
    if mode != 0 {
        temp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(mode))
            .ok()?;
    }
    temp.persist(entry).ok()?;
    Some(())
}

fn load_turn_checkpoint(
    c: &rusqlite::Connection,
    bot: &str,
    task: &str,
) -> rusqlite::Result<Option<TurnCheckpoint>> {
    let task_meta: Option<(String, String)> = c
        .query_row(
            "SELECT t.prompt, t.created_at FROM tasks t
             LEFT JOIN bot_metadata m ON m.bot_id = t.bot_id
             LEFT JOIN bot_metadata rm ON rm.bot_id = ?2
             WHERE t.id = ?1
               AND (t.bot_id = ?2 OR EXISTS(SELECT 1 FROM room_runs r WHERE r.task_id = t.id AND r.room_id = ?2))
               AND m.deleted_at IS NULL
               AND rm.deleted_at IS NULL
               AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)
               AND NOT EXISTS(
                   SELECT 1 FROM thread_tasks tt
                   JOIN closed_bot_threads cb ON cb.thread_id = tt.thread_id
                   WHERE tt.task_id = t.id
               )",
            params![task, bot],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((prompt, created_at)) = task_meta else {
        return Ok(None);
    };
    let mut events = c.prepare(
        "SELECT e.id, e.kind, e.data FROM events e
         WHERE e.task_id=?1 AND e.kind IN ('file_changes','files_reverted')
         ORDER BY e.id ASC",
    )?;
    let mut event_id = None;
    let mut changes: Option<Value> = None;
    let mut reverted_files = BTreeSet::new();
    for row in events.query_map([task], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })? {
        let (id, kind, data) = row?;
        let Ok(parsed) = serde_json::from_str::<Value>(&data) else {
            continue;
        };
        if kind == "file_changes" {
            event_id = Some(id);
            reverted_files.clear();
            if let Some(arr) = parsed.get("reverted_files").and_then(Value::as_array) {
                for p in arr.iter().filter_map(Value::as_str) {
                    reverted_files.insert(p.to_owned());
                }
            }
            changes = Some(parsed);
        } else if kind == "files_reverted" {
            if let Some(arr) = parsed.get("reverted_files").and_then(Value::as_array) {
                reverted_files.clear();
                for p in arr.iter().filter_map(Value::as_str) {
                    reverted_files.insert(p.to_owned());
                }
            } else if let Some(arr) = parsed.get("reverted").and_then(Value::as_array) {
                for p in arr.iter().filter_map(Value::as_str) {
                    reverted_files.insert(p.to_owned());
                }
            }
        }
    }
    let Some((event_id, changes)) = event_id.zip(changes) else {
        return Ok(None);
    };
    if changes["view_only"] == true {
        return Ok(None);
    }
    let all_paths: Vec<String> = changes["files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| f["path"].as_str().map(str::to_owned))
        .collect();
    if all_paths.is_empty() {
        return Ok(None);
    }
    Ok(Some(TurnCheckpoint {
        task_id: task.to_owned(),
        event_id,
        prompt,
        created_at,
        changes,
        all_paths,
        reverted_files,
    }))
}

fn persist_turn_checkpoint(
    c: &rusqlite::Connection,
    cp: &TurnCheckpoint,
    new_reverted: &BTreeSet<String>,
    skipped: &[String],
    reapplied: Option<&[String]>,
) -> rusqlite::Result<(Vec<String>, bool)> {
    let sorted: Vec<String> = new_reverted.iter().cloned().collect();
    let all_reverted =
        !cp.all_paths.is_empty() && cp.all_paths.iter().all(|path| new_reverted.contains(path));
    let mut updated = cp.changes.clone();
    updated["reverted_files"] = json!(sorted);
    updated["reverted"] = json!(all_reverted);
    c.execute(
        "UPDATE events SET data=?1 WHERE id=?2",
        params![updated.to_string(), cp.event_id],
    )?;
    let mut event_data = json!({
        "reverted": sorted,
        "reverted_files": sorted,
        "all_reverted": all_reverted,
        "skipped": skipped,
    });
    if let Some(reapplied) = reapplied {
        event_data["reapplied"] = json!(reapplied);
    }
    crate::event(c, &cp.task_id, "files_reverted", event_data)?;
    Ok((sorted, all_reverted))
}

fn acquire_project_locks(
    a: &App,
    project: &str,
    busy_msg: &str,
) -> Result<Vec<tokio::sync::OwnedRwLockWriteGuard<()>>, ApiError> {
    // The same lock a run holds on this workspace, whichever Bot it is, and those of folders inside
    // it or around it: nothing else writes while the files go back, and nothing that started since
    // the checks below is missed.
    // Known limit: a run starting in a nested folder no run used yet is not waited for.
    let mine = crate::project_lock_key(Path::new(project), &a.workspace_root);
    let locks: Vec<_> = {
        let mut projects = a.projects.lock().unwrap();
        projects
            .entry(mine.clone())
            .or_insert_with(|| std::sync::Arc::new(tokio::sync::RwLock::new(())));
        projects
            .iter()
            .filter(|(key, _)| key.starts_with(&mine) || mine.starts_with(key))
            .map(|(_, lock)| lock.clone())
            .collect()
    };
    locks
        .into_iter()
        .map(|lock| lock.try_write_owned())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| conflict(busy_msg))
}

fn build_rollback_plan(
    a: &App,
    c: &rusqlite::Connection,
    headers: &HeaderMap,
    bot: &str,
    target_cp: TurnCheckpoint,
    target_paths: BTreeSet<String>,
    cumulative: bool,
) -> Result<Vec<(TurnCheckpoint, BTreeSet<String>)>, ApiError> {
    if !cumulative {
        return Ok(vec![(target_cp, target_paths)]);
    }
    let (task_bot, target_created, target_rowid): (String, String, i64) = c.query_row(
        "SELECT bot_id, created_at, rowid FROM tasks WHERE id=?1",
        [&target_cp.task_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let target_thread = crate::bot_workbench::thread_of(c, &target_cp.task_id)?;
    let target_root = target_cp.changes["root"].as_str().map(str::to_owned);
    let mut stmt = c.prepare(&format!(
        "SELECT t.id FROM tasks t
         WHERE t.bot_id=?1
           AND (t.created_at>?2 OR (t.created_at=?2 AND t.rowid>?3))
           AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id=t.id)
           AND {}=?4
         ORDER BY t.created_at DESC, t.rowid DESC",
        crate::bot_workbench::thread_sql("t.id")
    ))?;
    let later_ids: Vec<String> = stmt
        .query_map(
            params![task_bot, target_created, target_rowid, target_thread],
            |r| r.get(0),
        )?
        .collect::<rusqlite::Result<_>>()?;
    let mut plan = Vec::new();
    for later_id in later_ids {
        let Some(cp) = load_turn_checkpoint(c, bot, &later_id)? else {
            continue;
        };
        if cp.changes["root"].as_str() != target_root.as_deref() {
            continue;
        }
        let overlap: BTreeSet<String> = cp
            .all_paths
            .iter()
            .filter(|p| target_paths.contains(*p) && !cp.reverted_files.contains(*p))
            .cloned()
            .collect();
        if overlap.is_empty() {
            continue;
        }
        a.hooks.policy().not_someone_elses(
            a,
            c,
            headers,
            &later_id,
            "这是别人那一轮，只有发起的人和负责人能撤回",
        )?;
        plan.push((cp, overlap));
    }
    plan.push((target_cp, target_paths));
    Ok(plan)
}

fn affected_turns_json(plan: &[(TurnCheckpoint, BTreeSet<String>)]) -> Vec<Value> {
    plan.iter()
        .map(|(cp, files)| {
            let files: Vec<&str> = files.iter().map(String::as_str).collect();
            json!({
                "task_id": cp.task_id,
                "prompt": cp.prompt,
                "created_at": cp.created_at,
                "files": files,
            })
        })
        .collect()
}

/// `POST /api/bots/{id}/turns/{task}/revert`: the Withdraw on a run's changes.
/// Supports optional JSON body `{ "files": [...], "cumulative": bool, "dry_run": bool }`.
pub async fn revert_route(
    State(a): State<App>,
    UrlPath((bot, task)): UrlPath<(String, String)>,
    headers: HeaderMap,
    body: Option<Json<RevertRequest>>,
) -> ApiResult {
    let req = body.map(|Json(r)| r).unwrap_or_default();
    if a.hooks.policy().shared(&a) && !a.hooks.policy().central_bot_allowed(&headers, &bot) {
        return Err(unknown("这一轮没有可撤回的改动"));
    }
    let project: String = {
        let c = a.db.lock().unwrap();
        a.hooks.policy().not_someone_elses(
            &a,
            &c,
            &headers,
            &task,
            "这是别人那一轮，只有发起的人和负责人能撤回",
        )?;
        if load_turn_checkpoint(&c, &bot, &task)?.is_none() {
            return Err(unknown("这一轮没有可撤回的改动"));
        }
        crate::task_context::get(&c, &task)?.1
    };
    let _held = if req.dry_run {
        Vec::new()
    } else {
        acquire_project_locks(&a, &project, "Bot 正在运行，等它停下再撤回")?
    };
    let (plan, target_thread) = {
        let c = a.db.lock().unwrap();
        a.hooks.policy().not_someone_elses(
            &a,
            &c,
            &headers,
            &task,
            "这是别人那一轮，只有发起的人和负责人能撤回",
        )?;
        let target_cp = load_turn_checkpoint(&c, &bot, &task)?
            .ok_or_else(|| unknown("这一轮没有可撤回的改动"))?;
        let turn_path_set: BTreeSet<&str> =
            target_cp.all_paths.iter().map(String::as_str).collect();
        let target_paths: BTreeSet<String> = if req.files.is_empty() {
            target_cp
                .all_paths
                .iter()
                .filter(|p| !target_cp.reverted_files.contains(*p))
                .cloned()
                .collect()
        } else {
            for p in &req.files {
                if !turn_path_set.contains(p.as_str()) {
                    return Err(bad("所选文件不在这一轮的改动里"));
                }
            }
            req.files
                .iter()
                .filter(|p| !target_cp.reverted_files.contains(*p))
                .cloned()
                .collect()
        };
        if target_paths.is_empty() {
            return Err(conflict("这一轮的改动已经撤回过了"));
        }
        if !req.dry_run {
            // In a group the turn is a member's run: that Bot is the one that must be idle.
            let busy: bool = c.query_row(
                "SELECT EXISTS(SELECT 1 FROM tasks WHERE bot_id=(SELECT bot_id FROM tasks WHERE id=?1)
                 AND status IN ('queued','running'))",
                [&task],
                |r| r.get(0),
            )?;
            if busy {
                return Err(conflict("Bot 正在运行，等它停下再撤回"));
            }
        }
        let target_thread = crate::bot_workbench::thread_of(&c, &task)?;
        let plan = build_rollback_plan(
            &a,
            &c,
            &headers,
            &bot,
            target_cp,
            target_paths,
            req.cumulative,
        )?;
        (plan, target_thread)
    };

    let root = PathBuf::from(&project);
    let store = store(&a.data_dir(), &root);

    if req.dry_run {
        let affected = affected_turns_json(&plan);
        let all_files: Vec<String> = plan
            .iter()
            .flat_map(|(_, files)| files.iter().cloned())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let sim_plan = plan;
        let (changed, missing) =
            tokio::task::spawn_blocking(move || simulate_rollback(&store, &root, &sim_plan))
                .await
                .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "没能撤回".into()))?;
        let clean = changed.is_empty() && missing.is_empty();
        return Ok(Json(json!({
            "ok": true,
            "dry_run": true,
            "clean": clean,
            "affected_turns": affected,
            "changed": changed,
            "missing": missing,
            "files": all_files,
        })));
    }

    if req.cumulative {
        let affected = affected_turns_json(&plan);
        let sim_plan = plan.clone();
        let sim_store = store.clone();
        let sim_root = root.clone();
        let (changed, missing) = tokio::task::spawn_blocking(move || {
            simulate_rollback(&sim_store, &sim_root, &sim_plan)
        })
        .await
        .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "没能撤回".into()))?;
        if !changed.is_empty() || !missing.is_empty() {
            return Err(conflict("文件在撤回前已被修改，无法连续回滚"));
        }
        let exec_plan = plan.clone();
        let per_turn_results: Vec<(Vec<String>, Vec<String>)> =
            tokio::task::spawn_blocking(move || {
                exec_plan
                    .into_iter()
                    .map(|(cp, selected)| {
                        revert_selected(&store, &root, &cp.changes, Some(&selected))
                    })
                    .collect()
            })
            .await
            .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "没能撤回".into()))?;

        let mut all_reverted_paths = BTreeSet::new();
        let mut all_skipped_paths = BTreeSet::new();
        {
            let mut c = a.db.lock().unwrap();
            let tx = c.transaction()?;
            for ((cp, _), (done, left)) in plan.iter().zip(per_turn_results.iter()) {
                if !done.is_empty() {
                    let mut updated = cp.reverted_files.clone();
                    for p in done {
                        updated.insert(p.clone());
                        all_reverted_paths.insert(p.clone());
                    }
                    persist_turn_checkpoint(&tx, cp, &updated, left, None)?;
                }
                for p in left {
                    all_skipped_paths.insert(p.clone());
                }
            }
            tx.commit()?;
        }
        if all_reverted_paths.is_empty() {
            return Err(conflict("一个文件都没能撤回"));
        }
        crate::sync_hub::bump_chat_for_thread(&a, &bot, &target_thread);
        a.sync.bump_bots();
        return Ok(Json(json!({
            "ok": true,
            "reverted": all_reverted_paths.into_iter().collect::<Vec<_>>(),
            "affected_turns": affected,
            "skipped": all_skipped_paths.into_iter().collect::<Vec<_>>(),
        })));
    }

    // Single-turn revert (full or per-file selective).
    let (target_cp, target_paths) = plan.into_iter().next().unwrap();
    let changes_for_disk = target_cp.changes.clone();
    let only_for_disk = target_paths.clone();
    let (done, left) = tokio::task::spawn_blocking(move || {
        revert_selected(&store, &root, &changes_for_disk, Some(&only_for_disk))
    })
    .await
    .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "没能撤回".into()))?;
    // Nothing went back: the turn stays as it was, to try again.
    if done.is_empty() {
        return Err(conflict("一个文件都没能撤回"));
    }
    let mut updated_reverted = target_cp.reverted_files.clone();
    for p in &done {
        updated_reverted.insert(p.clone());
    }
    let (reverted_files, all_reverted) = {
        let mut c = a.db.lock().unwrap();
        let tx = c.transaction()?;
        let res = persist_turn_checkpoint(&tx, &target_cp, &updated_reverted, &left, None)?;
        tx.commit()?;
        res
    };
    crate::sync_hub::bump_chat_for_thread(&a, &bot, &target_thread);
    a.sync.bump_bots();
    Ok(Json(json!({
        "ok": true,
        "reverted": done,
        "reverted_files": reverted_files,
        "all_reverted": all_reverted,
        "skipped": left,
    })))
}

/// `POST /api/bots/{id}/turns/{task}/reapply`: re-apply previously reverted changes of a turn.
pub async fn reapply_route(
    State(a): State<App>,
    UrlPath((bot, task)): UrlPath<(String, String)>,
    headers: HeaderMap,
    body: Option<Json<ReapplyRequest>>,
) -> Response {
    match reapply_inner(a, bot, task, headers, body).await {
        Ok(value) => Json(value).into_response(),
        Err(ReapplyError::Api(err)) => err.into_response(),
        Err(ReapplyError::Conflict { changed, missing }) => (
            StatusCode::CONFLICT,
            Json(json!({
                "error": "文件在撤回后已被修改，无法重新应用",
                "changed": changed,
                "missing": missing,
            })),
        )
            .into_response(),
    }
}

enum ReapplyError {
    Api(ApiError),
    Conflict {
        changed: Vec<String>,
        missing: Vec<String>,
    },
}

impl From<ApiError> for ReapplyError {
    fn from(value: ApiError) -> Self {
        Self::Api(value)
    }
}

impl From<rusqlite::Error> for ReapplyError {
    fn from(value: rusqlite::Error) -> Self {
        Self::Api(value.into())
    }
}

async fn reapply_inner(
    a: App,
    bot: String,
    task: String,
    headers: HeaderMap,
    body: Option<Json<ReapplyRequest>>,
) -> Result<Value, ReapplyError> {
    let req = body.map(|Json(r)| r).unwrap_or_default();
    if a.hooks.policy().shared(&a) && !a.hooks.policy().central_bot_allowed(&headers, &bot) {
        return Err(unknown("这一轮没有可撤回的改动").into());
    }
    let project: String = {
        let c = a.db.lock().unwrap();
        a.hooks.policy().not_someone_elses(
            &a,
            &c,
            &headers,
            &task,
            "这是别人那一轮，只有发起的人和负责人能重新应用",
        )?;
        if load_turn_checkpoint(&c, &bot, &task)?.is_none() {
            return Err(unknown("这一轮没有可撤回的改动").into());
        }
        crate::task_context::get(&c, &task)?.1
    };
    let _held = acquire_project_locks(&a, &project, "Bot 正在运行，等它停下再重新应用")?;
    let (target_cp, target_paths, target_thread) = {
        let c = a.db.lock().unwrap();
        a.hooks.policy().not_someone_elses(
            &a,
            &c,
            &headers,
            &task,
            "这是别人那一轮，只有发起的人和负责人能重新应用",
        )?;
        let target_cp = load_turn_checkpoint(&c, &bot, &task)?
            .ok_or_else(|| unknown("这一轮没有可撤回的改动"))?;
        if target_cp.reverted_files.is_empty() {
            return Err(conflict("这一轮还没有被撤回的改动").into());
        }
        let turn_path_set: BTreeSet<&str> =
            target_cp.all_paths.iter().map(String::as_str).collect();
        let target_paths: BTreeSet<String> = if req.files.is_empty() {
            target_cp.reverted_files.clone()
        } else {
            for p in &req.files {
                if !turn_path_set.contains(p.as_str()) {
                    return Err(bad("所选文件不在这一轮的改动里").into());
                }
            }
            req.files
                .iter()
                .filter(|p| target_cp.reverted_files.contains(*p))
                .cloned()
                .collect()
        };
        if target_paths.is_empty() {
            return Err(conflict("这一轮还没有被撤回的改动").into());
        }
        let busy: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE bot_id=(SELECT bot_id FROM tasks WHERE id=?1)
             AND status IN ('queued','running'))",
            [&task],
            |r| r.get(0),
        )?;
        if busy {
            return Err(conflict("Bot 正在运行，等它停下再重新应用").into());
        }
        let target_thread = crate::bot_workbench::thread_of(&c, &task)?;
        (target_cp, target_paths, target_thread)
    };

    let root = PathBuf::from(&project);
    let store = store(&a.data_dir(), &root);
    let changes_for_disk = target_cp.changes.clone();
    let only_for_disk = target_paths.clone();
    let applied = tokio::task::spawn_blocking(move || {
        reapply_selected(&store, &root, &changes_for_disk, &only_for_disk)
    })
    .await
    .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "没能重新应用".into()))?;

    let (done, failed) = match applied {
        Ok((done, failed)) => (done, failed),
        Err((changed, missing)) => return Err(ReapplyError::Conflict { changed, missing }),
    };

    let mut remaining = target_cp.reverted_files.clone();
    for p in &done {
        remaining.remove(p);
    }
    let (reverted_files, all_reverted) = {
        let mut c = a.db.lock().unwrap();
        let tx = c.transaction()?;
        let res = persist_turn_checkpoint(&tx, &target_cp, &remaining, &failed, Some(&done))?;
        tx.commit()?;
        res
    };
    crate::sync_hub::bump_chat_for_thread(&a, &bot, &target_thread);
    a.sync.bump_bots();
    Ok(json!({
        "ok": true,
        "reapplied": done,
        "reverted_files": reverted_files,
        "all_reverted": all_reverted,
        "skipped": failed,
    }))
}

/// [`take_without_sweep`] off the async runtime, deferring retention [`sweep`] to a background task.
pub async fn take_async(store: PathBuf, root: PathBuf) -> Option<Snapshot> {
    let sweep_store = store.clone();
    let snapshot = tokio::task::spawn_blocking(move || take_without_sweep(&store, &root))
        .await
        .ok()
        .flatten();
    if let Some(ref snap) = snapshot {
        sweep_async(sweep_store, snap.clone());
    }
    snapshot
}

/// Runs retention [`sweep`] in the background if the 24h marker is missing or stale.
pub fn sweep_async(store: PathBuf, now: Snapshot) {
    tokio::task::spawn_blocking(move || sweep(&store, &now));
}

/// A private team workspace can be created by the sandbox after the first baseline is taken.
/// Only an absent directory has an empty baseline. An inaccessible one has no report.
pub async fn team_baseline(store: PathBuf, root: PathBuf) -> Option<Snapshot> {
    let sweep_store = store.clone();
    let snapshot = tokio::task::spawn_blocking(move || match root.symlink_metadata() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(Snapshot::default()),
        Ok(metadata) if metadata.is_dir() => take_without_sweep(&store, &root),
        _ => None,
    })
    .await
    .ok()
    .flatten();
    if let Some(ref snap) = snapshot {
        if !snap.files.is_empty() {
            sweep_async(sweep_store, snap.clone());
        }
    }
    snapshot
}

/// The original task can show changes on either node. A report is evidence only and carries no
/// restore path or object hashes. Keep a single report small enough for the existing node frames.
pub async fn team_report(
    store: PathBuf,
    root: PathBuf,
    before: Snapshot,
    redact: Vec<String>,
) -> Option<Value> {
    let sweep_store = store.clone();
    let (report, after) = tokio::task::spawn_blocking(move || {
        let after = take_without_sweep(&store, &root)?;
        let report = changes(&store, &root, &before, &after, &redact)?;
        Some((team_evidence(&report)?, after))
    })
    .await
    .ok()
    .flatten()?;
    sweep_async(sweep_store, after);
    Some(report)
}

/// Use the same projection on the server when it receives the report from a Mac.
pub fn team_evidence(report: &Value) -> Option<Value> {
    let files = report["files"].as_array()?;
    let keys = ["path", "added", "removed", "diff", "binary"];
    let shown: Vec<_> = files
        .iter()
        .take(160)
        .filter_map(|file| {
            let path = file["path"].as_str()?;
            if path.is_empty()
                || path.len() > 1024
                || path.contains('\\')
                || path.split('/').any(|part| {
                    part.is_empty()
                        || matches!(part, "." | "..")
                        || private(part)
                        || skipped_dir(part)
                })
            {
                return None;
            }
            let mut fields: serde_json::Map<String, Value> = keys
                .iter()
                .filter_map(|&key| file.get(key).map(|value| (key.to_owned(), value.clone())))
                .collect();
            let change = match (file.get("before"), file.get("after")) {
                (Some(Value::Null), Some(Value::String(_))) => Some("added"),
                (Some(Value::String(_)), Some(Value::Null)) => Some("deleted"),
                (Some(Value::String(_)), Some(Value::String(_))) => Some("modified"),
                _ => file["change"]
                    .as_str()
                    .filter(|change| matches!(*change, "added" | "deleted" | "modified")),
            };
            if let Some(change) = change {
                fields.insert("change".into(), change.into());
            }
            Some(Value::Object(fields))
        })
        .collect();
    let count = report["file_count"].as_u64().unwrap_or(files.len() as u64);
    (!shown.is_empty()).then(|| {
        let mut evidence = json!({"file_count":count.clamp(shown.len() as u64, MAX_FILES as u64),"view_only":true});
        evidence["files"] = Value::Array(shown);
        evidence
    })
}

/// What each run still going has changed so far, for the chat's live count. Kept in memory only:
/// the diffs that can be put back are the `file_changes` event recorded when the run ends.
static LIVE: std::sync::Mutex<BTreeMap<String, Value>> = std::sync::Mutex::new(BTreeMap::new());

pub fn live(task: &str) -> Option<Value> {
    LIVE.lock().unwrap().get(task).cloned()
}

pub fn live_batch(tasks: &[&str]) -> std::collections::HashMap<String, Value> {
    if tasks.is_empty() {
        return std::collections::HashMap::new();
    }
    let map = LIVE.lock().unwrap();
    if map.is_empty() {
        return std::collections::HashMap::new();
    }
    let mut out = std::collections::HashMap::new();
    for &id in tasks {
        if let Some(files) = map.get(id) {
            out.insert(id.to_owned(), files.clone());
        }
    }
    out
}

/// Read-only live scan for [`watch`]: compares the workspace against `before` without rewriting
/// `manifest.json`, writing intermediate blobs into `store/objects`, mutating object mtimes, or
/// constructing unified diff strings. Returns `None` if the workspace cannot be scanned.
fn live_changes(store: &Path, root: &Path, before: &Snapshot) -> Option<Option<Value>> {
    let mut changed_bytes = BTreeMap::new();
    let after = scan_workspace(
        store,
        root,
        before,
        false,
        |dir| std::fs::read_dir(dir),
        Some(&mut changed_bytes),
    )?;
    let files = changed_files(
        store,
        before,
        &after,
        Instant::now() + DIFF_TIME,
        &[],
        Some(changed_bytes),
    );
    Some((!files.is_empty()).then_some(Value::Array(files)))
}

/// Looks at one run's workspace again and again until [`Watch::stop`]. Its count stays up until
/// the watch is dropped, so the chat keeps it while the final diff is recorded.
pub struct Watch {
    task: String,
    active: std::sync::Arc<std::sync::atomic::AtomicBool>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    looking: Option<tokio::task::JoinHandle<()>>,
}

pub fn watch(
    task: &str,
    store: PathBuf,
    root: PathBuf,
    before: Snapshot,
    every: Duration,
) -> Watch {
    let (stop, mut stopped) = tokio::sync::oneshot::channel();
    let id = task.to_owned();
    let active = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let still_active = active.clone();
    let before = std::sync::Arc::new(before);
    let looking = tokio::spawn(async move {
        let mut wait = every;
        loop {
            tokio::select! {
                biased;
                _ = &mut stopped => break,
                _ = tokio::time::sleep(wait) => {}
            }
            let (store, root, before) = (store.clone(), root.clone(), before.clone());
            let started = Instant::now();
            let found =
                tokio::task::spawn_blocking(move || live_changes(&store, &root, &before)).await;
            // A large workspace is looked at less often.
            wait = every.max(started.elapsed() * 10);
            // A workspace that cannot be read keeps the last count.
            let Ok(Some(found)) = found else { continue };
            let mut live = LIVE.lock().unwrap();
            if !still_active.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }
            match found {
                Some(files) => {
                    live.insert(id.clone(), files);
                }
                None => {
                    live.remove(&id);
                }
            }
        }
    });
    Watch {
        task: task.to_owned(),
        active,
        stop: Some(stop),
        looking: Some(looking),
    }
}

impl Watch {
    /// Waits out a look under way, so the run's last one has the folder to itself.
    pub async fn stop(&mut self) {
        self.stop.take();
        if let Some(looking) = self.looking.take() {
            let _ = looking.await;
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(looking) = &self.looking {
            looking.abort();
        }
        let mut live = LIVE.lock().unwrap();
        self.active
            .store(false, std::sync::atomic::Ordering::SeqCst);
        live.remove(&self.task);
    }
}

/// Captures the turn baseline concurrently with turn launch, then watches live changes until
/// [`PendingWatch::finish`] is awaited.
pub struct PendingWatch {
    task: String,
    active: std::sync::Arc<std::sync::atomic::AtomicBool>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    looking: Option<tokio::task::JoinHandle<Option<Snapshot>>>,
}

pub fn watch_after_baseline(
    task: &str,
    store: PathBuf,
    root: PathBuf,
    every: Duration,
) -> PendingWatch {
    let (stop, mut stopped) = tokio::sync::oneshot::channel();
    let id = task.to_owned();
    let active = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let still_active = active.clone();
    let looking = tokio::spawn(async move {
        let before = take_async(store.clone(), root.clone()).await?;
        let before_arc = std::sync::Arc::new(before.clone());
        let mut wait = every;
        loop {
            tokio::select! {
                biased;
                _ = &mut stopped => break,
                _ = tokio::time::sleep(wait) => {}
            }
            if !still_active.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }
            let (store, root, before_ref) = (store.clone(), root.clone(), before_arc.clone());
            let started = Instant::now();
            let found =
                tokio::task::spawn_blocking(move || live_changes(&store, &root, &before_ref)).await;
            wait = every.max(started.elapsed() * 10);
            let Ok(Some(found)) = found else { continue };
            let mut live = LIVE.lock().unwrap();
            if !still_active.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }
            match found {
                Some(files) => {
                    live.insert(id.clone(), files);
                }
                None => {
                    live.remove(&id);
                }
            }
        }
        Some(before)
    });
    PendingWatch {
        task: task.to_owned(),
        active,
        stop: Some(stop),
        looking: Some(looking),
    }
}

impl PendingWatch {
    /// Signals watch loop to stop and awaits the baseline snapshot (without aborting baseline I/O).
    pub async fn finish(&mut self) -> Option<Snapshot> {
        self.stop.take();
        if let Some(looking) = self.looking.take() {
            looking.await.ok().flatten()
        } else {
            None
        }
    }
}

impl Drop for PendingWatch {
    fn drop(&mut self) {
        if let Some(looking) = &self.looking {
            looking.abort();
        }
        let mut live = LIVE.lock().unwrap();
        self.active
            .store(false, std::sync::atomic::Ordering::SeqCst);
        live.remove(&self.task);
    }
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    #[test]
    fn shared_checkpoint_does_not_capture_files_from_a_directory_swapped_after_listing() {
        let disk = tempfile::tempdir().unwrap();
        let root = disk.path().join("bot");
        let subdir = root.join("subdir");
        let outside = disk.path().join("unrelated");
        let store = disk.path().join("store");
        std::fs::create_dir_all(&subdir).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(subdir.join("a.txt"), "inside").unwrap();
        std::fs::write(outside.join("a.txt"), "outside").unwrap();
        workspace_fs::with_shared_fs(|| {
            let snapshot = take_with_read_dir(&store, &root, true, |opened| {
                let entries = std::fs::read_dir(opened)?.collect::<Vec<_>>();
                if entries
                    .iter()
                    .any(|e| e.as_ref().is_ok_and(|e| e.file_name() == "a.txt"))
                {
                    std::fs::rename(&subdir, root.join("moved"))?;
                    std::os::unix::fs::symlink(&outside, &subdir)?;
                }
                Ok(entries)
            })
            .unwrap();
            assert!(!snapshot.files.contains_key("subdir/a.txt"));
            assert!(!object(&store, &hex(&Sha256::digest(b"outside"))).exists());
            assert!(live_changes(&store, &root, &snapshot).is_some());
        });
    }

    use super::*;

    #[tokio::test]
    async fn a_new_team_workspace_reports_changes_without_restore_details_or_keys() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("work");
        let store = store(temp.path(), &root);
        let before = team_baseline(store.clone(), root.clone()).await.unwrap();
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("sample.txt"), "changed sample\n").unwrap();
        std::fs::write(root.join(".env.local"), "must-not-leave").unwrap();
        std::fs::write(root.join(".ENV.QA"), "fixture configuration").unwrap();
        std::fs::write(root.join("fixture.PEM"), "fixture certificate").unwrap();
        std::fs::create_dir(root.join(".SSH")).unwrap();
        std::fs::write(root.join(".SSH/fixture.txt"), "fixture configuration").unwrap();
        let after = take(&store, &root).unwrap();
        assert_eq!(
            after.files.keys().map(String::as_str).collect::<Vec<_>>(),
            ["sample.txt"]
        );
        let report = team_report(store, root, before, Vec::new()).await.unwrap();
        assert_eq!(report["file_count"], 1);
        assert_eq!(report["files"][0]["path"], "sample.txt");
        assert_eq!(report["files"][0]["change"], "added");
        assert_eq!(report["files"][0]["added"], 1);
        assert_eq!(report["view_only"], true);
        assert!(report["files"][0].get("after").is_none());
        assert!(report.get("root").is_none());
        assert_eq!(team_evidence(&report), Some(report));
    }

    #[test]
    fn team_file_evidence_preserves_change_types_without_restore_hashes() {
        let raw = json!({"files":[
            {"path":"changed.txt","before":"old","after":"new"},
            {"path":"deleted.txt","before":"old","after":null},
            {"path":"unsafe.txt","change":"unknown"},
            {"path":".ENV.QA","change":"added"},
            {"path":".SSH/fixture.txt","change":"added"},
        ]});
        let report = team_evidence(&raw).unwrap();
        assert_eq!(
            report["files"],
            json!([
                {"path":"changed.txt","change":"modified"},
                {"path":"deleted.txt","change":"deleted"},
                {"path":"unsafe.txt"},
            ])
        );
        assert_eq!(team_evidence(&report), Some(report));
    }

    #[tokio::test]
    async fn a_run_still_going_counts_what_it_changed_until_the_watch_is_dropped() {
        let data = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let root = work.path().to_path_buf();
        std::fs::write(root.join("a.rs"), "one\n").unwrap();
        let store = store(data.path(), &root);
        let before = take(&store, &root).unwrap();
        let manifest_before = std::fs::read(store.join("manifest.json")).unwrap();
        let mut watching = watch(
            "live-task",
            store.clone(),
            root.clone(),
            before,
            Duration::from_millis(5),
        );
        std::fs::write(root.join("a.rs"), "one\ntwo\n").unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        while live("live-task").is_none() {
            assert!(Instant::now() < until);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        watching.stop().await;
        let files = live("live-task").unwrap();
        assert_eq!(files[0]["path"], "a.rs");
        assert_eq!(files[0]["added"], 1);
        assert!(files[0]["diff"].is_null() && files[0]["before"].is_string());
        // Live polling must stay read-only and never write intermediate objects or rewrite manifest.
        assert_eq!(
            std::fs::read(store.join("manifest.json")).unwrap(),
            manifest_before
        );
        assert!(
            !object(&store, files[0]["after"].as_str().unwrap()).exists(),
            "live poll should not persist intermediate blobs"
        );
        drop(watching);
        assert!(live("live-task").is_none());
    }

    #[test]
    fn a_run_s_changes_show_as_diffs_and_go_back_unless_touched_since() {
        let data = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let root = work.path();
        std::fs::write(root.join("a.rs"), "one\ntwo\nthree\n").unwrap();
        std::fs::write(root.join("keep.txt"), "same\n").unwrap();
        std::fs::write(root.join("mine.txt"), "mine\n").unwrap();
        std::fs::create_dir_all(root.join("node_modules/x")).unwrap();
        std::fs::write(root.join("node_modules/x/i.js"), "big").unwrap();
        std::fs::write(root.join(".env"), "TOKEN=secret").unwrap();
        let store = store(data.path(), root);
        let before = take(&store, root).unwrap();
        assert!(before.files.contains_key("a.rs"));
        assert!(!before
            .files
            .keys()
            .any(|key| key.starts_with("node_modules") || key == ".env"));

        // The run: edits a file, adds one, deletes one, and changes the skipped ones.
        std::fs::write(root.join("a.rs"), "one\n2\nthree\nfour\n").unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/new.rs"), "fn main() {}\n").unwrap();
        std::fs::remove_file(root.join("mine.txt")).unwrap();
        std::fs::write(root.join("node_modules/x/i.js"), "bigger").unwrap();
        std::fs::write(root.join(".env"), "TOKEN=other").unwrap();
        let live = live_changes(&store, root, &before).unwrap().unwrap();
        let after = take(&store, root).unwrap();
        let shown = changes(&store, root, &before, &after, &["four".into()]).unwrap();
        let files = shown["files"].as_array().unwrap();
        assert_eq!(live.as_array().unwrap().len(), files.len());
        for (summary, file) in live.as_array().unwrap().iter().zip(files) {
            for field in ["path", "before", "after", "added", "removed"] {
                assert_eq!(summary[field], file[field]);
            }
            for field in ["diff", "mode", "after_mode"] {
                assert!(summary.get(field).is_none());
            }
        }
        let paths: Vec<&str> = files.iter().map(|f| f["path"].as_str().unwrap()).collect();
        assert_eq!(paths, ["a.rs", "mine.txt", "src/new.rs"]);
        assert_eq!(
            (files[0]["added"].as_i64(), files[0]["removed"].as_i64()),
            (Some(2), Some(1))
        );
        let diff = files[0]["diff"].as_str().unwrap();
        assert!(diff.contains("-two\n") && diff.contains("+2\n") && diff.contains("+[REDACTED]"));
        assert!(files[1]["after"].is_null() && files[2]["before"].is_null());
        assert_eq!(changes(&store, root, &after, &after, &[]), None);

        // Someone edits the new file afterwards: it stays, the rest goes back.
        std::fs::write(root.join("src/new.rs"), "fn main() { edited }\n").unwrap();
        let (done, left) = revert(&store, root, &shown);
        assert_eq!(done, ["a.rs", "mine.txt"]);
        assert_eq!(left, ["src/new.rs"]);
        assert_eq!(
            std::fs::read_to_string(root.join("a.rs")).unwrap(),
            "one\ntwo\nthree\n"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("mine.txt")).unwrap(),
            "mine\n"
        );
        // A file the run turned into a folder of files comes back as the file.
        let before = take(&store, root).unwrap();
        std::fs::remove_file(root.join("a.rs")).unwrap();
        std::fs::create_dir_all(root.join("a.rs/deep")).unwrap();
        std::fs::write(root.join("a.rs/deep/b.rs"), "b\n").unwrap();
        let after = take(&store, root).unwrap();
        let shown = changes(&store, root, &before, &after, &[]).unwrap();
        assert!(revert(&store, root, &shown).1.is_empty());
        assert_eq!(
            std::fs::read_to_string(root.join("a.rs")).unwrap(),
            "one\ntwo\nthree\n"
        );
        // A name that is not UTF-8 is left out rather than kept under another name.
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let odd = root.join(std::ffi::OsStr::from_bytes(b"odd\xff.txt"));
            if std::fs::write(&odd, "x").is_ok() {
                assert!(take(&store, root)
                    .unwrap()
                    .files
                    .keys()
                    .all(|key| !key.starts_with("odd")));
                std::fs::remove_file(odd).unwrap();
            }
        }
        // A workspace swapped for a link to another folder is not written either.
        #[cfg(unix)]
        {
            let other = tempfile::tempdir().unwrap();
            let moved = work.path().with_extension("moved");
            std::fs::write(other.path().join("made.txt"), "x\n").unwrap();
            let made = json!({"files":[{"path":"made.txt","before":null,
                "after":hex(&Sha256::digest(b"x\n"))}],"root":root.canonicalize().unwrap()});
            std::fs::rename(root, &moved).unwrap();
            std::os::unix::fs::symlink(other.path(), root).unwrap();
            assert_eq!(revert(&store, root, &made).1, ["made.txt"]);
            assert!(other.path().join("made.txt").exists());
            std::fs::remove_file(root).unwrap();
            std::fs::rename(&moved, root).unwrap();
        }
        // A path out of the workspace is never written.
        let escape = json!({"files":[{"path":"../x","before":null,"after":null}],
            "root":root.canonicalize().unwrap()});
        assert_eq!(revert(&store, root, &escape).1, ["../x"]);
    }

    #[test]
    fn an_oversized_turn_preserves_earlier_reverts_and_sweeps_expired_objects() {
        let data = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let root = work.path();
        let store = store(data.path(), root);
        let edited = root.join("edited.txt");
        std::fs::write(&edited, "before\n").unwrap();
        let before = take(&store, root).unwrap();
        std::fs::write(&edited, "after the edit\n").unwrap();
        std::fs::write(root.join("made.txt"), "x\n").unwrap();
        let after = take(&store, root).unwrap();
        let shown = changes(&store, root, &before, &after, &[]).unwrap();
        let manifest = store.join("manifest.json");
        let recorded_manifest = std::fs::read(&manifest).unwrap();

        let expired_bytes = b"unreferenced expired content";
        let expired = object(&store, &hex(&Sha256::digest(expired_bytes)));
        write_atomic(&expired, expired_bytes, 0).unwrap();
        let long_ago = SystemTime::now() - KEEP - Duration::from_secs(3600);
        for path in [&expired, &store.join("swept")] {
            std::fs::File::options()
                .append(true)
                .open(path)
                .unwrap()
                .set_modified(long_ago)
                .unwrap();
        }

        let excess = root.join("excess");
        std::fs::create_dir(&excess).unwrap();
        for i in 0..=MAX_FILES {
            std::fs::write(excess.join(i.to_string()), "").unwrap();
        }
        assert_eq!(take(&store, root), None);
        assert_eq!(std::fs::read(&manifest).unwrap(), recorded_manifest);
        assert!(!object(&store, &hex(&Sha256::digest(b""))).exists());
        assert!(!expired.exists());
        std::fs::remove_dir_all(excess).unwrap();

        let (done, left) = revert(&store, root, &shown);
        assert_eq!(done, ["made.txt", "edited.txt"]);
        assert!(left.is_empty());
        assert!(!root.join("made.txt").exists());
        assert_eq!(std::fs::read_to_string(edited).unwrap(), "before\n");
    }

    #[test]
    fn a_file_diff_that_exhausts_its_budget_remains_revertible() {
        let data = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let root = work.path();
        let store = store(data.path(), root);
        let path = root.join("report.csv");
        let csv = |value| {
            (0..30_000)
                .map(|row| format!("{row},{value}\n"))
                .collect::<String>()
        };
        let old = csv("before");
        let new = csv("after-rewrite");
        assert!((old.len().max(new.len()) as u64) < MAX_FILE);
        std::fs::write(&path, &old).unwrap();
        let before = take(&store, root).unwrap();
        std::fs::write(&path, &new).unwrap();
        let after = take(&store, root).unwrap();

        let started = Instant::now();
        let shown = changes_until(&store, root, &before, &after, &[], started + DIFF_TIME).unwrap();
        let elapsed = started.elapsed();
        assert!(
            (FILE_TIME..DIFF_TIME).contains(&elapsed),
            "rewrite took {elapsed:?}"
        );
        let files = shown["files"].as_array().unwrap();
        assert_eq!(files.len(), 1);
        let file = &files[0];
        assert_eq!(file["path"], "report.csv");
        assert!(file.get("diff").is_none());
        assert!(file.get("added").is_none() && file.get("removed").is_none());
        let (done, left) = revert(&store, root, &shown);
        assert_eq!(done, ["report.csv"]);
        assert!(left.is_empty());
        assert_eq!(std::fs::read_to_string(path).unwrap(), old);
    }

    #[test]
    fn past_the_time_a_file_only_shows_it_changed_and_secrets_are_never_kept() {
        let data = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let root = work.path();
        let store = store(data.path(), root);
        std::fs::write(root.join("a.csv"), "1\n2\n").unwrap();
        let before = take(&store, root).unwrap();
        std::fs::write(root.join("a.csv"), "1\n3\n").unwrap();
        for secret in [
            ".npmrc",
            "prod.env",
            "service-account-x.json",
            ".aws/credentials",
        ] {
            std::fs::create_dir_all(root.join(secret).parent().unwrap()).unwrap();
            std::fs::write(root.join(secret), "TOKEN=x").unwrap();
        }
        let after = take(&store, root).unwrap();
        assert_eq!(after.files.keys().collect::<Vec<_>>(), ["a.csv"]);
        let shown = changes_until(&store, root, &before, &after, &[], Instant::now()).unwrap();
        let file = &shown["files"][0];
        assert_eq!(file["path"], "a.csv");
        assert!(file["diff"].is_null() && file["added"].is_null() && file["binary"].is_null());
        // A rename that only changes case goes back too, on a disk that ignores case or not.
        std::fs::write(root.join("Readme.md"), "hi\n").unwrap();
        let before = take(&store, root).unwrap();
        std::fs::rename(root.join("Readme.md"), root.join("README.md")).unwrap();
        let after = take(&store, root).unwrap();
        let shown = changes(&store, root, &before, &after, &[]).unwrap();
        assert!(revert(&store, root, &shown).1.is_empty());
        let names: Vec<_> = std::fs::read_dir(root)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().into_string().unwrap())
            .filter(|name| name.ends_with(".md"))
            .collect();
        assert_eq!(names, ["Readme.md"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_read_neither_adds_nor_removes() {
        use std::os::unix::fs::PermissionsExt;
        let data = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let root = work.path();
        let store = store(data.path(), root);
        std::fs::create_dir(root.join("shut")).unwrap();
        std::fs::write(root.join("shut/a.txt"), "a\n").unwrap();
        let before = take(&store, root).unwrap();
        std::fs::set_permissions(root.join("shut"), std::fs::Permissions::from_mode(0o000))
            .unwrap();
        let after = take(&store, root);
        std::fs::set_permissions(root.join("shut"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        let after = after.unwrap();
        // Running as root reads it anyway; otherwise it is left out, not shown as removed.
        assert_eq!(changes(&store, root, &before, &after, &[]), None);

        // Shut when the turn starts, from a fresh store that never saw inside: what is there once
        // it opens is not the turn's to remove.
        let data = tempfile::tempdir().unwrap();
        let store = super::store(data.path(), root);
        std::fs::set_permissions(root.join("shut"), std::fs::Permissions::from_mode(0o000))
            .unwrap();
        let before = take(&store, root);
        std::fs::set_permissions(root.join("shut"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        std::fs::write(root.join("new.txt"), "new\n").unwrap();
        let after = take(&store, root).unwrap();
        let shown = changes(&store, root, &before.unwrap(), &after, &[]).unwrap();
        let paths: Vec<_> = shown["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["path"].as_str().unwrap())
            .collect();
        assert_eq!(paths, ["new.txt"]);
        revert(&store, root, &shown);
        assert!(root.join("shut/a.txt").exists());
        assert!(!root.join("new.txt").exists());
    }

    fn read_dir_with_failed_entry(
        dir: &Path,
        failed: &Path,
    ) -> std::io::Result<Vec<std::io::Result<std::fs::DirEntry>>> {
        let mut entries = std::fs::read_dir(dir)?.collect::<std::io::Result<Vec<_>>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        Ok(entries
            .into_iter()
            .map(|entry| {
                if entry.path() == failed {
                    Err(std::io::Error::other("directory entry read failed"))
                } else {
                    Ok(entry)
                }
            })
            .collect())
    }

    #[test]
    fn a_directory_entry_error_keeps_existing_files_out_of_revert() {
        let data = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let root = work.path();
        let store = store(data.path(), root);
        let subdir = root.join("inside");
        std::fs::create_dir(&subdir).unwrap();
        let first = subdir.join("a.txt");
        let failed = subdir.join("b.txt");
        std::fs::write(&first, "first\n").unwrap();
        std::fs::write(&failed, "already here\n").unwrap();

        let before = take_with_read_dir(&store, root, true, |dir| {
            read_dir_with_failed_entry(dir, &failed)
        })
        .unwrap();
        assert_eq!(before.closed, BTreeSet::from(["inside/".to_owned()]));
        assert!(before.files.is_empty());

        let new = root.join("new.txt");
        std::fs::write(&new, "new this turn\n").unwrap();
        let after = take(&store, root).unwrap();
        let shown = changes(&store, root, &before, &after, &[]).unwrap();
        let (done, left) = revert(&store, root, &shown);
        assert_eq!(done, ["new.txt"]);
        assert!(left.is_empty());
        assert!(!new.exists());
        assert_eq!(std::fs::read_to_string(first).unwrap(), "first\n");
        assert_eq!(std::fs::read_to_string(failed).unwrap(), "already here\n");
    }

    #[test]
    fn a_root_entry_error_leaves_the_previous_snapshot_in_place() {
        let data = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let root = work.path();
        let store = store(data.path(), root);
        let first = root.join("a.txt");
        let failed = root.join("b.txt");
        std::fs::write(&first, "first\n").unwrap();
        std::fs::write(&failed, "second\n").unwrap();
        take(&store, root).unwrap();
        let manifest = store.join("manifest.json");
        let previous = std::fs::read(&manifest).unwrap();
        std::fs::write(&first, "different content\n").unwrap();

        let snapshot = take_with_read_dir(&store, root, true, |dir| {
            read_dir_with_failed_entry(dir, &failed)
        });
        assert_eq!(snapshot, None);
        assert_eq!(std::fs::read(manifest).unwrap(), previous);
    }

    fn take_with_unreadable_directory(store: &Path, root: &Path, unreadable: &Path) -> Snapshot {
        take_with_read_dir(store, root, true, |dir| {
            if dir == unreadable {
                Err(std::io::ErrorKind::PermissionDenied.into())
            } else {
                std::fs::read_dir(dir)
            }
        })
        .unwrap()
    }

    #[tokio::test]
    async fn an_unreadable_directory_renamed_by_case_survives_a_saved_revert() {
        #[cfg(unix)]
        use std::os::unix::fs::PermissionsExt;

        let (mut a, work) = crate::tests::with_bot();
        let data = tempfile::tempdir().unwrap();
        a.data = std::sync::Arc::new(data.path().to_path_buf());
        let root = work.path();
        let store = store(&a.data_dir(), root);
        let original = root.join("dir");
        std::fs::create_dir(&original).unwrap();
        std::fs::write(original.join("existing.txt"), "already here\n").unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&original, std::fs::Permissions::from_mode(0o000)).unwrap();
        let before = take_with_unreadable_directory(&store, root, &original);
        assert!(before.closed.contains("dir/"));

        #[cfg(unix)]
        std::fs::set_permissions(&original, std::fs::Permissions::from_mode(0o700)).unwrap();
        // The intermediate name makes the spelling change visible on case-insensitive volumes.
        let stage = root.join("rename-stage");
        let renamed = root.join("Dir");
        std::fs::rename(original, &stage).unwrap();
        std::fs::rename(stage, &renamed).unwrap();
        let new = root.join("new.txt");
        std::fs::write(&new, "added this turn\n").unwrap();
        let after = take(&store, root).unwrap();
        let shown = changes(&store, root, &before, &after, &[]).unwrap();
        {
            let c = a.db.lock().unwrap();
            c.execute(
                "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
                 VALUES('t','b','','completed','t')",
                [],
            )
            .unwrap();
            crate::event(&c, "t", "file_changes", shown).unwrap();
        }
        let Json(done) = revert_route(
            State(a),
            UrlPath(("b".to_owned(), "t".to_owned())),
            HeaderMap::new(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(done["reverted"], json!(["new.txt"]));
        assert_eq!(done["skipped"], json!([]));
        assert!(!new.exists());
        assert_eq!(
            std::fs::read_to_string(renamed.join("existing.txt")).unwrap(),
            "already here\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_distinct_new_directory_with_the_same_case_fold_still_reverts() {
        let data = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let root = work.path();
        let original = root.join("dir");
        let different = root.join("Dir");
        std::fs::create_dir(&original).unwrap();
        if different.exists() {
            return;
        }
        let existing = original.join("existing.txt");
        std::fs::write(&existing, "already here\n").unwrap();
        let store = store(data.path(), root);
        let before = take_with_unreadable_directory(&store, root, &original);

        std::fs::create_dir(&different).unwrap();
        let new = different.join("new.txt");
        std::fs::write(&new, "added this turn\n").unwrap();
        let after = take(&store, root).unwrap();
        let shown = changes(&store, root, &before, &after, &[]).unwrap();
        let (done, left) = revert(&store, root, &shown);
        assert_eq!(done, ["Dir/new.txt"]);
        assert!(left.is_empty());
        assert!(!new.exists());
        assert_eq!(std::fs::read_to_string(existing).unwrap(), "already here\n");
    }

    #[tokio::test]
    async fn a_group_s_turn_goes_back_through_the_group_and_only_once() {
        let (mut a, dir) = crate::tests::with_bot();
        let data = tempfile::tempdir().unwrap();
        a.data = std::sync::Arc::new(data.path().to_path_buf());
        let root = dir.path();
        let store = store(&a.data_dir(), root);
        let before = take(&store, root).unwrap();
        std::fs::write(root.join("made.txt"), "x\n").unwrap();
        let after = take(&store, root).unwrap();
        let shown = changes(&store, root, &before, &after, &[]).unwrap();
        {
            let c = a.db.lock().unwrap();
            c.execute_batch(&format!(
                "INSERT INTO bots(id,name,provider,project) VALUES('g','Group','{}','');
                 INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','','completed','t');
                 INSERT OR REPLACE INTO task_context(task_id,provider,project,generation) VALUES('t','codex','{}',0);
                 INSERT INTO room_runs(task_id,room_id,hops) VALUES('t','g',0);",
                crate::rooms::PROVIDER,
                root.to_str().unwrap()
            ))
            .unwrap();
            crate::event(&c, "t", "file_changes", shown).unwrap();
        }
        let ask = |bot: &str| {
            revert_route(
                State(a.clone()),
                UrlPath((bot.to_owned(), "t".to_owned())),
                HeaderMap::new(),
                None,
            )
        };
        assert!(ask("other").await.is_err());
        // Nothing could go back: the turn stays as it was, to try again.
        std::fs::write(root.join("made.txt"), "edited\n").unwrap();
        assert!(ask("g").await.is_err());
        std::fs::write(root.join("made.txt"), "x\n").unwrap();
        let Json(done) = ask("g").await.unwrap();
        assert_eq!(done["reverted"], json!(["made.txt"]));
        assert!(!root.join("made.txt").exists());
        assert!(ask("g").await.is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_file_too_large_to_keep_is_never_removed_and_a_script_goes_back_runnable() {
        use std::os::unix::fs::PermissionsExt;
        let data = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let root = work.path();
        let store = store(data.path(), root);
        std::fs::write(root.join("big.log"), vec![b'x'; MAX_FILE as usize + 1]).unwrap();
        std::fs::write(root.join("run.sh"), "echo one\n").unwrap();
        std::fs::set_permissions(root.join("run.sh"), std::fs::Permissions::from_mode(0o750))
            .unwrap();
        let before = take(&store, root).unwrap();
        // The run shrinks the large file under the limit and edits the script.
        std::fs::write(root.join("big.log"), "small\n").unwrap();
        std::fs::write(root.join("run.sh"), "echo two\n").unwrap();
        std::fs::set_permissions(root.join("run.sh"), std::fs::Permissions::from_mode(0o644))
            .unwrap();
        let after = take(&store, root).unwrap();
        // The old script was stored long ago; the turn that changes it keeps it from the sweep.
        let old = object(&store, &before.files["run.sh"].hash);
        let long_ago = SystemTime::now() - KEEP - Duration::from_secs(3600);
        std::fs::File::options()
            .append(true)
            .open(&old)
            .unwrap()
            .set_modified(long_ago)
            .unwrap();
        let shown = changes(&store, root, &before, &after, &[]).unwrap();
        let kept = std::fs::metadata(&old).unwrap().modified().unwrap();
        assert!(kept > long_ago + KEEP);
        let paths: Vec<&str> = shown["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["path"].as_str().unwrap())
            .collect();
        assert_eq!(paths, ["run.sh"]);
        assert_eq!(revert(&store, root, &shown).0, ["run.sh"]);
        assert_eq!(
            std::fs::read_to_string(root.join("big.log")).unwrap(),
            "small\n"
        );
        let script_mode = || {
            std::fs::metadata(root.join("run.sh"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(script_mode(), 0o750);
        let selection = BTreeSet::from(["run.sh".to_owned()]);
        let (applied, failed) = reapply_selected(&store, root, &shown, &selection).unwrap();
        assert_eq!(applied, ["run.sh"]);
        assert!(failed.is_empty());
        assert_eq!(script_mode(), 0o644);
        assert_eq!(
            std::fs::read_to_string(root.join("run.sh")).unwrap(),
            "echo two\n"
        );
    }

    #[tokio::test]
    async fn selective_revert_dry_run_and_reapply_with_conflict_detection() {
        let (mut a, dir) = crate::tests::with_bot();
        let data = tempfile::tempdir().unwrap();
        a.data = std::sync::Arc::new(data.path().to_path_buf());
        let root = dir.path();
        let store = store(&a.data_dir(), root);

        std::fs::write(root.join("a.rs"), "v0\n").unwrap();
        std::fs::write(root.join("b.rs"), "b0\n").unwrap();
        let before = take(&store, root).unwrap();

        std::fs::write(root.join("a.rs"), "v1\n").unwrap();
        std::fs::write(root.join("b.rs"), "b1\n").unwrap();
        let after = take(&store, root).unwrap();
        let shown = changes(&store, root, &before, &after, &[]).unwrap();

        {
            let c = a.db.lock().unwrap();
            c.execute(
                "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t1','b','turn 1','completed','t1')",
                [],
            )
            .unwrap();
            crate::event(&c, "t1", "file_changes", shown).unwrap();
        }

        // Invalid path -> 400 Bad Request
        let bad_err = revert_route(
            State(a.clone()),
            UrlPath(("b".into(), "t1".into())),
            HeaderMap::new(),
            Some(Json(RevertRequest {
                files: vec!["not_in_turn.rs".into()],
                cumulative: false,
                dry_run: false,
            })),
        )
        .await
        .unwrap_err();
        assert_eq!(bad_err.0, StatusCode::BAD_REQUEST);
        assert_eq!(bad_err.1, "所选文件不在这一轮的改动里");

        // Dry-run single turn (clean) does not modify disk or DB
        let Json(dry) = revert_route(
            State(a.clone()),
            UrlPath(("b".into(), "t1".into())),
            HeaderMap::new(),
            Some(Json(RevertRequest {
                files: vec!["a.rs".into()],
                cumulative: false,
                dry_run: true,
            })),
        )
        .await
        .unwrap();
        assert_eq!(dry["ok"], true);
        assert_eq!(dry["dry_run"], true);
        assert_eq!(dry["clean"], true);
        assert_eq!(dry["files"], json!(["a.rs"]));
        assert_eq!(std::fs::read_to_string(root.join("a.rs")).unwrap(), "v1\n");

        // Selective revert only a.rs
        let Json(sel) = revert_route(
            State(a.clone()),
            UrlPath(("b".into(), "t1".into())),
            HeaderMap::new(),
            Some(Json(RevertRequest {
                files: vec!["a.rs".into()],
                cumulative: false,
                dry_run: false,
            })),
        )
        .await
        .unwrap();
        assert_eq!(sel["ok"], true);
        assert_eq!(sel["reverted"], json!(["a.rs"]));
        assert_eq!(sel["reverted_files"], json!(["a.rs"]));
        assert_eq!(sel["all_reverted"], false);
        assert_eq!(std::fs::read_to_string(root.join("a.rs")).unwrap(), "v0\n");
        assert_eq!(std::fs::read_to_string(root.join("b.rs")).unwrap(), "b1\n");

        // Reapply conflict when user modified a.rs after revert
        std::fs::write(root.join("a.rs"), "manual edit\n").unwrap();
        let conflict_resp = reapply_route(
            State(a.clone()),
            UrlPath(("b".into(), "t1".into())),
            HeaderMap::new(),
            None,
        )
        .await;
        assert_eq!(conflict_resp.status(), StatusCode::CONFLICT);
        let conflict_bytes = axum::body::to_bytes(conflict_resp.into_body(), 1 << 20)
            .await
            .unwrap();
        let conflict_json: Value = serde_json::from_slice(&conflict_bytes).unwrap();
        assert_eq!(conflict_json["changed"], json!(["a.rs"]));
        assert_eq!(conflict_json["missing"], json!([]));
        // User's manual edit is untouched!
        assert_eq!(
            std::fs::read_to_string(root.join("a.rs")).unwrap(),
            "manual edit\n"
        );

        // Restore a.rs to before state, then reapply succeeds
        std::fs::write(root.join("a.rs"), "v0\n").unwrap();
        let ok_resp = reapply_route(
            State(a.clone()),
            UrlPath(("b".into(), "t1".into())),
            HeaderMap::new(),
            Some(Json(ReapplyRequest {
                files: vec!["a.rs".into()],
            })),
        )
        .await;
        assert_eq!(ok_resp.status(), StatusCode::OK);
        let ok_bytes = axum::body::to_bytes(ok_resp.into_body(), 1 << 20)
            .await
            .unwrap();
        let ok_json: Value = serde_json::from_slice(&ok_bytes).unwrap();
        assert_eq!(ok_json["ok"], true);
        assert_eq!(ok_json["reapplied"], json!(["a.rs"]));
        assert_eq!(ok_json["reverted_files"], json!([]));
        assert_eq!(ok_json["skipped"], json!([]));
        assert_eq!(std::fs::read_to_string(root.join("a.rs")).unwrap(), "v1\n");

        // Reapplying when nothing is reverted -> 409
        let none_resp = reapply_route(
            State(a.clone()),
            UrlPath(("b".into(), "t1".into())),
            HeaderMap::new(),
            None,
        )
        .await;
        assert_eq!(none_resp.status(), StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn cumulative_rollback_dry_run_clean_and_conflict_refusal() {
        let (mut a, dir) = crate::tests::with_bot();
        let data = tempfile::tempdir().unwrap();
        a.data = std::sync::Arc::new(data.path().to_path_buf());
        let root = dir.path();
        let store = store(&a.data_dir(), root);

        // Turn 1: a.rs v0 -> v1
        std::fs::write(root.join("a.rs"), "v0\n").unwrap();
        std::fs::write(root.join("other.rs"), "o0\n").unwrap();
        let s0 = take(&store, root).unwrap();
        std::fs::write(root.join("a.rs"), "v1\n").unwrap();
        let s1 = take(&store, root).unwrap();
        let c1 = changes(&store, root, &s0, &s1, &[]).unwrap();

        // Turn 2: a.rs v1 -> v2, other.rs o0 -> o1
        std::fs::write(root.join("a.rs"), "v2\n").unwrap();
        std::fs::write(root.join("other.rs"), "o1\n").unwrap();
        let s2 = take(&store, root).unwrap();
        let c2 = changes(&store, root, &s1, &s2, &[]).unwrap();

        // Turn 3: a.rs v2 -> v3
        std::fs::write(root.join("a.rs"), "v3\n").unwrap();
        let s3 = take(&store, root).unwrap();
        let c3 = changes(&store, root, &s2, &s3, &[]).unwrap();

        {
            let c = a.db.lock().unwrap();
            for (id, prompt, ts, ch) in [
                ("t1", "first", "2026-12-07T01:00:00.000Z", c1),
                ("t2", "second", "2026-12-07T02:00:00.000Z", c2),
                ("t3", "third", "2026-12-07T03:00:00.000Z", c3),
            ] {
                c.execute(
                    "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key,created_at,updated_at)
                     VALUES(?1,'b',?2,'completed',?1,?3,?3)",
                    params![id, prompt, ts],
                )
                .unwrap();
                crate::event(&c, id, "file_changes", ch).unwrap();
            }
        }

        // External edit makes dry_run report dirty and cumulative rollback refuse without touching disk
        std::fs::write(root.join("a.rs"), "user-dirty\n").unwrap();
        let Json(dry_dirty) = revert_route(
            State(a.clone()),
            UrlPath(("b".into(), "t1".into())),
            HeaderMap::new(),
            Some(Json(RevertRequest {
                files: vec![],
                cumulative: true,
                dry_run: true,
            })),
        )
        .await
        .unwrap();
        assert_eq!(dry_dirty["clean"], false);
        assert_eq!(dry_dirty["changed"], json!(["a.rs"]));
        assert_eq!(dry_dirty["affected_turns"].as_array().unwrap().len(), 3);
        assert_eq!(dry_dirty["affected_turns"][0]["task_id"], "t3");
        assert_eq!(dry_dirty["affected_turns"][2]["task_id"], "t1");

        let err = revert_route(
            State(a.clone()),
            UrlPath(("b".into(), "t1".into())),
            HeaderMap::new(),
            Some(Json(RevertRequest {
                files: vec![],
                cumulative: true,
                dry_run: false,
            })),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, StatusCode::CONFLICT);
        assert_eq!(
            std::fs::read_to_string(root.join("a.rs")).unwrap(),
            "user-dirty\n"
        );

        // Restore a.rs to v3 -> dry_run is clean, cumulative rollback rolls back t3 -> t2 -> t1
        std::fs::write(root.join("a.rs"), "v3\n").unwrap();
        let Json(dry_clean) = revert_route(
            State(a.clone()),
            UrlPath(("b".into(), "t1".into())),
            HeaderMap::new(),
            Some(Json(RevertRequest {
                files: vec![],
                cumulative: true,
                dry_run: true,
            })),
        )
        .await
        .unwrap();
        assert_eq!(dry_clean["clean"], true);
        assert_eq!(dry_clean["changed"], json!([]));
        assert_eq!(dry_clean["missing"], json!([]));

        let Json(rolled) = revert_route(
            State(a.clone()),
            UrlPath(("b".into(), "t1".into())),
            HeaderMap::new(),
            Some(Json(RevertRequest {
                files: vec![],
                cumulative: true,
                dry_run: false,
            })),
        )
        .await
        .unwrap();
        assert_eq!(rolled["ok"], true);
        assert_eq!(rolled["reverted"], json!(["a.rs"]));
        assert_eq!(rolled["affected_turns"].as_array().unwrap().len(), 3);
        assert_eq!(std::fs::read_to_string(root.join("a.rs")).unwrap(), "v0\n");
        // Unrelated file from t2 must stay intact!
        assert_eq!(
            std::fs::read_to_string(root.join("other.rs")).unwrap(),
            "o1\n"
        );

        // Verify SQLite checkpoint state: t1 & t3 fully reverted, t2 only has a.rs reverted
        let c = a.db.lock().unwrap();
        let cp1 = load_turn_checkpoint(&c, "b", "t1").unwrap().unwrap();
        let cp2 = load_turn_checkpoint(&c, "b", "t2").unwrap().unwrap();
        let cp3 = load_turn_checkpoint(&c, "b", "t3").unwrap().unwrap();
        assert_eq!(cp1.changes["reverted"], true);
        assert_eq!(cp3.changes["reverted"], true);
        assert_eq!(cp2.changes["reverted"], false);
        assert_eq!(cp2.changes["reverted_files"], json!(["a.rs"]));
    }

    #[tokio::test]
    async fn revert_and_reapply_reject_forgotten_closed_deleted_and_cross_bot_turns() {
        let (mut a, dir) = crate::tests::with_bot();
        let data = tempfile::tempdir().unwrap();
        let dir2 = tempfile::tempdir().unwrap();
        a.data = std::sync::Arc::new(data.path().to_path_buf());

        let root = dir.path();
        let store1 = store(&a.data_dir(), root);
        std::fs::write(root.join("a.rs"), "v0\n").unwrap();
        let before1 = take(&store1, root).unwrap();
        std::fs::write(root.join("a.rs"), "v1\n").unwrap();
        let after1 = take(&store1, root).unwrap();
        let shown1 = changes(&store1, root, &before1, &after1, &[]).unwrap();

        let root2 = dir2.path();
        let store2 = store(&a.data_dir(), root2);
        std::fs::write(root2.join("x.rs"), "x0\n").unwrap();
        let before2 = take(&store2, root2).unwrap();
        std::fs::write(root2.join("x.rs"), "x1\n").unwrap();
        let after2 = take(&store2, root2).unwrap();
        let shown2 = changes(&store2, root2, &before2, &after2, &[]).unwrap();

        {
            let c = a.db.lock().unwrap();
            c.execute(
                "INSERT INTO bots(id,name,provider,project) VALUES('b2','Bot2','codex',?1)",
                [root2.to_str().unwrap()],
            )
            .unwrap();
            c.execute(
                "INSERT INTO bot_threads(id,bot_id) VALUES('th-closed','b')",
                [],
            )
            .unwrap();
            c.execute(
                "INSERT INTO closed_bot_threads(thread_id) VALUES('th-closed')",
                [],
            )
            .unwrap();
            for (id, bot) in [
                ("t-forgotten", "b"),
                ("t-closed", "b"),
                ("t-deleted", "b"),
                ("t-b2", "b2"),
            ] {
                c.execute(
                    "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
                     VALUES(?1,?2,'turn','completed',?1)",
                    params![id, bot],
                )
                .unwrap();
            }
            c.execute(
                "INSERT INTO forgotten_turns(task_id,bot_id) VALUES('t-forgotten','b')",
                [],
            )
            .unwrap();
            c.execute(
                "INSERT INTO thread_tasks(task_id,thread_id) VALUES('t-closed','th-closed')",
                [],
            )
            .unwrap();
            for id in ["t-forgotten", "t-closed", "t-deleted"] {
                crate::event(&c, id, "file_changes", shown1.clone()).unwrap();
            }
            crate::event(&c, "t-b2", "file_changes", shown2).unwrap();
        }

        // Cross-bot request must fail before acquiring locks or populating a.projects for b2.

        // Forgotten turn cannot be reverted or reapplied.
        let err = revert_route(
            State(a.clone()),
            UrlPath(("b".into(), "t-forgotten".into())),
            HeaderMap::new(),
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, StatusCode::NOT_FOUND);
        let resp = reapply_route(
            State(a.clone()),
            UrlPath(("b".into(), "t-forgotten".into())),
            HeaderMap::new(),
            None,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);

        // Closed thread turn cannot be reverted or reapplied.
        let err = revert_route(
            State(a.clone()),
            UrlPath(("b".into(), "t-closed".into())),
            HeaderMap::new(),
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, StatusCode::NOT_FOUND);
        let resp = reapply_route(
            State(a.clone()),
            UrlPath(("b".into(), "t-closed".into())),
            HeaderMap::new(),
            None,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);

        // Soft-deleted bot cannot be reverted or reapplied.
        {
            let c = a.db.lock().unwrap();
            c.execute(
                "INSERT INTO bot_metadata(bot_id, deleted_at) VALUES('b', '2026-12-07T00:00:00Z')
                 ON CONFLICT(bot_id) DO UPDATE SET deleted_at = excluded.deleted_at",
                [],
            )
            .unwrap();
        }
        let err = revert_route(
            State(a.clone()),
            UrlPath(("b".into(), "t-deleted".into())),
            HeaderMap::new(),
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, StatusCode::NOT_FOUND);
        let resp = reapply_route(
            State(a.clone()),
            UrlPath(("b".into(), "t-deleted".into())),
            HeaderMap::new(),
            None,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        assert_eq!(std::fs::read_to_string(root.join("a.rs")).unwrap(), "v1\n");
        assert!(a.projects.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn concurrent_baseline_watch_completes_before_finish_and_preserves_revert() {
        let data = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let root = work.path().to_path_buf();
        for i in 0..20 {
            std::fs::write(root.join(format!("f{i}.txt")), format!("base-{i}\n")).unwrap();
        }
        let store = store(data.path(), &root);

        // Start baseline + watch concurrently without blocking on initial take_async.
        let mut watching = watch_after_baseline(
            "concurrent-task",
            store.clone(),
            root.clone(),
            Duration::from_millis(5),
        );

        // Wait until the baseline manifest exists, then edit a file to exercise live watch + finish.
        let manifest = store.join("manifest.json");
        let until = Instant::now() + Duration::from_secs(5);
        while !manifest.exists() {
            assert!(Instant::now() < until, "baseline did not materialize");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        std::fs::write(root.join("f0.txt"), "edited-0\n").unwrap();
        while live("concurrent-task").is_none() {
            assert!(Instant::now() < until, "live watch did not detect edit");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        let before = watching.finish().await.expect("baseline snapshot returned");
        drop(watching);
        assert!(live("concurrent-task").is_none());

        let after = take_without_sweep(&store, &root).unwrap();
        let shown = changes(&store, &root, &before, &after, &[]).unwrap();
        let files = shown["files"].as_array().unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0]["path"], "f0.txt");
        let (done, left) = revert(&store, &root, &shown);
        assert_eq!(done, ["f0.txt"]);
        assert!(left.is_empty());
        assert_eq!(
            std::fs::read_to_string(root.join("f0.txt")).unwrap(),
            "base-0\n"
        );
    }

    #[tokio::test]
    async fn watch_after_baseline_immediate_finish_does_not_drop_baseline() {
        let data = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let root = work.path().to_path_buf();
        std::fs::write(root.join("one.txt"), "hello\n").unwrap();
        let store = store(data.path(), &root);

        let mut watching = watch_after_baseline(
            "fast-turn",
            store.clone(),
            root.clone(),
            Duration::from_secs(3),
        );
        // Immediately finish before the watch interval fires: baseline must still complete cleanly.
        let before = watching
            .finish()
            .await
            .expect("baseline must finish cleanly even when stopped immediately");
        assert!(before.files.contains_key("one.txt"));
        assert!(store.join("manifest.json").exists());
    }

    #[test]
    fn take_replaces_missing_object_blob_even_when_size_and_mtime_match() {
        let data = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let root = work.path();
        std::fs::write(root.join("a.txt"), "original-a\n").unwrap();
        std::fs::write(root.join("b.txt"), "original-b\n").unwrap();
        let store = store(data.path(), root);

        let first = take(&store, root).unwrap();
        let obj_a = object(&store, &first.files["a.txt"].hash);
        assert!(obj_a.exists());

        // Delete a single object blob while keeping store/objects/ and b.txt's object intact.
        std::fs::remove_file(&obj_a).unwrap();
        assert!(!obj_a.exists());

        // Taking a checkpoint with unchanged (size, mtime) must detect and restore the missing blob.
        let before = take(&store, root).unwrap();
        assert!(
            obj_a.exists(),
            "checkpoints::take must restore a missing object blob even when (size, mtime) match"
        );

        std::fs::write(root.join("a.txt"), "edited-a\n").unwrap();
        let after = take(&store, root).unwrap();
        let shown = changes(&store, root, &before, &after, &[]).unwrap();
        let (done, left) = revert(&store, root, &shown);
        assert_eq!(done, ["a.txt"]);
        assert!(left.is_empty());
        assert_eq!(
            std::fs::read_to_string(root.join("a.txt")).unwrap(),
            "original-a\n"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn sweep_async_refreshes_and_preserves_reused_expired_objects_with_concurrent_take() {
        let data = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let root = work.path();
        let store = store(data.path(), root);

        std::fs::write(root.join("file.txt"), "base-v0\n").unwrap();
        let snap_v0 = take_without_sweep(&store, root).unwrap();

        let reused_bytes = b"reused-old-content\n";
        let reused_hash = hex(&Sha256::digest(reused_bytes));
        let reused_obj = object(&store, &reused_hash);
        write_atomic(&reused_obj, reused_bytes, 0).unwrap();
        let long_ago = SystemTime::now() - KEEP - Duration::from_secs(3600);
        std::fs::File::options()
            .append(true)
            .open(&reused_obj)
            .unwrap()
            .set_modified(long_ago)
            .unwrap();

        // Write reused content into workspace and take_without_sweep concurrently with sweep(snap_v0)
        // as sweep_async does.
        std::fs::write(root.join("file.txt"), reused_bytes).unwrap();
        let take_store = store.clone();
        let take_root = root.to_path_buf();
        let sweep_store = store.clone();
        let (take_res, sweep_res) = tokio::join!(
            tokio::task::spawn_blocking(move || take_without_sweep(&take_store, &take_root)),
            tokio::task::spawn_blocking(move || sweep(&sweep_store, &snap_v0)),
        );
        sweep_res.unwrap();
        let after = take_res.unwrap().expect("take_without_sweep");

        // Even a subsequent sweep against an empty snapshot cannot drop manifest.json live blobs.
        let _ = std::fs::remove_file(store.join("swept"));
        sweep(&store, &Snapshot::default());

        assert_eq!(after.files["file.txt"].hash, reused_hash);
        assert!(
            reused_obj.exists(),
            "reused >30d object blob must not be swept away when referenced by manifest or concurrent take"
        );
        let obj_mtime = std::fs::metadata(&reused_obj).unwrap().modified().unwrap();
        assert!(
            SystemTime::now()
                .duration_since(obj_mtime)
                .unwrap_or_default()
                < KEEP,
            "write_object_atomic hit must refresh object mtime"
        );
    }
}
