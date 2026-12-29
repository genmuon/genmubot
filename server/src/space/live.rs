//! A page or table open on several devices (docs/space.md): one shared document per file while
//! anyone has it open, saved back to the file a moment after each change, and merged with what a
//! Bot or another program writes into the file meanwhile. Each viewer joins, then asks again and
//! again for what happened since (a long poll, which every transport carries, the relay too) and
//! posts its own changes and caret.
use super::*;
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::time::{Duration, Instant};

/// How often a session saves, looks at its file and checks it still has viewers.
const TICK: Duration = Duration::from_millis(300);
/// Typing pauses this long before a save, and never waits longer than the second.
const QUIET: Duration = Duration::from_millis(400);
const LONGEST: Duration = Duration::from_secs(2);
/// A save that failed is tried again this often.
const RETRY: Duration = Duration::from_secs(5);
/// Kept this long after the last viewer leaves, for a quick reopen.
const LINGER: Duration = Duration::from_secs(30);
/// How long a poll waits for something to happen.
const WAIT: Duration = Duration::from_secs(20);
/// A viewer that stopped asking this long ago has gone.
const GONE: Duration = Duration::from_secs(45);
/// What a viewer that fell this far behind starts again from everything.
const LOG: usize = 1024;
const CURSOR_LIMIT: usize = 1024;
const NAME_LIMIT: usize = 64;
/// The most moves a server remembers; the oldest go first.
const MOVES: usize = 1000;

/// Where a document's text lives.
#[derive(Clone, Debug)]
pub enum Store {
    /// A file. `bot` names the Bot whose persona or memory it is, told on its next turn.
    File {
        path: PathBuf,
        /// Its folder as it was when opened, followed through no link. A Bot that swaps the folder
        /// for a link afterwards gets nothing read or written there.
        dir: PathBuf,
        limit: usize,
        bot: Option<(String, &'static str)>,
    },
    /// The memory every Bot shares.
    Shared,
}

impl Store {
    pub fn file(path: PathBuf, limit: usize, bot: Option<(String, &'static str)>) -> Option<Store> {
        let dir = path.parent()?.canonicalize().ok()?;
        Some(Store::File {
            path,
            dir,
            limit,
            bot,
        })
    }

    /// Whether the file is still where it was opened.
    // On the shared service, loading and saving also open every directory without links.
    fn here(&self) -> bool {
        match self {
            Store::File { path, dir, .. } => {
                path.parent().and_then(|p| p.canonicalize().ok()).as_ref() == Some(dir)
            }
            Store::Shared => true,
        }
    }

    fn limit(&self) -> usize {
        match self {
            Store::File { limit, .. } => *limit,
            Store::Shared => crate::memory::SHARED_LIMIT,
        }
    }

    /// The text now, or `None` when the file is gone or unreadable: a session never takes a
    /// missing file for an emptied one.
    fn load(&self, db: &Mutex<Connection>) -> Option<String> {
        match self {
            Store::File { path, .. } => {
                if crate::attachments::workspace_files::shared_fs() {
                    return self
                        .here()
                        .then(|| crate::attachments::read_text_no_follow(path, self.limit() as u64))
                        .flatten();
                }
                let metadata = std::fs::symlink_metadata(path).ok()?;
                if !metadata.is_file() || !self.here() {
                    return None;
                }
                std::fs::read_to_string(path).ok()
            }
            Store::Shared => crate::memory::shared_text(&db.lock().unwrap()).ok(),
        }
    }

    fn stamp(&self) -> Option<(std::time::SystemTime, u64)> {
        match self {
            Store::File { path, .. } => {
                if !self.here() {
                    return None;
                }
                let m = std::fs::symlink_metadata(path).ok()?;
                Some((m.modified().ok()?, m.len()))
            }
            Store::Shared => None,
        }
    }

    fn save(&self, db: &Mutex<Connection>, text: &str) -> Result<(), String> {
        match self {
            Store::File { path, bot, .. } => {
                if !self.here()
                    || std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
                {
                    return Err("没能保存".into());
                }
                let prev = bot.as_ref().map(|_| crate::memory::read(path));
                crate::memory::save_file(path, text).map_err(|_| "没能保存".to_owned())?;
                if let Some((bot, name)) = bot {
                    let c = db.lock().unwrap();
                    if let Some(prev) = prev.filter(|prev| prev != text) {
                        let _ = crate::memory::snapshot_if_changed(
                            &c,
                            &format!("bot:{bot}:{name}"),
                            &prev,
                            "owner",
                        );
                    }
                    let _ = crate::memory::record_owner_edit(&c, bot, name);
                }
                Ok(())
            }
            Store::Shared => crate::memory::set_shared(&db.lock().unwrap(), text, "owner")
                .map_err(|_| "没能保存".to_owned()),
        }
    }
}

struct Line {
    /// Who sent it, who does not get it back.
    from: Option<String>,
    value: Value,
}

struct Peer {
    reader: Option<String>,
    name: String,
    cursor: Value,
    seen: Instant,
    /// The history version in this join reply; awaiting a subsequent request confirming it.
    joined: Option<(u64, String)>,
    /// Last cursor the client reported receiving in this session.
    after: Option<u64>,
}

impl Peer {
    fn confirm(&mut self, after: u64, latest: u64) {
        if after <= latest && self.joined.as_ref().is_none_or(|(seq, _)| after >= *seq) {
            self.after = self.after.max(Some(after));
        }
    }

