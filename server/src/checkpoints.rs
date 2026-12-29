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
use std::borrow::Cow;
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

/// A workspace's folder moved: what is kept of it follows.
pub(crate) fn follow(data: &Path, from: &str, to: &str) -> std::io::Result<()> {
    let (from, to) = (store(data, Path::new(from)), store(data, Path::new(to)));
    if from == to || !from.exists() {
        return Ok(());
    }
    if !to.exists() {
        return std::fs::rename(from, to);
    }
    // A workspace was at `to` before. Contents are named by their hash, so both sets fit.
    for shard in std::fs::read_dir(from.join("objects"))
        .into_iter()
        .flatten()
    {
        let shard = shard?;
        let into = to.join("objects").join(shard.file_name());
        std::fs::create_dir_all(&into)?;
        for file in std::fs::read_dir(shard.path())? {
            let file = file?;
            std::fs::rename(file.path(), into.join(file.file_name()))?;
        }
    }
    match std::fs::rename(from.join("manifest.json"), to.join("manifest.json")) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => std::fs::remove_dir_all(from),
    }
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
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    replace(path, bytes, mode)
}

/// A failure at any step leaves no partial file beside `path`. With `mode` 0 it gets the default
/// permissions.
fn replace(path: &Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    #[cfg(not(unix))]
    let _ = mode;
    let tmp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
    (|| {
        std::fs::write(&tmp, bytes)?;
        #[cfg(unix)]
        if mode != 0 {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode))?;
        }
        std::fs::rename(&tmp, path)
    })()
    .inspect_err(|_| {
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
    replace(&path, bytes, 0)
}

/// The workspace now, with the [`sweep`] that follows.
#[cfg(test)]
pub fn take(store: &Path, root: &Path) -> Option<Snapshot> {
    let snapshot = take_without_sweep(store, root)?;
    sweep(store, &snapshot);
    Some(snapshot)
}

/// The workspace now. `None` when it is past the limits or cannot be read. The caller sweeps with
/// the snapshot it gets; an oversized workspace keeps its previous one and is swept here.
pub fn take_without_sweep(store: &Path, root: &Path) -> Option<Snapshot> {
    take_with_read_dir(store, root, |dir| std::fs::read_dir(dir))
}

fn take_with_read_dir<I>(
    store: &Path,
    root: &Path,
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
    let snapshot = scan_workspace(store, root, &last, read_dir, None)?;
    if !has_manifest
        || snapshot.files != last.files
        || snapshot.skipped != last.skipped
        || snapshot.closed != last.closed
    {
        // Contents no file has any more are kept from now on: a turn still running may have begun
        // with them.
        for (path, kept) in &last.files {
            if snapshot
                .files
                .get(path)
                .is_none_or(|now| now.hash != kept.hash)
            {
                touch_object(store, Some(&kept.hash));
            }
        }
        write_atomic(&manifest, &serde_json::to_vec(&snapshot).ok()?, 0).ok()?;
    }
    Some(snapshot)
}

/// A live comparison keeps changed bytes in memory and never writes or sweeps the store.
fn scan_workspace<I>(
    store: &Path,
    root: &Path,
    last: &Snapshot,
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
                if changed_bytes.is_none() {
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
    let diff = genmubot_collab::similar::TextDiff::configure()
        .deadline(deadline)
        .diff_lines(old, new);
    // similar can return approximate edits after its deadline.
    if Instant::now() >= deadline {
        return;
    }
    let (mut added, mut removed) = (0, 0);
    for op in diff.ops() {
        let (tag, before, after) = op.as_tag_tuple();
        if tag != genmubot_collab::similar::DiffTag::Equal {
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

fn read_file_hash(file: std::fs::File) -> SimState {
    use std::io::Read;
    let Ok(meta) = file.metadata() else {
        return SimState::Invalid;
    };
    if !meta.is_file() || meta.len() > MAX_FILE {
        return SimState::Invalid;
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    if file
        .take(MAX_FILE.saturating_add(1))
        .read_to_end(&mut bytes)
        .is_err()
        || bytes.len() as u64 > MAX_FILE
    {
        return SimState::Invalid;
    }
    SimState::File(hex(&Sha256::digest(&bytes)))
}

fn read_sim_state(root: &Path, path: &str) -> SimState {
    if path.is_empty() {
        return SimState::Invalid;
    }
    let mut names = Vec::new();
    for part in Path::new(path).components() {
        match part {
            Component::Normal(name) => names.push(name),
            _ => return SimState::Invalid,
        }
    }
    let Some((&leaf, parents)) = names.split_last() else {
        return SimState::Invalid;
    };
    let root_for_open = if workspace_fs::shared_fs() {
        Cow::Borrowed(root)
    } else {
        let Ok(real) = root.canonicalize() else {
            return SimState::Invalid;
        };
        Cow::Owned(real)
    };
    let Ok(mut dir) = workspace_fs::open_workspace_root(&root_for_open) else {
        return SimState::Invalid;
    };
    for &segment in parents {
        match workspace_fs::open_existing_workspace_child(&dir, segment, true) {
            Ok(child) => dir = child,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return SimState::Absent,
            Err(_) => return SimState::Invalid,
        }
    }
    match workspace_fs::open_existing_workspace_child(&dir, leaf, false) {
        Ok(file) => {
            #[cfg(target_os = "linux")]
            if workspace_fs::shared_fs() {
                use std::os::unix::fs::MetadataExt;
                let Ok(meta) = file.metadata() else {
                    return SimState::Invalid;
                };
                if meta.nlink() != 1 {
                    return SimState::Invalid;
                }
            }
            read_file_hash(file)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => SimState::Absent,
        Err(_) => {
            if workspace_fs::open_existing_workspace_child(&dir, leaf, true).is_ok() {
                let Some(target) = inside(&root_for_open, path) else {
                    return SimState::Invalid;
                };
                let _ = &target;
                #[cfg(target_os = "linux")]
                if workspace_fs::shared_fs() && !only_folders(&target) {
                    return SimState::Invalid;
                }
                SimState::Dir
            } else {
                SimState::Invalid
            }
        }
    }
}

/// The name a file at `path` has on disk: one that ignores case opens README.md as readme.md too.
fn name_on_disk(root: &Path, path: &str) -> PathBuf {
    let folded = |path: &Path| PathBuf::from(path.to_string_lossy().to_lowercase());
    let path = Path::new(path);
    root.join(path)
        .canonicalize()
        .ok()
        .and_then(|real| real.strip_prefix(root).ok().map(Path::to_owned))
        .filter(|real| folded(real) == folded(path))
        .unwrap_or_else(|| path.to_owned())
}

/// What changes to files would leave, worked out without touching the disk.
#[derive(Default)]
struct Simulation {
    /// What each file changed so far would hold, by its name on disk.
    state: BTreeMap<PathBuf, SimState>,
    changed: BTreeSet<String>,
    missing: BTreeSet<String>,
}

impl Simulation {
    /// Takes `files` from `expected` to `desired`, in the order [`apply_files`] does.
    fn apply(
        &mut self,
        store: &Path,
        root: &Path,
        mut files: Vec<&Value>,
        expected: &str,
        desired: &str,
    ) {
        order_changes(&mut files, desired);
        for file in files {
            let path = file["path"].as_str().unwrap_or_default();
            let current = self
                .state
                .entry(name_on_disk(root, path))
                .or_insert_with(|| read_sim_state(root, path));
            if !current.matches(&file[expected], root, path) {
                self.changed.insert(path.to_owned());
                continue;
            }
            if let Some(hash) = file[desired].as_str() {
                if !object(store, hash).exists() {
                    self.missing.insert(path.to_owned());
                    continue;
                }
                *current = SimState::File(hash.to_owned());
            } else {
                *current = SimState::Absent;
            }
        }
    }

    /// `(changed, missing)`
    fn result(self) -> PathLists {
        (
            self.changed.into_iter().collect(),
            self.missing.into_iter().collect(),
        )
    }
}

/// Pure in-memory simulation of reversing `plan` (ordered newest-to-oldest) without touching disk.
/// Returns `(changed, missing)`.
fn simulate_rollback(
    store: &Path,
    root: &Path,
    plan: &[(TurnCheckpoint, BTreeSet<String>)],
) -> PathLists {
    let mut simulation = Simulation::default();
    for (turn, selected) in plan {
        let Some(real_root) = verified_root(root, &turn.changes) else {
            simulation.changed.extend(selected.iter().cloned());
            continue;
        };
        let files = selected_files(&turn.changes, Some(selected));
        simulation.apply(store, &real_root, files, "after", "before");
    }
    simulation.result()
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
    let mut simulation = Simulation::default();
    simulation.apply(store, root, files.clone(), "before", "after");
    let (changed, missing) = simulation.result();
    if !changed.is_empty() || !missing.is_empty() {
        return Err((changed, missing));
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

fn read_checkpoint_events(
    c: &rusqlite::Connection,
    task: &str,
    created_at: String,
) -> rusqlite::Result<Option<TurnCheckpoint>> {
    let mut events = c.prepare(
        "SELECT id, data FROM events WHERE task_id=?1 AND kind='file_changes' ORDER BY id DESC",
    )?;
    let mut last = None;
    for row in events.query_map([task], |r| Ok((r.get(0)?, r.get::<_, String>(1)?)))? {
        let (id, data) = row?;
        if let Ok(changes) = serde_json::from_str::<Value>(&data) {
            last = Some((id, changes));
            break;
        }
    }
    let Some((event_id, changes)) = last else {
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
    let reverted_files = changes["reverted_files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p.as_str().map(str::to_owned))
        .collect();
    Ok(Some(TurnCheckpoint {
        task_id: task.to_owned(),
        event_id,
        created_at,
        changes,
        all_paths,
        reverted_files,
    }))
}

fn load_turn_checkpoint(
    c: &rusqlite::Connection,
    bot: &str,
    task: &str,
) -> rusqlite::Result<Option<TurnCheckpoint>> {
    let created_at: Option<String> = c
        .query_row(
            "SELECT t.created_at FROM tasks t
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
            |r| r.get(0),
        )
        .optional()?;
    let Some(created_at) = created_at else {
        return Ok(None);
    };
    read_checkpoint_events(c, task, created_at)
}

fn load_overlapping_checkpoint(
    c: &rusqlite::Connection,
    task: &str,
) -> rusqlite::Result<Option<(String, TurnCheckpoint)>> {
    let task_meta: Option<(String, String)> = c
        .query_row(
            "SELECT t.bot_id, t.created_at FROM tasks t
             LEFT JOIN bot_metadata m ON m.bot_id = t.bot_id
             WHERE t.id = ?1
               AND m.deleted_at IS NULL
               AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)",
            [task],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((task_bot, created_at)) = task_meta else {
        return Ok(None);
    };
    Ok(read_checkpoint_events(c, task, created_at)?.map(|cp| (task_bot, cp)))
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
    target_cp: TurnCheckpoint,
    target_paths: BTreeSet<String>,
    cumulative: bool,
) -> Result<Vec<(TurnCheckpoint, BTreeSet<String>)>, ApiError> {
    if !cumulative {
        return Ok(vec![(target_cp, target_paths)]);
    }
    let Some(target_root) = target_cp.changes["root"].as_str() else {
        return Ok(vec![(target_cp, target_paths)]);
    };
    let mut stmt = c.prepare(
        "SELECT e.task_id FROM events e
         JOIN tasks t ON t.id = e.task_id
         LEFT JOIN bot_metadata m ON m.bot_id = t.bot_id
         WHERE e.id > ?1
           AND e.kind = 'file_changes'
           AND e.task_id != ?2
           AND json_extract(e.data, '$.root') = ?3
           AND m.deleted_at IS NULL
           AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)
         GROUP BY e.task_id
         ORDER BY MAX(e.id) DESC",
    )?;
    let later_ids: Vec<String> = stmt
        .query_map(
            params![target_cp.event_id, &target_cp.task_id, target_root],
            |r| r.get(0),
        )?
        .collect::<rusqlite::Result<_>>()?;
    let mut plan = Vec::new();
    for later_id in later_ids {
        let Some((later_bot, cp)) = load_overlapping_checkpoint(c, &later_id)? else {
            continue;
        };
        if cp.event_id <= target_cp.event_id || cp.changes["root"].as_str() != Some(target_root) {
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
        // A group's request names the group; its turns belong to the members that ran them.
        let policy = a.hooks.policy();
        if !policy.central_bot_allowed(headers, &later_bot)
            && !crate::rooms::room_of(c, &later_id)
                .is_some_and(|room| policy.central_bot_allowed(headers, &room))
        {
            return Err(ApiError(
                StatusCode::FORBIDDEN,
                "这是别人那一轮，只有发起的人和负责人能撤回".into(),
            ));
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
    plan.sort_by_key(|(cp, _)| std::cmp::Reverse(cp.event_id));
    plan.push((target_cp, target_paths));
    Ok(plan)
}

/// The chats that show the turns of `plan`: each turn's Bot, and its group when it ran in one.
fn chats_of(
    c: &rusqlite::Connection,
    plan: &[(TurnCheckpoint, BTreeSet<String>)],
) -> rusqlite::Result<BTreeSet<(String, String)>> {
    let mut chats = BTreeSet::new();
    for (cp, _) in plan {
        let thread = crate::bot_workbench::thread_of(c, &cp.task_id)?;
        let bot = c.query_row("SELECT bot_id FROM tasks WHERE id=?1", [&cp.task_id], |r| {
            r.get::<_, String>(0)
        })?;
        for chat in crate::rooms::room_of(c, &cp.task_id)
            .into_iter()
            .chain([bot])
        {
            chats.insert((chat, thread.clone()));
        }
    }
    Ok(chats)
}

fn affected_turns_json(plan: &[(TurnCheckpoint, BTreeSet<String>)]) -> Vec<Value> {
    plan.iter()
        .map(|(cp, files)| {
            let files: Vec<&str> = files.iter().map(String::as_str).collect();
            json!({
                "task_id": cp.task_id,
                "created_at": cp.created_at,
                "files": files,
            })
        })
        .collect()
}

struct PreparedRollback {
    project: String,
    _held: Vec<tokio::sync::OwnedRwLockWriteGuard<()>>,
    plan: Vec<(TurnCheckpoint, BTreeSet<String>)>,
    target_thread: String,
}

/// Whether the Bot that ran `task` has a turn queued or going.
fn bot_busy(c: &rusqlite::Connection, task: &str) -> rusqlite::Result<bool> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM tasks WHERE bot_id=(SELECT bot_id FROM tasks WHERE id=?1)
         AND status IN ('queued','running'))",
        [task],
        |r| r.get(0),
    )
}

#[allow(clippy::too_many_arguments)]
fn prepare_turn_rollback(
    a: &App,
    headers: &HeaderMap,
    bot: &str,
    task: &str,
    files: &[String],
    is_reapply: bool,
    dry_run: bool,
    cumulative: bool,
) -> Result<PreparedRollback, ApiError> {
    let (who_msg, busy_msg, empty_msg) = if is_reapply {
        (
            "这是别人那一轮，只有发起的人和负责人能重新应用",
            "Bot 正在运行，等它停下再重新应用",
            "这一轮还没有被撤回的改动",
        )
    } else {
        (
            "这是别人那一轮，只有发起的人和负责人能撤回",
            "Bot 正在运行，等它停下再撤回",
            "这一轮的改动已经撤回过了",
        )
    };
    if !a.hooks.policy().central_bot_allowed(headers, bot) {
        return Err(unknown("这一轮没有可撤回的改动"));
    }
    let project: String = {
        let c = a.db.lock().unwrap();
        a.hooks
            .policy()
            .not_someone_elses(a, &c, headers, task, who_msg)?;
        if load_turn_checkpoint(&c, bot, task)?.is_none() {
            return Err(unknown("这一轮没有可撤回的改动"));
        }
        crate::task_context::get(&c, task)?.1
    };
    let _held = if dry_run {
        Vec::new()
    } else {
        acquire_project_locks(a, &project, busy_msg)?
    };
    let (plan, target_thread) = {
        let c = a.db.lock().unwrap();
        a.hooks
            .policy()
            .not_someone_elses(a, &c, headers, task, who_msg)?;
        let target_cp = load_turn_checkpoint(&c, bot, task)?
            .ok_or_else(|| unknown("这一轮没有可撤回的改动"))?;
        if is_reapply && target_cp.reverted_files.is_empty() {
            return Err(conflict(empty_msg));
        }
        let turn_path_set: BTreeSet<&str> =
            target_cp.all_paths.iter().map(String::as_str).collect();
        for p in files {
            if !turn_path_set.contains(p.as_str()) {
                return Err(bad("所选文件不在这一轮的改动里"));
            }
        }
        let source = if files.is_empty() {
            &target_cp.all_paths
        } else {
            files
        };
        let target_paths: BTreeSet<String> = source
            .iter()
            .filter(|p| target_cp.reverted_files.contains(*p) == is_reapply)
            .cloned()
            .collect();
        if target_paths.is_empty() {
            return Err(conflict(empty_msg));
        }
        if !dry_run {
            // In a group the turn is a member's run: that Bot is the one that must be idle.
            if bot_busy(&c, task)? {
                return Err(conflict(busy_msg));
            }
            // The folder a Bot comes back with replaces the files put back here.
            let ran: String =
                c.query_row("SELECT bot_id FROM tasks WHERE id=?1", [task], |r| r.get(0))?;
            if a.hooks.execution().returning(a, &c, &ran)? {
                return Err(conflict(crate::bot_workbench::WORK_COPYING));
            }
        }
        let target_thread = crate::bot_workbench::thread_of(&c, task)?;
        let plan = build_rollback_plan(a, &c, headers, target_cp, target_paths, cumulative)?;
        if !dry_run && plan.len() > 1 {
            for (cp, _) in &plan {
                if bot_busy(&c, &cp.task_id)? {
                    return Err(conflict(busy_msg));
                }
            }
        }
        (plan, target_thread)
    };
    Ok(PreparedRollback {
        project,
        _held,
        plan,
        target_thread,
    })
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
    let PreparedRollback {
        project,
        _held,
        plan,
        target_thread,
    } = prepare_turn_rollback(
        &a,
        &headers,
        &bot,
        &task,
        &req.files,
        false,
        req.dry_run,
        req.cumulative,
    )?;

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
        let chats = chats_of(&a.db.lock().unwrap(), &plan)?;
        for (chat, thread) in chats {
            crate::sync_hub::bump_chat_for_thread(&a, &chat, &thread);
        }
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
    let PreparedRollback {
        project,
        _held,
        mut plan,
        target_thread,
    } = prepare_turn_rollback(&a, &headers, &bot, &task, &req.files, true, false, false)?;
    let (target_cp, target_paths) = plan.pop().unwrap();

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

/// Captures the turn baseline (deferring retention sweep to the background) and then starts
/// watching live changes against that baseline.
pub async fn watch_after_baseline(
    task: &str,
    store: PathBuf,
    root: PathBuf,
    every: Duration,
) -> Option<(Snapshot, Watch)> {
    let before = take_async(store.clone(), root.clone()).await?;
    let watching = watch(task, store, root, before.clone(), every);
    Some((before, watching))
}

#[cfg(test)]
mod tests;
