//! What the space keeps of what changed (docs/space.md): earlier versions of every
//! page and table, and what was deleted, for 30 days. Kept in `space-keep` under the data folder,
//! which no Bot sees (`runner::command::protected_paths`).
use super::*;
use crate::{checkpoints::hex, connectors::now};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::io;
use std::time::{SystemTime, UNIX_EPOCH};

/// Deleted things stay this long.
const DAYS: u64 = 30;
/// The most versions one document keeps; the oldest go first.
const VERSIONS: usize = 100;
/// While people type, a version is kept this often. A Bot's change, a restore and a write from
/// outside each keep one at once.
const EVERY: u64 = 10 * 60;

pub(super) fn read_json<T: serde::de::DeserializeOwned + Default>(path: &FsPath) -> T {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub(super) fn write_json(path: &FsPath, value: &impl Serialize) -> std::io::Result<()> {
    crate::memory::save_file(path, &serde_json::to_string(value).unwrap_or_default())
}

// ---- History ----

/// One document's versions, oldest first.
#[derive(Default, Serialize, Deserialize)]
struct Shelf {
    path: String,
    versions: Vec<Version>,
    /// Last confirmed version by reader id, empty for an initially blank file.
    /// Older name-keyed `seen` entries cannot identify their reader.
    #[serde(default)]
    readers: BTreeMap<String, String>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Version {
    id: String,
    at: u64,
    /// Who changed it into this.
    who: Vec<String>,
    /// A name maps to a reader only if that reader contributed every edit with that label.
    /// Legacy, Bot and shared labels remain visible to everyone.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    only_by: BTreeMap<String, String>,
    hash: String,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Author {
    pub name: String,
    pub reader: Option<String>,
}

impl From<&str> for Author {
    fn from(name: &str) -> Self {
        Self {
            name: name.into(),
            reader: None,
        }
    }
}

fn shelf_dir(keep: &FsPath, key: &str) -> PathBuf {
    keep.join("history")
        .join(hex(&Sha256::digest(key.as_bytes())[..16]))
}

fn shelf(dir: &FsPath) -> io::Result<Shelf> {
    match std::fs::read(dir.join("shelf.json")) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Shelf::default()),
        Err(e) => Err(e),
    }
}

/// Writers can start an empty shelf, but must not claim another page's surviving comments.
fn writable_shelf(dir: &FsPath, key: &str) -> io::Result<Shelf> {
    let found = shelf(dir)?;
    if found.path == key || (found.path.is_empty() && !dir.join("comments.json").try_exists()?) {
        Ok(found)
    } else {
        Err(io::ErrorKind::InvalidData.into())
    }
}

/// Keeps `text` as the newest version of `key`, unless it is that already, or a version was kept
/// less than ten minutes ago and `now` does not insist. With no version yet, `before` (what the
/// file said when it was first opened) goes in first. Returns the revision for exactly this
/// text, or an empty id for the initial blank file.
pub fn record(
    keep: &FsPath,
    key: &str,
    before: Option<&str>,
    text: &str,
    editors: &std::collections::BTreeSet<Author>,
    now: bool,
) -> Option<String> {
    record_bytes(
        keep,
        key,
        before.map(str::as_bytes),
        text.as_bytes(),
        editors,
        now,
    )
}

/// [`record`] for a file kept as it is, such as an Excel workbook.
pub fn record_bytes(
    keep: &FsPath,
    key: &str,
    before: Option<&[u8]>,
    text: &[u8],
    editors: &std::collections::BTreeSet<Author>,
    now: bool,
) -> Option<String> {
    let dir = shelf_dir(keep, key);
    let mut shelf = writable_shelf(&dir, key).ok()?;
    // Looked at before hashing: typing saves every two seconds.
    if !now
        && shelf
            .versions
            .last()
            .is_some_and(|last| self::now().saturating_sub(last.at) < EVERY)
    {
        return None;
    }
    let hash = hex(&Sha256::digest(text));
    let put = |shelf: &mut Shelf,
               text: &[u8],
               hash: String,
               editors: &std::collections::BTreeSet<Author>| {
        // Ids by time, one apart when two land in the same millisecond.
        let mut id = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        if let Some(last) = shelf.versions.last() {
            id = id.max(revision(&last.id) + 1);
        }
        let id = id.to_string();
        if std::fs::create_dir_all(&dir).is_err() || save_bytes(&dir.join(&id), text).is_err() {
            return None;
        }
        let mut who = Vec::new();
        let mut only_by = BTreeMap::new();
        for editor in editors {
            if who.last() == Some(&editor.name) {
                only_by.remove(&editor.name);
            } else {
                who.push(editor.name.clone());
                if let Some(reader) = &editor.reader {
                    only_by.insert(editor.name.clone(), reader.clone());
                }
            }
        }
        shelf.versions.push(Version {
            id: id.clone(),
            at: self::now(),
            who,
            only_by,
            hash,
        });
        Some(id)
    };
    if shelf.versions.is_empty() {
        // A new file's blank start is nothing to go back to; a page emptied is.
        if text.is_empty() && before.is_none_or(|b| b.is_empty()) {
            return Some(String::new());
        }
        if let Some(before) = before.filter(|b| *b != text && !b.is_empty()) {
            put(
                &mut shelf,
                before,
                hex(&Sha256::digest(before)),
                &Default::default(),
            )?;
        }
    }
    if let Some(last) = shelf.versions.last().filter(|last| last.hash == hash) {
        return Some(last.id.clone());
    }
    let id = put(&mut shelf, text, hash, editors)?;
    while shelf.versions.len() > VERSIONS {
        let old = shelf.versions.remove(0);
        let _ = std::fs::remove_file(dir.join(old.id));
    }
    shelf.path = key.to_owned();
    write_json(&dir.join("shelf.json"), &shelf).ok()?;
    Some(id)
}

/// `key`'s versions, newest first.
pub fn versions(keep: &FsPath, key: &str) -> Vec<Value> {
    let Ok(shelf) = shelf(&shelf_dir(keep, key)) else {
        return Vec::new();
    };
    if shelf.path != key {
        return Vec::new();
    }
    shelf
        .versions
        .iter()
        .rev()
        .map(|v| json!({"id": v.id, "at": v.at, "who": v.who}))
        .collect()
}

pub fn version(keep: &FsPath, key: &str, id: &str) -> Option<String> {
    String::from_utf8(version_bytes(keep, key, id)?).ok()
}

pub fn version_bytes(keep: &FsPath, key: &str, id: &str) -> Option<Vec<u8>> {
    let dir = shelf_dir(keep, key);
    let shelf = shelf(&dir).ok()?;
    (shelf.path == key).then_some(())?;
    shelf.versions.iter().find(|v| v.id == id)?;
    std::fs::read(dir.join(id)).ok()
}

/// `bytes` in place of `path`, all at once: a reader sees the old file or the new one. Who may
/// read it stays the same.
pub fn save_bytes(path: &FsPath, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let pinned = workspace_fs::PinnedPath::entry(path)?;
    let path = pinned.as_path();
    let mut saved = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(FsPath::new(".")))?;
    saved.write_all(bytes)?;
    if let Ok(metadata) = std::fs::symlink_metadata(path) {
        let _ = saved.as_file().set_permissions(metadata.permissions());
    }
    saved.persist(path)?;
    Ok(())
}