    fn json(&self, client: &str) -> Value {
        json!({"client": client, "name": self.name, "cursor": self.cursor})
    }
}

struct State {
    doc: collab::yrs::Doc,
    saved_text: String,
    saved_state: Vec<u8>,
    stamp: Option<(std::time::SystemTime, u64)>,
    dirty_since: Option<Instant>,
    changed_at: Instant,
    alone_since: Option<Instant>,
    /// When saving last failed, and why. Every reply to a poll says so until a save goes through:
    /// a viewer takes a reply without it to mean that all is saved.
    failed: Option<(Instant, String)>,
    peers: BTreeMap<String, Peer>,
    /// Viewers that closed the document: a poll or caret still on its way doesn't bring them back.
    left: HashSet<String>,
    log: VecDeque<(u64, Arc<Line>)>,
    seq: u64,
    /// Log position of the latest change to the document (caret traffic does not count).
    updated: u64,
    /// What the file said when this session opened it: the first version kept, if none is yet.
    opened_text: String,
    /// Who typed since the last version was kept.
    editors: BTreeSet<keep::Author>,
    /// Who changed it since the last save, for the routines watching it (`Sessions::changed`).
    changed_by: BTreeSet<ChangeAuthor>,
}

impl State {
    /// Moves `seq` on when there is a failure to tell or one to take back, so the polls answer.
    fn saved(&mut self, result: Result<(), String>) {
        let failed = result.err().map(|error| (Instant::now(), error));
        if failed.is_some() || self.failed.is_some() {
            self.seq += 1;
        }
        self.failed = failed;
    }
}

/// Who changed a file, for watching routines (`routines::scheduler::notice`): Bots are matched by
/// id rather than display name, and external or unnamed edits still record `Other` so they are
/// never swallowed behind a Bot's write in the same tick window.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, Deserialize)]
pub enum ChangeAuthor {
    Bot { id: String, name: String },
    Person(String),
    Other,
}

impl ChangeAuthor {
    pub fn display_name(&self) -> Option<&str> {
        match self {
            ChangeAuthor::Bot { name, .. } | ChangeAuthor::Person(name) if !name.is_empty() => {
                Some(name.as_str())
            }
            _ => None,
        }
    }
}

/// Who makes a local edit (`Session::local`), both for version history (`keep::Author`) and for
/// watching routines (`ChangeAuthor`).
pub struct LocalAuthor {
    keep: Option<keep::Author>,
    change: ChangeAuthor,
}

impl From<keep::Author> for LocalAuthor {
    fn from(author: keep::Author) -> Self {
        let change = if author.name.is_empty() {
            ChangeAuthor::Other
        } else {
            ChangeAuthor::Person(author.name.clone())
        };
        let keep = (!author.name.is_empty()).then_some(author);
        Self { keep, change }
    }
}

impl From<ChangeAuthor> for LocalAuthor {
    fn from(change: ChangeAuthor) -> Self {
        let keep = change.display_name().map(|name| keep::Author {
            name: name.to_owned(),
            reader: None,
        });
        Self { keep, change }
    }
}

impl From<&str> for LocalAuthor {
    fn from(name: &str) -> Self {
        if name.is_empty() {
            ChangeAuthor::Other.into()
        } else {
            ChangeAuthor::Person(name.to_owned()).into()
        }
    }
}

pub struct Session {
    key: Mutex<String>,
    kind: Kind,
    store: Mutex<Store>,
    writable: bool,
    generation: String,
    db: Arc<Mutex<Connection>>,
    state: Mutex<State>,
    news: tokio::sync::Notify,
    closed: AtomicBool,
    /// Ended after its last viewer left: what comes in late goes to the next session instead.
    ended: AtomicBool,
    keep: Option<PathBuf>,
    changes: Arc<Mutex<Changes>>,
    moves: Arc<Mutex<Moves>>,
}

/// Changes of path, oldest first. Deletion has no destination, even if the name is reused.
#[derive(Clone, Default, serde::Serialize, Deserialize)]
struct Moves {
    /// How many came before the first one here.
    past: u64,
    list: VecDeque<(String, Option<String>)>,
}

impl Moves {
    fn count(&self) -> u64 {
        self.past + self.list.len() as u64
    }

    fn resolve(&self, at: &Place) -> Result<String, ApiError> {
        if !(self.past..=self.count()).contains(&at.moves) {
            return Err(not_found());
        }
        let mut key = parts(&at.path)?.join("/");
        for (from, to) in self.list.iter().skip((at.moves - self.past) as usize) {
            if let Some(to) = to {
                key = moved_key(&key, from, to).unwrap_or(key);
            } else if key == *from || key.starts_with(&format!("{from}/")) {
                return Err(not_found());
            }
        }
        Ok(key)
    }

    fn add(&mut self, from: &str, to: Option<&str>) {
        self.list.push_back((from.into(), to.map(str::to_owned)));
        if self.list.len() > MOVES {
            self.list.pop_front();
            self.past += 1;
        }
    }
}

/// Where a document was after so many `moves`.
#[derive(serde::Serialize, Deserialize)]
struct Place {
    path: String,
    moves: u64,
}

/// File key → who changed it (`ChangeAuthor::Other` for external or unnamed edits).
pub type Changes = BTreeMap<String, BTreeSet<ChangeAuthor>>;

/// Where `key` is once `from` was moved to `to`: none when it is neither `from` nor in it.
pub fn moved_key(key: &str, from: &str, to: &str) -> Option<String> {
    let rest = key.strip_prefix(from)?;
    (rest.is_empty() || rest.starts_with('/')).then(|| format!("{to}{rest}"))
}

pub fn moved_changes(changes: Changes, from: &str, to: &str) -> Changes {
    let mut moved = Changes::new();
    for (key, who) in changes {
        let key = moved_key(&key, from, to).unwrap_or(key);
        moved.entry(key).or_default().extend(who);
    }
    moved
}

/// The sessions open on one server.
#[derive(Default)]
pub struct Sessions {
    open: Mutex<HashMap<String, Arc<Session>>>,
    /// Where a moved document went, old key to new, for a viewer that missed the move.
    went: Mutex<HashMap<String, String>>,
    /// Where versions and deleted things are kept (`keep.rs`). Without it, as in most tests,
    /// nothing is kept and deleting is for good.
    pub keep: Option<PathBuf>,
    changes: Arc<Mutex<Changes>>,
    moves: Arc<Mutex<Moves>>,
    /// Whose turn it is to change files on disk (`on_disk`).
    pub turn: Arc<std::sync::Mutex<()>>,
}

fn send(session: &Session, from: Option<&str>, value: Value) {
    let mut state = session.state.lock().unwrap();
    put(&mut state, from, value);
    drop(state);
    session.news.notify_waiters();
}

fn put(state: &mut State, from: Option<&str>, value: Value) {
    state.seq += 1;
    if value.get("update").is_some() {
        state.updated = state.seq;
    }
    let line = Arc::new(Line {
        from: from.map(str::to_owned),
        value,
    });
    state.log.push_back((state.seq, line));
    if state.log.len() > LOG {
        state.log.pop_front();
    }
}

impl Sessions {
    pub fn kept(keep: PathBuf) -> Self {
        Sessions {
            moves: Arc::new(Mutex::new(keep::read_json(&keep.join("moves.json")))),
            keep: Some(keep),
            ..Default::default()
        }
    }

