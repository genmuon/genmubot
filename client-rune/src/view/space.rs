//! Space (docs/space.md): pages, tables, PDFs and other files, every Bot's persona, memory
//! and skills, the shared memory and the company's files, in one place. Several sessions build
//! the client at once, one file each (docs/space.md): the pane here, `page` and
//! `grid` for the documents, `access` for company folder permissions.
pub mod access;
pub(crate) mod grid;
pub mod marks;
pub(crate) mod page;
#[cfg(any(test, feature = "fixtures"))]
pub(crate) mod scenes;
pub(crate) mod sheet;

use super::conversation::goes_on_typing;
use super::*;
use crate::model::segment as query;
pub(crate) use genmubot_client_core::live::Link;
use rune::{SurfaceFit, TextEdit, Tx};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::Arc,
};

const MAX_SPACE_PICTURES: usize = 16;
const MAX_SPACE_LISTINGS: usize = 64;

pub(crate) const BOOKMARK: &str = "space";
pub(crate) const MENU: &str = "space-menu";
pub(crate) const ADD: &str = "space-add";
pub(crate) const BATCH_MOVE: &str = "space-batch-move";
/// The … key of the title's path and the menu of folders it opens.
pub(crate) const CRUMBS: &str = "space-crumbs";
/// The card a file opens in over the window, as a letter does from the mail widget: the pane
/// is too narrow to read in. The pane keeps its folder.
pub(crate) const CARD: &str = "space-card";

/// What opens in [`CARD`]: a page, a table, an image, another file, or a document's history.
/// The trash and a folder's permissions stay in the pane, as folders do.
fn carded(item: &Value) -> bool {
    !matches!(item["kind"].as_str(), Some("trash" | "access" | "recent"))
}

fn card_open(s: &State) -> bool {
    super::context_menu::shows(s, CARD)
}

/// A page reads as wide as a letter; a table, an image and their history get the preview's room.
pub(crate) fn card_width(s: &State) -> f32 {
    let shown = s.space.shown.as_ref();
    let kind = shown.and_then(|item| item["of"]["kind"].as_str().or(item["kind"].as_str()));
    if matches!(kind, Some("table" | "image" | "text")) || shown.is_some_and(sheet::is_sheet) {
        980.0
    } else {
        720.0
    }
}
/// The most one upload carries (docs/space.md).
const UPLOAD_LIMIT: u64 = 25 * 1024 * 1024;
/// The most items one `/batch` request accepts (matches server `BATCH_LIMIT`).
const BATCH_LIMIT: usize = 50;
const BATCH_LIMIT_ERROR: &str = "一次最多批量操作 50 项";

/// One call to the server's `/api/space` (or the team entry's `/api/team/space`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Op {
    List(String),
    New {
        folder: String,
        kind: &'static str,
        /// The untitled name otherwise.
        name: Option<&'static str>,
    },
    Notes(String),
    Upload {
        folder: String,
        name: String,
        file: PathBuf,
        /// The attachment cell it goes in, if one asked for it: table, row and field.
        cell: Option<(String, String, String)>,
    },
    /// A CSV file made into a new table beside the others.
    Import {
        folder: String,
        name: String,
        file: PathBuf,
    },
    Rename {
        path: String,
        name: String,
    },
    Delete(String),
    Image(String),
    /// Through this server's space and, with `company`, the company's.
    Search {
        words: String,
        company: bool,
    },
    Trash {
        company: bool,
    },
    Recent {
        company: bool,
    },
    Batch {
        action: &'static str,
        paths: Vec<String>,
        to: Option<String>,
    },
    Restore {
        path: String,
        id: String,
    },
    Purge {
        path: String,
        id: String,
    },
    Move {
        path: String,
        to: String,
    },
    History(String),
    HistoryVersion {
        path: String,
        id: String,
    },
    ReadBaseline {
        path: String,
        baseline: page::ReadBaseline,
    },
    VersionBack {
        path: String,
        id: String,
        undo: bool,
    },
    CompactMemory {
        path: String,
        bot: String,
        base: Arc<str>,
    },
    Rewrite {
        request_id: String,
        path: String,
        bot: String,
        text: String,
        ask: String,
    },
    /// An image uploaded next to the page whose local replica has the guid `doc`.
    Paste {
        folder: String,
        doc: Arc<str>,
        name: String,
        bytes: Vec<u8>,
    },
    /// A page's comments, and who else may be named in one.
    Comments(String),
    /// A new comment, then a message to each Bot in `bots` it names.
    Comment {
        path: String,
        text: String,
        quote: String,
        bots: Vec<String>,
    },
    /// A comment resolved, opened again, or with `done` `None` deleted.
    Settle {
        path: String,
        id: String,
        done: Option<bool>,
    },
    Save {
        name: String,
        text: String,
    },
    /// A copy in My files of a file that is only read where it is (from `url`), opened to be
    /// edited.
    Keep {
        url: String,
        name: String,
    },
    /// A message in `bot`'s chat, as if typed there.
    Tell {
        bot: String,
        text: String,
    },
    Watch {
        bot: String,
        body: Value,
    },
    /// An Excel or CSV file read as cells from `url`, kept under `key` (sheet.rs).
    Sheet {
        key: String,
        url: String,
        name: String,
    },
    /// Changes to the Excel or CSV file at `path`, written into the file itself.
    SheetSave {
        path: String,
        edits: Vec<genmubot_client_core::collab::sheet::Change>,
        /// The file's state they were made on.
        base: Option<String>,
        /// The state a save left, whose cells these give back.
        undo: Option<String>,
    },
    /// A file dragged onto the chat, or picked with @: read, then added to that chat's
    /// attachments as `name`. A folder goes as one zip of everything in it.
    ToChat {
        path: String,
        name: String,
        scope: crate::model::AttachmentScope,
        /// The draft's place held for it from the drop on, so Send waits for the file.
        key: String,
        folder: bool,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub session: u32,
    generation: u64,
    pub(crate) op: Op,
    /// A table assignment's recipient, never a comment notification.
    handoff: Option<String>,
}

#[derive(Debug)]
pub(crate) enum Reply {
    Json(Value),
    Bytes(Vec<u8>),
    /// An Excel or CSV file, and the state it was read in, as the server names it: the SHA-256 of
    /// its bytes.
    Sheet(Box<genmubot_client_core::collab::sheet::Book>, String),
    /// A sheet not saved, in the server's words: the file is no longer the one it was made on.
    Changed(String),
}

type Listing = Result<(Vec<Value>, bool), String>;

#[derive(Default)]
pub struct SpaceState {
    pub(super) session: Option<u32>,
    generation: u64,
    /// The folders walked into from the top, each with the name it is shown by.
    trail: Vec<(String, String)>,
    /// The file shown in place of the folder.
    shown: Option<Value>,
    listings: HashMap<String, Listing>,
    listing_order: VecDeque<String>,
    /// The folder last asked for: walking into one reads it again, showing what was read before.
    seen: Option<String>,
    pending: Vec<Request>,
    company: Option<bool>,
    renaming: Option<String>,
    name: TextEdit,
    pub(super) deleting: Option<Value>,
    menu: Option<Value>,
    pub(crate) image: Option<(String, Result<rune::Image, String>)>,
    /// Images a page's preview shows, by path.
    pub(crate) pictures: HashMap<String, Result<rune::Image, String>>,
    picture_order: VecDeque<String>,
    /// Picture paths currently shown on the active page; protected from eviction to avoid thrash.
    active_pictures: HashSet<String>,
    /// Uploaded files whose links could not be added, until the user dismisses their locations.
    unlinked_images: Vec<String>,
    /// The Bot a table's row or column was just handed to, until the toast is closed.
    pub(crate) handed: Option<String>,
    error: Option<String>,
    /// The page or table kept open with the server while it is shown.
    live: Option<String>,
    /// Closed before all that was typed in them was sent ([`close_leaving`]).
    leaving: HashSet<String>,
    /// A successful move's destination and the open link still waiting for its own notice.
    move_ack: Option<(String, Arc<Link>)>,
    /// The search box while it is open, and what the words last asked found.
    search: Option<TextEdit>,
    found: Option<(String, Result<Vec<Value>, String>)>,
    /// The words last asked, whose answer alone is taken.
    asked: Option<String>,
    /// The version last clicked in a history, whose text alone is shown.
    looked: Option<String>,
    moving: Option<Value>,
    trash: Option<Result<Vec<Value>, String>>,
    recent: Option<Result<Vec<Value>, String>>,
    selecting: bool,
    selected_paths: HashSet<String>,
    last_selected: Option<String>,
    batch_confirm_delete: bool,
    versions: Option<Result<Vec<Value>, String>>,
    /// The version looked at: its id and what it said.
    version: Option<(String, Result<String, String>)>,
    /// Who wrote each line of the version looked at, for a page.
    owners: Vec<String>,
    /// A cited item (`go_to`) waiting for its folder to be read.
    going: Option<String>,
    /// The file being dragged toward the chat: the pointer in window points, its name, its mark.
    pub carried: Option<(([f32; 2], String), marks::Mark)>,
    /// The Excel and CSV files open, by path ([`sheet::PREVIEW`] for a chat attachment).
    sheets: HashMap<String, sheet::Doc>,
}

impl SpaceState {
    pub(crate) fn has_active_preedit(&self) -> bool {
        self.name.preedit().is_some()
            || self
                .search
                .as_ref()
                .is_some_and(|edit| edit.preedit().is_some())
            || self.sheets.values().any(|doc| doc.has_active_preedit())
    }

    /// Whether the history of `path` is what the pane shows.
    fn history_of(&self, path: &str) -> bool {
        self.shown
            .as_ref()
            .is_some_and(|item| item["kind"] == "history" && item["path"] == path)
    }

    pub(crate) fn folder(&self) -> &str {
        self.trail.last().map_or("", |(path, _)| path)
    }

    /// The pane lists this folder, with no search, trash or recent changes over it.
    pub(crate) fn lists(&self, path: &str) -> bool {
        self.folder() == path && self.inside().is_none() && self.search.is_none()
    }

    // A file is in its card, so the pane keeps the actions of its folder.
    fn inside(&self) -> Option<&Value> {
        self.shown.as_ref().filter(|item| !carded(item))
    }

    fn can_add(&self) -> bool {
        self.inside().is_none() && matches!(self.listings.get(self.folder()), Some(Ok((_, true))))
    }

    #[cfg(test)]
    pub(crate) fn going(&self) -> Option<&str> {
        self.going.as_deref()
    }

    fn set_active_pictures(&mut self, paths: &[String]) {
        self.active_pictures.clear();
        self.active_pictures.extend(paths.iter().cloned());
        self.prune_pictures();
    }

    fn prune_pictures(&mut self) {
        let cap = MAX_SPACE_PICTURES.max(self.active_pictures.len());
        while self.pictures.len() > cap {
            let Some(pos) = self
                .picture_order
                .iter()
                .position(|k| !self.active_pictures.contains(k))
            else {
                break;
            };
            let Some(oldest) = self.picture_order.remove(pos) else {
                break;
            };
            self.pictures.remove(&oldest);
        }
    }

    fn insert_picture(&mut self, path: String, image: Result<rune::Image, String>) {
        if let Some(pos) = self.picture_order.iter().position(|k| k == &path) {
            self.picture_order.remove(pos);
        }
        self.picture_order.push_back(path.clone());
        self.pictures.insert(path, image);
        self.prune_pictures();
    }

    fn clear_pictures(&mut self) {
        self.pictures.clear();
        self.picture_order.clear();
        self.active_pictures.clear();
    }

    fn insert_listing(&mut self, path: String, listing: Listing) {
        if let Some(pos) = self.listing_order.iter().position(|k| k == &path) {
            self.listing_order.remove(pos);
        }
        self.listing_order.push_back(path.clone());
        self.listings.insert(path, listing);
        while self.listings.len() > MAX_SPACE_LISTINGS {
            let Some(oldest) = self.listing_order.pop_front() else {
                break;
            };
            self.listings.remove(&oldest);
        }
    }

    fn remove_listing(&mut self, path: &str) {
        self.listings.remove(path);
        self.listing_order.retain(|k| k != path);
    }

    fn remove_listings_under(&mut self, root: &str) {
        self.listings.retain(|k, _| !path_at_or_under(k, root));
        self.listing_order.retain(|k| !path_at_or_under(k, root));
    }

    fn clear_listings(&mut self) {
        self.listings.clear();
        self.listing_order.clear();
    }

    /// A restarted backend: the place is kept, everything read from the old one is not.
    fn begin(&mut self, session: Option<u32>) {
        self.session = session;
        self.generation = self.generation.wrapping_add(1);
        self.clear_listings();
        self.pending.clear();
        self.handed = None;
        self.move_ack = None;
        self.company = None;
        self.image = None;
        self.clear_pictures();
        self.unlinked_images.clear();
        self.found = None;
        self.asked = None;
        self.trash = None;
        self.recent = None;
        self.exit_selection();
        self.versions = None;
        self.version = None;
        self.going = None;
        // What was typed and not saved outlives a dropped connection and a restart of the
        // backend; it goes out again once the file is read back. Another account or another
        // backend starts with a state of its own (`controller::reset_business_state`).
        self.sheets.values_mut().for_each(sheet::Doc::reconnected);
    }

    /// A company space that did not answer may only have been slow: it is asked for again.
    fn forget_no_company(&mut self) {
        self.company.take_if(|found| !*found);
    }

    fn queue(&mut self, op: Op) -> Option<Action> {
        self.queue_with_handoff(op, None)
    }

    fn queue_with_handoff(&mut self, op: Op, handoff: Option<String>) -> Option<Action> {
        if handoff.is_some() {
            self.handed = None;
            self.error = self
                .session
                .is_none()
                .then(|| tr("后台尚未连接，请检查当前状态后再操作。"));
        }
        let session = self.session?;
        if self.pending.iter().any(|request| request.op == op) {
            return None;
        }
        let request = Request {
            session,
            generation: self.generation,
            op,
            handoff,
        };
        self.pending.push(request.clone());
        Some(Action::Space(request))
    }

    /// A change in flight: the keys that would start another wait for it.
    fn busy(&self) -> bool {
        self.pending.iter().any(|request| {
            !matches!(
                request.op,
                Op::List(_)
                    | Op::Sheet { .. }
                    | Op::Image(_)
                    | Op::ToChat { .. }
                    | Op::Search { .. }
                    | Op::Trash { .. }
                    | Op::Recent { .. }
                    | Op::History(_)
                    | Op::HistoryVersion { .. }
                    | Op::ReadBaseline { .. }
                    | Op::CompactMemory { .. }
                    | Op::Rewrite { .. }
                    | Op::Comments(_)
                    | Op::Comment { .. }
                    | Op::Settle { .. }
                    | Op::Tell { .. }
                    | Op::Watch { .. }
            )
        })
    }

    fn close_menus(&mut self) {
        self.menu = None;
        self.renaming = None;
        self.deleting = None;
    }

    pub(super) fn enter_selection(&mut self, initial: Option<String>) {
        self.close_menus();
        self.moving = None;
        self.selecting = true;
        self.selected_paths.clear();
        self.batch_confirm_delete = false;
        if let Some(path) = initial {
            self.selected_paths.insert(path.clone());
            self.last_selected = Some(path);
        } else {
            self.last_selected = None;
        }
    }

    pub(super) fn exit_selection(&mut self) {
        self.selecting = false;
        self.selected_paths.clear();
        self.last_selected = None;
        self.batch_confirm_delete = false;
    }
}

/// `company/…` goes to the team entry's `/team/space` without its first part (docs/space.md).
fn route(path: &str) -> (&'static str, &str) {
    if path == "company" {
        return ("/team/space", "");
    }
    match path.strip_prefix("company/") {
        Some(rest) => ("/team/space", rest),
        None => ("/space", path),
    }
}