pub fn before(keep: &FsPath, key: &str, id: &str) -> Option<String> {
    let dir = shelf_dir(keep, key);
    let shelf = shelf(&dir).ok()?;
    (shelf.path == key).then_some(())?;
    let at = shelf.versions.iter().position(|v| v.id == id)?;
    std::fs::read_to_string(dir.join(&shelf.versions[at.checked_sub(1)?].id)).ok()
}

/// Who wrote each line of version `id`: the names of the version each line first read as it
/// does there, empty for what the file said before anyone edited it here.
pub fn owners(keep: &FsPath, key: &str, id: &str) -> Vec<String> {
    let dir = shelf_dir(keep, key);
    let Ok(shelf) = shelf(&dir) else {
        return Vec::new();
    };
    let mut text = String::new();
    let mut owners: Vec<String> = Vec::new();
    for version in &shelf.versions {
        let Ok(next) = std::fs::read_to_string(dir.join(&version.id)) else {
            continue;
        };
        let who = version.who.join("、");
        let diff = collab::similar::TextDiff::from_lines(&text, &next);
        let mut kept = Vec::new();
        for op in diff.ops() {
            match op.tag() {
                collab::similar::DiffTag::Equal => {
                    kept.extend_from_slice(&owners[op.old_range()]);
                }
                collab::similar::DiffTag::Delete => {}
                _ => kept.extend(op.new_range().map(|_| who.clone())),
            }
        }
        (text, owners) = (next, kept);
        if version.id == id {
            return owners;
        }
    }
    Vec::new()
}