    /// The session for `key`, started from its store when nobody has it open.
    pub fn open(
        self: &Arc<Self>,
        key: &str,
        kind: Kind,
        store: Store,
        writable: bool,
        db: &Arc<Mutex<Connection>>,
    ) -> Result<Arc<Session>, ApiError> {
        let mut tries = 0;
        let (mut open, stamp, text, doc, saved_state) = loop {
            if let Some(session) = self.get(key) {
                return Ok(session);
            }
            // Read before taking the map: renaming and deleting take it with the database held.
            let stamp = store.stamp();
            let text = store
                .load(db)
                .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "找不到这份文件".into()))?;
            let doc = collab::load(kind, &text).map_err(|_| bad("这个表格文件坏了，打不开"))?;
            let saved_state = collab::state(&doc);
            let open = self.open.lock().unwrap();
            // Someone else opened it meanwhile.
            if let Some(session) = open.get(key).filter(|s| !s.ended.load(Ordering::Relaxed)) {
                return Ok(session.clone());
            }
            // Renamed, deleted or written meanwhile: read it again.
            tries += 1;
            if store.stamp() == stamp || tries == 3 {
                break (open, stamp, text, doc, saved_state);
            }
        };
        // A new document where one moved away from.
        self.went.lock().unwrap().remove(key);
        let session = Arc::new(Session {
            key: Mutex::new(key.to_owned()),
            kind,
            store: Mutex::new(store),
            writable,
            generation: Uuid::new_v4().to_string(),
            db: db.clone(),
            news: tokio::sync::Notify::new(),
            state: Mutex::new(State {
                doc,
                opened_text: text.clone(),
                editors: BTreeSet::new(),
                changed_by: BTreeSet::new(),
                saved_text: text,
                saved_state,
                stamp,
                dirty_since: None,
                changed_at: Instant::now(),
                alone_since: None,
                failed: None,
                peers: BTreeMap::new(),
                left: HashSet::new(),
                log: VecDeque::new(),
                seq: 0,
                updated: 0,
            }),
            closed: AtomicBool::new(false),
            ended: AtomicBool::new(false),
            keep: self.keep.clone(),
            changes: self.changes.clone(),
            moves: self.moves.clone(),
        });
        open.insert(key.to_owned(), session.clone());
        let (sessions, ticking) = (self.clone(), session.clone());
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(TICK).await;
                if !ticking.tick() {
                    break;
                }
            }
            let mut open = sessions.open.lock().unwrap();
            let key = ticking.key.lock().unwrap().clone();
            if open.get(&key).is_some_and(|s| Arc::ptr_eq(s, &ticking)) {
                open.remove(&key);
                sessions.went.lock().unwrap().retain(|_, to| *to != key);
            }
        });
        Ok(session)
    }

    /// Whether any file change is waiting to be collected by the routine scheduler.
    pub(crate) fn has_changes(&self) -> bool {
        !self.changes.lock().unwrap().is_empty()
    }

    /// What was saved, made or put in since the last call, and by whom.
    pub fn changed(&self) -> Changes {
        std::mem::take(&mut self.changes.lock().unwrap())
    }

    /// What changed at `from` before it was moved to `to`, and was not collected yet, changed
    /// there.
    pub fn follow(&self, from: &str, to: &str) {
        let mut changes = self.changes.lock().unwrap();
        *changes = moved_changes(std::mem::take(&mut changes), from, to);
    }

    /// Someone made, put, moved or restored a file at `key`.
    pub fn touched(&self, key: &str) {
        self.touched_by(key, ChangeAuthor::Other);
    }

    pub fn touched_by(&self, key: &str, who: ChangeAuthor) {
        self.changes
            .lock()
            .unwrap()
            .entry(key.to_owned())
            .or_default()
            .insert(who);
    }

    pub fn get(&self, key: &str) -> Option<Arc<Session>> {
        let open = self.open.lock().unwrap();
        open.get(key)
            .filter(|s| !s.ended.load(Ordering::Relaxed))
            .cloned()
    }

    /// Where the document at `key` went and its session, for a viewer that missed it moving.
    pub fn went(&self, key: &str) -> Option<(String, Arc<Session>)> {
        let to = self.went.lock().unwrap().get(key).cloned()?;
        let session = self.get(&to)?;
        Some((to, session))
    }

    /// The path to open for a viewer joining. One that joins again was maybe away while its
    /// document was renamed or moved, and another may be at its old path by now.
    pub fn path_for(&self, join: &Join) -> Result<String, ApiError> {
        match &join.at {
            None => Ok(join.path.clone()),
            Some(at) => self.moves.lock().unwrap().resolve(at),
        }
    }

    fn save_moves(&self, moves: &Moves) -> std::io::Result<()> {
        if let Some(keep) = &self.keep {
            std::fs::create_dir_all(keep)?;
            keep::write_json(&keep.join("moves.json"), moves)?;
        }
        Ok(())
    }

    pub fn under(&self, key: &str) -> Vec<Arc<Session>> {
        self.open
            .lock()
            .unwrap()
            .iter()
            .filter(|(k, _)| *k == key || k.starts_with(&format!("{key}/")))
            .map(|(_, session)| session.clone())
            .collect()
    }

    /// Moves the file `from` to `path`, and what is open at or under `key` to `to`. Each is saved
    /// first, then held from that save until it points at the new path, so no save lands in
    /// between and brings the old file back. Movable personal, skill and company documents are
    /// plain file stores and never take the database lock the caller may hold.
    pub fn rename(&self, key: &str, to: &str, from: &FsPath, path: &FsPath) -> std::io::Result<()> {
        let mut open = self.open.lock().unwrap();
        let sessions: Vec<_> = open
            .iter()
            .filter(|(old, _)| old.as_str() == key || old.starts_with(&format!("{key}/")))
            .map(|(old, session)| (old.clone(), session.clone()))
            .collect();
        for (_, session) in &sessions {
            session.save(true);
        }
        let states: Vec<_> = sessions
            .iter()
            .map(|(_, s)| s.state.lock().unwrap())
            .collect();
        let (shifted, history) = match &self.keep {
            Some(keep) => keep::with_moved_history(keep, key, to, || keep::shift(from, path))?,
            None => (keep::shift(from, path)?, Ok(())),
        };
        {
            let mut moves = self.moves.lock().unwrap();
            moves.add(key, Some(to));
            let _ = self.save_moves(&moves);
        }
        let removed = shifted.remove_source(from);
        // Even when final cleanup failed, these sessions belong to the committed destination.
        let mut went = self.went.lock().unwrap();
        for ((old, session), mut state) in sessions.iter().zip(states) {
            let rest = &old[key.len()..];
            let new = format!("{to}{rest}");
            open.remove(old);
            session.repoint(rest, path);
            *session.key.lock().unwrap() = new.clone();
            put(&mut state, None, json!({"moved": new}));
            session.news.notify_waiters();
            for target in went.values_mut().filter(|target| *target == old) {
                *target = new.clone();
            }
            went.insert(old.clone(), new.clone());
            open.insert(new, session.clone());
        }
        removed.map_err(|_| std::io::Error::other("已复制到新位置，原位置未能清理完"))?;
        history.map_err(|_| std::io::Error::other("资料已移动，部分版本历史未能移到新位置"))
    }

    /// Wakes parked polls at or under `key` so callers re-check access immediately.
    #[cfg(unix)]
    pub fn wake_under(&self, key: &str) {
        for session in self.under(key) {
            session.news.notify_waiters();
        }
    }

    /// Wakes every parked poll on this server (e.g. after the org chart or member roles change).
    #[cfg(unix)]
    pub fn wake_all(&self) {
        let open: Vec<_> = self.open.lock().unwrap().values().cloned().collect();
        for session in open {
            session.news.notify_waiters();
        }
    }

    /// Saves and closes the old sessions, keeping new ones from opening at the path until its
    /// payload and history have been removed. The caller holds the database; these are file stores.
    pub fn delete(
        &self,
        key: &str,
        discard: impl FnOnce() -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        let mut open = self.open.lock().unwrap();
        // The open map serializes moves. Save first, but let no old session see the new count.
        let mut next = self.moves.lock().unwrap().clone();
        next.add(key, None);
        self.save_moves(&next)?;
        open.retain(|path, session| {
            if path != key && !path.starts_with(&format!("{key}/")) {
                return true;
            }
            session.save(true);
            session.closed.store(true, Ordering::Relaxed);
            send(session, None, json!({"gone": true}));
            false
        });
        // A failed cleanup can still leave the whole document in the trash.
        *self.moves.lock().unwrap() = next;
        discard()
    }

    /// The document open at `key` saves under `limit` from now on, for one moved between My files
    /// and the skills.
    pub fn limit(&self, key: &str, limit: usize) {
        let Some(session) = self.open.lock().unwrap().get(key).cloned() else {
            return;
        };
        if let Store::File { limit: now, .. } = &mut *session.store.lock().unwrap() {
            *now = limit;
        };
    }

    /// Saves every open document now, for a server about to stop.
    pub fn flush(&self) {
        let open: Vec<_> = self.open.lock().unwrap().values().cloned().collect();
        for session in open {
            session.flush();
        }
    }

    /// Keep the session map closed until the restore finishes. The caller holds the writer,
    /// so a concurrent save waiting on it must be allowed to finish before the next attempt.
    pub(crate) fn try_pause_for_restore(&self) -> Option<impl Drop + '_> {
        let mut open = self.open.try_lock().ok()?;
        let mut ready = Vec::with_capacity(open.len());
        for session in open.values() {
            let state = session.state.try_lock().ok()?;
            if state.dirty_since.is_some() || state.failed.is_some() {
                return None;
            }
            ready.push((session, state));
        }
        for (session, mut state) in ready {
            session.ended.store(true, Ordering::Relaxed);
            session.closed.store(true, Ordering::Relaxed);
            put(&mut state, None, json!({"gone": true}));
            session.news.notify_waiters();
        }
        open.clear();
        Some(open)
    }

    /// Synchronizes an open live session for `key` with an authoritative out-of-band write
    /// (such as `memory::restore`), holding the session state lock across `write` so `tick()`
    /// cannot race or overwrite the restored content with stale dirty edits.
    pub fn replace_text<T, E>(
        &self,
        key: &str,
        text: &str,
        write: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        self.replace_checked(key, text, None, write)
    }

    /// A slow model response must also match any unsaved edits in the live document.
    pub(crate) fn replace_checked<T, E>(
        &self,
        key: &str,
        text: &str,
        expected: Option<(&str, E)>,
        write: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        let Some(session) = self.get(key) else {
            return write();
        };
        let mut state = session.state.lock().unwrap();
        if let Some((base, error)) = expected {
            if collab::text(&state.doc, session.kind) != base {
                return Err(error);
            }
        }
        let result = write()?;
        if let Ok(update) = collab::set(&state.doc, session.kind, text) {
            state.saved_text = text.to_owned();
            state.saved_state = collab::state(&state.doc);
            state.stamp = session.store.lock().unwrap().stamp();
            state.dirty_since = None;
            state.saved(Ok(()));
            state.changed_by.clear();
            state.editors.clear();
            if !update.is_empty() {
                put(&mut state, None, json!({"update": B64.encode(&update)}));
            }
        }
        drop(state);
        session.news.notify_waiters();
        Ok(result)
    }
}