/// Where a file's bytes are read, for the preview.
pub(crate) fn file_route(path: &str) -> String {
    let (base, rest) = route(path);
    format!("{base}/file?path={}", query(rest))
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

/// The team entry's paths, as this pane knows them.
fn company_item(item: &mut Value) {
    if let Some(inner) = item["path"].as_str() {
        item["path"] = format!("company/{inner}").into();
    }
}

/// What the server at `base` answered, its item's path as this pane names it.
fn answered(base: &str, mut item: Value) -> Reply {
    if base == "/team/space" {
        company_item(&mut item);
    }
    Reply::Json(item)
}

fn items(reply: Result<Reply, String>, field: &str) -> Result<Vec<Value>, String> {
    match reply {
        Ok(Reply::Json(mut value)) => value[field]
            .as_array_mut()
            .map(std::mem::take)
            .ok_or_else(|| tr("打不开")),
        Ok(_) => Err(tr("打不开")),
        Err(error) => Err(error),
    }
}

/// Opens an existing `AGENTS.md` in `folder` (checked fresh against the server) or creates one.
fn notes_in(
    folder: &str,
    get: impl FnOnce(&str) -> Result<Value, String>,
    create: impl FnOnce(&str, Value) -> Result<Value, String>,
) -> Result<Reply, String> {
    let (base, rest) = route(folder);
    let listing = get(&format!("{base}?path={}", query(rest)))?;
    if let Some(existing) = listing
        .list("items")
        .iter()
        .find(|item| {
            item["name"]
                .as_str()
                .is_some_and(|name| name.eq_ignore_ascii_case(NOTES))
        })
        .cloned()
    {
        return Ok(answered(base, existing));
    }
    create(
        &format!("{base}/new"),
        serde_json::json!({"folder": rest, "kind": "page", "name": NOTES}),
    )
    .map(|item| answered(base, item))
}

/// Runs on the worker's thread.
pub(crate) fn run(api: &genmubot_client_core::Api, op: &Op) -> Result<Reply, String> {
    let post = |path: &str, call: &str, body: Value| {
        let (base, _) = route(path);
        api.post(&format!("{base}/{call}"), body)
            .map(|item| answered(base, item))
    };
    // This server's half and, when asked, the company's after it; a company that does not
    // answer is left out.
    let both = |call: &str, company: bool| {
        let mut all = api.get_slow(&format!("/space/{call}"), 30)?;
        if company && let Ok(mut more) = api.get_slow(&format!("/team/space/{call}"), 30) {
            let more = more["items"].as_array_mut().map(std::mem::take);
            if let Some(items) = all["items"].as_array_mut() {
                items.extend(more.into_iter().flatten().map(|mut item| {
                    company_item(&mut item);
                    item
                }));
            }
        }
        Ok(Reply::Json(all))
    };
    let upload = |folder: &str, name: &str, bytes: Vec<u8>| {
        let (base, rest) = route(folder);
        api.upload(
            &format!("{base}/upload?folder={}&name={}", query(rest), query(name)),
            bytes,
        )
        .map(|item| answered(base, item))
    };
    match op {
        Op::Search { words, company } => both(&format!("search?q={}", query(words)), *company),
        Op::Trash { company } => both("trash", *company),
        Op::Recent { company } => {
            let mut all = api.get_slow("/space/recent", 30)?;
            if *company && let Ok(mut more) = api.get_slow("/team/space/recent", 30) {
                let more = more["items"].as_array_mut().map(std::mem::take);
                if let Some(items) = all["items"].as_array_mut() {
                    let mut seen: HashSet<String> = items
                        .iter()
                        .filter_map(|item| item["path"].as_str().map(str::to_owned))
                        .collect();
                    for mut item in more.into_iter().flatten() {
                        if !item["path"]
                            .as_str()
                            .is_some_and(|p| p.starts_with("company/"))
                        {
                            company_item(&mut item);
                        }
                        if item["source"].as_str().is_none_or(str::is_empty) {
                            item["source"] = "company".into();
                        }
                        if let Some(path) = item["path"].as_str()
                            && seen.insert(path.to_owned())
                        {
                            items.push(item);
                        }
                    }
                    items.sort_by(|a, b| {
                        b["modified"]
                            .as_i64()
                            .unwrap_or(0)
                            .cmp(&a["modified"].as_i64().unwrap_or(0))
                    });
                }
            }
            Ok(Reply::Json(all))
        }
        Op::Batch { action, paths, to } => {
            let first = paths.first().map(String::as_str).unwrap_or_default();
            let (base, _) = route(first);
            let stripped_paths: Vec<&str> = paths.iter().map(|p| route(p).1).collect();
            let mut body = serde_json::json!({
                "action": action,
                "paths": stripped_paths,
            });
            if let Some(dest) = to {
                body["to"] = route(dest).1.into();
            }
            api.post(&format!("{base}/batch"), body).map(|mut reply| {
                if base == "/team/space" {
                    if let Some(arr) = reply["succeeded"].as_array_mut() {
                        for entry in arr {
                            if let Some(p) = entry.as_str() {
                                *entry = format!("company/{p}").into();
                            }
                        }
                    }
                    for list in ["failed", "moved"] {
                        for entry in reply[list].as_array_mut().into_iter().flatten() {
                            company_item(entry);
                        }
                    }
                }
                Reply::Json(reply)
            })
        }
        Op::Restore { path, id } => post(path, "trash/restore", serde_json::json!({"id": id})),
        Op::Purge { path, id } => post(path, "trash/purge", serde_json::json!({"id": id})),
        Op::Move { path, to } => post(
            path,
            "move",
            serde_json::json!({"path": route(path).1, "to": route(to).1}),
        ),
        Op::History(path) => {
            let (base, rest) = route(path);
            api.get_slow(&format!("{base}/history?path={}", query(rest)), 30)
                .map(Reply::Json)
        }
        Op::HistoryVersion { path, id }
        | Op::ReadBaseline {
            path,
            baseline: page::ReadBaseline { id, .. },
        } => {
            let (base, rest) = route(path);
            api.get_slow(
                &format!(
                    "{base}/history/version?path={}&id={}",
                    query(rest),
                    query(id)
                ),
                30,
            )
            .map(Reply::Json)
        }
        Op::VersionBack { path, id, undo } => {
            let (base, rest) = route(path);
            let mut body = serde_json::json!({"path": rest, "id": id, "undo": undo});
            // The entry knows who is asking; this server takes the name beside the caret.
            if base == "/space" {
                body["name"] = caret_name().into();
            }
            post(path, "history/restore", body)
        }
        Op::CompactMemory { path, bot, base } => {
            let hash = ring::digest::digest(&ring::digest::SHA256, base.as_bytes());
            let response = api.post_slow(
                &format!("/bots/{}/memory/compact", query(bot)),
                serde_json::json!({"shared": path == "shared", "base_sha256": hash.as_ref()}),
                90,
            )?;
            Ok(Reply::Json(response))
        }
        Op::Rewrite {
            request_id,
            bot,
            text,
            ask,
            ..
        } => {
            let reply = api.post_slow(
                "/space/rewrite",
                serde_json::json!({"request_id": request_id, "bot": bot, "text": text, "ask": ask}),
                90,
            )?;
            if reply["request_id"].as_str() != Some(request_id.as_str()) {
                return Err(tr("回复引用信息无效。"));
            }
            Ok(Reply::Json(reply))
        }
        Op::List(path) => {
            let (base, rest) = route(path);
            api.get_slow(&format!("{base}?path={}", query(rest)), 30)
                .map(Reply::Json)
        }
        Op::New { folder, kind, name } => post(
            folder,
            "new",
            serde_json::json!({"folder": route(folder).1, "kind": kind, "name": name}),
        ),
        Op::Notes(folder) => notes_in(
            folder,
            |url| api.get_slow(url, 30),
            |url, body| api.post(url, body),
        ),
        Op::Upload {
            folder, name, file, ..
        } => {
            let bytes = std::fs::read(file).map_err(|_| crate::attachments::file_error())?;
            upload(folder, name, bytes)
        }
        Op::Paste { folder, name, bytes, .. } => upload(folder, name, bytes.clone()),
        Op::Save { name, text } => upload("mine", name, text.clone().into_bytes()),
        Op::Keep { url, name } => {
            let bytes = api.bytes_limited(url, UPLOAD_LIMIT as usize)?;
            upload("mine", name, bytes)
        }
        Op::Comments(path) => {
            let (base, rest) = route(path);
            api.get_slow(&format!("{base}/comments?path={}", query(rest)), 30)
                .map(Reply::Json)
        }
        Op::Comment {
            path, text, quote, ..
        } => {
            let (base, rest) = route(path);
            let mut body = serde_json::json!({"path": rest, "text": text, "quote": quote});
            // The entry knows who is asking; this server takes the name beside the caret.
            if base == "/space" {
                body["name"] = caret_name().into();
            }
            post(path, "comments", body)
        }
        Op::Settle { path, id, done } => post(
            path,
            "comments/settle",
            serde_json::json!({"path": route(path).1, "id": id, "done": done}),
        ),
        Op::Tell { bot, text } => api
            .post(
                &format!("/bots/{}/messages", query(bot)),
                serde_json::json!({"content": text, "request_id": genmubot_client_core::Api::request_id()}),
            )
            .map(Reply::Json),
        Op::Watch { bot, body } => api
            .post(&format!("/bots/{}/routines", query(bot)), body.clone())
            .map(Reply::Json),
        Op::Import { folder, name, file } => {
            let bytes = std::fs::read(file).map_err(|_| crate::attachments::file_error())?;
            let words = String::from_utf8(bytes).map_err(|_| tr("只能导入 UTF-8 编码的 CSV"))?;
            let made = genmubot_client_core::collab::table::to_text(
                &genmubot_client_core::collab::table::from_csv(&words)?,
            );
            // What the server opens for editing (space::TABLE_LIMIT).
            if made.len() > 8 * 1024 * 1024 {
                return Err(tr("表格太大，最多 8 MB"));
            }
            let stem = name
                .rsplit_once('.')
                .map_or(name.as_str(), |(stem, _)| stem);
            let (base, rest) = route(folder);
            api.upload(
                &format!(
                    "{base}/upload?folder={}&name={}",
                    query(rest),
                    query(&format!("{stem}.table"))
                ),
                made.into_bytes(),
            )
            .map(|item| answered(base, item))
        }
        Op::Rename { path, name } => post(
            path,
            "rename",
            serde_json::json!({"path": route(path).1, "name": name}),
        ),
        Op::Delete(path) => post(path, "delete", serde_json::json!({"path": route(path).1})),
        Op::Sheet { url, name, .. } => {
            let bytes = api.bytes_limited(url, UPLOAD_LIMIT as usize)?;
            genmubot_client_core::collab::sheet::read(name, &bytes)
                .map(|book| {
                    let hash = ring::digest::digest(&ring::digest::SHA256, &bytes);
                    let hash = hash.as_ref().iter().map(|byte| format!("{byte:02x}"));
                    Reply::Sheet(Box::new(book), hash.collect())
                })
        }
        Op::SheetSave { path, edits, base: on, undo } => {
            let (base, rest) = route(path);
            let mut body = serde_json::json!({"path": rest, "edits": edits});
            // The entry knows who is asking; this server takes the name beside the caret.
            if base == "/space" {
                body["name"] = caret_name().into();
            }
            // Beside the body: a server from before this refuses a body with more in it.
            let mut url = format!("{base}/sheet");
            for (name, value) in [("base", on), ("undo", undo)] {
                if let Some(value) = value {
                    let mark = if url.contains('?') { '&' } else { '?' };
                    url += &format!("{mark}{name}={}", query(value));
                }
            }
            match api.post_slow_coded(&url, body, 15) {
                Ok(item) => Ok(answered(base, item)),
                Err(refusal) if refusal.status == 409 => Ok(Reply::Changed(refusal.said)),
                Err(refusal) => Err(refusal.said),
            }
        }
        Op::Image(path) | Op::ToChat { path, folder: false, .. } => api
            .bytes_limited(&file_route(path), UPLOAD_LIMIT as usize)
            .map(Reply::Bytes),
        Op::ToChat { path, name, folder: true, .. } => pack(
            path,
            name.strip_suffix(".zip").unwrap_or(name),
            |folder| {
                let (base, rest) = route(folder);
                api.get_slow(&format!("{base}?path={}", query(rest)), 30)
            },
            |file, room| api.bytes_limited(&file_route(file), room),
        )
        .map(Reply::Bytes),
    }
}

/// Everything under `folder`, read file by file, as one zip whose top folder is `root`; past
/// the attachment limit it stops.
fn pack(
    folder: &str,
    root: &str,
    list: impl Fn(&str) -> Result<Value, String>,
    read: impl Fn(&str, usize) -> Result<Vec<u8>, String>,
) -> Result<Vec<u8>, String> {
    let too_big = || tr("文件太大，单个不能超过 25 MB。");
    let mut files = Vec::new();
    let mut size = 0;
    let mut folders = vec![folder.to_owned()];
    while let Some(at) = folders.pop() {
        let listing = list(&at)?;
        for item in listing.list("items") {
            let Some(inner) = item["path"].as_str() else {
                continue;
            };
            let path = match route(&at).0 {
                "/team/space" => format!("company/{inner}"),
                _ => inner.to_owned(),
            };
            if item["kind"] == "folder" {
                folders.push(path);
                continue;
            }
            let room = (UPLOAD_LIMIT as usize).saturating_sub(size);
            if item["size"].as_u64().unwrap_or(0) as usize > room {
                return Err(too_big());
            }
            let bytes = read(&path, room)?;
            size += bytes.len();
            let inside = path.strip_prefix(folder).unwrap_or(&path);
            files.push((format!("{root}{inside}"), bytes));
        }
    }
    if files.is_empty() {
        return Err(tr("空文件夹"));
    }
    zip(&files).ok_or_else(too_big)
}

/// Files kept as they are (no compression) in a zip, their names in UTF-8.
fn zip(files: &[(String, Vec<u8>)]) -> Option<Vec<u8>> {
    fn put(to: &mut Vec<u8>, fields: &[u32], wide: &[bool]) {
        for (field, wide) in fields.iter().zip(wide) {
            if *wide {
                to.extend_from_slice(&field.to_le_bytes());
            } else {
                to.extend_from_slice(&(*field as u16).to_le_bytes());
            }
        }
    }
    // Version 2.0, UTF-8 names, stored, 1980-01-01 00:00.
    const SAME: [u32; 5] = [20, 0x0800, 0, 0, 0x21];
    let (mut out, mut central) = (Vec::new(), Vec::new());
    for (name, bytes) in files {
        let (crc, length, offset) = (
            crc32fast::hash(bytes),
            u32::try_from(bytes.len()).ok()?,
            u32::try_from(out.len()).ok()?,
        );
        let named = u16::try_from(name.len()).ok()? as u32;
        put(&mut out, &[0x0403_4b50], &[true]);
        put(&mut out, &SAME, &[false; 5]);
        put(
            &mut out,
            &[crc, length, length, named, 0],
            &[true, true, true, false, false],
        );
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(bytes);
        put(&mut central, &[0x0201_4b50, 20], &[true, false]);
        put(&mut central, &SAME, &[false; 5]);
        put(
            &mut central,
            &[crc, length, length, named, 0, 0, 0, 0, 0, offset],
            &[
                true, true, true, false, false, false, false, false, true, true,
            ],
        );
        central.extend_from_slice(name.as_bytes());
    }
    let count = u16::try_from(files.len()).ok()? as u32;
    let at = u32::try_from(out.len()).ok()?;
    let length = central.len() as u32;
    out.append(&mut central);
    put(
        &mut out,
        &[0x0605_4b50, 0, 0, count, count, length, at, 0],
        &[true, false, false, false, false, true, true, false],
    );
    Some(out)
}

pub(crate) fn receive(s: &mut State, request: Request, reply: Result<Reply, String>) -> bool {
    if let Op::ToChat {
        name, scope, key, ..
    } = &request.op
    {
        // Whatever became of the space meanwhile, the place held in the draft is settled.
        let (name, scope, key) = (name.clone(), scope.clone(), key.clone());
        s.space.pending.retain(|pending| *pending != request);
        if s.space.session != Some(request.session) {
            s.release_attachment(&scope, &key);
            return true;
        }
        match reply {
            Ok(Reply::Bytes(bytes)) => s.upload_held(scope, key, name, bytes),
            Ok(_) => s.release_attachment(&scope, &key),
            Err(error) => {
                s.release_attachment(&scope, &key);
                s.error = Some(error);
            }
        }
        return true;
    }
    let space = &mut s.space;
    if space.session != Some(request.session)
        || space.generation != request.generation
        || (matches!(request.op, Op::Rewrite { .. } | Op::CompactMemory { .. })
            && s.backend_session != Some(request.session))
    {
        return false;
    }
    let Some(at) = space.pending.iter().position(|pending| *pending == request) else {
        // What `flush` sent, and the app runs on: its cells are not on screen yet.
        if let (Op::SheetSave { path, .. }, Ok(_)) = (&request.op, &reply)
            && let Some(doc) = space.sheets.get_mut(path)
        {
            doc.stale = true;
            return true;
        }
        return false;
    };
    space.pending.swap_remove(at);
    if let Some(name) = request.handoff {
        let receipt = match (&request.op, &reply) {
            (Op::Tell { bot, .. }, Ok(Reply::Json(v)))
                if v["message"]["bot_id"] == bot.as_str() =>
            {
                v["message"]["task_id"].as_str()
            }
            (Op::Watch { .. }, Ok(Reply::Json(v))) => v["id"].as_str(),
            _ => None,
        };
        if receipt.is_some_and(|id| !id.is_empty()) {
            space.handed = Some(name);
        } else {
            space.handed = None;
            space.error = Some(reply.err().unwrap_or_else(|| {
                tr("没收到结果，可能已经生效。先看看有没有变化，再决定要不要重试。")
            }));
        }
        return true;
    }
    let shown = space
        .shown
        .as_ref()
        .and_then(|item| item["path"].as_str())
        .map(str::to_owned);
    match (request.op, reply) {
        (Op::List(path), Ok(Reply::Json(mut value))) => {
            let company = route(&path).0 == "/team/space";
            let listing = match value["items"].as_array_mut() {
                Some(items) => {
                    let mut items = std::mem::take(items);
                    if company {
                        items.iter_mut().for_each(company_item);
                    }
                    Ok((items, value["writable"] == true))
                }
                None => Err(tr("读不到这个文件夹")),
            };
            if path == "company" && space.company != Some(true) {
                space.company = Some(listing.is_ok());
                if listing.is_ok() {
                    space.recent = None;
                }
            }
            if space.selecting && space.folder() == path {
                match &listing {
                    Ok((items, writable)) => {
                        let allowed: HashSet<_> =
                            selectable_paths(&path, items, *writable).collect();
                        space
                            .selected_paths
                            .retain(|p| allowed.contains(p.as_str()));
                        if space
                            .last_selected
                            .as_deref()
                            .is_some_and(|p| !allowed.contains(p))
                        {
                            space.last_selected = None;
                        }
                    }
                    Err(_) => {
                        space.selected_paths.clear();
                        space.last_selected = None;
                    }
                }
                let empty_selection = space.selected_paths.is_empty();
                if empty_selection {
                    space.batch_confirm_delete = false;
                }
                space.insert_listing(path.clone(), listing);
                if empty_selection && s.panel.as_deref() == Some(BATCH_MOVE) {
                    super::panels::close(s);
                }
                arrive(s, &path);
                return true;
            }
            space.insert_listing(path.clone(), listing);
            arrive(s, &path);
        }
        (Op::List(path), Err(error)) => {
            if path == "company" {
                space.company.get_or_insert(false);
            }
            let cleared_selection = space.selecting && space.folder() == path;
            if cleared_selection {
                space.selected_paths.clear();
                space.last_selected = None;
                space.batch_confirm_delete = false;
            }
            if space
                .going
                .as_deref()
                .is_some_and(|going| parent(going) == path)
            {
                space.going = None;
            }
            space.insert_listing(path, Err(error));
            if cleared_selection && s.panel.as_deref() == Some(BATCH_MOVE) {
                super::panels::close(s);
            }
        }
        (Op::Image(path), reply) => {
            let image = match (reply, &s.images) {
                (Ok(Reply::Bytes(bytes)), Some(cache)) => Ok(cache.load(bytes)),
                (Err(error), _) => Err(error),
                _ => Err(tr("打不开")),
            };
            // The image shown, or one a page's preview shows.
            if shown.as_deref() == Some(path.as_str()) {
                s.space.image = Some((path, image));
            } else {
                s.space.insert_picture(path, image);
            }
        }
        (Op::Save { .. }, Ok(Reply::Json(item))) => {
            space.remove_listing("mine");
            space.recent = None;
            if let Some(path) = item["path"].as_str() {
                go_to(s, path);
            }
        }
        (Op::Paste { folder, doc, .. }, Ok(Reply::Json(item))) => {
            if s.backend_session != Some(request.session) {
                return false;
            }
            space.remove_listing(&folder);
            space.recent = None;
            let file = item["path"].as_str();
            if !file.is_some_and(|file| page::insert_picture(s, &doc, file)) {
                s.space
                    .unlinked_images
                    .push(file.unwrap_or(&folder).to_owned());
            }
        }
        (Op::Comments(path), reply) => {
            let notes = &mut s.pages.entry(path).or_default().notes;
            notes.read_at = Some(std::time::Instant::now());
            match reply {
                Ok(Reply::Json(value)) => {
                    notes.people = value
                        .list("people")
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect();
                    notes.list = Some(items(Ok(Reply::Json(value)), "comments"));
                }
                other => notes.list = Some(items(other, "comments")),
            }
        }
        (
            Op::Comment {
                path,
                bots,
                text,
                quote,
            },
            Ok(Reply::Json(saved)),
        ) => {
            // Cleared only if it still says what went: what was typed meanwhile stays.
            if let Some(ed) = s.pages.get_mut(&path)
                && ed.notes.edit.text.trim() == text
                && ed.notes.quote.as_deref().unwrap_or_default() == quote
                && ed.notes.selected_bots(&path) == bots
            {
                ed.notes.edit = TextEdit::default();
                ed.notes.quote = None;
            }
            if page::notes::personal_page(&path)
                && let (Some(text), Some(quote)) = (saved["text"].as_str(), saved["quote"].as_str())
            {
                for bot in bots {
                    let text = page::notes::told(&path, quote, text);
                    if let Some(action) = s.space.queue(Op::Tell { bot, text }) {
                        s.dispatch(action);
                    }
                }
            }
            if let Some(action) = s.space.queue(Op::Comments(path)) {
                s.dispatch(action);
            }
        }
        (Op::Settle { path, .. }, Ok(_)) => {
            if let Some(action) = space.queue(Op::Comments(path)) {
                s.dispatch(action);
            }
        }
        (Op::New { folder, .. } | Op::Notes(folder), Ok(Reply::Json(item))) => {
            space.remove_listing(&folder);
            space.recent = None;
            if matches!(item["kind"].as_str(), Some("page" | "table")) {
                space.shown = Some(item);
                crate::view::popout::show(s, CARD);
            }
        }
        (Op::Keep { .. }, Ok(Reply::Json(item))) => {
            space.remove_listing("mine");
            space.recent = None;
            super::content::close(s);
            match (item["path"].as_str(), item["name"].as_str()) {
                (Some(path), Some(name)) if plain(name) => {
                    super::island_dock::show_space(s);
                    s.space.trail = trail_of(s, parent(path));
                    edit(s, path, name);
                }
                (Some(_), _) => {
                    super::island_dock::show_space(s);
                    go(s, &item);
                }
                _ => {}
            }
        }
        (Op::Keep { .. }, Err(error)) => {
            s.content_status = Some(genmubot_client_core::i18n::t_server(&error));
        }
        (Op::Upload { folder, cell, .. }, Ok(Reply::Json(item))) => {
            space.remove_listing(&folder);
            space.recent = None;
            if let Some(cell) = cell {
                grid::uploaded(s, cell, &item);
            }
        }
        (Op::Import { folder, .. }, Ok(Reply::Json(item))) => {
            space.remove_listing(&folder);
            space.recent = None;
            space.shown = Some(item);
            crate::view::popout::show(s, CARD);
        }
        (Op::Rename { path, .. }, Ok(Reply::Json(item))) => {
            space.remove_listing(parent(&path));
            space.recent = None;
            space.renaming = None;
            show_moved(s, &path, item);
        }
        (Op::Delete(path), Ok(_)) => {
            space.remove_listing(parent(&path));
            space.recent = None;
            space.deleting = None;
            if shown.as_deref() == Some(path.as_str()) {
                space.shown = None;
            }
            carry_drafts(s, &path, None);
        }
        (Op::Search { words, .. }, reply) => {
            if space.search.is_some() && space.asked.as_deref() == Some(words.as_str()) {
                space.found = Some((words, items(reply, "items")));
            }
        }
        (Op::Trash { .. }, reply) => space.trash = Some(items(reply, "items")),
        (Op::Recent { company }, reply) => {
            if company == (space.company == Some(true)) {
                space.recent = Some(items(reply, "items"));
            }
        }
        (Op::Batch { paths, to, .. }, Ok(Reply::Json(value))) => {
            let mut affected = HashSet::new();
            for path in &paths {
                affected.insert(parent(path).to_owned());
            }
            if let Some(dest) = &to {
                affected.insert(dest.clone());
            }
            for folder in affected {
                space.remove_listing(&folder);
            }
            let succeeded: Vec<String> = value
                .list("succeeded")
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            for path in &succeeded {
                space.remove_listings_under(path);
            }
            space.recent = None;
            space.exit_selection();
            if let Some(failed) = value["failed"].as_array().filter(|f| !f.is_empty()) {
                let details: Vec<String> = failed
                    .iter()
                    .take(3)
                    .map(|entry| {
                        let p = entry["path"].as_str().unwrap_or_default();
                        let name = p.rsplit('/').next().unwrap_or(p);
                        let err = entry["error"].as_str().unwrap_or_default();
                        if err.is_empty() {
                            name.to_owned()
                        } else {
                            format!("{name}: {}", genmubot_client_core::i18n::t_server(err))
                        }
                    })
                    .collect();
                let mut msg = genmubot_client_core::i18n::t(
                    "有 {0} 项操作失败：{1}",
                    &[&failed.len().to_string(), &details.join("；")],
                );
                if failed.len() > 3 {
                    msg.push('…');
                }
                space.error = Some(msg);
            }
            // Where each went: under another name when the folder had one like it.
            let moved_to = |i: usize| {
                let dest = to.as_deref()?;
                // Known limit: an older server does not say, and may have given another name.
                Some(value["moved"][i]["path"].as_str().map_or_else(
                    || {
                        let name = succeeded[i].rsplit('/').next().unwrap_or_default();
                        format!("{dest}/{name}")
                    },
                    str::to_owned,
                ))
            };
            for (i, path) in succeeded.iter().enumerate() {
                carry_drafts(s, path, moved_to(i).as_deref());
            }
            if let Some(shown_path) = shown.as_deref()
                && let Some(i) = succeeded
                    .iter()
                    .position(|p| path_at_or_under(shown_path, p))
            {
                match (moved_to(i), s.space.shown.clone()) {
                    (Some(to), Some(mut item)) => {
                        let now = format!("{to}{}", &shown_path[succeeded[i].len()..]);
                        item["path"] = now.clone().into();
                        let mut file = &mut item;
                        if file["kind"] == "history" {
                            s.space.versions = None;
                            s.space.version = None;
                            file = &mut file["of"];
                        }
                        if file.is_object() {
                            file["name"] = now.rsplit('/').next().into();
                            file["path"] = now.into();
                        }
                        show_moved(s, shown_path, item);
                    }
                    _ => s.space.shown = None,
                }
            }
        }
        (Op::Sheet { key, url, .. }, reply) => sheet::loaded(space, &key, &url, reply),
        (Op::SheetSave { path, .. }, reply) => {
            if reply.is_ok() {
                space.recent = None;
            }
            sheet::saved(s, &path, reply);
        }
        // Only for the history still open: one left before it answered is asked again.
        (Op::History(path), reply) => {
            if space.history_of(&path) {
                space.versions = Some(items(reply, "versions"));
            }
        }
        (Op::HistoryVersion { path, id }, reply) => {
            if space.history_of(&path) && space.looked.as_ref() == Some(&id) {
                space.owners = match &reply {
                    Ok(Reply::Json(value)) => value
                        .list("owners")
                        .iter()
                        .map(|who| who.as_str().unwrap_or_default().to_owned())
                        .collect(),
                    _ => Vec::new(),
                };
                space.version = Some((id, said(reply)));
            }
        }
        (Op::ReadBaseline { path, baseline }, reply) => {
            if s.backend_session != Some(request.session) || shown_document(s) != Some(&path) {
                return false;
            }
            let (Some(link), Some(editor)) = (s.documents.get(&path), s.pages.get_mut(&path))
            else {
                return false;
            };
            let shared = link.shared.lock().unwrap();
            let current = shared.replica.as_ref().and_then(page::ReadBaseline::of);
            if shared.gone || shared.path != path || current.as_ref() != Some(&baseline) {
                return false;
            }
            editor.earlier = Some((baseline, said(reply)));
        }
        (Op::CompactMemory { path, base, .. }, reply) => {
            let changed = reply.and_then(|reply| match reply {
                Reply::Json(v) if v["ok"] == true && v["changed"].is_boolean() => {
                    Ok(v["changed"] == true)
                }
                _ => Err(tr("未能整理记忆，请重试")),
            });
            page::compaction_answered(s, &path, base, changed);
        }
        (
            Op::Rewrite {
                path, request_id, ..
            },
            reply,
        ) => {
            if let Some(card) = s.pages.get_mut(&path).and_then(|ed| ed.ask.as_mut())
                && card.request_id.as_ref() == Some(&request_id)
            {
                card.said = Some(said(reply));
            }
        }
        (Op::Restore { .. } | Op::Purge { .. }, Ok(_)) => {
            space.deleting = None;
            space.trash = None;
            space.recent = None;
            // Back in a folder this pane may have read.
            space.clear_listings();
        }
        (Op::Move { path, to }, Ok(Reply::Json(item))) => {
            space.remove_listing(parent(&path));
            space.remove_listing(&to);
            space.recent = None;
            space.moving = None;
            show_moved(s, &path, item);
        }
        // Back to the page, if its history is still what shows.
        (Op::VersionBack { path, .. }, Ok(_)) if space.history_of(&path) => {
            space.version = None;
            space.versions = None;
            space.recent = None;
            // A spreadsheet file is read again as it is now.
            space.sheets.remove(&path);
            space.shown = space.shown.take().and_then(|item| item.get("of").cloned());
        }
        (_, Err(error)) => {
            space.deleting = None;
            space.batch_confirm_delete = false;
            space.error = Some(error);
            if s.panel.as_deref() == Some(BATCH_MOVE) {
                super::panels::close(s);
            }
        }
        _ => {}
    }
    true
}

/// A comment being written on a page and cells not saved yet go with their file: to where it was
/// moved, or away with it. A new file by its old name is another one.
fn carry_drafts(s: &mut State, from: &str, to: Option<&str>) {
    sheet::renamed(&mut s.space, from, to);
    let pages = s.pages.keys().filter(|path| path_at_or_under(path, from));
    for path in pages.cloned().collect::<Vec<_>>() {
        // [`follow`] takes an open one along.
        let open = s.documents.contains_key(&path) && !s.space.leaving.contains(&path);
        if to.is_some() && open {
            continue;
        }
        if let (Some(page), Some(to)) = (s.pages.remove(&path), to) {
            s.pages.insert(format!("{to}{}", &path[from.len()..]), page);
        }
    }
}

/// Apply the receipt only to the item that was moved. Its live notice may arrive next frame.
fn show_moved(s: &mut State, from: &str, item: Value) {
    carry_drafts(s, from, item["path"].as_str());
    if s.space
        .shown
        .as_ref()
        .is_none_or(|shown| shown["path"] != from)
    {
        return;
    }
    s.space.move_ack = match (
        s.space.live.as_deref(),
        s.documents.get(from),
        item["path"].as_str(),
    ) {
        (Some(live), Some(link), Some(to)) if live == from && from != to => {
            Some((to.to_owned(), Arc::clone(link)))
        }
        _ => None,
    };
    s.space.shown = Some(item);
}

/// A reply's `text`.
fn said(reply: Result<Reply, String>) -> Result<String, String> {
    match reply {
        Ok(Reply::Json(value)) => value["text"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| tr("打不开")),
        Ok(_) => Err(tr("打不开")),
        Err(error) => Err(error),
    }
}

/// An open page or table: `None` until the server let it in.
pub(crate) fn document<'a>(s: &'a State, path: &str) -> Option<&'a Arc<Link>> {
    s.documents.get(path)
}