/// Remember only a version this viewer acknowledged, including when another tab closed later.
pub fn saw(keep: &FsPath, key: &str, reader: &str, version: String) {
    let dir = shelf_dir(keep, key);
    let Ok(mut shelf) = writable_shelf(&dir, key) else {
        return;
    };
    if !version.is_empty() && !shelf.versions.iter().any(|v| v.id == version) {
        return;
    }
    if shelf
        .readers
        .get(reader)
        .is_some_and(|old| revision(old) >= revision(&version))
    {
        return;
    }
    shelf.readers.insert(reader.to_owned(), version);
    shelf.path = key.to_owned();
    if std::fs::create_dir_all(&dir).is_ok() {
        let _ = write_json(&dir.join("shelf.json"), &shelf);
    }
}

fn revision(id: &str) -> u128 {
    id.parse().unwrap_or(0)
}

/// Who else changed `key` since this reader's confirmed version:
/// `{"who": […], "then": id}`, `then` null when they left it before it had one.
pub fn since(keep: &FsPath, key: &str, reader: &str) -> Option<Value> {
    let shelf = shelf(&shelf_dir(keep, key)).ok()?;
    (shelf.path == key).then_some(())?;
    let left = revision(shelf.readers.get(reader)?);
    let mut who: Vec<&str> = Vec::new();
    for version in shelf.versions.iter().filter(|v| revision(&v.id) > left) {
        for one in &version.who {
            if version.only_by.get(one).map(String::as_str) != Some(reader)
                && !who.contains(&one.as_str())
            {
                who.push(one);
            }
        }
    }
    if who.is_empty() {
        return None;
    }
    let then = shelf
        .versions
        .iter()
        .rev()
        .find(|v| revision(&v.id) <= left);
    Some(json!({"who": who, "then": then.map(|v| v.id.clone())}))
}

#[cfg(test)]
#[test]
fn legacy_names_do_not_identify_readers_or_hide_namesakes() {
    let tmp = tempfile::tempdir().unwrap();
    let key = "mine/test.md";
    let dir = shelf_dir(tmp.path(), key);
    std::fs::create_dir_all(&dir).unwrap();
    // An old display name can even look exactly like a new reader id.
    let id = "member:one";
    let old = json!({"path": key, "seen": {id: "1"}, "versions": [
        {"id":"1", "at":0,"hash":"","who":[]},
        {"id":"2", "at":0,"hash":"","who":["同名"]}
    ]});
    write_json(&dir.join("shelf.json"), &old).unwrap();
    assert_eq!(since(tmp.path(), key, id), None);
    saw(tmp.path(), key, id, "1".into());
    assert_eq!(since(tmp.path(), key, id).unwrap()["who"], json!(["同名"]));
    let both = ["member:one", "member:two"].map(|reader| Author {
        reader: Some(reader.into()),
        name: "同名".into(),
    });
    saw(tmp.path(), key, id, "2".into());
    record(
        tmp.path(),
        key,
        None,
        "both typed",
        &both.into_iter().collect(),
        true,
    )
    .unwrap();
    assert_eq!(since(tmp.path(), key, id).unwrap()["who"], json!(["同名"]));
}