impl Session {
    /// Points at the file `rest` under `path`, which its folder or itself was moved to.
    fn repoint(&self, rest: &str, path: &FsPath) {
        if let Store::File {
            path: file, dir, ..
        } = &mut *self.store.lock().unwrap()
        {
            *file = match rest.strip_prefix('/') {
                Some(rest) => path.join(rest),
                None => path.to_owned(),
            };
            if let Some(now) = file.parent().and_then(|p| p.canonicalize().ok()) {
                *dir = now;
            }
        }
    }

    /// One round of saving and looking at the file. False once the session should end.
    fn tick(&self) -> bool {
        if self.closed.load(Ordering::Relaxed) {
            return false;
        }
        self.merge_outside();
        self.save(false);
        let mut state = self.state.lock().unwrap();
        if self.closed.load(Ordering::Relaxed) {
            return false;
        }
        let gone: Vec<String> = state
            .peers
            .iter()
            .filter(|(_, peer)| peer.seen.elapsed() >= GONE)
            .map(|(client, _)| client.clone())
            .collect();
        for client in gone {
            if let Some(peer) = state.peers.remove(&client) {
                self.left(&mut state, peer);
            }
            put(&mut state, Some(&client), json!({"left": client}));
        }
        if !state.peers.is_empty() {
            state.alone_since = None;
            drop(state);
            self.news.notify_waiters();
            return true;
        }
        let alone = *state.alone_since.get_or_insert_with(Instant::now);
        // Ends only once saved, so a failing save keeps the edits until someone comes back.
        let end = alone.elapsed() >= LINGER && state.dirty_since.is_none();
        // Under the state lock, so a change either lands before this and is saved, or is refused.
        self.ended.store(end, Ordering::Relaxed);
        !end
    }