/// Opens `path` for editing, with everyone else who has it open. It stays open until [`close`];
/// when its session ends it is opened again in the next one, with what it had not sent.
pub(crate) fn open(s: &mut State, path: &str) {
    if document(s, path).is_some_and(|link| link.is_current() && !link.closed())
        || !s.opening.insert(path.to_owned())
    {
        return;
    }
    s.dispatch(Action::OpenDocument(path.to_owned()));
}

/// Closing it takes this caret away for everyone else. One with words still to send, or whose
/// session ended, stays until they are ([`close_leaving`]).
pub(crate) fn close(s: &mut State, path: &str) {
    let mut stays = true;
    // One on its way to take over the words of the one here closes when it has them.
    if !s.opening.contains(path) || document(s, path).is_none() {
        s.opening.remove(path);
        page::keep(s, path);
        let Some(link) = document(s, path) else {
            return;
        };
        link.close();
        stays = link.unsent() || !link.is_current();
    }
    if stays {
        s.space.leaving.insert(path.to_owned());
    } else {
        s.documents.remove(path);
    }
}

/// What was closed with words still to send goes once they are sent. When its session ended it is
/// opened once more in the next one, which sends them; those that cannot be sent wait for the
/// person to look at them ([`notices`]).
fn close_leaving(s: &mut State) {
    for mut path in std::mem::take(&mut s.space.leaving) {
        // Shown again meanwhile.
        if s.space.live.as_ref() == Some(&path) || s.grid.linked.contains(&path) {
            continue;
        }
        let Some(link) = s.documents.get(&path).cloned() else {
            continue;
        };
        // Another page may take its old name.
        let now = link.shared.lock().unwrap().path.clone();
        if now != path && !s.documents.contains_key(&now) && !s.opening.contains(&path) {
            s.documents.remove(&path);
            s.documents.insert(now.clone(), link.clone());
            path = now;
        }
        if link.is_current() {
            close(s, &path);
        } else {
            if s.ready && s.backend_session.is_some() {
                open(s, &path);
            }
            s.space.leaving.insert(path);
        }
    }
}

/// The closed page, table or spreadsheet at `path`, with what was typed in it and could not be
/// sent.
fn show_unsent(s: &mut State, path: &str) {
    let name = path.rsplit('/').next().unwrap_or(path);
    let kind = if s.space.sheets.contains_key(path) {
        "file"
    } else if plain(path) {
        edit(s, path, name);
        return;
    } else if path.ends_with(".table") {
        "table"
    } else {
        "page"
    };
    press(
        s,
        &serde_json::json!({"path": path, "name": name, "kind": kind}),
    );
}

/// Every frame: reads what the pane shows, keeps the shown page or table open with the
/// server, and drains news flags from open live documents (which wake the UI via
/// `Event::DocumentChanged` instead of polling on a timer).
pub(crate) fn poll(s: &mut State, tx: &mut Tx) -> bool {
    keep_live(s);
    sheet::keep(s);
    let changed = read(s, tx);
    grid::keep_links(s);
    close_leaving(s);
    if s.documents.is_empty() {
        return changed;
    }
    // Asks every link, so none keeps its news for a later frame.
    s.documents.values().filter(|link| link.news()).count() > 0 || changed
}

pub(crate) fn shown(s: &State) -> bool {
    super::island_dock::is_shown(s, BOOKMARK)
}

fn read(s: &mut State, tx: &mut Tx) -> bool {
    // A scene has no backend: its listings are filled in already.
    if s.fixture {
        return false;
    }
    let session = s.backend_session.filter(|_| s.ready);
    let changed = s.space.session != session;
    if changed {
        // Its menu closes too: left open with nothing drawn, it would hold the window's shortcuts.
        leave_selection(s);
        s.space.begin(session);
        for editor in s.pages.values_mut() {
            // Asked with no answer to come: it can be asked again.
            if let Some(ask) = &mut editor.ask
                && ask.said.is_none()
            {
                ask.request_id = None;
            }
            editor.restoring = None;
            editor.compact_base = None;
        }
    }
    // The card is a window of its own: it stays, and reads on, with the pane out of sight.
    let (pane, card) = (shown(s), card_open(s));
    if !pane {
        leave_selection(s);
        if !card {
            s.space.clear_pictures();
        }
    }
    if session.is_none() || !(pane || card) {
        return changed;
    }
    let mut wanted = Vec::new();
    if pane {
        let folder = s.space.folder().to_owned();
        let arrived = s.space.seen.as_ref() != Some(&folder);
        if arrived || !s.space.listings.contains_key(&folder) {
            if arrived {
                leave_selection(s);
            }
            if folder.is_empty() {
                s.space.forget_no_company();
            }
            s.space.seen = Some(folder.clone());
            wanted.push(Op::List(folder.clone()));
        }
        if folder.is_empty() && s.team().is_some() && s.space.company.is_none() {
            wanted.push(Op::List("company".into()));
        }
    }
    match s
        .space
        .shown
        .as_ref()
        .map(|item| (&item["kind"], &item["path"]))
    {
        Some((kind, _)) if kind == "trash" && s.space.trash.is_none() => {
            wanted.push(Op::Trash {
                company: s.space.company == Some(true),
            });
        }
        Some((kind, _)) if kind == "recent" && s.space.recent.is_none() => {
            wanted.push(Op::Recent {
                company: s.space.company == Some(true),
            });
        }
        Some((kind, Value::String(path))) if kind == "history" && s.space.versions.is_none() => {
            wanted.push(Op::History(path.clone()));
        }
        _ => {}
    }
    if let Some(item) = &s.space.shown
        && item["kind"] == "image"
        && let Some(path) = item["path"].as_str()
        && s.space.image.as_ref().is_none_or(|(at, _)| at != path)
    {
        wanted.push(Op::Image(path.to_owned()));
    }
    if let Some(item) = &s.space.shown
        && item["kind"] == "page"
        && let Some(path) = item["path"].as_str()
    {
        // Once open: a page's field and its comments go when it closes (`page::poll`).
        let stale = |ed: &page::Editor| {
            ed.notes.list.is_none()
                || (ed.notes.open
                    && ed
                        .notes
                        .read_at
                        .is_none_or(|at| at.elapsed() >= page::notes::REREAD))
        };
        if s.documents.contains_key(path) {
            if s.pages.get(path).is_none_or(stale) {
                wanted.push(Op::Comments(path.to_owned()));
            } else if let Some(ed) = s.pages.get(path)
                && ed.notes.open
                && let Some(at) = ed.notes.read_at
            {
                tx.wake_after(page::notes::REREAD.saturating_sub(at.elapsed()));
            }
        }
        let pictures = page::pictures_shown(s, path);
        s.space.set_active_pictures(&pictures);
        let new = pictures
            .into_iter()
            .filter(|p| !s.space.pictures.contains_key(p));
        wanted.extend(new.map(Op::Image));
    } else if !s.space.active_pictures.is_empty() {
        s.space.set_active_pictures(&[]);
    }
    for op in wanted {
        if let Some(action) = s.space.queue(op) {
            s.dispatch(action);
        }
    }
    changed
}