/// Reads the shelf paths before a move. An unavailable history store must not be mistaken for
/// an empty one. A folder with no manifest yet has no published versions.
fn shelves(keep: &FsPath, include: impl Fn(&str) -> bool) -> io::Result<Vec<(PathBuf, Shelf)>> {
    let dirs = match std::fs::read_dir(keep.join("history")) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        result => result?,
    };
    let mut shelves = Vec::new();
    for dir in dirs {
        let dir = dir?;
        if !dir.file_name().to_str().is_some_and(id_ok) {
            continue;
        }
        let dir = dir.path();
        let shelf = shelf(&dir)?;
        if include(&shelf.path) && shelf_dir(keep, &shelf.path) == dir {
            shelves.push((dir, shelf));
        }
    }
    Ok(shelves)
}

fn at_or_under(path: &str, key: &str) -> bool {
    path == key
        || path
            .strip_prefix(key)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Moves the history at `from` with its payload. The caller found nothing at `to`, so a history
/// there outlived a file deleted outside the app and goes once the payload is in its place.
/// Detaches the old shelves before the payload moves. At their destination, the old path in
/// shelf.json keeps them private until the payload commits. The second result is registration
/// of the history after that commit; its failure must never undo permissions on a live item.
pub fn with_moved_history<T>(
    keep: &FsPath,
    from: &str,
    to: &str,
    move_payload: impl FnOnce() -> io::Result<T>,
) -> io::Result<(T, io::Result<()>)> {
    let (orphans, shelves): (Vec<_>, Vec<_>) = shelves(keep, |path| {
        at_or_under(path, from) || at_or_under(path, to)
    })?
    .into_iter()
    .partition(|(_, shelf)| at_or_under(&shelf.path, to));
    let mut aside = Vec::new();
    let mut pending = Vec::new();
    let result = (|| {
        for (dir, _) in orphans {
            let waiting = dir.with_extension(Uuid::new_v4().simple().to_string());
            std::fs::rename(&dir, &waiting)?;
            aside.push((waiting, dir));
        }
        for (dir, shelf) in shelves {
            let path = format!("{to}{}", &shelf.path[from.len()..]);
            let target = shelf_dir(keep, &path);
            if target.try_exists()? {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            std::fs::rename(&dir, &target)?;
            pending.push((dir, target, shelf, path));
        }
        move_payload()
    })();
    let payload = match result {
        Ok(payload) => payload,
        Err(error) => {
            for (dir, target, _, _) in pending {
                if let Err(rollback) = std::fs::rename(target, dir) {
                    eprintln!(
                        "Could not reattach document history after a failed move: {rollback}"
                    );
                }
            }
            for (waiting, dir) in aside {
                let _ = std::fs::rename(waiting, dir);
            }
            return Err(error);
        }
    };
    for (waiting, _) in aside {
        let _ = std::fs::remove_dir_all(waiting);
    }
    let mut registered = Ok(());
    for (_, target, mut shelf, path) in pending {
        shelf.path = path;
        if let Err(error) = write_json(&target.join("shelf.json"), &shelf) {
            registered = Err(error);
        }
    }
    Ok((payload, registered))
}

// ---- Comments ----

/// The most comments one page keeps, and the most one says or quotes.
const COMMENTS: usize = 500;
const COMMENT_LIMIT: usize = 2000;

/// One comment on a page, kept beside its versions so it goes where they go.
#[derive(Clone, Serialize, Deserialize)]
struct Comment {
    id: String,
    at: u64,
    /// The name it is shown by.
    who: String,
    /// Whose it is: the member's account on the company entry, `""` on a person's own server.
    #[serde(default)]
    user: String,
    text: String,
    #[serde(default)]
    quote: String,
    #[serde(default)]
    done: bool,
}

/// A comment list belongs to this page only while the shelf is registered at its exact path.
fn comments_of(keep: &FsPath, key: &str, create: bool) -> io::Result<(PathBuf, Vec<Comment>)> {
    let dir = shelf_dir(keep, key);
    let file = dir.join("comments.json");
    if writable_shelf(&dir, key)?.path.is_empty() {
        if !create {
            return Err(io::ErrorKind::InvalidData.into());
        }
        std::fs::create_dir_all(&dir)?;
        let first = Shelf {
            path: key.to_owned(),
            ..Shelf::default()
        };
        // A simultaneous first version may have published this shelf. It keeps its metadata.
        if write_new(&dir.join("shelf.json"), &serde_json::to_vec(&first)?).is_err()
            && shelf(&dir)?.path != key
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    let all = match std::fs::read(&file) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e),
    };
    Ok((file, all))
}

/// `key`'s comments, oldest first, each saying whether it is `user`'s.
pub fn comments(keep: &FsPath, key: &str, user: &str) -> Vec<Value> {
    let Ok((_, all)) = comments_of(keep, key, false) else {
        return Vec::new();
    };
    all.iter()
        .map(|c| {
            json!({"id": c.id, "at": c.at, "who": c.who, "text": c.text, "quote": c.quote,
                "done": c.done, "mine": c.user == user})
        })
        .collect()
}

/// A new comment on `key` by `who` (`user`'s), on the words `quote` when given.
pub fn comment(
    keep: &FsPath,
    key: &str,
    (who, user): (&str, &str),
    text: &str,
    quote: &str,
) -> Result<Value, &'static str> {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > COMMENT_LIMIT {
        return Err("评论要在两千字以内");
    }
    let quote: String = quote.trim().chars().take(COMMENT_LIMIT).collect();
    let (file, mut all) = comments_of(keep, key, true).map_err(|_| "没能存下评论")?;
    if all.len() >= COMMENTS {
        return Err("这份资料的评论太多了");
    }
    let one = Comment {
        id: Uuid::new_v4().simple().to_string(),
        at: now(),
        who: who.to_owned(),
        user: user.to_owned(),
        text: text.to_owned(),
        quote,
        done: false,
    };
    all.push(one.clone());
    write_json(&file, &all).map_err(|_| "没能存下评论")?;
    Ok(json!({"id": one.id, "text": one.text, "quote": one.quote}))
}