    /// What a Bot or another program wrote into the file since the last save, merged in.
    fn merge_outside(&self) {
        // Read under the lock saving takes, so what is read is never older than the last save.
        let mut state = self.state.lock().unwrap();
        let store = self.store.lock().unwrap().clone();
        let stamp = store.stamp();
        if stamp.is_some() && stamp == state.stamp {
            return;
        }
        let Some(text) = store.load(&self.db) else {
            return;
        };
        state.stamp = stamp;
        if text == state.saved_text {
            return;
        }
        // What was there before someone else's program wrote over it.
        self.checkpoint(&mut state);
        let Ok((delta, base)) = collab::replay(&state.saved_state, self.kind, &text) else {
            // A table file someone broke: what is open stays, and is written back.
            state.saved_text = text;
            state.dirty_since.get_or_insert_with(Instant::now);
            return;
        };
        if collab::apply(&state.doc, &delta).is_err() {
            return;
        }
        // And what it says now, merged.
        let merged = collab::text(&state.doc, self.kind);
        self.keep_version(&mut state, &merged, true);
        state.saved_text = text;
        state.saved_state = base;
        if merged != state.saved_text {
            state.dirty_since.get_or_insert_with(Instant::now);
        }
        put(&mut state, None, json!({"update": B64.encode(&delta)}));
        drop(state);
        self.news.notify_waiters();
        let key = self.key.lock().unwrap().clone();
        self.changes
            .lock()
            .unwrap()
            .entry(key)
            .or_default()
            .insert(ChangeAuthor::Other);
    }

    pub(crate) fn flush(&self) {
        self.save(true);
    }

    /// Writes the document back when it changed and typing paused, or at once with `now`.
    fn save(&self, now: bool) {
        if now {
            // What was written into the file since the last look goes in first, not under.
            self.merge_outside();
        }
        let mut state = self.state.lock().unwrap();
        // Deleted: looked at under the lock that deleting waits for, so the file stays gone.
        if self.closed.load(Ordering::Relaxed) {
            return;
        }
        let Some(since) = state.dirty_since else {
            return;
        };
        if !self.writable {
            // Only shown here: the file stays as whoever may change it left it.
            state.dirty_since = None;
            return;
        }
        if !now && state.changed_at.elapsed() < QUIET && since.elapsed() < LONGEST {
            return;
        }
        // A change since then is worth a try at once.
        let failed = state.failed.as_ref().map(|(at, _)| *at);
        if !now && failed.is_some_and(|at| at > state.changed_at && at.elapsed() < RETRY) {
            return;
        }
        let text = collab::text(&state.doc, self.kind);
        if text == state.saved_text {
            // Nothing new for the file: a change that came twice, or one taken back, by no one.
            state.changed_by.clear();
            state.dirty_since = None;
            state.saved(Ok(()));
            return;
        }
        let store = self.store.lock().unwrap().clone();
        let result = if text.len() > store.limit() {
            Err(format!("太长了，最多 {} KB", store.limit() / 1024))
        } else {
            store.save(&self.db, &text)
        };
        match result {
            Ok(()) => {
                let mut who = std::mem::take(&mut state.changed_by);
                if who.is_empty() {
                    who.insert(ChangeAuthor::Other);
                }
                let key = self.key.lock().unwrap().clone();
                self.changes
                    .lock()
                    .unwrap()
                    .entry(key)
                    .or_default()
                    .extend(who);
                self.keep_version(&mut state, &text, false);
                state.saved_state = collab::state(&state.doc);
                state.saved_text = text;
                state.stamp = store.stamp();
                state.dirty_since = None;
                state.saved(Ok(()));
            }
            Err(error) => state.saved(Err(error)),
        }
        drop(state);
        self.news.notify_waiters();
    }

    /// The text as it is now, typed but maybe not saved yet.
    pub fn text(&self) -> Option<String> {
        Some(collab::text(&self.state.lock().unwrap().doc, self.kind))
    }