fn shown_document(s: &State) -> Option<&str> {
    s.space
        .shown
        .as_ref()
        .filter(|item| matches!(item["kind"].as_str(), Some("page" | "table" | "text")))
        .and_then(|item| item["path"].as_str())
        .filter(|_| card_open(s))
}

/// The shown page or table stays open with the server while its card is up, a lost connection
/// included: the link sends what is typed meanwhile. Closing the card closes it.
fn keep_live(s: &mut State) {
    let want = shown_document(s).map(str::to_owned);
    if want.is_some() && follow(s) {
        return;
    }
    s.space.move_ack = None;
    if s.space.live != want {
        if let Some(old) = s.space.live.take() {
            grid::leave(s, &old);
            close(s, &old);
        }
        s.space.live = want.clone();
    }
    if let Some(path) = want
        && s.ready
        && s.backend_session.is_some()
    {
        open(s, &path);
    }
}

/// What was typed here and is not known to be on the server, for [`restore`] when the app starts
/// again: a word still being composed as it stands, a comment not sent too. `None` when there is
/// nothing.
pub(crate) fn unsent(s: &State) -> Option<Value> {
    let mut all = serde_json::Map::new();
    let mut keep = |part: &str, path: &str, kept: Option<Value>| {
        if let Some(kept) = kept {
            all.entry(part).or_insert_with(|| serde_json::json!({}))[path] = kept;
        }
    };
    for (path, link) in &s.documents {
        let typed = s.pages.get(path).and_then(page::typed);
        let typed = typed.as_ref().map(|(base, now)| (*base, now.as_str()));
        keep("live", path, link.keep(typed));
    }
    for (path, doc) in &s.space.sheets {
        keep("sheets", path, sheet::kept(doc));
    }
    for (path, ed) in &s.pages {
        keep("notes", path, ed.notes.kept());
    }
    (!all.is_empty()).then_some(Value::Object(all))
}

/// Changes with what [`unsent`] says; 0 when it says nothing.
pub(crate) fn unsent_mark(s: &State) -> u64 {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
    let links = s
        .documents
        .iter()
        .map(|(at, link)| (at, link.unsent_mark()));
    let sheets = s
        .space
        .sheets
        .iter()
        .map(|(at, doc)| (at, sheet::unsent_mark(doc)));
    let hasher = BuildHasherDefault::<DefaultHasher>::default();
    let fields = s.pages.iter().map(|(at, ed)| {
        let words = (&ed.notes.edit.text, ed.block.preedit());
        let none = words.0.is_empty() && words.1.is_none();
        (at, if none { 0 } else { hasher.hash_one(words) })
    });
    let marks = links
        .chain(sheets)
        .chain(fields)
        .filter(|(_, mark)| *mark != 0);
    marks.fold(0, |all, of| all ^ hasher.hash_one(of))
}

/// Takes up what [`unsent`] kept when the app quit: pages and tables are opened once more, which
/// sends it, cells are saved as after a lost connection, and a comment waits in its page.
pub(crate) fn restore(s: &mut State, kept: &Value) {
    let part = |name: &str| kept[name].as_object().into_iter().flatten();
    for (path, kept) in part("live") {
        if let Ok(link) = Link::restored(path, kept) {
            s.documents.insert(path.clone(), Arc::new(link));
            s.space.leaving.insert(path.clone());
        }
    }
    for (path, kept) in part("sheets") {
        let doc = sheet::restored(path, kept);
        s.space.sheets.extend(doc.map(|doc| (path.clone(), doc)));
    }
    for (path, kept) in part("notes") {
        s.pages.entry(path.clone()).or_default().notes = page::notes::Notes::restored(kept);
    }
}

/// Sends the cells `op` holds as the app quits. Those that are in the file then need not be kept
/// for the next start: they leave `unsent`, as [`unsent`] made it.
pub(crate) fn save_at_quit(api: &genmubot_client_core::Api, op: &Op, unsent: Option<&mut Value>) {
    let saved = matches!(run(api, op), Ok(Reply::Json(_)));
    if let Op::SheetSave { path, edits, .. } = op
        && saved
        && let Some(sheets) = unsent.and_then(|unsent| unsent.get_mut("sheets"))
        && let Some(Value::Array(cells)) = sheets.get_mut(path).and_then(|doc| doc.get_mut("cells"))
    {
        let edits: Vec<Value> = edits.iter().map(|edit| serde_json::json!(edit)).collect();
        cells.retain(|cell| !edits.contains(cell));
    }
}

/// The app closes or goes to the background: a cell still being typed into is written as well.
/// Returns the saves that takes in a spreadsheet, for the caller to send.
pub(crate) fn flush(s: &State) -> Vec<Request> {
    if let Some(path) = &s.space.live {
        grid::keep(s, path);
    }
    let Some(session) = s.space.session else {
        return Vec::new();
    };
    s.space
        .sheets
        .iter()
        .flat_map(|(path, doc)| sheet::unsaved(path, doc))
        .map(|op| Request {
            session,
            generation: s.space.generation,
            op,
            handoff: None,
        })
        .collect()
}

/// Keep the existing link when it confirms the displayed move, or while its receipt awaits that notice.
fn follow(s: &mut State) -> bool {
    let Some(old) = s.space.live.as_ref() else {
        return false;
    };
    let Some(item) = s.space.shown.as_mut() else {
        return false;
    };
    let Some(link) = s.documents.get(old) else {
        return false;
    };
    let Some(shown) = item["path"].as_str() else {
        return false;
    };
    // Navigation may already have opened a different replica at the destination.
    if shown != old && s.documents.contains_key(shown) {
        return false;
    }
    let ack = s.space.move_ack.as_ref().filter(|(to, _)| to == shown);
    if ack.is_some_and(|(_, original)| !Arc::ptr_eq(original, link)) {
        return false;
    }
    let shared = link.shared.lock().unwrap();
    if shared.gone || shared.path.is_empty() {
        return false;
    }
    if shared.path == *old {
        return shared.replica.is_some() && ack.is_some();
    }
    if shown != old && shown != shared.path {
        return false;
    }
    let now = shared.path.clone();
    drop(shared);
    if let Some(link) = s.documents.remove(old) {
        s.documents.insert(now.clone(), link);
    }
    if let Some(page) = s.pages.remove(old) {
        s.pages.insert(now.clone(), page);
    }
    item["name"] = now.rsplit('/').next().unwrap_or_default().into();
    item["path"] = now.clone().into();
    s.space.live = Some(now);
    s.space.move_ack = None;
    true
}

/// The name beside this device's caret.
pub(crate) fn caret_name() -> String {
    if cfg!(target_os = "ios") {
        "iPhone".into()
    } else if cfg!(target_os = "android") {
        "Android".into()
    } else {
        crate::theme::tr("电脑")
    }
}

/// Opens the pane on a persona, a memory or the shared memory, from where they used to be edited.
pub(crate) fn reveal(s: &mut State, path: &str) {
    let trail = trail_of(s, parent(path));
    let name = match path.rsplit('/').next() {
        Some("persona") => "人格",
        Some("memory") => "记忆",
        _ => "共享记忆",
    };
    super::panels::close(s);
    s.space.close_menus();
    s.space.exit_selection();
    s.space.error = None;
    s.space.trail = trail;
    s.space.shown =
        Some(serde_json::json!({"path": path, "name": name, "kind": "page", "fixed": true}));
    super::island_dock::show_space(s);
    crate::view::popout::show(s, CARD);
}

pub(crate) fn save(s: &mut State, text: &str) {
    let first = text
        .lines()
        .map(|line| line.trim_start_matches('#').trim())
        .find(|line| !line.is_empty());
    let name: String = first
        .unwrap_or_default()
        .chars()
        .filter(|c| !matches!(c, '/' | '\\' | ':') && !c.is_control())
        .take(40)
        .collect();
    let name = name
        .trim_start_matches(|c: char| c == '.' || c.is_whitespace())
        .trim();
    let name = if name.is_empty() {
        tr("未命名")
    } else {
        name.to_owned()
    };
    if let Some(action) = s.space.queue(Op::Save {
        name: format!("{name}.md"),
        text: text.to_owned(),
    }) {
        s.dispatch(action);
    }
}

pub(crate) fn outputs(path: &str) -> bool {
    let mut parts = path.split('/');
    parts.next() == Some("bots") && parts.nth(1) == Some("outputs")
}

pub(super) fn valid_link_path(path: &str) -> Option<String> {
    let path = path.trim_matches('/');
    let parts: Vec<&str> = path.split('/').collect();
    if parts.is_empty() || !(matches!(parts[0], "mine" | "company" | "files") || outputs(path)) {
        return None;
    }
    if parts.iter().any(|part| {
        part.is_empty()
            || part.starts_with('.')
            || part
                .chars()
                .any(|c| matches!(c, '\\' | ':' | '\0') || c.is_control())
    }) {
        return None;
    }
    Some(path.to_owned())
}

/// A `genmubot-space:` link a Bot cited: the pane on that folder, or that file open in it.
pub(crate) fn go_to(s: &mut State, path: &str) {
    let Some(path) = valid_link_path(path) else {
        return;
    };
    super::panels::close(s);
    s.space.close_menus();
    s.space.exit_selection();
    s.space.error = None;
    s.space.shown = None;
    s.space.search = None;
    s.space.found = None;
    s.space.asked = None;
    s.space.image = None;
    s.space.version = None;
    s.space.versions = None;
    s.space.looked = None;
    s.space.owners.clear();
    s.space.moving = None;
    s.space.going = None;
    super::island_dock::show_space(s);
    let folder = parent(&path).to_owned();
    if folder.is_empty() {
        // Top-level roots ("mine" / "company" / "files") are always folders.
        s.space.trail = trail_of(s, &path);
        s.space.remove_listing(&path);
        return;
    }
    // What it is, the folder it is in says once read again (`arrive`).
    s.space.trail = trail_of(s, &folder);
    s.space.remove_listing(&folder);
    s.space.going = Some(path);
}

/// The item `go_to` set out for, once its folder's listing is in: a folder entered, a file shown.
fn arrive(s: &mut State, folder: &str) {
    let Some(path) = s.space.going.take_if(|path| parent(path) == folder) else {
        return;
    };
    let found = match s.space.listings.get(folder) {
        Some(Ok((items, _))) => items
            .iter()
            .find(|item| item["path"] == path.as_str())
            .cloned(),
        _ => None,
    };
    if let Some(item) = found {
        press(s, &item);
    }
}

/// The folders from the top down to `folder`, each with the name it is shown by.
pub(crate) fn trail_of(s: &State, folder: &str) -> Vec<(String, String)> {
    let mut trail: Vec<(String, String)> = Vec::new();
    for part in folder.split('/').filter(|part| !part.is_empty()) {
        let at = match trail.last() {
            Some((above, _)) => format!("{above}/{part}"),
            None => part.to_owned(),
        };
        let name = match at.as_str() {
            "mine" => tr("我的资料"),
            "bots" => tr("Bot"),
            "files" => tr("公司资料"),
            "company" => tr("公司空间"),
            _ if parent(&at) == "bots" => s
                .bots
                .iter()
                .find(|item| item["id"] == part)
                .and_then(|item| item["name"].as_str())
                .unwrap_or(part)
                .to_owned(),
            _ if part == "skills" && parent(parent(&at)) == "bots" => tr("技能"),
            _ if part == "outputs" && parent(parent(&at)) == "bots" => tr("成果物"),
            _ => part.to_owned(),
        };
        trail.push((at, name));
    }
    trail
}

/// Where something is, for a search result or the trash: its folders by name.
fn place_name(s: &State, path: &str) -> String {
    let trail = trail_of(s, parent(path));
    if trail.is_empty() {
        return tr("资料空间");
    }
    trail
        .into_iter()
        .map(|(_, name)| name)
        .collect::<Vec<_>>()
        .join(" › ")
}

pub(crate) fn title(item: &Value) -> String {
    // A file's history names the file after the word, so a long name is what gets cut.
    if item["kind"] == "history" && item["of"].is_object() {
        return format!("{}\u{2003}{}", tr("历史"), title(&item["of"]));
    }
    let name = item["name"].as_str().unwrap_or_default();
    if item["fixed"] == true {
        tr(name)
    } else {
        name.to_owned()
    }
}

/// An item's mark: a sheet in its format's colour, a folder, the bin (`marks`).
fn mark(item: &Value) -> marks::Mark {
    marks::mark(
        item["kind"].as_str().unwrap_or_default(),
        item["name"].as_str().unwrap_or_default(),
    )
}

fn press(s: &mut State, item: &Value) {
    let (Some(path), Some(kind)) = (item["path"].as_str(), item["kind"].as_str()) else {
        return;
    };
    s.space.close_menus();
    s.space.error = None;
    let mut normalized = item.clone();
    let kind = if kind == "sheet" && path.ends_with(".table") {
        normalized["kind"] = "table".into();
        "table"
    } else {
        kind
    };
    match kind {
        "folder" => {
            leave_selection(s);
            s.space.trail.push((path.to_owned(), title(&normalized)));
        }
        "page" | "table" | "image" => s.space.shown = Some(normalized),
        _ if sheet::is_sheet(&normalized) => s.space.shown = Some(normalized),
        "trash" => {
            leave_selection(s);
            s.space.trash = None;
            s.space.shown = Some(normalized);
        }
        "recent" => open_recent(s),
        // The phone has no web view to read it in first.
        _ if cfg!(any(target_os = "ios", target_os = "android")) && plain(path) => {
            normalized["kind"] = "text".into();
            s.space.shown = Some(normalized);
        }
        // The phone has no web view: the file's name and size instead.
        _ if cfg!(any(target_os = "ios", target_os = "android")) || s.fixture => {
            s.space.shown = Some(normalized)
        }
        _ => {
            super::content::open(
                s,
                crate::desktop::content::Request::SpaceFile {
                    path: path.to_owned(),
                    name: title(&normalized),
                },
            );
            return;
        }
    }
    if s.space.shown.as_ref().is_some_and(carded) {
        crate::view::popout::show(s, CARD);
    }
}

/// Whether a file is code, settings or data someone may type into.
fn plain(name: &str) -> bool {
    genmubot_client_core::collab::plain(name)
}

/// Whether the file read at `path` is one to edit here, in a folder that takes changes.
pub(crate) fn editable(s: &State, path: &str) -> bool {
    plain(path) && matches!(s.space.listings.get(parent(path)), Some(Ok((_, true))))
}

/// The file at `path` opened to type into, over its preview.
pub(crate) fn edit(s: &mut State, path: &str, name: &str) {
    s.space.close_menus();
    s.space.error = None;
    s.space.shown = Some(serde_json::json!({"path": path, "name": name, "kind": "text"}));
    crate::view::popout::show(s, CARD);
}

/// Whether a copy of a file this name has can be edited once it is in My files.
pub(crate) fn keeps(name: &str) -> bool {
    plain(name)
        || genmubot_client_core::collab::Kind::of(name).is_some()
        || genmubot_client_core::collab::sheet::kind_of(name).is_some()
}

/// Puts a copy of the file at `url` in My files and opens it to be edited.
pub(crate) fn keep_copy(s: &mut State, url: String, name: String) {
    s.content_status = None;
    if let Some(action) = s.space.queue(Op::Keep { url, name }) {
        s.dispatch(action);
    }
}

pub(crate) fn close_card(s: &mut State) {
    let shown = s.space.shown.as_ref();
    if let Some(path) = shown.and_then(|item| item["path"].as_str().map(str::to_owned)) {
        sheet::commit(s, &path);
    }
    s.space.close_menus();
    s.space.error = None;
    s.space.image = None;
    s.space.clear_pictures();
    s.space.versions = None;
    s.space.version = None;
    if s.space.shown.as_ref().is_some_and(carded) {
        s.space.shown = None;
    }
    s.panel = None;
}

/// A page picked outside the pane (Market › Skills): the pane on its folder, the page open.
/// Not `go_to`, which takes only what a Bot may cite.
pub(crate) fn show(s: &mut State, path: &str) {
    super::panels::close(s);
    s.space.close_menus();
    super::island_dock::show_space(s);
    let name = path.rsplit('/').next().unwrap_or(path);
    go(
        s,
        &serde_json::json!({"path": path, "name": name, "kind": "page"}),
    );
}

/// A search or recent result: the pane goes where it is and opens it.
pub(super) fn go(s: &mut State, item: &Value) {
    let path = item["path"].as_str().unwrap_or_default();
    leave_selection(s);
    s.space.trail = trail_of(s, parent(path));
    s.space.shown = None;
    s.space.search = None;
    s.space.found = None;
    s.space.asked = None;
    press(s, item);
}

fn back(s: &mut State) {
    s.space.close_menus();
    leave_selection(s);
    s.space.error = None;
    if s.space
        .shown
        .as_ref()
        .is_some_and(|item| item["kind"] == "access")
    {
        access::close(s);
        s.space.image = None;
        s.space.clear_pictures();
        return;
    }
    let Some(item) = s.space.shown.take() else {
        s.space.trail.pop();
        if s.space.trail.is_empty() {
            s.space.clear_pictures();
        }
        return;
    };
    s.space.image = None;
    s.space.clear_pictures();
    if item["kind"] == "history" {
        // A version looked at goes back to the list, the list to its document.
        if s.space.version.take().is_some() {
            s.space.shown = Some(item);
            return;
        }
        s.space.versions = None;
        s.space.shown = item.get("of").cloned();
    }
}

fn open_history(s: &mut State) {
    let Some(of) = s.space.shown.clone() else {
        return;
    };
    s.space.close_menus();
    s.space.looked = None;
    s.space.versions = None;
    s.space.version = None;
    s.space.shown = Some(
        serde_json::json!({"path": of["path"], "name": "历史", "kind": "history",
        "fixed": true, "of": of}),
    );
}

fn toggle_search(s: &mut State) {
    leave_selection(s);
    s.space.found = None;
    s.space.asked = None;
    s.space.search = match s.space.search.take() {
        Some(_) => None,
        None => {
            let mut edit = TextEdit::default();
            edit.focused = true;
            Some(edit)
        }
    };
}

fn open_recent(s: &mut State) {
    s.space.close_menus();
    leave_selection(s);
    s.space.error = None;
    s.space.search = None;
    s.space.found = None;
    s.space.asked = None;
    s.space.recent = None;
    s.space.shown = Some(serde_json::json!({
        "path": "recent",
        "name": "最近成果与修改",
        "kind": "recent",
        "fixed": true,
    }));
}