/// Comment `id` on `key` resolved (or opened again), or, when `done` is `None`, deleted: only by
/// whoever wrote it.
pub fn settle(
    keep: &FsPath,
    key: &str,
    id: &str,
    user: &str,
    done: Option<bool>,
) -> Result<(), &'static str> {
    let (file, mut all) = comments_of(keep, key, false).map_err(|_| "找不到这条评论")?;
    let at = all
        .iter()
        .position(|c| c.id == id)
        .ok_or("找不到这条评论")?;
    match done {
        Some(done) => all[at].done = done,
        None if all[at].user == user => {
            all.remove(at);
        }
        None => return Err("只能删自己的评论"),
    }
    write_json(&file, &all).map_err(|_| "没能存下评论")
}

pub fn forget(keep: &FsPath, key: &str) {
    if let Ok(shelves) = shelves(keep, |path| at_or_under(path, key)) {
        for (dir, _) in shelves {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

// ---- Trash ----

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Discarded {
    pub path: String,
    pub name: String,
    pub kind: String,
    pub deleted: u64,
    /// What else the caller needs to put it back (a company folder's permissions).
    #[serde(default)]
    pub extra: Value,
}

fn trash_dir(keep: &FsPath) -> PathBuf {
    keep.join("trash")
}

/// Moves `file`, at `path`, into the trash.
pub fn discard(keep: &FsPath, file: &FsPath, path: &str, extra: Value) -> std::io::Result<()> {
    discard_with(keep, file, path, extra, |from, to| {
        shift(from, to).map(|shifted| shifted.remove_source(from))
    })
}

// A transfer returns the source cleanup result once the complete payload is in the trash.
fn discard_with(
    keep: &FsPath,
    file: &FsPath,
    path: &str,
    extra: Value,
    transfer: impl FnOnce(&FsPath, &FsPath) -> io::Result<io::Result<()>>,
) -> io::Result<()> {
    let name = file
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let folder = workspace_fs::metadata_no_follow(file)?.is_dir();
    let id = Uuid::new_v4().simple().to_string();
    let dir = trash_dir(keep).join(&id);
    std::fs::create_dir_all(dir.join("item"))?;
    let meta = Discarded {
        path: path.to_owned(),
        kind: kind_name(&name, folder).to_owned(),
        name: name.clone(),
        deleted: now(),
        extra,
    };
    write_json(&dir.join("meta.json"), &meta)?;
    let payload = dir.join("item").join(&name);
    let (removed, history) =
        match with_moved_history(keep, path, &binned(&id), || transfer(file, &payload)) {
            Ok(committed) => committed,
            Err(error) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(error);
            }
        };
    removed.map_err(|_| io::Error::other("回收站已保留完整副本，原位置有内容未能删除"))?;
    history.map_err(|_| io::Error::other("资料已进回收站，版本历史未能全部移入"))
}

/// Both outcomes have a whole destination. Only a cross-volume copy still owns a source to remove.
pub enum Shifted {
    Renamed,
    Copied,
}

impl Shifted {
    pub fn remove_source(self, from: &FsPath) -> io::Result<()> {
        if let Self::Copied = self {
            let pinned = workspace_fs::PinnedPath::entry(from)?;
            let from = pinned.as_path();
            if std::fs::symlink_metadata(from)?.is_dir() {
                std::fs::remove_dir_all(from)?;
            } else {
                std::fs::remove_file(from)?;
            }
        }
        Ok(())
    }
}

pub fn shift(from: &FsPath, to: &FsPath) -> io::Result<Shifted> {
    let source = workspace_fs::PinnedPath::entry(from)?;
    let target = workspace_fs::PinnedPath::entry(to)?;
    match std::fs::rename(source.as_path(), target.as_path()) {
        Err(error) if error.kind() == io::ErrorKind::CrossesDevices => carry(from, to),
        result => result.map(|()| Shifted::Renamed),
    }
}

fn carry(from: &FsPath, to: &FsPath) -> io::Result<Shifted> {
    let target = workspace_fs::PinnedPath::entry(to)?;
    let to = target.as_path();
    // A failed copy must never leave a partial folder at a live name.
    let copy = tempfile::tempdir_in(to.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    #[cfg(target_os = "linux")]
    if workspace_fs::shared_fs() {
        let staged = workspace_fs::PinnedPath::open_pinned_directory(copy.path())?;
        let payload = staged.as_path().join("payload");
        crate::backup::copy_tree_to_pinned(from, &payload)?;
        std::fs::rename(payload, to)?;
        return Ok(Shifted::Copied);
    }
    let payload = copy.path().join("payload");
    crate::backup::copy_tree(from, &payload)?;
    std::fs::rename(payload, to)?;
    Ok(Shifted::Copied)
}

/// Where the versions of what is in the trash as `id` wait: no path in a space looks like it,
/// so a new file by the old name starts a history of its own.
fn binned(id: &str) -> String {
    format!("\0trash/{id}")
}

fn id_ok(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// What is in the trash, newest first. What has been there 30 days goes for good, with its
/// versions.
pub fn trash(keep: &FsPath) -> Vec<(String, Discarded)> {
    let mut all: Vec<(String, Discarded)> = std::fs::read_dir(trash_dir(keep))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let id = entry
                .file_name()
                .into_string()
                .ok()
                .filter(|id| id_ok(id))?;
            let meta = trash_meta(keep, &id)?;
            Some((id, meta))
        })
        .collect();
    let cutoff = now().saturating_sub(DAYS * 24 * 60 * 60);
    all.retain(|(id, meta)| {
        let fresh = meta.deleted >= cutoff;
        if !fresh {
            if let Err(error) = purge(keep, id) {
                eprintln!("Failed to remove an expired space trash entry: {error}");
            }
        }
        fresh && payload(keep, id, meta).symlink_metadata().is_ok()
    });
    all.sort_by(|a, b| b.1.deleted.cmp(&a.1.deleted).then(a.0.cmp(&b.0)));
    all
}

fn trash_meta(keep: &FsPath, id: &str) -> Option<Discarded> {
    id_ok(id).then_some(())?;
    let meta: Discarded = read_json(&trash_dir(keep).join(id).join("meta.json"));
    Some(meta).filter(|meta| !meta.path.is_empty())
}

fn payload(keep: &FsPath, id: &str, meta: &Discarded) -> PathBuf {
    trash_dir(keep).join(id).join("item").join(&meta.name)
}

pub fn discarded(keep: &FsPath, id: &str) -> Option<Discarded> {
    let meta = trash_meta(keep, id)?;
    payload(keep, id, &meta).symlink_metadata().ok()?;
    Some(meta)
}

/// After publication, the inner result reports any unfinished history or trash work.
pub fn take_back(
    keep: &FsPath,
    id: &str,
    to: &FsPath,
    path: &str,
) -> io::Result<(std::fs::Metadata, io::Result<()>)> {
    let meta = discarded(keep, id).ok_or(io::ErrorKind::NotFound)?;
    let from = payload(keep, id, &meta);
    let metadata = std::fs::symlink_metadata(&from)?;
    let (shifted, history) = with_moved_history(keep, &binned(id), path, || shift(&from, to))?;
    let completion = retire_restored(shifted, &from, &trash_dir(keep).join(id))
        .and(history.map_err(|_| io::Error::other("资料已放回，版本历史未能全部放回")));
    let metadata = workspace_fs::metadata_no_follow(to).unwrap_or(metadata);
    Ok((metadata, completion))
}

fn retire_restored(shifted: Shifted, from: &FsPath, dir: &FsPath) -> io::Result<()> {
    // Across volumes, leave the complete trash item available until the live copy commits.
    // Then retire its name first: recursive cleanup can still fail.
    if let Shifted::Copied = shifted {
        std::fs::rename(from, from.with_file_name(".restored"))
            .map_err(|_| io::Error::other("资料已放回，回收站仍保留副本"))?;
    }
    if let Err(error) = crate::backup::remove_tree(dir) {
        eprintln!("Failed to clean up restored space trash entry: {error}");
    }
    Ok(())
}

/// Gone for good, with its versions. `meta.json` and the versions go last, so what could not be
/// removed stays listed and can be tried again.
pub fn purge(keep: &FsPath, id: &str) -> io::Result<()> {
    if trash_meta(keep, id).is_none() {
        return Ok(());
    }
    let dir = trash_dir(keep).join(id);
    match crate::backup::remove_tree(&dir.join("item")) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => std::fs::remove_dir_all(dir)?,
    }
    forget(keep, &binned(id));
    Ok(())
}

pub fn item(id: &str, meta: &Discarded, prefix: &str) -> Value {
    json!({"id": id, "path": format!("{prefix}{}", meta.path), "name": meta.name,
        "kind": meta.kind, "deleted": meta.deleted})
}

#[cfg(test)]
#[test]
fn what_cannot_be_renamed_across_disks_is_copied_then_removed() {
    let dir = tempfile::tempdir().unwrap();
    let from = dir.path().join("资料");
    std::fs::create_dir_all(from.join("里面")).unwrap();
    std::fs::write(from.join("里面/a.md"), "一").unwrap();
    let to = dir.path().join("item");
    carry(&from, &to).unwrap().remove_source(&from).unwrap();
    assert!(!from.exists());
    assert_eq!(std::fs::read_to_string(to.join("里面/a.md")).unwrap(), "一");

    // Part of the original that cannot be removed keeps the copy.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let locked = from.join("锁着");
        std::fs::create_dir_all(&locked).unwrap();
        std::fs::write(locked.join("b.md"), "二").unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
        let to = dir.path().join("item2");
        let copied = carry(&from, &to).unwrap();
        let cleanup = copied.remove_source(&from);
        assert_eq!(std::fs::read_to_string(to.join("锁着/b.md")).unwrap(), "二");
        if locked.exists() {
            // A privileged process may be able to remove read-only children.
            assert!(cleanup.is_err());
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        } else {
            cleanup.unwrap();
        }
        std::fs::set_permissions(to.join("锁着"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[cfg(test)]
#[test]
fn incomplete_source_cleanup_keeps_the_whole_trash_item() {
    let dir = tempfile::tempdir().unwrap();
    let from = dir.path().join("folder");
    let keep = dir.path().join("keep");
    std::fs::create_dir(&from).unwrap();
    std::fs::write(from.join("first.md"), "one").unwrap();
    std::fs::write(from.join("second.md"), "two").unwrap();
    let rule = json!({"read": [], "write": []});
    let error = discard_with(&keep, &from, "folder", rule.clone(), |from, to| {
        carry(from, to)?;
        std::fs::remove_file(from.join("first.md"))?;
        Ok(Err(io::ErrorKind::PermissionDenied.into()))
    })
    .unwrap_err();
    assert!(error.to_string().contains("原位置有内容未能删除"));
    assert!(from.join("second.md").is_file());
    let items = trash(&keep);
    assert_eq!(items.len(), 1);
    let (id, meta) = &items[0];
    assert_eq!(meta.extra, rule);
    let copy = payload(&keep, id, meta);
    assert_eq!(std::fs::read(copy.join("first.md")).unwrap(), b"one");
    assert_eq!(std::fs::read(copy.join("second.md")).unwrap(), b"two");
}

#[cfg(test)]
#[test]
fn a_cross_volume_restore_keeps_the_trash_copy_until_the_live_copy_commits() {
    let dir = tempfile::tempdir().unwrap();
    let entry = dir.path().join("trash-entry");
    std::fs::create_dir_all(entry.join("item")).unwrap();
    let src = entry.join("item/page");
    std::fs::write(&src, "draft").unwrap();
    let occupied = dir.path().join("occupied");
    std::fs::create_dir(&occupied).unwrap();
    assert!(carry(&src, &occupied).is_err());
    assert_eq!(std::fs::read(&src).unwrap(), b"draft");

    let dst = dir.path().join("restored");
    let copied = carry(&src, &dst).unwrap();
    assert_eq!(std::fs::read(&src).unwrap(), b"draft");
    let blocked = src.with_file_name(".restored");
    std::fs::create_dir(&blocked).unwrap();
    let error = retire_restored(copied, &src, &entry).unwrap_err();
    assert!(error.to_string().contains("回收站仍保留副本"));
    assert_eq!(std::fs::read(&src).unwrap(), b"draft");
    assert_eq!(std::fs::read(&dst).unwrap(), b"draft");

    std::fs::remove_dir(blocked).unwrap();
    retire_restored(Shifted::Copied, &src, &entry).unwrap();
    assert_eq!(std::fs::read(&dst).unwrap(), b"draft");
    assert!(!src.exists());
}