    /// A change made on this server, by a Bot tool: applied, sent to everyone and saved before
    /// returning.
    /// `who` is named on the version it makes, and what was there before is kept first.
    pub fn local(
        &self,
        who: impl Into<LocalAuthor>,
        change: impl FnOnce(&collab::yrs::Doc) -> Result<Vec<u8>, String>,
    ) -> Result<(), String> {
        if !self.writable {
            return Err("这份文件只能看".into());
        }
        {
            let mut state = self.state.lock().unwrap();
            if self.ended.load(Ordering::Relaxed) {
                return Err("这份文件刚关上，再试一次".into());
            }
            let before = collab::text(&state.doc, self.kind);
            self.keep_version(&mut state, &before, true);
            let update = change(&state.doc)?;
            // Named on whichever version keeps this change: the save's or the one after it.
            let who: LocalAuthor = who.into();
            let name = who.change.display_name().unwrap_or_default().to_owned();
            state.changed_by.insert(who.change);
            if let Some(editor) = who.keep {
                state.editors.insert(editor);
            }
            // Whoever has it open sees the Bot where it wrote, until it has been quiet a while.
            let client = format!("bot:{name}");
            let peer = Peer {
                reader: None,
                name,
                cursor: written_at(self.kind, &before, &state.doc),
                seen: Instant::now(),
                joined: None,
                after: None,
            };
            let here = json!({"peer": peer.json(&client)});
            state.peers.insert(client.clone(), peer);
            state.changed_at = Instant::now();
            state.dirty_since.get_or_insert_with(Instant::now);
            put(&mut state, None, json!({"update": B64.encode(&update)}));
            put(&mut state, Some(&client), here);
        }
        self.news.notify_waiters();
        self.save(true);
        if self.closed.load(Ordering::Relaxed) {
            return Err("这份文件刚被删了".into());
        }
        let mut state = self.state.lock().unwrap();
        let after = collab::text(&state.doc, self.kind);
        if let Some((_, error)) = &state.failed {
            return Err(error.clone());
        }
        self.keep_version(&mut state, &after, true);
        Ok(())
    }

    fn keep_version(&self, state: &mut State, text: &str, now: bool) -> Option<String> {
        if self.closed.load(Ordering::Relaxed) {
            return None;
        }
        let keep = self.keep.as_ref().filter(|_| self.writable)?;
        let version = keep::record(
            keep,
            &self.key.lock().unwrap(),
            Some(&state.opened_text),
            text,
            &state.editors,
            now,
        )?;
        state.editors.clear();
        Some(version)
    }

    fn checkpoint(&self, state: &mut State) -> Option<String> {
        if !self.writable || self.keep.is_none() {
            return None;
        }
        let text = collab::text(&state.doc, self.kind);
        self.keep_version(state, &text, true)
    }

    /// A lost poll response proves nothing. If the acknowledged cursor predates the
    /// current document, at most the snapshot in the join reply is known to have arrived.
    fn left(&self, state: &mut State, peer: Peer) {
        if self.closed.load(Ordering::Relaxed) {
            return;
        }
        let Some(after) = peer.after else { return };
        let confirmed = if after >= state.updated {
            self.checkpoint(state)
        } else {
            peer.joined
                .filter(|(seq, _)| *seq <= after)
                .map(|(_, id)| id)
        };
        if let (Some(keep), Some(reader), Some(version)) = (&self.keep, &peer.reader, confirmed) {
            keep::saw(keep, &self.key.lock().unwrap(), reader, version);
        }
    }

    /// Someone's change, caret or both.
    pub fn post(&self, viewer: &Viewer, post: Post) -> ApiResult {
        let client = viewer.client.as_str();
        // The client can only tell answers apart by their body, not their status.
        if post.generation != self.generation {
            return Ok(Json(json!({"reset": true})));
        }
        if let Some(update) = post.update {
            if !self.writable {
                return Err(ApiError(StatusCode::FORBIDDEN, "这份文件只能看".into()));
            }
            // The whole document in one change, in base64, with room for what yrs adds.
            if update.len() > self.store.lock().unwrap().limit() * 3 {
                return Err(bad("一次改动太大了"));
            }
            let bytes = B64.decode(&update).map_err(|_| bad("坏的改动"))?;
            {
                let mut state = self.state.lock().unwrap();
                if self.ended.load(Ordering::Relaxed) {
                    // Join again and send it to the session that takes over.
                    return Ok(Json(json!({"reset": true})));
                }
                collab::apply(&state.doc, &bytes).map_err(|_| bad("坏的改动"))?;
                let name = state
                    .peers
                    .get(client)
                    .map(|p| p.name.as_str())
                    .unwrap_or(&viewer.name)
                    .to_owned();
                if !name.is_empty() {
                    state.changed_by.insert(ChangeAuthor::Person(name.clone()));
                    state.editors.insert(keep::Author {
                        name,
                        reader: viewer.reader.clone(),
                    });
                } else {
                    state.changed_by.insert(ChangeAuthor::Other);
                }
                state.changed_at = Instant::now();
                state.dirty_since.get_or_insert_with(Instant::now);
                put(&mut state, Some(client), json!({"update": update}));
            }
            self.news.notify_waiters();
        }
        if let Some(cursor) = post.cursor {
            if cursor.to_string().len() > CURSOR_LIMIT {
                return Err(bad("坏的光标"));
            }
            let mut state = self.state.lock().unwrap();
            if state.left.contains(client) {
                return Ok(Json(json!({"ok": true})));
            }
            let peer = state
                .peers
                .entry(client.to_owned())
                .or_insert_with(|| viewer.peer());
            peer.cursor = cursor;
            peer.seen = Instant::now();
            let value = json!({"peer": peer.json(client)});
            put(&mut state, Some(client), value);
            drop(state);
            self.news.notify_waiters();
        }
        Ok(Json(json!({"ok": true})))
    }

    /// Everything, for a viewer arriving: a new empty document takes `state`, and `seq` is where
    /// its first poll starts.
    pub fn join(&self, viewer: &Viewer) -> Value {
        self.join_from(viewer, None)
    }