fn find(s: &mut State) {
    let Some(words) = s
        .space
        .search
        .as_ref()
        .map(|edit| edit.text.trim().to_owned())
        .filter(|words| !words.is_empty())
    else {
        return;
    };
    s.space.found = None;
    s.space.asked = Some(words.clone());
    let company = s.space.company == Some(true);
    if let Some(action) = s.space.queue(Op::Search { words, company }) {
        s.dispatch(action);
    }
}

fn toggle_add(s: &mut State) {
    if s.panel.as_deref() == Some(ADD) {
        super::panels::close(s);
    } else {
        s.space.close_menus();
        s.panel = Some(ADD.into());
        s.menu_at = None;
    }
}

fn toggle_batch_move(s: &mut State) {
    if s.panel.as_deref() == Some(BATCH_MOVE) {
        super::panels::close(s);
    } else {
        s.space.close_menus();
        s.space.batch_confirm_delete = false;
        s.panel = Some(BATCH_MOVE.into());
        s.menu_at = None;
    }
}

pub(super) fn leave_selection(s: &mut State) {
    if s.panel.as_deref() == Some(BATCH_MOVE) {
        super::panels::close(s);
    }
    s.space.exit_selection();
}

pub(super) fn escape_selection(s: &mut State) -> bool {
    if !s.space.selecting {
        return false;
    }
    leave_selection(s);
    true
}

fn show_recent(s: &State) -> bool {
    let space = &s.space;
    space.inside().is_none()
        && space.trail.is_empty()
        && (space.search.is_some()
            || !matches!(space.listings.get(""), Some(Ok((items, _))) if !items.is_empty() || space.company == Some(true)))
}

pub(super) fn pane(s: &State, k: &Kit) -> El {
    let space = &s.space;
    let inside = space.inside();
    let writable = space.can_add();
    let deep = inside.is_some() || !space.trail.is_empty();
    let listing = space.listings.get(space.folder());
    let header = if space.selecting && inside.is_none() && space.search.is_none() {
        selection_header(s, k, listing)
    } else {
        let name = match inside {
            Some(item) => title(item),
            None => space
                .trail
                .last()
                .map_or_else(|| tr("资料空间"), |(_, name)| name.clone()),
        };
        let mut header = super::island_dock::header("space-header");
        if inside.is_none() && !deep {
            header = header.children(super::island_dock::heading_mark(s, k, BOOKMARK));
        }
        let key_size = super::island_dock::key_size(s, BOOKMARK);
        // Inside a folder the title is the way back; the trash and a folder's permissions are not
        // folders, and keep the arrow.
        if inside.is_some() {
            header = header.child(icon_button(
                "space-back",
                tr("返回"),
                &icons::ARROW_LEFT,
                key_size,
                k,
                back,
            ));
        }
        header = header
            .child(if inside.is_none() && deep {
                crumbs(s, k, name)
            } else {
                heading(k, "space-title", name, deep)
            })
            .children(show_recent(s).then(|| {
                icon_button(
                    "space-recent",
                    tr("最近"),
                    &icons::CLOCK,
                    key_size,
                    k,
                    open_recent,
                )
            }))
            .children(inside.is_none().then(|| {
                icon_button(
                    "space-search",
                    tr("搜索"),
                    &icons::SEARCH,
                    key_size,
                    k,
                    toggle_search,
                )
                // Closing the search takes its field away, and the key takes the focus from it.
                .preserve_focus_on_press(
                    !super::quota::PHONE && space.search.as_ref().is_none_or(|edit| !edit.focused),
                )
            }))
            .children(writable.then(|| {
                s.motion.mark_mounted_anchor(ADD);
                icon_button_off(
                    ADD,
                    tr("新建"),
                    &icons::PLUS,
                    key_size,
                    k,
                    !s.ready || space.busy(),
                    toggle_add,
                )
            }));
        super::island_dock::header_actions(
            s,
            k,
            BOOKMARK,
            "space-header",
            header,
            None,
            "space-minimize",
        )
    };
    let mut body = col()
        .key("space-body")
        .w_full()
        .gap(12.0)
        .px(12.0)
        .pt(crate::theme::RING)
        .pb(12.0);
    if !card_open(s) {
        body = notices(s, k, body);
    }
    let shown = inside.map(|item| {
        let path = item["path"].as_str().unwrap_or_default();
        match item["kind"].as_str().unwrap_or_default() {
            "access" => access::view(s, k, path),
            "recent" => recent(s, k),
            _ => trash(s, k),
        }
    });
    if let (None, Some(item)) = (inside, &space.moving) {
        body = body.child(moving(s, k, item, writable));
    }
    let mut pane = col()
        .key("space-pane")
        .h_full()
        .min_h(0.0)
        .w_full()
        .child(header);
    if writable {
        let folder = space.folder().to_owned();
        pane = pane.on_drop_files(move |s: &mut State, files, _| {
            upload(s, &folder, files.to_vec(), false, None)
        });
    }
    // The editors keep their own scroll and replace the folder entirely.
    if let Some(shown) = shown {
        return pane.child(body.grow(1.0).min_h(0.0).child(shown.grow(1.0).min_h(0.0)));
    }
    let listed = match &space.search {
        Some(edit) => search(s, k, edit),
        None => folder(s, k, listing),
    };
    pane.child(super::parts::scrollbar(
        k,
        col()
            .key("space-scroll")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(body.child(listed)),
    ))
}

/// The open file, over the window ([`CARD`]): its name, its history and a close, then the file.
pub(crate) fn card(s: &State, k: &Kit) -> El {
    let Some(item) = s.space.shown.as_ref().filter(|item| carded(item)) else {
        return col();
    };
    let path = item["path"].as_str().unwrap_or_default();
    let kind = item["kind"].as_str().unwrap_or_default();
    let versions = kind == "history";
    let key_size = if super::quota::PHONE { 36.0 } else { 28.0 };
    let mut csv = None;
    let shown = match kind {
        "page" | "text" => page::view(s, k, path),
        "table" => {
            let (body, key) = grid::view(s, k, path, key_size);
            csv = key;
            body
        }
        "image" => image(s, k, path),
        "history" => history(s, k, path),
        _ if sheet::is_sheet(item) => {
            let writable = matches!(s.space.listings.get(parent(path)), Some(Ok((_, true))));
            sheet::view(s, k, path, writable)
        }
        _ => file(k, item),
    };
    let mut header = super::reader::bar("space-card-header");
    if versions {
        header = header.child(icon_button(
            "space-card-back",
            tr("返回"),
            &icons::ARROW_LEFT,
            key_size,
            k,
            back,
        ));
    }
    // Back from typing to how the file reads.
    let read = kind == "text" && cfg!(not(any(target_os = "ios", target_os = "android")));
    if read {
        let (path, name) = (path.to_owned(), title(item));
        header = header.child(icon_button(
            "space-card-read",
            tr("返回"),
            &icons::ARROW_LEFT,
            key_size,
            k,
            move |s| {
                close_card(s);
                super::content::open(
                    s,
                    crate::desktop::content::Request::SpaceFile {
                        path: path.clone(),
                        name: name.clone(),
                    },
                );
            },
        ));
    }
    header =
        header
            // A title after a leading key keeps 4pt from it.
            .child(
                super::reader::title(s, k, "space-card-title", title(item))
                    .ml(if versions || read { 4.0 } else { 0.0 }),
            )
            .children(
                (!versions && can_talk_about(path))
                    .then(|| {
                        page::reader_for(s, path).map(|(bot, bot_name)| {
                            let about = path.to_owned();
                            icon_button(
                                "space-card-chat",
                                genmubot_client_core::i18n::t("和 {0} 聊", &[&bot_name]),
                                &super::panels::icons::BOT,
                                key_size,
                                k,
                                move |s| {
                                    close_card(s);
                                    talk_about(s, &bot, &about);
                                },
                            )
                        })
                    })
                    .flatten(),
            )
            .children(csv)
            .children(if !versions && matches!(kind, "page" | "text") {
                page::header_tools(s, k, path, key_size)
            } else {
                Vec::new()
            })
            .children(
                (!versions
                    && (matches!(kind, "page" | "table" | "text") || sheet::is_sheet(item))
                    && page::memory_scope(path).is_none())
                .then(|| {
                    icon_button(
                        "space-history",
                        tr("历史"),
                        &HISTORY,
                        key_size,
                        k,
                        open_history,
                    )
                    .help(tr("历史"))
                }),
            )
            .child(super::full_key(s, k))
            .child(icon_button(
                "space-card-close",
                tr("关闭面板"),
                &icons::X,
                key_size,
                k,
                close_card,
            ));
    // The notes over the file keep the reading layout's sides; the file sets its own.
    let mut notes = notices(s, k, col().w_full().gap(12.0).px(super::reader::SIDE));
    // How saving the rows went is said in the chat, which lies behind this card.
    if kind == "table" {
        use super::parts::{toast, toast_plain};
        notes = notes
            .children(
                s.notice
                    .as_ref()
                    .map(|notice| toast_plain(k, "grid-csv-notice", notice, |s| s.notice = None)),
            )
            .children(
                s.error
                    .as_ref()
                    .map(|error| toast(k, "grid-csv-error", error, |s| s.error = None)),
            );
    }
    if path.ends_with(".table")
        && let Some(note) = page::changed_note(s, k, path)
    {
        notes = notes.child(note);
    }
    // A page keeps its own column (page::view); a table, a sheet or a picture runs the card's
    // width; the rest read in the column.
    let shown = shown.grow(1.0).min_h(0.0);
    let shown = if matches!(kind, "page" | "text") {
        shown
    } else if matches!(kind, "table" | "image") || sheet::is_sheet(item) {
        super::reader::bleed(s, shown)
    } else {
        super::reader::column(s, shown)
    };
    col()
        .key(CARD)
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(super::reader::head(k, header))
        // The editors keep their own scroll.
        .child(
            col()
                .key("space-card-body")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(notes)
                .child(shown.grow(1.0).min_h(0.0)),
        )
}

/// A widget panel's header: 36 high, padded 6 6 4 12, keys 2 apart.
fn heading(k: &Kit, key: &str, name: String, after_key: bool) -> El {
    text(name)
        .key(key)
        .role("heading")
        .font(crate::theme::font(k, 15.0, 600.0))
        .color(k.c.text_base)
        // A title after a leading key keeps 4pt from it.
        .ml(if after_key { 4.0 } else { 0.0 })
        .max_lines(1)
        .grow(1.0)
        .min_w(0.0)
}

/// The title as a path, as Windows 11's settings write theirs: the folder above in the muted
/// ink, a chevron, this folder. Keep the bookmark or ancestor key at the start of the path.
fn crumbs(s: &State, k: &Kit, name: String) -> El {
    let depth = s.space.trail.len();
    let font = crate::theme::font(k, 15.0, 600.0);
    let chevron = || {
        rune::icon(&icons::CHEVRON_RIGHT, 13.0)
            .color(k.c.icon_base)
            .a11y_hidden()
    };
    let above = match depth.checked_sub(2) {
        Some(at) => s.space.trail[at].1.clone(),
        None => tr("资料空间"),
    };
    let crumb = |key: &str, label: String, shown: El| {
        goes_on_typing(s, row())
            .key(key)
            .role("button")
            .label(label)
            .focusable(true)
            .focus_halo(k, crate::theme::radius::SM)
            .h(28.0)
            .px(4.0)
            .center()
            .radius(crate::theme::radius::SM)
            .hover(crate::theme::hover_fill(k))
            .press(k.c.pressed)
            // A key in the draggable header keeps the arrow, as an icon key does.
            .cursor(rune::Cursor::Default)
            .child(shown.color(k.c.text_muted).group_color(k.c.text_base))
    };
    let mut path = row()
        .key("space-crumbs-row")
        .grow(1.0)
        .min_w(0.0)
        .center_y()
        .gap(2.0)
        // The first key's own padding lines its words up with the list's.
        .ml(-4.0);
    if depth > 1 {
        s.motion.mark_mounted_anchor(CRUMBS);
        path = path.child(
            crumb(CRUMBS, tr("上一级"), rune::icon(&icons::ARROW_UP, 16.0))
                .on_press(|s: &mut State| {
                    s.space.close_menus();
                    s.panel = Some(CRUMBS.into());
                    s.menu_at = None;
                })
                .on_drawn_layout_tx(|s: &mut State, rect, tx| {
                    s.motion.record_anchor(CRUMBS, rect);
                    tx.live_only();
                }),
        );
    } else {
        path = path.children(valid_link_path(s.space.folder()).map(|path| {
            super::island_dock::glance::pin_button(
                s,
                k,
                "space-bookmark-folder",
                super::island_dock::glance::Destination::Folder { path },
            )
        }));
    }
    path.child(
        crumb(
            "space-back",
            above.clone(),
            // Shrinks under its key's 96pt and ends in …, never over the chevron.
            text(above)
                .key("space-back-name")
                .font(font)
                .max_lines(1)
                .grow(1.0)
                .min_w(0.0),
        )
        // Shrinking is shared by factor times width, so this large factor has the folder above
        // give way almost wholly before this folder's name loses a character. It keeps a key's
        // width, its … still there to press.
        .shrink_by(1000.0)
        .min_w(28.0)
        .max_w(96.0)
        .on_press(back),
    )
    .child(chevron())
    // This folder is as wide as its name and keeps at least a few characters.
    .child(
        text(name)
            .key("space-title")
            .role("heading")
            .font(font)
            .color(k.c.text_base)
            .ml(4.0)
            .truncate()
            .min_w(48.0),
    )
}

/// The folders above the one the title's path shows, from the top down.
pub(super) fn crumbs_menu(s: &State) -> super::menu::Menu {
    let above = s.space.trail.len().saturating_sub(2);
    let names = std::iter::once(tr("资料空间"))
        .chain(s.space.trail[..above].iter().map(|(_, name)| name.clone()));
    let mut menu = super::menu::Menu::new(240.0);
    if let Some(path) = valid_link_path(s.space.folder()) {
        menu = super::island_dock::glance::folder_menu(s, menu, path);
    }
    names.enumerate().fold(menu, |menu, (depth, name)| {
        menu.item(format!("space-crumb-{depth}"), name, move |s| {
            super::panels::close(s);
            s.space.exit_selection();
            s.space.error = None;
            s.space.trail.truncate(depth);
        })
    })
}

/// What the space has to say above its folder, or above the open file while its card is up.
fn notices(s: &State, k: &Kit, mut body: El) -> El {
    if !s.space.unlinked_images.is_empty() {
        let message = s
            .space
            .unlinked_images
            .iter()
            .map(|path| {
                genmubot_client_core::i18n::t("图片已上传到「{0}」，未插入原页面。", &[path])
            })
            .collect::<Vec<_>>()
            .join("\n");
        body = body.child(super::parts::toast_plain(
            k,
            "space-unlinked-images",
            &message,
            |s| {
                s.space.unlinked_images.clear();
            },
        ));
    }
    let mut stuck: Vec<&String> = s.space.leaving.iter().collect();
    stuck.retain(|path| document(s, path).is_some_and(|link| link.stuck()));
    let shown = s.space.shown.as_ref().filter(|_| card_open(s));
    let sheets = s.space.sheets.iter().filter(|(path, doc)| {
        sheet::stuck(doc) && shown.is_none_or(|item| item["path"] != path.as_str())
    });
    stuck.extend(sheets.map(|(path, _)| path));
    stuck.sort();
    for path in stuck {
        let name = path.rsplit('/').next().unwrap_or(path);
        let key = format!("space-unsent-{path}");
        let (shown, dropped) = (path.clone(), path.clone());
        let open = super::compact_off(format!("{key}-open"), tr("打开"), k, false, move |s| {
            show_unsent(s, &shown);
        });
        body = body.child(super::parts::toast_toned(
            k,
            &key,
            &format!("{name}: {}", tr("没能保存")),
            true,
            Some(open),
            move |s| {
                if s.space.leaving.remove(&dropped) {
                    s.documents.remove(&dropped);
                }
                s.space.sheets.remove(&dropped);
            },
        ));
    }
    if let Some(bot) = &s.space.handed {
        body = body.child(super::parts::toast_plain(
            k,
            "space-handed",
            &genmubot_client_core::i18n::t("已交给 {0}", &[bot]),
            |s| s.space.handed = None,
        ));
    }
    if let Some(error) = &s.space.error {
        body = body.child(super::notice::danger(
            k,
            genmubot_client_core::i18n::t_server(error),
        ));
    }
    body
}

fn item_editable(item: &Value, writable: bool) -> bool {
    let path = item["path"].as_str().unwrap_or_default();
    item["fixed"] != true
        && if parent(path) == "company" {
            item["manage"] == true
        } else {
            writable
        }
}

fn can_talk_about(path: &str) -> bool {
    path.starts_with("mine/")
        || path.starts_with("company/")
        || (outputs(path) && path.split('/').count() > 3)
}

fn path_at_or_under(path: &str, root: &str) -> bool {
    path == root
        || path
            .strip_prefix(root)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn selectable_paths<'a>(
    folder: &str,
    items: &'a [Value],
    writable: bool,
) -> impl Iterator<Item = &'a str> {
    let items = if folder.is_empty() { &[] } else { items };
    items
        .iter()
        .filter(move |item| item_editable(item, writable))
        .filter_map(|item| item["path"].as_str())
}

fn selected_for_batch(s: &State) -> Vec<String> {
    let folder = s.space.folder();
    let Some(Ok((items, writable))) = s.space.listings.get(folder) else {
        return Vec::new();
    };
    let mut paths: Vec<String> = selectable_paths(folder, items, *writable)
        .filter(|path| s.space.selected_paths.contains(*path))
        .map(str::to_owned)
        .collect();
    paths.sort();
    paths.dedup();
    paths
}