    pub(super) fn join_from(&self, viewer: &Viewer, request: Option<&Join>) -> Value {
        let client = viewer.client.as_str();
        let mut state = self.state.lock().unwrap();
        let key = self.key.lock().unwrap().clone();
        // The old page could have been replaced between path lookup and opening this session.
        if self.closed.load(Ordering::Relaxed)
            || request.and_then(|join| join.at.as_ref()).is_some_and(|at| {
                self.moves.lock().unwrap().resolve(at).ok().as_ref() != Some(&key)
            })
        {
            return json!({"gone": true});
        }
        let peers: Vec<Value> = state
            .peers
            .iter()
            .filter(|(c, _)| *c != client)
            .map(|(c, peer)| peer.json(c))
            .collect();
        let mut peer = viewer.peer();
        put(&mut state, Some(client), json!({"peer": peer.json(client)}));
        peer.joined = self.checkpoint(&mut state).map(|id| (state.seq, id));
        state.left.remove(client);
        state.peers.insert(client.to_owned(), peer);
        let changed = self
            .keep
            .as_ref()
            .filter(|_| !self.closed.load(Ordering::Relaxed))
            .and_then(|keep| keep::since(keep, &key, viewer.reader.as_deref()?));
        let joined = json!({
            // Where it is, and what finds it again however it moves from here (`path_for`).
            "at": Place { path: key, moves: self.moves.lock().unwrap().count() },
            "changed": changed,
            "generation": self.generation,
            "kind": match self.kind { Kind::Page => "page", Kind::Table => "table" },
            "writable": self.writable,
            "state": B64.encode(collab::state(&state.doc)),
            "peers": peers,
            "seq": state.seq,
        });
        drop(state);
        self.news.notify_waiters();
        joined
    }

    /// What happened after `after`, waiting up to 20 seconds for something to. `allow` is
    /// re-checked on every wake-up and before returning lines so an access revocation while parked
    /// leaves the session and never leaks post-revocation edits.
    pub async fn poll(
        &self,
        viewer: &Viewer,
        generation: &str,
        after: u64,
        allow: impl Fn() -> Result<bool, ApiError>,
    ) -> ApiResult {
        let client = viewer.client.as_str();
        if generation != self.generation {
            return Ok(Json(json!({"reset": true})));
        }
        let check = || match allow() {
            Ok(true) => None,
            Ok(false) => {
                self.leave(client, None);
                Some(taken_away(after))
            }
            Err(error) => {
                self.leave(client, None);
                Some(Err(error))
            }
        };
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let news = self.news.notified();
            tokio::pin!(news);
            news.as_mut().enable();
            if let Some(stopped) = check() {
                return stopped;
            }
            let reply = {
                let mut state = self.state.lock().unwrap();
                // A viewer that was taken for gone and asks again is back.
                if !state.peers.contains_key(client) && !state.left.contains(client) {
                    let peer = viewer.peer();
                    let value = json!({"peer": peer.json(client)});
                    state.peers.insert(client.to_owned(), peer);
                    put(&mut state, Some(client), value);
                }
                let latest = state.seq;
                if let Some(peer) = state.peers.get_mut(client) {
                    peer.seen = Instant::now();
                    peer.confirm(after, latest);
                }
                let oldest = state.log.front().map_or(state.seq + 1, |(seq, _)| *seq);
                if after > state.seq || (after < state.seq && after + 1 < oldest) {
                    Some(json!({"reset": true}))
                } else if after < state.seq || self.closed.load(Ordering::Relaxed) {
                    let lines: Vec<Value> = state
                        .log
                        .iter()
                        .filter(|(seq, line)| *seq > after && line.from.as_deref() != Some(client))
                        .map(|(_, line)| line.value.clone())
                        .chain(state.failed.iter().map(|(_, e)| json!({"error": e})))
                        .collect();
                    Some(json!({"lines": lines, "seq": state.seq}))
                } else {
                    None
                }
            };
            if let Some(reply) = reply {
                if let Some(stopped) = check() {
                    return stopped;
                }
                return Ok(Json(reply));
            }
            if tokio::time::timeout_at(deadline, news).await.is_err() {
                if let Some(stopped) = check() {
                    return stopped;
                }
                // A line that came in as the wait ended goes out with the next poll.
                return Ok(Json(json!({"lines": [], "seq": after})));
            }
        }
    }

    /// A viewer closing the document.
    pub fn leave(&self, client: &str, cursor: Option<(&str, u64)>) {
        if cursor.is_some_and(|(generation, _)| generation != self.generation) {
            return;
        }
        let mut state = self.state.lock().unwrap();
        state.left.insert(client.to_owned());
        if let Some(mut peer) = state.peers.remove(client) {
            if let Some((_, after)) = cursor {
                peer.confirm(after, state.seq);
            }
            self.left(&mut state, peer);
            put(&mut state, Some(client), json!({"left": client}));
        }
        drop(state);
        self.news.notify_waiters();
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Post {
    generation: String,
    /// Read by the company entry, which lets only some viewers change a document.
    #[serde(default)]
    pub update: Option<String>,
    #[serde(default)]
    cursor: Option<Value>,
}

#[derive(Deserialize)]
pub struct Join {
    pub path: String,
    pub client: String,
    #[serde(default)]
    pub name: String,
    /// Joining again: the `at` of the last answer.
    #[serde(default)]
    at: Option<Place>,
}

#[derive(Deserialize)]
pub struct Poll {
    pub path: String,
    pub client: String,
    #[serde(default)]
    pub name: String,
    pub generation: String,
    pub after: u64,
}

/// A live connection id is per-open; the reader id survives closing or renaming the client.
pub struct Viewer {
    pub client: String,
    reader: Option<String>,
    name: String,
}

impl Viewer {
    pub fn new(reader: Option<String>, client: &str, name: &str) -> Result<Viewer, ApiError> {
        let (client, name) = viewer(client, name)?;
        let client = match &reader {
            Some(reader) => format!("{reader}:{client}"),
            None => client,
        };
        Ok(Viewer {
            client,
            reader,
            name,
        })
    }

    fn peer(&self) -> Peer {
        Peer {
            name: self.name.clone(),
            reader: self.reader.clone(),
            joined: None,
            after: None,
            cursor: Value::Null,
            seen: Instant::now(),
        }
    }
}

#[derive(Deserialize)]
pub struct Leave {
    #[serde(flatten)]
    pub view: Join,
    generation: Option<String>,
    after: Option<u64>,
}

impl Leave {
    pub fn cursor(&self) -> Option<(&str, u64)> {
        self.generation.as_deref().zip(self.after)
    }
}

/// A client id and a display name a viewer may pick for itself.
pub fn viewer(client: &str, name: &str) -> Result<(String, String), ApiError> {
    if client.is_empty()
        || client.len() > 64
        || !client
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Err(bad("坏的连接"));
    }
    let name: String = name.trim().chars().take(NAME_LIMIT).collect();
    Ok((client.to_owned(), name))
}