fn batch_destinations(s: &State) -> Vec<(String, String)> {
    let current = s.space.folder();
    if current.is_empty() || current == "company" {
        return Vec::new();
    }
    let current_route = route(current).0;
    let selected = selected_for_batch(s);
    let allowed = |dest: &str| {
        if dest.is_empty() || dest == current || dest == "company" {
            return false;
        }
        if route(dest).0 != current_route {
            return false;
        }
        // Top-level fixed containers that cannot hold moved files directly.
        if dest == "bots" || (parent(dest) == "bots" && !outputs(dest)) || dest == "files" {
            return false;
        }
        if matches!(s.space.listings.get(dest), Some(Ok((_, false)) | Err(_))) {
            return false;
        }
        !selected.iter().any(|sel| path_at_or_under(dest, sel))
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut push = |dest: String, label: String| {
        if allowed(&dest) && seen.insert(dest.clone()) {
            out.push((dest, label));
        }
    };
    // 1. Subfolders of the current folder first.
    if let Some(Ok((items, _))) = s.space.listings.get(current) {
        for item in items {
            if item["kind"] == "folder"
                && let Some(path) = item["path"].as_str()
            {
                push(path.to_owned(), title(item));
            }
        }
    }
    // 2. Ancestor folders from the current trail (e.g. parent folder).
    for (path, _) in s.space.trail.iter().rev() {
        if path != current {
            let label = trail_of(s, path)
                .into_iter()
                .map(|(_, name)| name)
                .collect::<Vec<_>>()
                .join(" › ");
            push(path.clone(), label);
        }
    }
    // 3. Other cached writable folders in the same space.
    let mut cached: Vec<String> = s
        .space
        .listings
        .iter()
        .filter(|(_, listing)| matches!(listing, Ok((_, true))))
        .map(|(path, _)| path.clone())
        .collect();
    cached.sort();
    for path in cached {
        let label = trail_of(s, &path)
            .into_iter()
            .map(|(_, name)| name)
            .collect::<Vec<_>>()
            .join(" › ");
        push(path, label);
    }
    out
}

fn can_multi_select(s: &State) -> bool {
    let folder = s.space.folder();
    let Some(Ok((items, writable))) = s.space.listings.get(folder) else {
        return false;
    };
    selectable_paths(folder, items, *writable).take(2).count() >= 2
}

fn select_item(s: &mut State, path: &str, range: bool) {
    if !s.ready || s.space.busy() {
        return;
    }
    s.space.close_menus();
    s.space.moving = None;
    if matches!(s.panel.as_deref(), Some(MENU | ADD | CRUMBS | BATCH_MOVE)) {
        super::panels::close(s);
    }
    if !s.space.selecting {
        s.space.selecting = true;
        s.space.selected_paths.clear();
        s.space.batch_confirm_delete = false;
    }
    if range && let Some(anchor) = s.space.last_selected.clone() {
        let folder = s.space.folder();
        if let Some(Ok((items, writable))) = s.space.listings.get(folder) {
            let ordered: Vec<String> = selectable_paths(folder, items, *writable)
                .map(str::to_owned)
                .collect();
            if let (Some(a), Some(b)) = (
                ordered.iter().position(|p| p == &anchor),
                ordered.iter().position(|p| p == path),
            ) {
                let (lo, hi) = (a.min(b), a.max(b));
                let mut current = selected_for_batch(s).len();
                let mut hit_limit = false;
                for p in &ordered[lo..=hi] {
                    if s.space.selected_paths.contains(p) {
                        continue;
                    }
                    if current >= BATCH_LIMIT {
                        hit_limit = true;
                        break;
                    }
                    s.space.selected_paths.insert(p.clone());
                    current += 1;
                }
                if hit_limit {
                    s.space.error = Some(BATCH_LIMIT_ERROR.into());
                } else if s.space.error.as_deref() == Some(BATCH_LIMIT_ERROR) {
                    s.space.error = None;
                }
                return;
            }
        }
    }
    if s.space.selected_paths.remove(path) {
        if s.space.error.as_deref() == Some(BATCH_LIMIT_ERROR) {
            s.space.error = None;
        }
        if selected_for_batch(s).is_empty() {
            s.space.batch_confirm_delete = false;
            if s.panel.as_deref() == Some(BATCH_MOVE) {
                super::panels::close(s);
            }
        }
    } else if selected_for_batch(s).len() >= BATCH_LIMIT {
        s.space.error = Some(BATCH_LIMIT_ERROR.into());
    } else {
        s.space.selected_paths.insert(path.to_owned());
        s.space.last_selected = Some(path.to_owned());
    }
}

fn selection_header(s: &State, k: &Kit, listing: Option<&Listing>) -> El {
    let space = &s.space;
    let can_move = space.folder() != "company";
    let mut count = 0;
    let mut all_paths = Vec::new();
    if let Some(Ok((items, writable))) = listing {
        for path in selectable_paths(space.folder(), items, *writable) {
            count += usize::from(space.selected_paths.contains(path));
            if all_paths.len() <= BATCH_LIMIT {
                all_paths.push(path.to_owned());
            }
        }
    }
    let cap = all_paths.len().min(BATCH_LIMIT);
    let all_selected = cap > 0 && count >= cap;
    let off = !s.ready || space.busy() || count == 0 || count > BATCH_LIMIT;
    let key_size = super::island_dock::key_size(s, BOOKMARK);
    let select_label = tr(if all_selected {
        "取消全选"
    } else {
        "全选"
    });
    let select_all = goes_on_typing(
        s,
        super::checkbox::Checkbox::new(all_selected)
            .mixed(count > 0 && !all_selected)
            .label(select_label.clone())
            .hide_label()
            .disabled(all_paths.is_empty() || !s.ready || space.busy())
            .on_toggle(move |s: &mut State| {
                if all_selected {
                    s.space.selected_paths.clear();
                    s.space.last_selected = None;
                    s.space.batch_confirm_delete = false;
                    if s.panel.as_deref() == Some(BATCH_MOVE) {
                        super::panels::close(s);
                    }
                    if s.space.error.as_deref() == Some(BATCH_LIMIT_ERROR) {
                        s.space.error = None;
                    }
                } else if all_paths.len() > BATCH_LIMIT {
                    s.space.selected_paths = all_paths.iter().take(BATCH_LIMIT).cloned().collect();
                    s.space.error = Some(BATCH_LIMIT_ERROR.into());
                } else {
                    s.space.selected_paths = all_paths.iter().cloned().collect();
                    if s.space.error.as_deref() == Some(BATCH_LIMIT_ERROR) {
                        s.space.error = None;
                    }
                }
            })
            .build(k),
    )
    .key("space-select-all")
    .ml(1.0)
    .cursor(rune::Cursor::Default)
    .help(select_label);
    let summary = row()
        .key("space-selection-bar")
        .grow(1.0)
        .min_w(0.0)
        .gap(4.0)
        .center_y()
        .child(select_all)
        .child(
            text(genmubot_client_core::i18n::t(
                "已选 {0} 项",
                &[&count.to_string()],
            ))
            .key("space-selected-count")
            .font(crate::theme::tnum(crate::theme::font(k, 13.0, 600.0)))
            .color(k.c.text_base)
            .max_lines(1)
            .truncate()
            .grow(1.0)
            .min_w(0.0),
        );
    super::island_dock::header("space-header")
        .child(summary)
        .children(can_move.then(|| {
            s.motion.mark_mounted_anchor(BATCH_MOVE);
            icon_button_off(
                BATCH_MOVE,
                tr("移动到…"),
                &super::panels::icons::FOLDER,
                key_size,
                k,
                off,
                toggle_batch_move,
            )
        }))
        .child(icon_button_off(
            "space-batch-delete",
            tr("删除"),
            &icons::TRASH_2,
            key_size,
            k,
            off,
            |s| {
                if s.panel.as_deref() == Some(BATCH_MOVE) {
                    super::panels::close(s);
                }
                s.space.deleting = None;
                s.space.batch_confirm_delete = true;
            },
        ))
        .child(icon_button(
            "space-select-done",
            tr("完成"),
            &icons::X,
            key_size,
            k,
            leave_selection,
        ))
}

pub(super) fn batch_move_menu(s: &State) -> Option<super::menu::Menu> {
    if !s.space.selecting || s.space.folder() == "company" || selected_for_batch(s).is_empty() {
        return None;
    }
    let destinations = batch_destinations(s);
    let mut menu = super::menu::Menu::new(240.0);
    if destinations.is_empty() {
        return Some(
            menu.item("space-batch-move-empty", tr("没有可移入的文件夹"), |_| {})
                .disabled(true),
        );
    }
    for (dest, label) in destinations {
        let target = dest.clone();
        menu = menu
            .item(format!("space-batch-move-to-{dest}"), label, move |s| {
                super::panels::close(s);
                if s.space.folder() == "company" {
                    return;
                }
                let paths = selected_for_batch(s);
                if paths.is_empty() {
                    return;
                }
                if paths.len() > BATCH_LIMIT {
                    s.space.error = Some(BATCH_LIMIT_ERROR.into());
                    return;
                }
                if s.space.error.as_deref() == Some(BATCH_LIMIT_ERROR) {
                    s.space.error = None;
                }
                if let Some(action) = s.space.queue(Op::Batch {
                    action: "move",
                    paths,
                    to: Some(target.clone()),
                }) {
                    s.dispatch(action);
                }
            })
            .icon(&super::panels::icons::FOLDER);
    }
    Some(menu)
}

fn folder(s: &State, k: &Kit, listing: Option<&Listing>) -> El {
    let space = &s.space;
    let (items, writable) = match listing {
        None => return super::loading(k),
        Some(Err(error)) => {
            let path = space.folder().to_owned();
            return col()
                .w_full()
                .gap(6.0)
                .child(super::notice::danger(
                    k,
                    genmubot_client_core::i18n::t_server(error),
                ))
                .child(
                    crate::theme::Button::new(tr("重试"))
                        .compact()
                        .on_press(move |s: &mut State| {
                            s.space.remove_listing(&path);
                        })
                        .build_beside_chat(s, k)
                        .key("space-retry")
                        .self_start(),
                );
        }
        Some(Ok((items, writable))) => (items, *writable),
    };
    if !space.folder().is_empty() && items.len() > 60 {
        let row_kit = k.clone();
        fn item_at(s: &State, i: usize) -> Option<&Value> {
            let space = &s.space;
            space.listings.get(space.folder())?.as_ref().ok()?.0.get(i)
        }
        super::virtual_column()
            .key(format!("space-folder-{}", space.folder()))
            .w_full()
            .role("list")
            .gap(2.0)
            .virtual_rows(
                items.len(),
                44.0,
                move |s: &State, i| {
                    let path = item_at(s, i).and_then(|item| item["path"].as_str());
                    let Some(path) = path else {
                        return format!("space-item-{i}").into();
                    };
                    if s.space.renaming.as_deref() == Some(path) {
                        format!("space-rename-{path}").into()
                    } else {
                        format!("space-item-{path}").into()
                    }
                },
                move |s: &State, i| {
                    item_at(s, i).map_or_else(el, |item| item_row(s, &row_kit, item, writable))
                },
            )
    } else {
        let mut rows: Vec<El> = items
            .iter()
            .map(|item| item_row(s, k, item, writable))
            .collect();
        if space.folder().is_empty() && space.company == Some(true) {
            let company = serde_json::json!({"path": "company", "name": "公司空间", "kind": "folder", "fixed": true});
            rows.push(item_row(s, k, &company, false));
        }
        if space.folder().is_empty() && !rows.is_empty() {
            let recent_entry = serde_json::json!({"path": "recent", "name": "最近", "kind": "recent", "fixed": true});
            rows.push(item_row(s, k, &recent_entry, false));
            let trash = serde_json::json!({"path": "trash", "name": "回收站", "kind": "trash", "fixed": true});
            rows.push(item_row(s, k, &trash, false));
        }
        if rows.is_empty() {
            return empty_note(k, "空文件夹");
        }
        listed(k, rows)
    }
}

/// Rows as the Bot list has them: no card and no hairlines, each its own rounded pill under the
/// pointer.
fn listed(_: &Kit, rows: Vec<El>) -> El {
    col().w_full().role("list").gap(2.0).children(rows)
}

/// A list row's states, as a Bot row has them (`list_row::pressable`).
fn pressable(s: &State, k: &Kit, line: El) -> El {
    goes_on_typing(s, super::list_row::states(k, line.px(8.0), false))
}

/// A row's mark where a Bot row has its avatar: a coloured one at the avatar's size, a plain
/// icon on a rounded tile.
fn tile(k: &Kit, mark: marks::Mark) -> El {
    let lead = el().size(36.0, 36.0).center().a11y_hidden();
    if mark.coloured() {
        lead.child(mark.el(32.0, k))
    } else {
        lead.radius(crate::theme::radius::XS)
            .fill(k.c.text_base.alpha(0.07))
            .child(mark.el(20.0, k))
    }
}

fn item_row(s: &State, k: &Kit, item: &Value, writable: bool) -> El {
    let path = item["path"].as_str().unwrap_or_default().to_owned();
    let kind = item["kind"].as_str().unwrap_or_default();
    if s.space.renaming.as_deref() == Some(path.as_str()) {
        return rename(s, k, &path);
    }
    // A company folder at the top is the admins' to rename, delete and share (docs/space.md).
    let actions = item_editable(item, writable);
    let shares = parent(&path) == "files" && item["manage"] == true;
    let phone = cfg!(any(target_os = "ios", target_os = "android"));
    // Beside the name: when it last changed, and a file's size.
    let under = [
        item["modified"].as_i64().map(when),
        item["size"]
            .as_u64()
            .filter(|_| kind != "folder")
            .map(super::composer_attachments::file_size),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("\u{2003}");
    if s.space.selecting {
        let checked = actions && s.space.selected_paths.contains(&path);
        let lead = if actions {
            row()
                .gap(8.0)
                .center_y()
                .child(super::checkbox::mark(k, checked))
                .child(tile(k, mark(item)))
        } else {
            tile(k, mark(item))
        };
        let row_el = list_row(
            k,
            format!("space-item-{path}"),
            lead,
            &title(item),
            k.c.text_base,
            None,
            None,
        )
        .min_h(44.0);
        if !actions {
            return row_el.px(8.0).opacity(0.6);
        }
        let toggle_path = path.clone();
        let shift_path = path.clone();
        return super::list_row::states(
            k,
            goes_on_typing(s, row_el)
                .px(8.0)
                .role("checkbox")
                .checked(checked)
                .label(title(item))
                .focusable(true),
            checked,
        )
        .on_press(move |s: &mut State| select_item(s, &toggle_path, false))
        .on_press_with(rune::Mods::SHIFT, move |s: &mut State| {
            select_item(s, &shift_path, true)
        });
    }
    let lead = tile(k, mark(item));
    // A file anyone may save, on a computer.
    let saves = !phone && kind != "folder" && item["fixed"] != true;
    let chats = item["fixed"] != true && can_talk_about(&path) && page::reader(s).is_some();
    let mut item = item.clone();
    item["edit"] = actions.into();
    let item = &item;
    let actions_or_save = actions || saves || shares || chats;
    // A computer opens the menu with a right-click, as the Bot list and the mail list do; a
    // phone has none, so its rows keep the key.
    let more = (actions_or_save && phone).then(|| {
        let target = item.clone();
        icon_button_off(
            format!("space-more-{path}"),
            tr("菜单"),
            &MORE,
            28.0,
            k,
            !s.ready || s.space.busy(),
            move |s| open_menu(s, &target, None),
        )
    });
    let target = item.clone();
    let mut line = pressable(
        s,
        k,
        list_row(
            k,
            format!("space-item-{path}"),
            lead,
            &title(item),
            k.c.text_base,
            (!under.is_empty()).then_some(under),
            more,
        )
        .min_h(44.0)
        .role("button")
        .label(title(item))
        .focusable(true),
    )
    .on_press(move |s: &mut State| press(s, &target));
    if actions {
        let cmd_path = path.clone();
        let shift_path = path.clone();
        line = line
            .on_press_with(rune::Mods::CMD, move |s: &mut State| {
                select_item(s, &cmd_path, false)
            })
            .on_press_with(rune::Mods::SHIFT, move |s: &mut State| {
                select_item(s, &shift_path, true)
            });
    }
    if item["fixed"] != true {
        line = carry(line, item, s.space.session);
    }
    if actions_or_save {
        let target = item.clone();
        line = line.on_secondary_press(move |s: &mut State, at, _| open_menu(s, &target, Some(at)));
    }
    line
}

/// A row can add a file to the current mailbox draft or to chat. Only chat accepts folders.
fn carry(line: El, item: &Value, session: Option<u32>) -> El {
    let path = item["path"].as_str().unwrap_or_default().to_owned();
    let name = item["name"].as_str().unwrap_or_default().to_owned();
    let (shown, icon) = (title(item), mark(item));
    let folder = item["kind"] == "folder";
    let size = item["size"].as_u64();
    line.touch_drag_axis(true)
        .on_drag(move |s: &mut State, d: &mut rune::Drag, tx: &mut Tx| {
            let loc = super::chat_drop::locate(s, d, tx);
            match d.phase {
                rune::Phase::Down => {}
                rune::Phase::Move => {
                    if d.dx.hypot(d.dy) >= 6.0 || s.space.carried.is_some() {
                        if session == s.space.session {
                            super::chat_drop::track_cross(s, loc.workbench, d, tx, |_| {
                                Some(super::chat_drop::Item::File {
                                    path: path.clone(),
                                    name: if folder { shown.clone() } else { name.clone() },
                                    folder,
                                })
                            });
                        }
                        s.carry_window = Some(loc.owner);
                        s.space.carried = Some(((loc.chip, shown.clone()), icon));
                        tx.instant();
                    } else {
                        tx.live_only();
                    }
                }
                rune::Phase::Up => {
                    let carried = s.space.carried.take().is_some();
                    s.carry_window = None;
                    if !carried {
                        return;
                    }
                    let cancelled = d.cancelled() || session != s.space.session;
                    if super::chat_drop::finish(s, loc.workbench, d, cancelled, tx) || cancelled {
                        return;
                    }
                    let Some(at) = loc.workbench else {
                        return;
                    };
                    if folder {
                        super::island_dock::glance::drop_folder(s, &path, at);
                    }
                    if !folder
                        && can_talk_about(&path)
                        && session == s.space.session
                        && session == s.backend_session
                        && let Some(size) = size
                        && let Some(id) = super::island_dock::mail_at(s, at).map(str::to_owned)
                    {
                        // The file landed in mail. Do not animate it back to its source.
                        tx.instant();
                        super::mail::drop_into_draft(s, &id, |mail| {
                            mail.attach_space_file(path.clone(), name.clone(), size)
                        });
                    }
                }
            }
        })
}

/// A file in the space added to `scope`'s draft as `name`; a folder as `name`.zip.
pub(crate) fn to_scope(
    s: &mut State,
    scope: crate::model::AttachmentScope,
    path: &str,
    name: &str,
    folder: bool,
) {
    let name = if folder {
        format!("{name}.zip")
    } else {
        name.to_owned()
    };
    let Some(key) = s.hold_attachment(&scope, name.clone(), None) else {
        return;
    };
    let op = Op::ToChat {
        path: path.to_owned(),
        name,
        scope: scope.clone(),
        key: key.clone(),
        folder,
    };
    match s.space.queue(op) {
        Some(action) => s.dispatch(action),
        None => s.release_attachment(&scope, &key),
    }
}

/// A file in the space added to the chat's draft as `name`; a folder as `name`.zip.
pub(crate) fn to_chat(s: &mut State, path: &str, name: &str, folder: bool) {
    let Some(scope) = s.attachment_scope() else {
        s.error = Some(tr("请先选择聊天。"));
        return;
    };
    to_scope(s, scope, path, name, folder);
}

/// What @ shows of the space in `folder`: its items once read, asking for them until then.
/// Walking into it (`retry`) asks again for a folder that could not be read.
pub(crate) fn for_mention(
    s: &mut State,
    folder: &str,
    retry: bool,
) -> Option<Result<Vec<Value>, String>> {
    if retry && matches!(s.space.listings.get(folder), Some(Err(_))) {
        s.space.remove_listing(folder);
    }
    if retry && folder.is_empty() {
        s.space.forget_no_company();
    }
    warm_folder(s, folder);
    mention_items(s, folder)
}

pub(super) fn warm_folder(s: &mut State, folder: &str) {
    let mut asks = Vec::new();
    if !s.space.listings.contains_key(folder) {
        asks.push(Op::List(folder.to_owned()));
    }
    if folder.is_empty() && s.team().is_some() && s.space.company.is_none() {
        asks.push(Op::List("company".into()));
    }
    for op in asks {
        if let Some(action) = s.space.queue(op) {
            s.dispatch(action);
        }
    }
}

/// A folder as a scene has it, with no backend to list it.
#[cfg(any(test, feature = "fixtures"))]
pub(crate) fn scene_folder(s: &mut State, path: &str, items: Vec<Value>) {
    s.space.insert_listing(path.into(), Ok((items, false)));
}

pub(super) fn folder_status(s: &State, folder: &str) -> (bool, bool) {
    let reading = s.space.pending.iter().any(|request| {
        matches!(&request.op, Op::List(path) if path == folder || (folder.is_empty() && path == "company"))
    });
    (
        reading,
        s.space.listings.get(folder).is_some_and(Result::is_err),
    )
}

pub(super) fn first_items(s: &State, folder: &str, limit: usize) -> Vec<Value> {
    let Some(Ok((items, _))) = s.space.listings.get(folder) else {
        return vec![];
    };
    let company = (folder.is_empty() && s.space.company == Some(true)).then(
        || serde_json::json!({"path":"company","name":tr("公司空间"),"kind":"folder","fixed":true}),
    );
    company
        .into_iter()
        .chain(items.iter().cloned())
        .take(limit)
        .collect()
}

pub(crate) fn mention_items(s: &State, folder: &str) -> Option<Result<Vec<Value>, String>> {
    let mut items = match s.space.listings.get(folder)? {
        Ok((items, _)) => items.clone(),
        Err(error) => return Some(Err(error.clone())),
    };
    if folder.is_empty() && s.space.company == Some(true) {
        items.push(serde_json::json!({"path": "company", "name": "公司空间", "kind": "folder", "fixed": true}));
    }
    Some(Ok(items))
}

pub(crate) fn fixed_folder(s: &State, folder: &str) -> bool {
    !folder.contains('/')
        || mention_items(s, parent(folder))
            .and_then(Result::ok)
            .and_then(|items| items.into_iter().find(|item| item["path"] == folder))
            .is_none_or(|item| item["fixed"] == true)
}

fn open_menu(s: &mut State, item: &Value, at: Option<rune::PointerPress>) {
    if !s.ready || s.space.busy() {
        return;
    }
    s.space.close_menus();
    s.space.menu = Some(item.clone());
    s.panel = Some(MENU.into());
    s.menu_at = at.map(|p| [p.x, p.y]);
}

pub(super) fn menu_anchor(s: &State, panel: &str) -> Option<String> {
    if matches!(panel, ADD | CRUMBS | BATCH_MOVE) {
        return Some(panel.to_owned());
    }
    let item = s.space.menu.as_ref()?;
    if item["trashed"] == true {
        let id = item["id"].as_str()?;
        return s
            .menu_at
            .is_none()
            .then(|| format!("space-trash-more-{id}"));
    }
    let path = item["path"].as_str()?;
    s.menu_at.is_none().then(|| format!("space-more-{path}"))
}

pub(super) fn item_menu(s: &State) -> Option<super::menu::Menu> {
    let item = s.space.menu.clone()?;
    if item["trashed"] == true {
        let id = item["id"].as_str()?.to_owned();
        let gone = item;
        return Some(
            super::menu::Menu::new(200.0)
                .item(format!("space-purge-{id}"), tr("彻底删除"), move |s| {
                    super::panels::close(s);
                    s.space.deleting = Some(gone.clone());
                })
                .icon(&icons::TRASH_2)
                .danger(),
        );
    }
    let path = item["path"].as_str()?.to_owned();
    let name = item["name"].as_str().unwrap_or_default().to_owned();
    let deleting = item.clone();
    let mut menu = super::menu::Menu::new(200.0);
    let phone = cfg!(any(target_os = "ios", target_os = "android"));
    if !phone && item["kind"] != "folder" {
        let (saved, name) = (path.clone(), title(&item));
        menu = menu.item_tx("space-download", tr("下载"), move |s, tx| {
            super::panels::close(s);
            crate::desktop::downloads::request_space(s, &saved, &name, tx);
        });
    }
    if can_talk_about(&path)
        && let Some((bot, bot_name)) = page::reader_for(s, &path)
    {
        let about = path.clone();
        let label = genmubot_client_core::i18n::t("和 {0} 聊", &[&bot_name]);
        menu = menu.item("space-chat", label, move |s| {
            super::panels::close(s);
            talk_about(s, &bot, &about);
        });
    }
    if item["manage"] == true && s.hooks.session().is_team_admin(s) {
        let shared = item.clone();
        menu = menu.item("space-access", tr("权限"), move |s| {
            super::panels::close(s);
            let mut access = shared.clone();
            access["kind"] = "access".into();
            if let Some(p) = shared["path"].as_str() {
                access::read(s, p);
            }
            s.space.shown = Some(access);
        });
    }
    if item["edit"] != true {
        return Some(menu);
    }
    if can_multi_select(s) {
        let select_path = path.clone();
        menu = menu.item("space-select-toggle", tr("多选"), move |s| {
            super::panels::close(s);
            s.space.enter_selection(Some(select_path.clone()));
        });
    }
    let carried = item.clone();
    Some(
        menu.item("space-move", tr("移动到…"), move |s| {
            super::panels::close(s);
            s.space.moving = Some(carried.clone());
        })
        .item("space-rename", tr("重命名"), move |s| {
            super::panels::close(s);
            s.space.renaming = Some(path.clone());
            // The extension stays as it is unless typed over.
            s.space.name = TextEdit::new(&name);
            s.space.name.focused = true;
        })
        .item("space-delete", tr("删除"), move |s| {
            super::panels::close(s);
            s.space.deleting = Some(deleting.clone());
        })
        .danger(),
    )
}

/// Chat with Bot (docs/space.md): the pane steps aside and the Bot's chat has the file named in
/// it, for the Bot to read with its space tools.
fn talk_about(s: &mut State, bot: &str, path: &str) {
    super::island_dock::minimize(s, BOOKMARK);
    let target = page::reader_for(s, path)
        .filter(|(id, _)| path.starts_with(&format!("bots/{id}/outputs/")))
        .map(|(id, _)| id)
        .unwrap_or_else(|| bot.to_owned());
    s.select_main(target.clone());
    if s.selected.as_deref() != Some(target.as_str()) {
        return;
    }
    let named = if let Some(rest) = path.strip_prefix("company/") {
        format!(
            "{} (scope: company)",
            genmubot_client_core::i18n::t("公司空间里的「{0}」", &[rest])
        )
    } else if outputs(path) && path.split('/').count() > 3 {
        // Bot space tools require the verbatim `bots/<bot_id>/outputs/...` path (docs/space.md).
        genmubot_client_core::i18n::t("成果物里的「{0}」", &[path])
    } else {
        // The Bot's space tools take My files without its `mine/` (docs/space.md).
        let rest = path.strip_prefix("mine/").unwrap_or(path);
        genmubot_client_core::i18n::t("资料空间里的「{0}」", &[rest])
    };
    s.ask_in_composer(&format!("{named} "));
    let end = s.composer.text.len();
    s.composer.set_selection(end, end);
    s.composer.focused = true;
}

const NOTES: &str = "AGENTS.md";

pub(super) fn add_menu(s: &State) -> super::menu::Menu {
    let folder = s.space.folder().to_owned();
    let new = |kind: &'static str| {
        let folder = folder.clone();
        move |s: &mut State| {
            super::panels::close(s);
            if let Some(action) = s.space.queue(Op::New {
                folder: folder.clone(),
                kind,
                name: None,
            }) {
                s.dispatch(action);
            }
        }
    };
    let upload = folder.clone();
    let notes = folder.clone();
    // The company space's top holds folders only.
    if folder == "company" {
        return super::menu::Menu::new(200.0)
            .item("space-new-folder", tr("文件夹"), new("folder"))
            .icon(&super::panels::icons::FOLDER);
    }
    super::menu::Menu::new(200.0)
        .item("space-new-page", tr("页面"), new("page"))
        .icon(&super::panels::icons::FILE_TEXT)
        .item("space-new-table", tr("表格"), new("table"))
        .icon(&icons::GRID2_X2)
        .item("space-new-folder", tr("文件夹"), new("folder"))
        .icon(&super::panels::icons::FOLDER)
        // A folder's AGENTS.md comes with its files to every Bot that reads them (docs/space.md).
        .item("space-new-notes", tr("给 Bot 的说明"), move |s| {
            super::panels::close(s);
            if let Some(action) = s.space.queue(Op::Notes(notes.clone())) {
                s.dispatch(action);
            }
        })
        .icon(&super::panels::icons::BOT)
        .item_tx("space-upload", tr("上传"), move |s, tx| {
            super::panels::close(s);
            pick(s, tx, upload.clone(), false, None);
        })
        .icon(&icons::UPLOAD)
        .item_tx("space-import", tr("导入 CSV"), move |s, tx| {
            super::panels::close(s);
            pick(s, tx, folder.clone(), true, None);
        })
        .icon(&icons::GRID2_X2)
}

/// Each picked or dropped file is uploaded separately, imported as a table or added to a cell.
fn upload(
    s: &mut State,
    folder: &str,
    files: Vec<PathBuf>,
    import: bool,
    cell: Option<&(String, String, String)>,
) {
    for file in files {
        let Some(name) = file
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_owned)
        else {
            continue;
        };
        if std::fs::metadata(&file).is_ok_and(|meta| meta.len() > UPLOAD_LIMIT) {
            s.space.error = Some(tr("文件超过 25 MB"));
            continue;
        }
        let folder = folder.to_owned();
        let op = if import {
            Op::Import { folder, name, file }
        } else {
            Op::Upload {
                folder,
                name,
                file,
                cell: cell.cloned(),
            }
        };
        if let Some(action) = s.space.queue(op) {
            s.dispatch(action);
        }
    }
}