/// Where a change landed, as a caret for the one who made it: in a page, around the words that
/// changed; in a table, the first cell that did.
fn written_at(kind: Kind, before: &str, doc: &collab::yrs::Doc) -> Value {
    if kind == Kind::Table {
        let Ok(old) = collab::table::parse(before) else {
            return Value::Null;
        };
        let by_id: HashMap<_, _> = old.rows.iter().map(|r| (r.id.as_str(), r)).collect();
        let new = collab::table::read(doc);
        for row in &new.rows {
            let was = by_id.get(row.id.as_str()).copied();
            if was.is_some_and(|w| w.cells == row.cells) {
                continue;
            }
            let field = new
                .fields
                .iter()
                .find(|f| was.and_then(|w| w.cells.get(&f.id)) != row.cells.get(&f.id))
                .or(new.fields.first());
            return json!({"row": row.id, "field": field.map(|f| f.id.clone())});
        }
        return Value::Null;
    }
    let after = collab::text(doc, kind);
    let start = before
        .char_indices()
        .zip(after.chars())
        .find(|((_, a), b)| a != b)
        .map_or(before.len().min(after.len()), |((i, _), _)| i);
    let same_end = before[start..]
        .chars()
        .rev()
        .zip(after[start..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum::<usize>();
    let end = after.len() - same_end.min(after.len() - start);
    match (collab::anchor(doc, start), collab::anchor(doc, end)) {
        (Some(anchor), Some(head)) => {
            json!({"anchor": B64.encode(anchor), "head": B64.encode(head)})
        }
        _ => Value::Null,
    }
}

#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub fn tick_now(session: &Session) -> bool {
    session.tick()
}

#[cfg(test)]
pub fn expire_now(session: &Session) {
    for peer in session.state.lock().unwrap().peers.values_mut() {
        peer.seen = Instant::now() - GONE;
    }
    session.tick();
}

/// As the last tick does once nobody is left.
#[cfg(test)]
pub fn end_now(session: &Session) {
    session.ended.store(true, Ordering::Relaxed);
}

#[cfg(test)]
mod property_tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_draft_older_than_the_first_kept_move_has_no_known_destination() {
        let mut moves = Moves::default();
        let mut at = Place {
            path: "mine/work/p.md".into(),
            moves: 0,
        };
        moves.add("mine/work", None);
        for _ in 0..MOVES {
            moves.add("mine/workshop", None);
        }
        assert!(moves.resolve(&at).is_err());
        at.moves = 1;
        assert_eq!(moves.resolve(&at).unwrap(), at.path);
    }

    #[test]
    fn table_caret_follows_row_ids_after_reordering() {
        let before = r#"{"fields":[{"id":"f"}],"rows":[{"id":"a","f":"a"},{"id":"b","f":"b"}]}"#;
        let doc = collab::load(Kind::Table, before).unwrap();
        let mut table = collab::table::read(&doc);
        table.rows.reverse();
        collab::table::write(&doc, &table);
        assert_eq!(written_at(Kind::Table, before, &doc), Value::Null);
        table.rows[1].cells.insert("f".into(), json!("edited"));
        collab::table::write(&doc, &table);
        assert_eq!(
            written_at(Kind::Table, before, &doc),
            json!({"row":"a", "field":"f"})
        );
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(32))]

        /// Editing a live document and reverting it back to its saved content before flush
        /// clears dirty/changed_by state and produces zero change notifications on `save(true)`.
        #[test]
        fn edit_then_revert_produces_zero_change_records_on_flush(
            initial in "[a-zA-Z0-9 _\n]{1,40}",
            extra in "[a-zA-Z0-9]{1,20}",
        ) {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let _guard = rt.enter();
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("doc.md");
            std::fs::write(&file, &initial).unwrap();
            let hub = Arc::new(Sessions::default());
            let db = Arc::new(Mutex::new(rusqlite::Connection::open_in_memory().unwrap()));
            let session = hub
                .open(
                    "mine/doc.md",
                    Kind::Page,
                    Store::File {
                        path: file.clone(),
                        dir: dir.path().canonicalize().unwrap(),
                        limit: 64 * 1024,
                        bot: None,
                    },
                    true,
                    &db,
                )
                .unwrap();
            let viewer = Viewer::new(None, "client-1", "Alice").unwrap();
            let joined = session.join(&viewer);
            let generation = joined["generation"].as_str().unwrap().to_owned();

            // Client applies an edit, then reverts back to `initial`.
            let client_doc = collab::yrs::Doc::new();
            let state_bytes = B64.decode(joined["state"].as_str().unwrap()).unwrap();
            collab::apply(&client_doc, &state_bytes).unwrap();
            let edit_update = collab::set(&client_doc, Kind::Page, &format!("{initial}{extra}")).unwrap();
            let revert_update = collab::set(&client_doc, Kind::Page, &initial).unwrap();

            for update in [edit_update, revert_update] {
                let _ = session
                    .post(
                        &viewer,
                        Post {
                            generation: generation.clone(),
                            update: Some(B64.encode(update)),
                            cursor: None,
                        },
                    )
                    .unwrap();
            }

            session.save(true);
            prop_assert!(
                hub.changes.lock().unwrap().is_empty(),
                "edit-then-revert must not emit a change notification"
            );
            prop_assert_eq!(std::fs::read_to_string(&file).unwrap(), initial);
            let st = session.state.lock().unwrap();
            prop_assert!(st.dirty_since.is_none());
            prop_assert!(st.changed_by.is_empty());
        }
    }
}