fn pick(
    s: &mut State,
    tx: &mut Tx,
    folder: String,
    import: bool,
    cell: Option<(String, String, String)>,
) {
    let take =
        move |s: &mut State, files: Vec<PathBuf>| upload(s, &folder, files, import, cell.as_ref());
    // A CSV is never among the photos.
    let filter = import.then(|| ("CSV".into(), &["csv"][..]));
    super::composer_attachments::dialog(s, tx, tr("上传"), filter, true, !import, take);
}

fn rename(s: &State, k: &Kit, path: &str) -> El {
    let target = path.to_owned();
    let save = move |s: &mut State| {
        let name = s.space.name.text.trim().to_owned();
        if name.is_empty() {
            return;
        }
        if let Some(action) = s.space.queue(Op::Rename {
            path: target.clone(),
            name,
        }) {
            s.dispatch(action);
        }
    };
    let enter = save.clone();
    row()
        .key(format!("space-rename-{path}"))
        .w_full()
        .min_h(44.0)
        .gap(8.0)
        .center_y()
        .child(
            crate::theme::well(
                k,
                TextInput::new(&s.space.name)
                    .label(tr("名称"))
                    .width(None)
                    .height(32.0)
                    .on_edit(|s: &mut State| &mut s.space.name)
                    .on_submit(move |s: &mut State, _| enter(s))
                    .on_key(|s: &mut State, event, _| {
                        if event.key != rune::Key::Escape {
                            return false;
                        }
                        if s.space.name.preedit().is_some() {
                            return true;
                        }
                        s.space.renaming = None;
                        true
                    })
                    .plain()
                    .build(k),
                s.space.name.focused,
            )
            .key("space-rename-input")
            .grow(1.0)
            .min_w(0.0),
        )
        .child(
            crate::theme::Button::new(tr("取消"))
                .control_size(rune_kit::ControlSize::Small)
                .variant(rune_kit::ButtonVariant::Ghost)
                .on_press(|s: &mut State| s.space.renaming = None)
                .build_beside_chat(s, k)
                .key("space-rename-cancel"),
        )
        .child(
            crate::theme::Button::new(tr("保存"))
                .control_size(rune_kit::ControlSize::Small)
                .disabled(!s.ready || s.space.busy() || s.space.name.text.trim().is_empty())
                .on_press(save)
                .build_beside_chat(s, k)
                .key("space-rename-save"),
        )
}

fn image(s: &State, k: &Kit, path: &str) -> El {
    match &s.space.image {
        // A file can carry an image's name and not be one: say so, where it would leave a blank.
        Some((at, Ok(image))) if at == path && image.error().is_some() => {
            super::notice::danger(k, tr("读不了这张图片"))
        }
        Some((at, Ok(image))) if at == path && image.is_ready() => el()
            .key("space-image")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .pixels_fit(image.pixels(), SurfaceFit::Fit),
        Some((at, Err(error))) if at == path => {
            super::notice::danger(k, genmubot_client_core::i18n::t_server(error))
        }
        _ => super::loading(k),
    }
}

/// A file the phone cannot show: its name and size.
fn file(k: &Kit, item: &Value) -> El {
    let size = item["size"]
        .as_u64()
        .map(super::composer_attachments::file_size);
    let lead = mark(item).el(24.0, k);
    col()
        .w_full()
        .child(crate::theme::card(k).min_w(0.0).px(10.0).child(list_row(
            k,
            "space-file",
            lead,
            &title(item),
            k.c.text_base,
            size,
            None,
        )))
}

pub(super) fn confirming_delete(s: &State) -> bool {
    s.space
        .deleting
        .as_ref()
        .is_some_and(|item| item["path"].is_string())
        || (s.space.batch_confirm_delete && !selected_for_batch(s).is_empty())
}

pub(super) fn dismiss_delete(s: &mut State) {
    if !s.space.busy() {
        s.space.deleting = None;
        s.space.batch_confirm_delete = false;
    }
}

pub(super) fn layer(s: &State, k: &Kit, [width, height]: [f32; 2]) -> Option<El> {
    if s.space.deleting.is_none() && s.space.batch_confirm_delete {
        let count = selected_for_batch(s).len();
        if count == 0 {
            return None;
        }
        let title = genmubot_client_core::i18n::t("删除选中的 {0} 项？", &[&count.to_string()]);
        let details = tr("会放进回收站，30 天内可以恢复。");
        let confirm_label = tr("删除");
        let blocked = !s.ready || count > BATCH_LIMIT;
        return Some(
            super::confirm_dialog::Confirm::ask(
                k,
                (&title, &details, &confirm_label),
                ("space-batch-delete-cancel", "space-batch-delete-confirm"),
                (true, s.space.busy(), blocked),
            )
            .overlay(
                (s, k, &details),
                (None, "space-delete", [width, height]),
                |s| s.space.batch_confirm_delete = false,
                |s| {
                    let paths = selected_for_batch(s);
                    if paths.is_empty() {
                        s.space.batch_confirm_delete = false;
                        return;
                    }
                    if paths.len() > BATCH_LIMIT {
                        s.space.batch_confirm_delete = false;
                        s.space.error = Some(BATCH_LIMIT_ERROR.into());
                        return;
                    }
                    if s.space.error.as_deref() == Some(BATCH_LIMIT_ERROR) {
                        s.space.error = None;
                    }
                    if let Some(action) = s.space.queue(Op::Batch {
                        action: "delete",
                        paths,
                        to: None,
                    }) {
                        s.dispatch(action);
                    }
                },
                dismiss_delete,
            ),
        );
    }
    let item = s.space.deleting.as_ref()?;
    let path = item["path"].as_str()?.to_owned();
    // From the trash, for good.
    let purge = item["id"].as_str().map(str::to_owned);
    let folder = item["kind"] == "folder";
    let title = if purge.is_some() {
        genmubot_client_core::i18n::t("彻底删除「{0}」？", &[&title(item)])
    } else {
        genmubot_client_core::i18n::t("删除「{0}」？", &[&title(item)])
    };
    let details = tr(match (&purge, folder) {
        (Some(_), _) => "删除后无法恢复。",
        (None, true) => "里面的东西会一起放进回收站，30 天内可以恢复。",
        (None, false) => "会放进回收站，30 天内可以恢复。",
    });
    let confirm_label = tr(if purge.is_some() {
        "彻底删除"
    } else {
        "删除"
    });
    Some(
        super::confirm_dialog::Confirm::ask(
            k,
            (&title, &details, &confirm_label),
            ("space-delete-cancel", "space-delete-confirm"),
            (true, s.space.busy(), !s.ready),
        )
        .overlay(
            (s, k, &details),
            (None, "space-delete", [width, height]),
            |s| s.space.deleting = None,
            move |s| {
                let op = match &purge {
                    Some(id) => Op::Purge {
                        path: path.clone(),
                        id: id.clone(),
                    },
                    None => Op::Delete(path.clone()),
                };
                if let Some(action) = s.space.queue(op) {
                    s.dispatch(action);
                }
            },
            dismiss_delete,
        ),
    )
}

fn search(s: &State, k: &Kit, edit: &TextEdit) -> El {
    let input = crate::theme::search(
        k,
        TextInput::new(edit)
            .label(tr("搜索"))
            .placeholder(tr("搜索"))
            .on_edit(|s: &mut State| s.space.search.get_or_insert_with(TextEdit::default))
            .on_submit(|s: &mut State, _| find(s))
            .on_key(|s: &mut State, event, _| {
                if event.key != rune::Key::Escape {
                    return false;
                }
                if s.space
                    .search
                    .as_ref()
                    .is_some_and(|edit| edit.preedit().is_some())
                {
                    return true;
                }
                toggle_search(s);
                true
            }),
        edit.focused,
    )
    .key("space-search-input")
    .w_full();
    let found = match &s.space.found {
        None if s
            .space
            .pending
            .iter()
            .any(|r| matches!(r.op, Op::Search { .. })) =>
        {
            Some(super::loading(k))
        }
        None => None,
        Some((_, Err(error))) => Some(super::notice::danger(
            k,
            genmubot_client_core::i18n::t_server(error),
        )),
        Some((_, Ok(items))) if items.is_empty() => Some(empty_note(k, "没有找到")),
        Some((_, Ok(items))) => {
            let rows = items
                .iter()
                .map(|item| {
                    let path = item["path"].as_str().unwrap_or_default();
                    let lead = mark(item).el(24.0, k);
                    let under = item["snippet"]
                        .as_str()
                        .map_or_else(|| place_name(s, path), str::to_owned);
                    let name = match item["bot"].as_str() {
                        Some(bot) => format!("{bot}\u{2003}{}", title(item)),
                        None => title(item),
                    };
                    let target = item.clone();
                    pressable(
                        s,
                        k,
                        list_row(
                            k,
                            format!("space-found-{path}"),
                            lead,
                            &name,
                            k.c.text_base,
                            Some(under),
                            None,
                        )
                        .role("button")
                        .label(name)
                        .focusable(true),
                    )
                    .on_press(move |s: &mut State| go(s, &target))
                })
                .collect();
            Some(listed(k, rows))
        }
    };
    col().w_full().gap(12.0).child(input).children(found)
}

fn moving(s: &State, k: &Kit, item: &Value, writable: bool) -> El {
    let path = item["path"].as_str().unwrap_or_default().to_owned();
    let here = s.space.folder().to_owned();
    let fits = writable
        && here != "company"
        && route(&here).0 == route(&path).0
        && here != parent(&path)
        && here != path
        && !here.starts_with(&format!("{path}/"));
    crate::theme::card(k)
        .key("space-moving")
        .min_w(0.0)
        .px(10.0)
        .py(10.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .flex_wrap()
                .center_y()
                .child(
                    text(genmubot_client_core::i18n::t(
                        "移动「{0}」",
                        &[&title(item)],
                    ))
                    .color(k.c.text_base)
                    .max_lines(1)
                    .grow(1.0)
                    .min_w(0.0),
                )
                .child(
                    crate::theme::Button::new(tr("取消"))
                        .control_size(rune_kit::ControlSize::Small)
                        .variant(rune_kit::ButtonVariant::Ghost)
                        .on_press(|s: &mut State| s.space.moving = None)
                        .build_beside_chat(s, k)
                        .key("space-move-cancel"),
                )
                .child(
                    crate::theme::Button::new(tr("移到这里"))
                        .control_size(rune_kit::ControlSize::Small)
                        .variant(rune_kit::ButtonVariant::Submit)
                        .disabled(!fits || !s.ready || s.space.busy())
                        .on_press(move |s: &mut State| {
                            let to = s.space.folder().to_owned();
                            if let Some(action) = s.space.queue(Op::Move {
                                path: path.clone(),
                                to,
                            }) {
                                s.dispatch(action);
                            }
                        })
                        .build_beside_chat(s, k)
                        .key("space-move-here"),
                ),
        )
}

fn list_viewport(key: &str, inner: El) -> El {
    col()
        .key(key.to_owned())
        .w_full()
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(inner)
}

fn trash(s: &State, k: &Kit) -> El {
    let inner = match &s.space.trash {
        None => super::loading(k),
        Some(Err(error)) => super::notice::danger(k, genmubot_client_core::i18n::t_server(error)),
        Some(Ok(items)) if items.is_empty() => empty_note(k, "回收站是空的"),
        Some(Ok(items)) => {
            let off = !s.ready || s.space.busy();
            let rows = items
                .iter()
                .map(|item| {
                    let id = item["id"].as_str().unwrap_or_default().to_owned();
                    let path = item["path"].as_str().unwrap_or_default().to_owned();
                    let lead = mark(item).el(24.0, k);
                    let (back, mut trashed) = ((path.clone(), id.clone()), item.clone());
                    trashed["trashed"] = true.into();
                    let more_key = format!("space-trash-more-{id}");
                    s.motion.mark_mounted_anchor(&more_key);
                    let menu_item = trashed.clone();
                    let trailing = row()
                        .gap(2.0)
                        .center_y()
                        .child(
                            super::icon_button_off_corner(
                                format!("space-restore-{id}"),
                                tr("恢复"),
                                &icons::UNDO,
                                28.0,
                                crate::theme::radius::XS,
                                k,
                                off,
                                move |s| {
                                    let (path, id) = back.clone();
                                    if let Some(action) = s.space.queue(Op::Restore { path, id }) {
                                        s.dispatch(action);
                                    }
                                },
                            )
                            .help(tr("恢复")),
                        )
                        .child(
                            super::icon_button_off_corner(
                                more_key,
                                tr("更多操作"),
                                &MORE,
                                28.0,
                                crate::theme::radius::XS,
                                k,
                                off,
                                move |s| open_menu(s, &menu_item, None),
                            )
                            .help(tr("更多操作")),
                        );
                    let mut line = list_row(
                        k,
                        format!("space-trashed-{id}"),
                        lead,
                        item["name"].as_str().unwrap_or_default(),
                        k.c.text_base,
                        None,
                        Some(trailing),
                    )
                    // Where it goes back to; beside the name it left the name no room.
                    .help(place_name(s, &path));
                    if !off {
                        line = line.on_secondary_press(move |s, at, _| {
                            open_menu(s, &trashed, Some(at));
                        });
                    }
                    line
                })
                .collect();
            super::grouped(k, rows)
        }
    };
    super::parts::scrollbar(k, list_viewport("space-trash", inner))
}

fn when(at: i64) -> String {
    chrono::DateTime::from_timestamp(at, 0)
        .map(|at| {
            at.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

fn when_relative(at: i64) -> String {
    let Some(ts) = chrono::DateTime::from_timestamp(at, 0) else {
        return String::new();
    };
    let secs = (chrono::Utc::now() - ts).num_seconds();
    if !(0..7 * 86_400).contains(&secs) {
        when(at)
    } else if secs < 60 {
        tr("刚刚")
    } else if secs < 3600 {
        genmubot_client_core::i18n::t("{0} 分钟前", &[&(secs / 60).to_string()])
    } else if secs < 86_400 {
        genmubot_client_core::i18n::t("{0} 小时前", &[&(secs / 3600).to_string()])
    } else {
        genmubot_client_core::i18n::t("{0} 天前", &[&(secs / 86_400).to_string()])
    }
}

fn recent_source(s: &State, item: &Value) -> String {
    let path = item["path"].as_str().unwrap_or_default();
    let source = item["source"].as_str().unwrap_or_else(|| {
        if path.starts_with("company/") {
            "company"
        } else if outputs(path) {
            "outputs"
        } else {
            "mine"
        }
    });
    match source {
        "company" => tr("公司空间"),
        "outputs" => {
            let bot_name = item
                .str_nonempty("bot_name")
                .map(str::to_owned)
                .or_else(|| {
                    let bot_id = item["bot"]
                        .as_str()
                        .or_else(|| path.strip_prefix("bots/")?.split('/').next())?;
                    s.bots
                        .iter()
                        .find(|b| b["id"].as_str() == Some(bot_id))
                        .and_then(|b| b["name"].as_str())
                        .map(str::to_owned)
                        .or_else(|| Some(bot_id.to_owned()))
                })
                .unwrap_or_else(|| tr("Bot"));
            genmubot_client_core::i18n::t("{0} 的成果物", &[&bot_name])
        }
        _ => tr("我的资料"),
    }
}

fn recent(s: &State, k: &Kit) -> El {
    let inner = match &s.space.recent {
        None => super::loading(k),
        Some(Err(error)) => col()
            .w_full()
            .gap(6.0)
            .child(super::notice::danger(
                k,
                genmubot_client_core::i18n::t_server(error),
            ))
            .child(
                crate::theme::Button::new(tr("重试"))
                    .compact()
                    .on_press(|s: &mut State| s.space.recent = None)
                    .build_beside_chat(s, k)
                    .key("space-recent-retry")
                    .self_start(),
            ),
        Some(Ok(items)) if items.is_empty() => empty_note(k, "最近没有修改记录"),
        Some(Ok(items)) => {
            let phone = cfg!(any(target_os = "ios", target_os = "android"));
            let rows: Vec<El> = items
                .iter()
                .map(|item| {
                    let path = item["path"].as_str().unwrap_or_default().to_owned();
                    let kind = item["kind"].as_str().unwrap_or_default();
                    let name = title(item);
                    let source_label = recent_source(s, item);
                    let meta = [
                        item["modified"].as_i64().map(when_relative),
                        item["size"]
                            .as_u64()
                            .filter(|_| kind != "folder")
                            .map(super::composer_attachments::file_size),
                    ]
                    .into_iter()
                    .flatten()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join("\u{2003}");
                    let mut menu_item = item.clone();
                    menu_item["edit"] = false.into();
                    let has_menu = (!phone && kind != "folder")
                        || (can_talk_about(&path) && page::reader(s).is_some());
                    let more = (has_menu && phone).then(|| {
                        let target = menu_item.clone();
                        icon_button_off(
                            format!("space-more-{path}"),
                            tr("菜单"),
                            &MORE,
                            28.0,
                            k,
                            !s.ready || s.space.busy(),
                            move |s| open_menu(s, &target, None),
                        )
                    });
                    let said = format!("{source_label}\u{2003}{meta}");
                    let mut sub = row().gap(8.0).center_y().min_w(0.0).child(
                        text(source_label)
                            .key(format!("space-recent-source-{path}"))
                            .font(font(k, 12.0, 400.0))
                            .color(k.c.text_muted)
                            .max_lines(1),
                    );
                    if !meta.is_empty() {
                        sub = sub.child(
                            text(meta)
                                .font(font(k, 12.0, 400.0))
                                .color(k.c.text_muted)
                                .max_lines(1)
                                .shrink()
                                .min_w(0.0),
                        );
                    }
                    let title = text(name.clone())
                        .font(font(k, 13.0, 500.0).lh(crate::theme::line(k, 13.0 * 1.4)))
                        .color(k.c.text_base)
                        .truncate_middle();
                    let words = super::titled_with(k, title, &said, sub);
                    let mut line = row()
                        .key(format!("space-recent-item-{path}"))
                        .w_full()
                        .min_h(44.0)
                        .py(4.0)
                        .gap(8.0)
                        .center_y()
                        .radius(crate::theme::radius::MD)
                        .role("button")
                        .label(name)
                        .focusable(true)
                        .child(tile(k, mark(item)))
                        .child(words);
                    if let Some(more) = more {
                        line = line.child(more);
                    }
                    let target = item.clone();
                    let mut line =
                        pressable(s, k, line).on_press(move |s: &mut State| go(s, &target));
                    if has_menu {
                        line = line.on_secondary_press(move |s: &mut State, at, _| {
                            open_menu(s, &menu_item, Some(at))
                        });
                    }
                    line
                })
                .collect();
            listed(k, rows)
        }
    };
    super::parts::scrollbar(k, list_viewport("space-recent-list", inner))
}

fn history(s: &State, k: &Kit, path: &str) -> El {
    if let Some((id, text)) = &s.space.version {
        return version(s, k, path, id, text);
    }
    let inner = match &s.space.versions {
        None => super::loading(k),
        Some(Err(error)) => super::notice::danger(k, genmubot_client_core::i18n::t_server(error)),
        Some(Ok(versions)) if versions.is_empty() => empty_note(k, "还没有更早的版本"),
        Some(Ok(versions)) => {
            let rows = versions
                .iter()
                .map(|version| {
                    let id = version["id"].as_str().unwrap_or_default().to_owned();
                    let at = when(version["at"].as_i64().unwrap_or_default());
                    let who: Vec<&str> = version
                        .list("who")
                        .iter()
                        .filter_map(Value::as_str)
                        .collect();
                    let lead = rune::icon(&HISTORY, 20.0)
                        .color(k.c.icon_base)
                        .a11y_hidden();
                    let look = (path.to_owned(), id.clone());
                    goes_on_typing(
                        s,
                        super::list_row::states_with_corner(
                            k,
                            list_row(
                                k,
                                format!("space-version-{id}"),
                                lead,
                                &at,
                                k.c.text_base,
                                (!who.is_empty()).then(|| who.join(&tr("、"))),
                                None,
                            )
                            .px(6.0)
                            .mx(-6.0)
                            .role("button")
                            .label(at)
                            .focusable(true),
                            false,
                            crate::theme::radius::XS,
                        ),
                    )
                    .on_press(move |s: &mut State| {
                        let (path, id) = look.clone();
                        s.space.looked = Some(id.clone());
                        // A spreadsheet file's version is put back whole, not read here.
                        if spreadsheet(&path) {
                            s.space.version = Some((id, Ok(String::new())));
                        } else if let Some(action) = s.space.queue(Op::HistoryVersion { path, id })
                        {
                            s.dispatch(action);
                        }
                    })
                })
                .collect();
            super::grouped(k, rows)
        }
    };
    super::parts::dialog_scroll(k, list_viewport("space-history-list", inner))
}

fn version(s: &State, k: &Kit, path: &str, id: &str, said: &Result<String, String>) -> El {
    let said = match said {
        Err(error) => return super::notice::danger(k, genmubot_client_core::i18n::t_server(error)),
        Ok(said) => said,
    };
    let whole = spreadsheet(path);
    let body = if path.ends_with(".table") {
        text(table_lines(said))
            .color(k.c.text_base)
            .wrap_anywhere()
            .w_full()
    } else {
        signed(k, said, &s.space.owners)
    };
    // The oldest version has nothing before it to take its change back to.
    let first = s
        .space
        .versions
        .as_ref()
        .and_then(|v| v.as_ref().ok()?.last()?["id"].as_str())
        == Some(id);
    let off = !s.ready || s.space.busy();
    let send = |undo: bool| {
        let (path, id) = (path.to_owned(), id.to_owned());
        move |s: &mut State| {
            let op = Op::VersionBack {
                path: path.clone(),
                id: id.clone(),
                undo,
            };
            if let Some(action) = s.space.queue(op) {
                s.dispatch(action);
            }
        }
    };
    let mut buttons = row().gap(8.0).flex_wrap().self_start();
    if !whole && !first {
        buttons = buttons.child(
            crate::theme::Button::new(tr("撤销这次改动"))
                .control_size(rune_kit::ControlSize::Small)
                .variant(rune_kit::ButtonVariant::Ghost)
                .disabled(off)
                .on_press(send(true))
                .build_beside_chat(s, k)
                .key("space-version-undo"),
        );
    }
    buttons = buttons.child(
        crate::theme::Button::new(tr("恢复这一版"))
            .control_size(rune_kit::ControlSize::Small)
            .variant(rune_kit::ButtonVariant::Submit)
            .disabled(off)
            .on_press(send(false))
            .build_beside_chat(s, k)
            .key("space-version-back"),
    );
    if whole {
        return col().w_full().child(buttons);
    }
    let version = list_viewport(
        "space-version",
        crate::theme::card(k)
            .min_w(0.0)
            .px(12.0)
            .py(12.0)
            .child(body),
    );
    col()
        .w_full()
        .gap(12.0)
        .min_h(0.0)
        .child(super::parts::dialog_scroll(k, version).grow(1.0))
        .child(buttons)
}

fn spreadsheet(path: &str) -> bool {
    genmubot_client_core::collab::sheet::kind_of(path).is_some()
}

/// A page version with, beside each run of lines, who wrote them; plain when nobody is known.
fn signed(k: &Kit, said: &str, owners: &[String]) -> El {
    let lines: Vec<&str> = said.lines().collect();
    if owners.len() != lines.len() || owners.iter().all(String::is_empty) {
        return text(said.to_owned())
            .color(k.c.text_base)
            .wrap_anywhere()
            .w_full();
    }
    let mut runs = col().w_full().gap(6.0);
    let mut at = 0;
    while at < lines.len() {
        let end = (at..lines.len())
            .find(|&i| owners[i] != owners[at])
            .unwrap_or(lines.len());
        runs = runs.child(
            row()
                .w_full()
                .gap(10.0)
                .child(
                    text(owners[at].clone())
                        .font(font(k, 12.0, 400.0))
                        .color(k.c.text_weak)
                        .max_lines(1)
                        .w(72.0)
                        .key(format!("space-version-who-{at}")),
                )
                .child(
                    text(lines[at..end].join("\n"))
                        .color(k.c.text_base)
                        .wrap_anywhere()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );
        at = end;
    }
    runs
}

fn table_lines(text: &str) -> String {
    let Ok(table) = genmubot_client_core::collab::table::parse(text) else {
        return String::new();
    };
    table
        .rows
        .iter()
        .map(|row| {
            table
                .fields
                .iter()
                .filter_map(|field| {
                    let shown = match row.cells.get(&field.id)? {
                        Value::String(text) => text.clone(),
                        Value::Array(all) => all
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(", "),
                        Value::Null => return None,
                        other => other.to_string(),
                    };
                    (!shown.is_empty()).then(|| format!("{}: {shown}", field.name))
                })
                .collect::<Vec<_>>()
                .join("\u{2003}")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Solar history (line): a document's earlier versions.
static HISTORY: rune::Icon = rune::Icon {
    name: "web-History",
    view: 24.0,
    body: r#"<path stroke-width="1.8" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" d="M12 8V12L14.5 14.5"/><path stroke-width="1.8" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" d="M5.6 5.6C7.2 4 9.5 3 12 3C17 3 21 7 21 12C21 17 17 21 12 21C7 21 3 17 3 12"/><path stroke-width="1.8" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" d="M5.5 2.5V6H9"/>"#,
};

static MORE: rune::Icon = rune::Icon {
    name: "web-MenuDots",
    view: 24.0,
    body: r#"<circle fill="currentColor" cx="5" cy="12" r="1.6"/><circle fill="currentColor" cx="12" cy="12" r="1.6"/><circle fill="currentColor" cx="19" cy="12" r="1.6"/>"#,
};

#[cfg(test)]
impl State {
    /// The path the pane shows in place of a folder.
    pub(crate) fn space_shown(&self) -> Option<String> {
        self.space.shown.as_ref()?["path"]
            .as_str()
            .map(str::to_owned)
    }
}

#[cfg(test)]
mod tests;
