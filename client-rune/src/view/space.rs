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
    if matches!(kind, Some("table" | "image")) || shown.is_some_and(sheet::is_sheet) {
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
    /// Cells typed into the Excel or CSV file at `path`, written into the file itself.
    SheetSave {
        path: String,
        edits: Vec<genmubot_client_core::collab::sheet::Edit>,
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
}

#[derive(Debug)]
pub(crate) enum Reply {
    Json(Value),
    Bytes(Vec<u8>),
    Sheet(Box<genmubot_client_core::collab::sheet::Book>),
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
    batch_moving: bool,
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
    /// The Excel and CSV files open, by path ([`sheet::PREVIEW`] for a chat attachment), and
    /// the backend what is typed in them is for.
    sheets: HashMap<String, sheet::Doc>,
    sheets_for: Option<u32>,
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

    // A file is in its card, so the pane keeps the actions of its folder.
    fn inside(&self) -> Option<&Value> {
        self.shown.as_ref().filter(|item| !carded(item))
    }

    fn can_add(&self) -> bool {
        self.inside().is_none() && matches!(self.listings.get(self.folder()), Some(Ok((_, true))))
    }

    fn show_recent(&self) -> bool {
        self.inside()
            .map_or_else(|| self.trail.is_empty(), |item| item["kind"] == "recent")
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
        // What was typed and not saved outlives a dropped connection to the same backend; it
        // goes out again once the file is read back. Another backend's files are other files.
        if session.is_none() || session == self.sheets_for {
            self.sheets.values_mut().for_each(sheet::Doc::reconnected);
        } else {
            self.sheets.clear();
        }
        self.sheets_for = session.or(self.sheets_for);
    }

    fn queue(&mut self, op: Op) -> Option<Action> {
        let session = self.session?;
        if self.pending.iter().any(|request| request.op == op) {
            return None;
        }
        let request = Request {
            session,
            generation: self.generation,
            op,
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

    fn exit_selection(&mut self) {
        self.selecting = false;
        self.selected_paths.clear();
        self.batch_moving = false;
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
    if let Some(existing) = listing["items"]
        .as_array()
        .into_iter()
        .flatten()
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
                    if let Some(arr) = reply["failed"].as_array_mut() {
                        for entry in arr {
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
            let bytes = std::fs::read(file).map_err(|error| error.to_string())?;
            upload(folder, name, bytes)
        }
        Op::Paste { folder, name, bytes, .. } => upload(folder, name, bytes.clone()),
        Op::Save { name, text } => upload("mine", name, text.clone().into_bytes()),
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
            let bytes = std::fs::read(file).map_err(|error| error.to_string())?;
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
                .map(|book| Reply::Sheet(Box::new(book)))
        }
        Op::SheetSave { path, edits } => {
            let (base, rest) = route(path);
            let mut body = serde_json::json!({"path": rest, "edits": edits});
            // The entry knows who is asking; this server takes the name beside the caret.
            if base == "/space" {
                body["name"] = caret_name().into();
            }
            post(path, "sheet", body)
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
        for item in listing["items"].as_array().into_iter().flatten() {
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
            Ok(Reply::Json(_) | Reply::Sheet(_)) => s.release_attachment(&scope, &key),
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
        return false;
    };
    space.pending.swap_remove(at);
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
            if path == "company" {
                let was = space.company;
                let has_company = listing.is_ok();
                space.company = Some(has_company);
                if has_company && was != Some(true) {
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
                    }
                    Err(_) => space.selected_paths.clear(),
                }
                if space.selected_paths.is_empty() {
                    space.batch_moving = false;
                    space.batch_confirm_delete = false;
                }
            }
            space.insert_listing(path.clone(), listing);
            arrive(s, &path);
        }
        (Op::List(path), Err(error)) => {
            if path == "company" {
                space.company = Some(false);
            }
            if space.selecting && space.folder() == path {
                space.selected_paths.clear();
                space.batch_moving = false;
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
                    notes.people = value["people"]
                        .as_array()
                        .into_iter()
                        .flatten()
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
        (Op::Batch { action, paths, to }, Ok(Reply::Json(value))) => {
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
            let succeeded: Vec<String> = value["succeeded"]
                .as_array()
                .into_iter()
                .flatten()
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
            if let Some(shown_path) = shown.as_deref() {
                if action == "delete" && succeeded.iter().any(|p| path_at_or_under(shown_path, p)) {
                    s.space.shown = None;
                } else if action == "move"
                    && let Some(dest) = to.as_deref()
                    && let Some(moved_root) =
                        succeeded.iter().find(|p| path_at_or_under(shown_path, p))
                {
                    let base = moved_root.rsplit('/').next().unwrap_or(moved_root.as_str());
                    let moved_to = if dest.is_empty() {
                        base.to_owned()
                    } else {
                        format!("{dest}/{base}")
                    };
                    let suffix = shown_path
                        .strip_prefix(moved_root.as_str())
                        .unwrap_or_default();
                    let new_path = format!("{moved_to}{suffix}");
                    if let Some(mut item) = s.space.shown.clone() {
                        item["path"] = new_path.clone().into();
                        if item["kind"] == "history" {
                            if item["of"].is_object() {
                                item["of"]["path"] = new_path.into();
                            }
                            s.space.versions = None;
                            s.space.version = None;
                        }
                        show_moved(s, shown_path, item);
                    }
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
                    Ok(Reply::Json(value)) => value["owners"]
                        .as_array()
                        .into_iter()
                        .flatten()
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
            space.batch_moving = false;
            space.batch_confirm_delete = false;
            space.error = Some(error);
        }
        _ => {}
    }
    true
}

/// Apply the receipt only to the item that was moved. Its live notice may arrive next frame.
fn show_moved(s: &mut State, from: &str, item: Value) {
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

/// Opens `path` for editing, with everyone else who has it open. It stays open until [`close`].
pub(crate) fn open(s: &mut State, path: &str) {
    if s.documents.contains_key(path) || !s.opening.insert(path.to_owned()) {
        return;
    }
    s.dispatch(Action::OpenDocument(path.to_owned()));
}

/// Closing it takes this caret away for everyone else.
pub(crate) fn close(s: &mut State, path: &str) {
    s.opening.remove(path);
    s.documents.remove(path);
}

/// Every frame: reads what the pane shows, keeps the shown page or table open with the
/// server, and drains news flags from open live documents (which wake the UI via
/// `Event::DocumentChanged` instead of polling on a timer).
pub(crate) fn poll(s: &mut State, tx: &mut Tx) -> bool {
    keep_live(s);
    sheet::keep(s);
    let changed = read(s, tx);
    grid::keep_links(s);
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
        s.space.begin(session);
        for editor in s.pages.values_mut() {
            editor.ask = None;
            editor.restoring = None;
            editor.compact_base = None;
        }
    }
    if session.is_none() || !shown(s) {
        if !shown(s) {
            s.space.exit_selection();
        }
        if !shown(s) && !card_open(s) {
            s.space.clear_pictures();
        }
        return changed;
    }
    let folder = s.space.folder().to_owned();
    let mut wanted = Vec::new();
    if !s.space.listings.contains_key(&folder) || s.space.seen.as_ref() != Some(&folder) {
        if s.space.seen.as_ref() != Some(&folder) {
            s.space.exit_selection();
        }
        s.space.seen = Some(folder.clone());
        wanted.push(Op::List(folder.clone()));
    }
    if folder.is_empty() && s.team().is_some() && s.space.company.is_none() {
        wanted.push(Op::List("company".into()));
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
        .filter(|item| matches!(item["kind"].as_str(), Some("page" | "table")))
        .and_then(|item| item["path"].as_str())
        .filter(|_| s.ready && s.backend_session.is_some())
        .filter(|_| card_open(s))
}

/// The shown page or table stays open with the server while its card is up; closing it closes it.
fn keep_live(s: &mut State) {
    let want = shown_document(s).map(str::to_owned);
    if want.is_some() && follow(s) {
        return;
    }
    s.space.move_ack = None;
    if s.space.live != want {
        if let Some(old) = s.space.live.take() {
            close(s, &old);
        }
        s.space.live = want.clone();
    }
    if let Some(path) = want {
        open(s, &path);
    }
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

fn valid_link_path(path: &str) -> Option<String> {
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
        .join(" / ")
}

pub(crate) fn title(item: &Value) -> String {
    // A file's history names the file after the word, so a long name is what gets cut.
    if item["kind"] == "history" && item["of"].is_object() {
        return genmubot_client_core::i18n::t("历史 · {0}", &[&title(&item["of"])]);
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
            s.space.exit_selection();
            s.space.trail.push((path.to_owned(), title(&normalized)));
        }
        "page" | "table" | "image" => s.space.shown = Some(normalized),
        _ if sheet::is_sheet(&normalized) => s.space.shown = Some(normalized),
        "trash" => {
            s.space.exit_selection();
            s.space.trash = None;
            s.space.shown = Some(normalized);
        }
        "recent" => {
            s.space.exit_selection();
            s.space.recent = None;
            s.space.shown = Some(serde_json::json!({
                "path": "recent",
                "name": "最近成果与修改",
                "kind": "recent",
                "fixed": true,
            }));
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
fn go(s: &mut State, item: &Value) {
    let path = item["path"].as_str().unwrap_or_default();
    s.space.exit_selection();
    s.space.trail = trail_of(s, parent(path));
    s.space.shown = None;
    s.space.search = None;
    s.space.found = None;
    s.space.asked = None;
    press(s, item);
}

fn back(s: &mut State) {
    s.space.close_menus();
    s.space.exit_selection();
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
    s.space.exit_selection();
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

fn toggle_recent(s: &mut State) {
    s.space.close_menus();
    s.space.exit_selection();
    s.space.error = None;
    s.space.search = None;
    s.space.found = None;
    s.space.asked = None;
    if s.space
        .shown
        .as_ref()
        .is_some_and(|item| item["kind"] == "recent")
    {
        s.space.shown = None;
    } else {
        s.space.recent = None;
        s.space.shown = Some(serde_json::json!({
            "path": "recent",
            "name": "最近成果与修改",
            "kind": "recent",
            "fixed": true,
        }));
    }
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

fn open_add(s: &mut State) {
    s.space.close_menus();
    s.panel = Some(ADD.into());
    s.menu_at = None;
}

pub(super) fn desktop_menu(s: &State) -> super::menu::Menu {
    let mut menu = super::menu::Menu::new(200.);
    if s.space.show_recent() {
        menu = menu.item("space-recent", tr("最近"), |s| {
            super::panels::close(s);
            toggle_recent(s);
        });
    }
    if s.space.can_add() {
        menu = menu
            .item(ADD, tr("新建"), |s| {
                super::panels::close(s);
                open_add(s);
            })
            .disabled(!s.ready || s.space.busy());
    }
    menu
}

pub(super) fn pane(s: &State, k: &Kit) -> El {
    let space = &s.space;
    let desktop = super::island_dock::detached(s, BOOKMARK);
    let inside = space.inside();
    let writable = space.can_add();
    let deep = inside.is_some() || !space.trail.is_empty();
    let listing = space.listings.get(space.folder());
    let name = match inside {
        Some(item) => title(item),
        None => space
            .trail
            .last()
            .map_or_else(|| tr("资料空间"), |(_, name)| name.clone()),
    };
    let mut header = header("space-header");
    // Inside a folder the title is the way back; the trash and a folder's permissions are not
    // folders, and keep the arrow.
    if inside.is_some() {
        header = header.child(icon_button(
            "space-back",
            tr("返回"),
            &icons::ARROW_LEFT,
            28.0,
            k,
            back,
        ));
    }
    header = header
        .child(if inside.is_none() && deep {
            crumbs(s, k, name)
        } else {
            heading(s, k, "space-title", name, deep)
        })
        .children((!desktop && space.show_recent()).then(|| {
            icon_button(
                "space-recent",
                tr("最近"),
                &icons::CLOCK,
                28.0,
                k,
                toggle_recent,
            )
        }))
        .children(inside.is_none().then(|| {
            icon_button(
                "space-search",
                tr("搜索"),
                &icons::SEARCH,
                28.0,
                k,
                toggle_search,
            )
        }))
        .children((!desktop && writable).then(|| {
            s.motion.mark_mounted_anchor(ADD);
            icon_button_off(
                ADD,
                tr("新建"),
                &icons::PLUS,
                28.0,
                k,
                !s.ready || space.busy(),
                open_add,
            )
        }));
    let header = if desktop {
        header.children(super::island_dock::desktop_keys(
            k,
            BOOKMARK,
            "space-minimize",
            28.0,
        ))
    } else {
        header.child(icon_button(
            "space-minimize",
            tr("最小化"),
            &icons::MINIMIZE2,
            28.0,
            k,
            |s| {
                s.space.exit_selection();
                super::island_dock::minimize(s, BOOKMARK);
            },
        ))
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
        .child(super::island_dock::drag_header(s, header, BOOKMARK));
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
    let mut header = super::reader::bar("space-card-header");
    if versions {
        header = header.child(icon_button(
            "space-card-back",
            tr("返回"),
            &icons::ARROW_LEFT,
            28.0,
            k,
            back,
        ));
    }
    header = header
        // A title after a leading key keeps 4pt from it.
        .child(
            super::reader::title(s, k, "space-card-title", title(item)).ml(if versions {
                4.0
            } else {
                0.0
            }),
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
                            28.0,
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
        .children(
            ((matches!(kind, "page" | "table") || sheet::is_sheet(item))
                && page::memory_scope(path).is_none())
            .then(|| icon_button("space-history", tr("历史"), &HISTORY, 28.0, k, open_history)),
        )
        .child(super::full_key(s, k))
        .child(icon_button(
            "space-card-close",
            tr("关闭面板"),
            &icons::X,
            28.0,
            k,
            close_card,
        ));
    // The notes over the file keep the reading layout's sides; the file sets its own.
    let mut notes = notices(s, k, col().w_full().gap(12.0).px(super::reader::SIDE));
    if path.ends_with(".table")
        && let Some(note) = page::changed_note(s, k, path)
    {
        notes = notes.child(note);
    }
    let shown = match kind {
        "page" => page::view(s, k, path),
        "table" => grid::view(s, k, path),
        "image" => image(s, k, path),
        "history" => history(s, k, path),
        _ if sheet::is_sheet(item) => {
            let writable = matches!(s.space.listings.get(parent(path)), Some(Ok((_, true))));
            sheet::view(s, k, path, writable)
        }
        _ => file(k, item),
    };
    // A page keeps its own column (page::view); a table, a sheet or a picture runs the card's
    // width; the rest read in the column.
    let shown = shown.grow(1.0).min_h(0.0);
    let shown = if kind == "page" {
        shown
    } else if matches!(kind, "table" | "image") || sheet::is_sheet(item) {
        super::reader::bleed(shown)
    } else {
        super::reader::column(shown)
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
fn header(key: &str) -> El {
    row()
        .key(key)
        .w_full()
        .min_h(36.0)
        .center_y()
        .gap(2.0)
        .pl(12.0)
        .pr(6.0)
        .pt(6.0)
        .pb(4.0)
}

fn heading(s: &State, k: &Kit, key: &str, name: String, after_key: bool) -> El {
    text(name)
        .key(key)
        .role("heading")
        .font(crate::theme::title_font(s, k))
        .color(k.c.text_base)
        // A title after a leading key keeps 4pt from it.
        .ml(if after_key { 4.0 } else { 0.0 })
        .max_lines(1)
        .grow(1.0)
        .min_w(0.0)
}

/// The title as a path, as Windows 11's settings write theirs: the folder above in the muted
/// ink, a chevron, this folder. Folders further up are behind a … key with no chevron of its
/// own: the pane is narrow, and the line never wraps.
fn crumbs(s: &State, k: &Kit, name: String) -> El {
    let depth = s.space.trail.len();
    let font = crate::theme::title_font(s, k);
    let chevron = || {
        rune::icon(&icons::CHEVRON_RIGHT, 13.0)
            .color(k.c.text_muted)
            .a11y_hidden()
    };
    let above = match depth.checked_sub(2) {
        Some(at) => s.space.trail[at].1.clone(),
        None => tr("资料空间"),
    };
    let crumb = |key: &str, label: String, shown: El| {
        row()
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
            crumb(CRUMBS, tr("上一级"), rune::icon(&icons::DOTS, 16.0))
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
            .min_w(72.0),
    )
}

/// The folders above the one the title's path shows, from the top down.
pub(super) fn crumbs_menu(s: &State) -> super::menu::Menu {
    let above = s.space.trail.len().saturating_sub(2);
    let names = std::iter::once(tr("资料空间"))
        .chain(s.space.trail[..above].iter().map(|(_, name)| name.clone()));
    names
        .enumerate()
        .fold(super::menu::Menu::new(240.0), |menu, (depth, name)| {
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
                .join(" / ");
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
            .join(" / ");
        push(path, label);
    }
    out
}

fn selection_toolbar<'a>(s: &State, k: &Kit, selectable: impl Iterator<Item = &'a str>) -> El {
    let space = &s.space;
    if !space.selecting {
        return row()
            .key("space-folder-toolbar")
            .w_full()
            .center_y()
            .child(el().grow(1.0))
            .child(
                crate::theme::Button::new(tr("多选"))
                    .control_size(rune_kit::ControlSize::Small)
                    .variant(rune_kit::ButtonVariant::Ghost)
                    .disabled(!s.ready || space.busy())
                    .on_press(|s: &mut State| {
                        s.space.close_menus();
                        s.space.moving = None;
                        s.space.selecting = true;
                        s.space.selected_paths.clear();
                        s.space.batch_moving = false;
                        s.space.batch_confirm_delete = false;
                    })
                    .build(k)
                    .key("space-select-toggle"),
            );
    }
    let can_move = space.folder() != "company";
    // Only the first batch and one extra path (for the limit warning) are needed.
    let mut count = 0;
    let mut all_paths = Vec::new();
    for path in selectable {
        count += usize::from(space.selected_paths.contains(path));
        if all_paths.len() <= BATCH_LIMIT {
            all_paths.push(path.to_owned());
        }
    }
    let all_selected = count >= all_paths.len().min(BATCH_LIMIT);
    let off = !s.ready || space.busy() || count == 0 || count > BATCH_LIMIT;
    let mut bar = col().key("space-selection-bar").w_full().gap(8.0).child(
        crate::theme::card(k)
            .min_w(0.0)
            .px(10.0)
            .py(8.0)
            .gap(8.0)
            .child(
                row()
                    .w_full()
                    .gap(6.0)
                    .center_y()
                    .child(
                        text(genmubot_client_core::i18n::t(
                            "已选 {0} 项",
                            &[&count.to_string()],
                        ))
                        .key("space-selected-count")
                        .font(font(k, 13.0, 500.0))
                        .color(k.c.text_base)
                        .max_lines(1)
                        .grow(1.0)
                        .min_w(0.0),
                    )
                    .child(
                        crate::theme::Button::new(tr(if all_selected {
                            "取消全选"
                        } else {
                            "全选"
                        }))
                        .control_size(rune_kit::ControlSize::Small)
                        .variant(rune_kit::ButtonVariant::Ghost)
                        .on_press(move |s: &mut State| {
                            if all_selected {
                                s.space.selected_paths.clear();
                                s.space.batch_moving = false;
                                s.space.batch_confirm_delete = false;
                                if s.space.error.as_deref() == Some(BATCH_LIMIT_ERROR) {
                                    s.space.error = None;
                                }
                            } else if all_paths.len() > BATCH_LIMIT {
                                s.space.selected_paths =
                                    all_paths.iter().take(BATCH_LIMIT).cloned().collect();
                                s.space.error = Some(BATCH_LIMIT_ERROR.into());
                            } else {
                                s.space.selected_paths = all_paths.iter().cloned().collect();
                                if s.space.error.as_deref() == Some(BATCH_LIMIT_ERROR) {
                                    s.space.error = None;
                                }
                            }
                        })
                        .build(k)
                        .key("space-select-all"),
                    )
                    .child(
                        crate::theme::Button::new(tr("完成"))
                            .control_size(rune_kit::ControlSize::Small)
                            .variant(rune_kit::ButtonVariant::Ghost)
                            .on_press(|s: &mut State| s.space.exit_selection())
                            .build(k)
                            .key("space-select-done"),
                    ),
            )
            .child(
                row()
                    .w_full()
                    .gap(6.0)
                    .center_y()
                    .children(can_move.then(|| {
                        crate::theme::Button::new(tr("移动"))
                            .control_size(rune_kit::ControlSize::Small)
                            .variant(rune_kit::ButtonVariant::Neutral)
                            .disabled(off)
                            .on_press(|s: &mut State| {
                                s.space.batch_confirm_delete = false;
                                s.space.batch_moving = !s.space.batch_moving;
                            })
                            .build(k)
                            .key("space-batch-move")
                    }))
                    .child(
                        crate::theme::Button::new(tr("删除"))
                            .control_size(rune_kit::ControlSize::Small)
                            .variant(rune_kit::ButtonVariant::Danger)
                            .disabled(off)
                            .on_press(|s: &mut State| {
                                s.space.batch_moving = false;
                                s.space.batch_confirm_delete = !s.space.batch_confirm_delete;
                            })
                            .build(k)
                            .key("space-batch-delete"),
                    ),
            ),
    );
    if can_move && space.batch_moving && count > 0 {
        let destinations = batch_destinations(s);
        let mut picker = crate::theme::card(k)
            .key("space-batch-move-picker")
            .min_w(0.0)
            .px(10.0)
            .py(8.0)
            .gap(6.0)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(
                        text(genmubot_client_core::i18n::t(
                            "将选中的 {0} 项移到…",
                            &[&count.to_string()],
                        ))
                        .font(font(k, 13.0, 500.0))
                        .color(k.c.text_base)
                        .max_lines(1)
                        .grow(1.0)
                        .min_w(0.0),
                    )
                    .child(
                        crate::theme::Button::new(tr("取消"))
                            .control_size(rune_kit::ControlSize::Small)
                            .variant(rune_kit::ButtonVariant::Ghost)
                            .on_press(|s: &mut State| s.space.batch_moving = false)
                            .build(k)
                            .key("space-batch-move-cancel"),
                    ),
            );
        if destinations.is_empty() {
            picker = picker.child(
                text(tr("没有可移入的文件夹"))
                    .font(font(k, 12.0, 400.0))
                    .color(k.c.text_muted),
            );
        } else {
            let mut choices = col().w_full().gap(2.0);
            for (dest, label) in destinations {
                let target = dest.clone();
                let item = pressable(
                    k,
                    row()
                        .key(format!("space-batch-move-to-{dest}"))
                        .w_full()
                        .h(32.0)
                        .gap(8.0)
                        .center_y()
                        .radius(crate::theme::radius::MD)
                        .role("button")
                        .label(label.clone())
                        .focusable(true)
                        .child(
                            rune::icon(&super::panels::icons::FOLDER, 16.0)
                                .color(k.c.text_weak)
                                .a11y_hidden(),
                        )
                        .child(
                            text(label)
                                .font(font(k, 13.0, 400.0))
                                .color(k.c.text_base)
                                .max_lines(1)
                                .grow(1.0)
                                .min_w(0.0),
                        ),
                )
                .on_press(move |s: &mut State| {
                    if s.space.folder() == "company" {
                        s.space.batch_moving = false;
                        return;
                    }
                    let paths = selected_for_batch(s);
                    if paths.is_empty() {
                        return;
                    }
                    if paths.len() > BATCH_LIMIT {
                        s.space.batch_moving = false;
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
                });
                choices = choices.child(item);
            }
            picker = picker.child(choices);
        }
        bar = bar.child(picker);
    }
    if space.batch_confirm_delete && count > 0 {
        let confirm = crate::theme::card(k)
            .key("space-batch-delete-confirm-bar")
            .min_w(0.0)
            .px(10.0)
            .py(8.0)
            .gap(8.0)
            .child(
                text(genmubot_client_core::i18n::t(
                    "删除选中的 {0} 项？",
                    &[&count.to_string()],
                ))
                .font(font(k, 13.0, 500.0))
                .color(k.c.text_base)
                .wrap_anywhere(),
            )
            .child(
                row()
                    .w_full()
                    .gap(6.0)
                    .center_y()
                    .child(el().grow(1.0))
                    .child(
                        crate::theme::Button::new(tr("取消"))
                            .control_size(rune_kit::ControlSize::Small)
                            .variant(rune_kit::ButtonVariant::Ghost)
                            .on_press(|s: &mut State| s.space.batch_confirm_delete = false)
                            .build(k)
                            .key("space-batch-delete-cancel"),
                    )
                    .child(
                        crate::theme::Button::new(tr("确认删除"))
                            .control_size(rune_kit::ControlSize::Small)
                            .variant(rune_kit::ButtonVariant::Danger)
                            .disabled(off)
                            .on_press(|s: &mut State| {
                                let paths = selected_for_batch(s);
                                if paths.is_empty() {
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
                            })
                            .build(k)
                            .key("space-batch-delete-confirm"),
                    ),
            );
        bar = bar.child(confirm);
    }
    bar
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
                        .control_size(rune_kit::ControlSize::Small)
                        .on_press(move |s: &mut State| {
                            s.space.remove_listing(&path);
                        })
                        .build(k)
                        .key("space-retry")
                        .self_start(),
                );
        }
        Some(Ok((items, writable))) => (items, *writable),
    };
    let list = if !space.folder().is_empty() && items.len() > 60 {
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
                52.0,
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
    };
    let mut selectable = selectable_paths(space.folder(), items, writable).peekable();
    if selectable.peek().is_none() {
        list
    } else {
        col()
            .w_full()
            .gap(8.0)
            .child(selection_toolbar(s, k, selectable))
            .child(list)
    }
}

/// Rows as the Bot list has them: no card and no hairlines, each its own rounded pill under the
/// pointer.
fn listed(_: &Kit, rows: Vec<El>) -> El {
    col().w_full().role("list").gap(2.0).children(rows)
}

/// A list row's states, as a Bot row has them (`list_row::pressable`).
fn pressable(k: &Kit, line: El) -> El {
    super::list_row::states(k, line.px(8.0), false)
}

/// A row's mark where a Bot row has its avatar: a coloured one at the avatar's size, a plain
/// icon on a rounded tile.
fn tile(k: &Kit, mark: marks::Mark) -> El {
    let lead = el().size(36.0, 36.0).center().a11y_hidden();
    if mark.coloured() {
        lead.child(mark.el(32.0, k))
    } else {
        lead.radius(crate::theme::radius::MD)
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
    // Under the name, as a Bot's last message is: when it last changed, and a file's size.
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
    .join(" · ");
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
            (!under.is_empty()).then_some(under),
            None,
        )
        .min_h(52.0);
        if !actions {
            return row_el.px(8.0).opacity(0.6);
        }
        let toggle_path = path.clone();
        return super::list_row::states(
            k,
            row_el
                .px(8.0)
                .role("checkbox")
                .checked(checked)
                .label(title(item))
                .focusable(true),
            checked,
        )
        .on_press(move |s: &mut State| {
            if s.space.selected_paths.remove(&toggle_path) {
                if s.space.error.as_deref() == Some(BATCH_LIMIT_ERROR) {
                    s.space.error = None;
                }
                if selected_for_batch(s).is_empty() {
                    s.space.batch_moving = false;
                    s.space.batch_confirm_delete = false;
                }
            } else if selected_for_batch(s).len() >= BATCH_LIMIT {
                s.space.error = Some(BATCH_LIMIT_ERROR.into());
            } else {
                s.space.selected_paths.insert(toggle_path.clone());
            }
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
        .min_h(52.0)
        .role("button")
        .label(title(item))
        .focusable(true),
    )
    .on_press(move |s: &mut State| press(s, &target));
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
            let at = super::chat_drop::pointer(s, d);
            match d.phase {
                rune::Phase::Down => {}
                rune::Phase::Move => {
                    if d.dx.hypot(d.dy) >= 6.0 || s.space.carried.is_some() {
                        if session == s.space.session && !super::island_dock::detached(s, BOOKMARK)
                        {
                            super::chat_drop::track(s, at, d, |_| {
                                Some(super::chat_drop::Item::File {
                                    path: path.clone(),
                                    name: if folder { shown.clone() } else { name.clone() },
                                    folder,
                                })
                            });
                        }
                        s.space.carried = Some(((at, shown.clone()), icon));
                        tx.instant();
                    } else {
                        tx.live_only();
                    }
                }
                rune::Phase::Up => {
                    let carried = s.space.carried.take().is_some();
                    if !carried {
                        return;
                    }
                    let cancelled = d.cancelled()
                        || super::island_dock::detached(s, BOOKMARK)
                        || session != s.space.session;
                    if super::chat_drop::finish(s, (!cancelled).then_some(at), tx) || cancelled {
                        return;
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

/// A file in the space added to the chat's draft as `name`; a folder as `name`.zip.
pub(crate) fn to_chat(s: &mut State, path: &str, name: &str, folder: bool) {
    let Some(scope) = s.attachment_scope() else {
        s.error = Some(tr("请先选择聊天。"));
        return;
    };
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
    mention_items(s, folder)
}

/// A folder as a scene has it, with no backend to list it.
#[cfg(any(test, feature = "fixtures"))]
pub(crate) fn scene_folder(s: &mut State, path: &str, items: Vec<Value>) {
    s.space.insert_listing(path.into(), Ok((items, false)));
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
    if panel == ADD && super::island_dock::detached(s, BOOKMARK) {
        return Some(format!("island-more-{BOOKMARK}"));
    }
    if matches!(panel, ADD | CRUMBS) {
        return Some(panel.to_owned());
    }
    let path = s.space.menu.as_ref()?["path"].as_str()?;
    s.menu_at.is_none().then(|| format!("space-more-{path}"))
}

pub(super) fn item_menu(s: &State) -> Option<super::menu::Menu> {
    let item = s.space.menu.clone()?;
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
            crate::theme::Button::new(tr("保存"))
                .control_size(rune_kit::ControlSize::Small)
                .disabled(!s.ready || s.space.busy() || s.space.name.text.trim().is_empty())
                .on_press(save)
                .build(k)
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

pub(super) fn dismiss_delete(s: &mut State) {
    if !s.space.busy() {
        s.space.deleting = None;
    }
}

pub(super) fn layer(s: &State, k: &Kit, [width, height]: [f32; 2]) -> Option<El> {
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
    let dialog = super::confirm_dialog::Confirm {
        title: &title,
        body: super::confirm_dialog::consequence(k, details.clone()),
        confirm: &tr(if purge.is_some() {
            "彻底删除"
        } else {
            "删除"
        }),
        danger: true,
        busy: s.space.busy(),
        blocked: !s.ready,
        cancel_key: "space-delete-cancel",
        confirm_key: "space-delete-confirm",
    }
    .build(
        s,
        k,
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
    );
    if super::popout::in_prompt(s) {
        return Some(
            dialog
                .key("space-delete")
                .role("alertdialog")
                .label(title)
                .window_drag(),
        );
    }
    let radius = crate::theme::glass_radius(s);
    let w = 400.0_f32.min(width - 32.0).max(1.0);
    let h = super::confirm_dialog::height(s, k, &title, &details, w)
        .min(height - 32.0)
        .max(1.0);
    let sheet = crate::theme::surface(clip_inside(dialog, [radius; 4]), s, k, 13)
        .corners([radius; 4])
        .key("space-delete")
        .role("alertdialog")
        .label(title)
        .absolute((width - w) * 0.5, (height - h) * 0.5)
        .size(w, h)
        .modal(true, dismiss_delete);
    // As every dialog: what is behind dims and blurs.
    Some(
        el().absolute(0.0, 0.0)
            .size(width, height)
            .child(
                crate::theme::shade(el().absolute(0.0, 0.0).size(width, height), s, k)
                    .a11y_hidden(),
            )
            .child(sheet),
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
                        Some(bot) => format!("{bot} · {}", title(item)),
                        None => title(item),
                    };
                    let target = item.clone();
                    pressable(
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
                        .build(k)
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
                        .build(k)
                        .key("space-move-here"),
                ),
        )
}

fn scrolled(k: &Kit, key: &str, inner: El) -> El {
    super::parts::scrollbar(
        k,
        col()
            .key(key.to_owned())
            .w_full()
            .min_h(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(inner),
    )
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
                    let (back, gone) = ((path.clone(), id.clone()), item.clone());
                    let trailing = row()
                        .gap(2.0)
                        .center_y()
                        .child(
                            crate::theme::Button::new(tr("恢复"))
                                .control_size(rune_kit::ControlSize::Small)
                                .disabled(off)
                                .on_press(move |s: &mut State| {
                                    let (path, id) = back.clone();
                                    if let Some(action) = s.space.queue(Op::Restore { path, id }) {
                                        s.dispatch(action);
                                    }
                                })
                                .build(k)
                                .key(format!("space-restore-{id}")),
                        )
                        .child(icon_button_off(
                            format!("space-purge-{id}"),
                            tr("彻底删除"),
                            &icons::TRASH_2,
                            28.0,
                            k,
                            off,
                            move |s| {
                                s.space.deleting = Some(gone.clone());
                            },
                        ));
                    list_row(
                        k,
                        format!("space-trashed-{id}"),
                        lead,
                        item["name"].as_str().unwrap_or_default(),
                        k.c.text_base,
                        Some(place_name(s, &path)),
                        Some(trailing),
                    )
                })
                .collect();
            listed(k, rows)
        }
    };
    scrolled(k, "space-trash", inner)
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

fn recent_source(s: &State, item: &Value) -> (String, super::badge::Tone) {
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
        "company" => (tr("公司空间"), super::badge::Tone::Success),
        "outputs" => {
            let bot_name = item["bot_name"]
                .as_str()
                .filter(|name| !name.is_empty())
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
            (
                genmubot_client_core::i18n::t("{0} 的成果物", &[&bot_name]),
                super::badge::Tone::Iris,
            )
        }
        _ => (tr("我的资料"), super::badge::Tone::Plain),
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
                    .control_size(rune_kit::ControlSize::Small)
                    .on_press(|s: &mut State| s.space.recent = None)
                    .build(k)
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
                    let (source_label, source_tone) = recent_source(s, item);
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
                    .join(" · ");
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
                    let mut sub = row().gap(6.0).center_y().min_w(0.0).child(
                        super::badge::badge(source_label, source_tone, k)
                            .key(format!("space-recent-source-{path}")),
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
                    let words = col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(name.clone())
                                .font(font(k, 13.0, 500.0).lh(crate::theme::line(k, 13.0 * 1.4)))
                                .color(k.c.text_base)
                                .max_lines(1),
                        )
                        .child(sub);
                    let mut line = row()
                        .key(format!("space-recent-item-{path}"))
                        .w_full()
                        .min_h(52.0)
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
                    let mut line = pressable(k, line).on_press(move |s: &mut State| go(s, &target));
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
    scrolled(k, "space-recent-list", inner)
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
                    let who: Vec<&str> = version["who"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .collect();
                    let lead = rune::icon(&HISTORY, 20.0)
                        .color(k.c.text_weak)
                        .a11y_hidden();
                    let look = (path.to_owned(), id.clone());
                    pressable(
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
                        .role("button")
                        .label(at)
                        .focusable(true),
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
            listed(k, rows)
        }
    };
    scrolled(k, "space-history-list", inner)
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
    let mut buttons = row().gap(8.0).self_start().child(
        crate::theme::Button::new(tr("恢复这一版"))
            .control_size(rune_kit::ControlSize::Small)
            .variant(rune_kit::ButtonVariant::Submit)
            .disabled(off)
            .on_press(send(false))
            .build(k)
            .key("space-version-back"),
    );
    if whole {
        return col().w_full().child(buttons);
    }
    if !first {
        buttons = buttons.child(
            crate::theme::Button::new(tr("撤销这次改动"))
                .control_size(rune_kit::ControlSize::Small)
                .variant(rune_kit::ButtonVariant::Ghost)
                .disabled(off)
                .on_press(send(true))
                .build(k)
                .key("space-version-undo"),
        );
    }
    col()
        .w_full()
        .gap(12.0)
        .min_h(0.0)
        .child(
            scrolled(
                k,
                "space-version",
                crate::theme::card(k)
                    .min_w(0.0)
                    .px(12.0)
                    .py(12.0)
                    .child(body),
            )
            .grow(1.0),
        )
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
                .join(" · ")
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
mod tests {
    use super::scenes::fixture;
    use super::*;
    use crate::view::market::tests::tap;
    use rune::{Env, Runtime};
    use serde_json::json;

    /// A right-click, where a computer opens a row's menu.
    fn right_click(rt: &mut Runtime<State>, key: &str) {
        rt.settle_all();
        rt.frame(0.0);
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }

    fn shelf(size: (f32, f32)) -> Runtime<State> {
        let state = State {
            fixture: true,
            ready: true,
            ..State::default()
        };
        let mut rt = Runtime::new(state, crate::view::view, size, Env::new(false, 1.0));
        for _ in 0..4 {
            rt.frame(0.0);
        }
        rt
    }

    fn sent(rt: &Runtime<State>) -> Vec<Op> {
        rt.state
            .actions
            .iter()
            .filter_map(|action| match action {
                Action::Space(request) => Some(request.op.clone()),
                Action::Scoped { action, .. } => match action.as_ref() {
                    Action::Space(request) => Some(request.op.clone()),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    }

    #[test]
    fn company_paths_go_to_the_team_entry_without_their_first_part() {
        assert_eq!(route("company"), ("/team/space", ""));
        assert_eq!(route("company/销售/a.md"), ("/team/space", "销售/a.md"));
        assert_eq!(route("mine/company/a.md"), ("/space", "mine/company/a.md"));
        assert_eq!(
            file_route("mine/a b&c.pdf"),
            "/space/file?path=mine%2Fa+b%26c.pdf"
        );
        assert_eq!(parent("mine/项目/a.md"), "mine/项目");
        assert_eq!(parent("shared"), "");
    }

    #[test]
    fn a_comment_sent_clears_the_box_only_if_nothing_was_typed_since() {
        let path = "mine/周报.md";
        let mut s = State::default();
        s.space.begin(Some(1));
        let sent = |s: &mut State, typed: &str| {
            s.pages.entry(path.into()).or_default().notes.edit = TextEdit::new(typed);
            let Some(Action::Space(request)) = s.space.queue(Op::Comment {
                path: path.into(),
                text: "看看".into(),
                quote: String::new(),
                bots: Vec::new(),
            }) else {
                panic!("missing comment");
            };
            receive(s, request, Ok(Reply::Json(json!({"id": "c1"}))));
            s.space.pending.clear();
            s.pages[path].notes.edit.text.clone()
        };
        assert_eq!(sent(&mut s, "看看再说"), "看看再说");
        assert_eq!(sent(&mut s, "看看"), "");
    }

    #[test]
    fn comment_delivery_uses_the_saved_body_and_only_on_personal_pages() {
        let saved = json!({"id": "c1", "text": "@Helper saved", "quote": "fragment"});
        for (path, reply, delivered) in [
            ("mine/page.md", saved.clone(), true),
            ("company/team/page.md", saved.clone(), false),
            ("files/team/page.md", saved, false),
            ("mine/page.md", json!({"id": "c1"}), false),
        ] {
            let mut s = State {
                fixture: true,
                ..State::default()
            };
            s.space.begin(Some(1));
            let Some(Action::Space(request)) = s.space.queue(Op::Comment {
                path: path.into(),
                text: "@Helper submitted".into(),
                quote: "fragment truncated".into(),
                bots: vec!["bot-2".into()],
            }) else {
                panic!("missing comment");
            };
            receive(&mut s, request, Ok(Reply::Json(reply)));
            let messages: Vec<_> = s
                .space
                .pending
                .iter()
                .filter_map(|r| match &r.op {
                    Op::Tell { bot, text } => Some((bot.as_str(), text.as_str())),
                    _ => None,
                })
                .collect();
            if delivered {
                let expected = page::notes::told(path, "fragment", "@Helper saved");
                assert_eq!(messages, [("bot-2", expected.as_str())]);
            } else {
                assert!(messages.is_empty(), "{path}");
            }
        }
    }

    #[test]
    fn the_title_is_the_path_and_its_keys_go_up() {
        let mut rt = shelf((1280.0, 800.0));
        rt.update(|s, _| fixture(s, "deep"));
        rt.frame(0.0);
        let deep = rt.state.space.folder().to_owned();
        // The folders above the one before this are behind the … key, top first.
        tap(&mut rt, CRUMBS);
        assert_eq!(rt.state.panel.as_deref(), Some(CRUMBS));
        tap(&mut rt, "space-crumb-1");
        assert!(rt.state.panel.is_none());
        assert_eq!(rt.state.space.folder(), "mine");
        assert!(
            rt.find(CRUMBS).is_none(),
            "one folder in, nothing is hidden"
        );
        // The one before this is a press away, as the arrow was. Over it the pointer is the
        // arrow, not the header's hand that picks the pane up.
        rt.update(move |s, _| s.space.trail = trail_of(s, &deep));
        rt.frame(0.0);
        for key in [CRUMBS, "space-back"] {
            let (x, y) = rt.find(key).unwrap();
            rt.pointer_move(x, y);
            rt.frame(0.0);
            assert_eq!(rt.cursor(), rune::Cursor::Default, "{key}");
        }
        tap(&mut rt, "space-back");
        assert_eq!(rt.state.space.folder(), "mine/项目");
        tap(&mut rt, "space-back");
        tap(&mut rt, "space-back");
        assert_eq!(rt.state.space.folder(), "");
        assert!(rt.find("space-back").is_none(), "the top has no way up");
    }

    #[test]
    fn a_long_folder_above_ends_short_of_the_chevron() {
        let mut rt = shelf((1280.0, 800.0));
        rt.update(|s, _| {
            fixture(s, "deep");
            for (_, name) in &mut s.space.trail {
                *name = "05_ゲーム内uiデザイン資料まとめ".into();
            }
        });
        rt.frame(0.0);
        let key = rt.presented("space-back").unwrap().0;
        let name = rt.presented("space-back-name").unwrap().0;
        let title = rt.presented("space-title").unwrap().0;
        assert!(
            name[0] + name[2] <= key[0] + key[2] + 0.5,
            "{name:?} {key:?}"
        );
        assert!(key[0] + key[2] < title[0], "{key:?} {title:?}");
        // This folder keeps its share, and stops short of the search key.
        assert!(title[2] >= 72.0, "{title:?}");
        let search = rt.presented("space-search").unwrap().0;
        assert!(title[0] + title[2] <= search[0], "{title:?} {search:?}");

        // Measure the spare room with both names visible. The same names can fit in
        // the default pane on one platform and need truncation on another.
        rt.update(|s, _| {
            let n = s.space.trail.len();
            s.space.trail[n - 2].1 = "资料空间".into();
            s.space.trail[n - 1].1 = "第三季度汇总报告".into();
            s.island_dock.panel.right += 140.0;
        });
        let mut widths = |cut: f32| {
            rt.update(move |s, _| s.island_dock.panel.right -= cut);
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let row = rt.presented("space-crumbs-row").unwrap().0;
            let title = rt.presented("space-title").unwrap().0;
            let spare = row[0] + row[2] - title[0] - title[2];
            (rt.presented("space-back").unwrap().0[2], title[2], spare)
        };
        // The folder above gives way before this folder's name loses a character.
        let (back, whole, spare) = widths(0.0);
        let (squeezed, kept, _) = widths(spare + 16.0);
        assert!(squeezed >= 28.0, "{squeezed}");
        assert!(squeezed < back - 1.0, "{squeezed} {back}");
        assert!(kept >= whole - 0.5, "{kept} {whole}");
    }

    #[test]
    fn return_in_the_comment_box_picks_the_highlighted_name_instead_of_sending() {
        let path = "company/team/report.md";
        let mut rt = shelf((1180.0, 800.0));
        rt.update(|s, _| {
            fixture(s, "");
            page::scene(s, path, "# report", &[]);
            page::notes::scene(s, path, vec![], &["Sam", "Sara"], "", "Thanks @Sa");
        });
        rt.frame(0.0);
        let key = |rt: &mut Runtime<State>, key| {
            rt.key(rune::KeyEvent {
                key,
                mods: rune::Mods::default(),
            });
            rt.frame(0.0);
        };
        key(&mut rt, rune::Key::Down);
        // A screen reader hears which name the arrows moved to.
        fn selected(node: &serde_json::Value, key: &str) -> Option<bool> {
            if node["key"] == key {
                let states = node["states"].as_array();
                return Some(states.is_some_and(|s| s.iter().any(|s| s == "selected")));
            }
            node["children"]
                .as_array()?
                .iter()
                .find_map(|c| selected(c, key))
        }
        let tree = rt.accessibility_json();
        assert_eq!(selected(&tree, "page-notes-name-0"), Some(false));
        assert_eq!(selected(&tree, "page-notes-name-1"), Some(true));
        key(&mut rt, rune::Key::Enter);
        assert_eq!(rt.state.pages[path].notes.edit.text, "Thanks @Sara ");
        assert!(sent(&rt).is_empty());
        // With the list closed, Return sends.
        key(&mut rt, rune::Key::Enter);
        assert!(matches!(sent(&rt)[..], [Op::Comment { .. }]));
    }

    #[test]
    fn replying_to_a_company_member_keeps_the_draft_and_only_posts_the_comment() {
        let path = "company/team/report.md";
        let mut rt = shelf((1180.0, 800.0));
        rt.update(|s, _| {
            fixture(s, "");
            s.bots = vec![json!({"id": "personal-bot", "name": "Sam"})];
            page::scene(s, path, "# report", &[]);
            page::notes::scene(
                s,
                path,
                vec![json!({"id": "n1", "who": "Sam", "text": "Hi"})],
                &["Sam"],
                "excerpt",
                "Thanks ",
            );
        });
        tap(&mut rt, "page-note-reply-n1");
        assert_eq!(rt.state.pages[path].notes.edit.text, "Thanks @Sam ");
        tap(&mut rt, "page-notes-send");
        assert_eq!(
            sent(&rt),
            [Op::Comment {
                path: path.into(),
                text: "Thanks @Sam".into(),
                quote: "excerpt".into(),
                bots: vec![]
            }]
        );
        answer(
            &mut rt,
            json!({"id": "n2", "text": "Thanks @Sam", "quote": "excerpt"}),
        );
        assert!(sent(&rt).iter().all(|op| !matches!(op, Op::Tell { .. })));
    }

    #[test]
    fn a_saved_message_opens_as_a_page_and_a_cited_folder_opens_the_pane_there() {
        let mut s = State::default();
        s.space.begin(Some(3));
        save(&mut s, "## 周报:本周\n内容");
        let Some(Action::Space(saved)) = s.actions.pop() else {
            panic!("missing save");
        };
        assert_eq!(
            saved.op,
            Op::Save {
                name: "周报本周.md".into(),
                text: "## 周报:本周\n内容".into()
            }
        );
        let page = json!({"path": "mine/周报本周.md", "name": "周报本周.md", "kind": "page"});
        assert!(receive(&mut s, saved, Ok(Reply::Json(page.clone()))));
        assert_eq!(s.space.folder(), "mine");
        // What each item is, its folder's listing says, not its name.
        let folder = json!({"path": "mine/v1.0", "name": "v1.0", "kind": "folder"});
        let list = |s: &mut State| {
            let Some(Action::Space(list)) = s.space.queue(Op::List("mine".into())) else {
                panic!("missing list");
            };
            let items = json!({"items": [page.clone(), folder.clone()], "writable": true});
            assert!(receive(s, list, Ok(Reply::Json(items))));
        };
        list(&mut s);
        assert_eq!(s.space_shown().as_deref(), Some("mine/周报本周.md"));
        go_to(&mut s, "mine/v1.0/");
        assert!(s.space.shown.is_none());
        list(&mut s);
        assert_eq!(s.space.folder(), "mine/v1.0");
        assert!(s.space.shown.is_none());
    }

    #[test]
    fn notes_opens_existing_agents_md_without_creating_a_copy_even_with_empty_cache() {
        let mut rt = shelf((1180.0, 800.0));
        rt.update(|s, _| {
            fixture(s, "mine");
            // Stale listing has no AGENTS.md (even though the server may already have one).
            s.space
                .listings
                .insert("mine".into(), Ok((Vec::new(), true)));
        });
        tap(&mut rt, ADD);
        tap(&mut rt, "space-new-notes");
        let Some(Action::Space(request)) = rt.state.actions.pop() else {
            panic!("missing Op::Notes");
        };
        assert_eq!(request.op, Op::Notes("mine".into()));

        // Fresh listing already contains AGENTS.md (even different case): open directly, never POST /new.
        let mut created = false;
        let Reply::Json(existing) = notes_in(
            "mine",
            |url| {
                assert_eq!(url, "/space?path=mine");
                Ok(json!({
                    "items": [{"path": "mine/agents.md", "name": "agents.md", "kind": "page"}],
                    "writable": true
                }))
            },
            |_, _| {
                created = true;
                unreachable!("must not create AGENTS 2.md")
            },
        )
        .unwrap() else {
            panic!("expected json reply");
        };
        assert!(!created);
        assert_eq!(existing["path"], "mine/agents.md");

        // Company space existing AGENTS.md gets its `company/` prefix without calling POST /new.
        let Reply::Json(company_existing) = notes_in(
            "company/sales",
            |url| {
                assert_eq!(url, "/team/space?path=sales");
                Ok(json!({
                    "items": [{"path": "sales/AGENTS.md", "name": "AGENTS.md", "kind": "page"}],
                    "writable": true
                }))
            },
            |_, _| unreachable!("must not create duplicate company AGENTS.md"),
        )
        .unwrap() else {
            panic!("expected json reply");
        };
        assert_eq!(company_existing["path"], "company/sales/AGENTS.md");

        // When missing on the server, POST /new creates AGENTS.md.
        let Reply::Json(made) = notes_in(
            "mine",
            |_| Ok(json!({"items": [], "writable": true})),
            |url, body| {
                assert_eq!(url, "/space/new");
                assert_eq!(
                    body,
                    json!({"folder": "mine", "kind": "page", "name": "AGENTS.md"})
                );
                Ok(json!({"path": "mine/AGENTS.md", "name": "AGENTS.md", "kind": "page"}))
            },
        )
        .unwrap() else {
            panic!("expected json reply");
        };
        assert_eq!(made["path"], "mine/AGENTS.md");

        // Receiving the Op::Notes reply opens it in CARD and invalidates the stale listing.
        rt.update(|s, _| {
            assert!(receive(s, request, Ok(Reply::Json(existing))));
        });
        assert_eq!(rt.state.space_shown().as_deref(), Some("mine/agents.md"));
        assert_eq!(rt.state.panel.as_deref(), Some(CARD));
        assert!(!rt.state.space.listings.contains_key("mine"));
    }

    #[test]
    fn go_to_rejects_invalid_paths_without_changing_state() {
        let mut s = State::default();
        s.space.begin(Some(3));
        s.space.trail = trail_of(&s, "mine/docs");
        let existing = json!({"path": "mine/docs/a.md", "name": "a.md", "kind": "page"});
        s.space.shown = Some(existing.clone());
        s.space
            .listings
            .insert("mine/docs".into(), Ok((vec![], true)));

        for bad in [
            "",
            "/",
            "mine/../etc",
            "mine/.hidden",
            "mine/.",
            "mine//a",
            "bots/foo",
            "bots/b/skills/a.md",
            "files/../secret",
            "other/a.md",
            "mine/a\tb",
            "mine/a\nb",
            "mine/a\0b",
            "mine/a\\b",
            "mine/a:b",
            "company/../secret",
        ] {
            go_to(&mut s, bad);
            assert_eq!(s.space.folder(), "mine/docs", "bad path: {bad:?}");
            assert_eq!(s.space.shown, Some(existing.clone()), "bad path: {bad:?}");
            assert!(s.space.going.is_none(), "bad path: {bad:?}");
            assert!(s.actions.is_empty(), "bad path: {bad:?}");
            assert!(
                s.space.listings.contains_key("mine/docs"),
                "bad path: {bad:?}"
            );
        }
    }

    #[test]
    fn go_to_clears_stale_search_and_preview_state() {
        let mut s = State::default();
        s.space.begin(Some(3));
        s.space.trail = trail_of(&s, "mine");
        s.space.shown = Some(json!({"path": "mine/old.md", "name": "old.md", "kind": "page"}));
        s.space.search = Some(TextEdit::new("query"));
        s.space.found = Some(("query".into(), Ok(vec![])));
        s.space.asked = Some("query".into());
        s.space.image = Some(("mine/pic.png".into(), Err("old".into())));
        s.space.version = Some(("v1".into(), Ok("old".into())));
        s.space.versions = Some(Ok(vec![]));
        s.space.moving = Some(json!({"path": "mine/old.md"}));
        s.panel = Some(CARD.into());

        go_to(&mut s, "mine/v1.0");
        assert!(s.panel.is_none());
        assert!(s.space.shown.is_none());
        assert!(s.space.search.is_none());
        assert!(s.space.found.is_none());
        assert!(s.space.asked.is_none());
        assert!(s.space.image.is_none());
        assert!(s.space.version.is_none());
        assert!(s.space.versions.is_none());
        assert!(s.space.moving.is_none());
        assert_eq!(s.space.folder(), "mine");
        assert_eq!(s.space.going.as_deref(), Some("mine/v1.0"));

        let Some(Action::Space(list)) = s.space.queue(Op::List("mine".into())) else {
            panic!("missing list");
        };
        let folder = json!({"path": "mine/v1.0", "name": "v1.0", "kind": "folder"});
        assert!(receive(
            &mut s,
            list,
            Ok(Reply::Json(json!({"items": [folder], "writable": true})))
        ));
        assert_eq!(s.space.folder(), "mine/v1.0");
        assert!(s.space.going.is_none());

        go_to(&mut s, "bots/b/outputs/r.md");
        assert_eq!(s.space.folder(), "bots/b/outputs");
        assert_eq!(s.space.going.as_deref(), Some("bots/b/outputs/r.md"));

        // Root links navigate directly to the top-level folder.
        go_to(&mut s, "company/");
        assert_eq!(s.space.folder(), "company");
        assert!(s.space.going.is_none());

        // Company Space ("files/...") links navigate into the company files tree.
        go_to(&mut s, "files/HR/handbook.md");
        assert_eq!(s.space.folder(), "files/HR");
        assert_eq!(s.space.going.as_deref(), Some("files/HR/handbook.md"));
        go_to(&mut s, "files/");
        assert_eq!(s.space.folder(), "files");
        assert!(s.space.going.is_none());
    }

    #[test]
    fn save_sanitizes_control_chars_and_spaced_dots_into_valid_segments() {
        let valid_segment = |name: &str| {
            !name.is_empty()
                && name.len() <= 255
                && !name.starts_with('.')
                && name.trim() == name
                && !name.contains(['/', '\\', '\0', ':'])
                && !name.chars().any(char::is_control)
        };
        for (input, expected) in [
            ("foo\tbar\x07\nbaz", "foobar.md"),
            (". .\n正文", "未命名.md"),
            (".. .. 摘要\n正文", "摘要.md"),
            ("# \x1b标题\0\t/a\\b:c\n正文", "标题abc.md"),
            ("   . . .   \n正文", "未命名.md"),
        ] {
            let mut s = State::default();
            s.space.begin(Some(3));
            save(&mut s, input);
            let Some(Action::Space(Request {
                op: Op::Save { name, .. },
                ..
            })) = s.actions.pop()
            else {
                panic!("missing Op::Save for {input:?}");
            };
            assert!(
                valid_segment(&name),
                "invalid segment {name:?} for {input:?}"
            );
            assert_eq!(name, expected, "input: {input:?}");
        }
    }

    #[test]
    fn replies_follow_the_generation_and_company_items_get_their_prefix_back() {
        let mut s = State::default();
        s.space.begin(Some(3));
        let Some(Action::Space(company)) = s.space.queue(Op::List("company".into())) else {
            panic!("missing company read");
        };
        assert!(s.space.queue(Op::List("company".into())).is_none());
        let Some(Action::Space(old)) = s.space.queue(Op::List("mine".into())) else {
            panic!("missing read");
        };
        let listed = json!({"items": [{"path": "销售", "name": "销售", "kind": "folder"}], "writable": true});
        assert!(receive(&mut s, company, Ok(Reply::Json(listed))));
        assert_eq!(s.space.company, Some(true));
        let Some(Ok((items, true))) = s.space.listings.get("company") else {
            panic!("company listing not kept");
        };
        assert_eq!(items[0]["path"], "company/销售");
        // A restarted backend: what the old one answers is dropped.
        s.space.begin(Some(4));
        assert!(!receive(&mut s, old, Ok(Reply::Json(json!({"items": []})))));
        assert!(s.space.listings.is_empty());
        let Some(Action::Space(made)) = s.space.queue(Op::New {
            folder: "mine".into(),
            kind: "page",
            name: None,
        }) else {
            panic!("missing new page");
        };
        s.space
            .listings
            .insert("mine".into(), Ok((Vec::new(), true)));
        let page = json!({"path": "mine/未命名.md", "name": "未命名.md", "kind": "page"});
        assert!(receive(&mut s, made, Ok(Reply::Json(page))));
        assert_eq!(s.space_shown().as_deref(), Some("mine/未命名.md"));
        assert!(
            !s.space.listings.contains_key("mine"),
            "the folder is read again"
        );
        let Some(Action::Space(gone)) = s.space.queue(Op::Delete("mine/未命名.md".into()))
        else {
            panic!("missing delete");
        };
        assert!(s.space.busy());
        assert!(receive(&mut s, gone, Ok(Reply::Json(json!({"ok": true})))));
        assert!(s.space.shown.is_none() && !s.space.busy());
        // A table imported into the company opens as the company's.
        let Some(Action::Space(imported)) = s.space.queue(Op::Import {
            folder: "company/销售".into(),
            name: "客户.csv".into(),
            file: PathBuf::new(),
        }) else {
            panic!("missing import");
        };
        let table = json!({"path": "销售/客户.table", "name": "客户.table", "kind": "table"});
        assert!(receive(
            &mut s,
            imported,
            Ok(answered("/team/space", table))
        ));
        assert_eq!(s.space_shown().as_deref(), Some("company/销售/客户.table"));
    }

    #[test]
    fn dragging_a_space_file_to_a_mailbox_stages_a_reference_without_sending() {
        let mut rt = shelf((1180.0, 800.0));
        rt.update(|s, _| {
            crate::fixtures::mail_inbox(s);
            fixture(s, "mine");
            s.mail.session = s.backend_session;
            s.island_dock.layout.columns = vec![vec![BOOKMARK.into()], vec!["fixture-mail".into()]];
        });
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let from = rt.find("space-item-mine/合同.docx").unwrap();
        let to = rt.find("mail-message-0").unwrap();
        rt.pointer_down(from.0, from.1);
        rt.pointer_move(from.0 + 40.0, from.1 + 20.0);
        rt.frame(0.0);
        rt.pointer_move(to.0, to.1);
        rt.frame(0.0);
        rt.pointer_up(to.0, to.1);
        rt.frame(0.0);
        assert_eq!(rt.state.mail.card.as_deref(), Some("fixture-mail"));
        let draft = rt.state.mail.compose().unwrap();
        assert_eq!(draft.files.len(), 1);
        assert_eq!(draft.files[0].name, "合同.docx");
        assert!(rt.state.mail.actions.is_empty());
        assert!(!rt.state.attachment_busy());
    }

    #[test]
    fn a_file_dragged_onto_the_chat_is_added_to_it_as_a_letter_is() {
        let mut rt = shelf((1180.0, 800.0));
        rt.update(|s, _| {
            fixture(s, "mine");
            s.bots = vec![json!({"id": "b1", "name": "小助手", "provider": "claude"})];
            s.selected = Some("b1".into());
        });
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let from = rt.find("space-item-mine/合同.docx").unwrap();
        let ([left, top, width, height], _) = rt.presented("chat-surface").unwrap();
        let to = (left + width * 0.5, top + height * 0.4);
        rt.pointer_down(from.0, from.1);
        rt.pointer_move(from.0 + 40.0, from.1 + 20.0);
        rt.frame(0.0);
        // The same chip a letter rides on follows the pointer, and the chat shows its veil.
        assert!(rt.find("mail-drag-chip").is_some());
        rt.pointer_move(to.0, to.1);
        rt.frame(0.0);
        assert!(rt.find("drop-veil").is_some());
        rt.pointer_up(to.0, to.1);
        rt.frame(0.0);
        assert!(rt.find("mail-drag-chip").is_none() && rt.find("drop-veil").is_none());
        assert_eq!(rt.state.space_shown(), None, "a drag is not a click");
        let request = rt.state.space.pending.last().cloned().unwrap();
        assert!(matches!(&request.op, Op::ToChat { path, name, scope, .. }
            if path == "mine/合同.docx" && name == "合同.docx" && scope.bot == "b1"));
        // Send waits from the drop on, while the file is still being read.
        assert!(rt.state.attachment_busy());
        rt.update(|s, _| {
            receive(s, request.clone(), Ok(Reply::Bytes(b"docx".to_vec())));
        });
        assert!(matches!(rt.state.actions.last(),
            Some(Action::UploadBytes { name, bytes, .. }) if name == "合同.docx" && bytes == b"docx"));
        assert!(rt.state.attachment_busy(), "until the upload is in");
        // A file that cannot be read gives its place back.
        rt.update(|s, _| {
            s.uploads.clear();
            let Op::ToChat { scope, .. } = &request.op else {
                unreachable!()
            };
            let key = s.hold_attachment(scope, "合同.docx".into(), None).unwrap();
            let mut failed = request.clone();
            if let Op::ToChat { key: held, .. } = &mut failed.op {
                *held = key;
            }
            s.space.pending.push(failed.clone());
            receive(s, failed, Err("打不开".into()));
        });
        assert!(!rt.state.attachment_busy());
        assert!(rt.state.error.is_some());
    }

    fn drag_to_chat(rt: &mut Runtime<State>, key: &str) {
        let from = rt.find(key).unwrap();
        let ([left, top, width, height], _) = rt.presented("chat-surface").unwrap();
        let to = (left + width * 0.5, top + height * 0.4);
        rt.pointer_down(from.0, from.1);
        rt.pointer_move(from.0 + 40.0, from.1 + 20.0);
        rt.frame(0.0);
        rt.pointer_move(to.0, to.1);
        rt.frame(0.0);
        rt.pointer_up(to.0, to.1);
        rt.frame(0.0);
    }

    fn chat_on(s: &mut State) {
        fixture(s, "mine");
        s.bots = vec![json!({"id": "b1", "name": "小助手", "provider": "claude"})];
        s.selected = Some("b1".into());
    }

    #[test]
    fn a_folder_dragged_onto_the_chat_goes_as_one_zip() {
        let mut rt = shelf((1180.0, 800.0));
        rt.update(|s, _| chat_on(s));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        drag_to_chat(&mut rt, "space-item-mine/项目");
        let request = rt.state.space.pending.last().cloned().unwrap();
        assert!(
            matches!(&request.op, Op::ToChat { path, name, folder: true, .. }
            if path == "mine/项目" && name == "项目.zip")
        );
        assert!(rt.state.attachment_busy());
        assert_eq!(rt.state.composer.text, "", "no link is written for it");
    }

    #[test]
    fn a_folder_is_packed_with_everything_under_it() {
        let list = |folder: &str| {
            Ok(match folder {
                "company/销售" => json!({"items": [
                    {"path": "销售/报价.md", "name": "报价.md", "kind": "page", "size": 2},
                    {"path": "销售/图", "name": "图", "kind": "folder"},
                ]}),
                "company/销售/图" => json!({"items": [
                    {"path": "销售/图/店.png", "name": "店.png", "kind": "image", "size": 3},
                ]}),
                _ => json!({"items": []}),
            })
        };
        let read = |path: &str, _room: usize| Ok(path.as_bytes().to_vec());
        let zip = pack("company/销售", "销售", list, read).unwrap();
        assert_eq!(&zip[..4], b"PK\x03\x04");
        // The end record counts both files; each is named under the folder.
        let end = &zip[zip.len() - 22..];
        assert_eq!(&end[..4], b"PK\x05\x06");
        assert_eq!(u16::from_le_bytes([end[10], end[11]]), 2);
        let text = String::from_utf8_lossy(&zip);
        assert!(text.contains("销售/报价.md") && text.contains("销售/图/店.png"));
        assert!(
            text.contains("company/销售/图/店.png"),
            "read from the company's own path"
        );
        assert_eq!(pack("mine/空", "空", list, read), Err(tr("空文件夹")));
        let big = |_: &str| {
            Ok(
                json!({"items": [{"path": "mine/大/a.bin", "name": "a.bin", "kind": "file",
                "size": UPLOAD_LIMIT + 1}]}),
            )
        };
        assert_eq!(
            pack("mine/大", "大", big, read),
            Err(tr("文件太大，单个不能超过 25 MB。"))
        );
    }

    #[test]
    fn at_walks_the_space_and_adds_a_file_or_a_whole_folder() {
        let mut rt = shelf((1180.0, 800.0));
        let ask = |s: &mut State, words: &str| {
            s.uploads.clear();
            s.space.pending.clear();
            s.composer = TextEdit::new(words);
            s.composer.set_selection(words.len(), words.len());
            s.composer.focused = true;
            crate::view::conversation::mentions::sync(s);
        };
        rt.update(|s, _| {
            chat_on(s);
            ask(s, "看看 @");
        });
        tap(&mut rt, "mention-option-space");
        tap(&mut rt, "mention-option-space:mine");
        assert!(rt.find("mention-option-space-whole").is_none());
        tap(&mut rt, "mention-option-space:mine/合同.docx");
        assert_eq!(rt.state.composer.text, "看看 ");
        assert!(matches!(&rt.state.space.pending.last().unwrap().op,
            Op::ToChat { path, name, folder: false, .. }
                if path == "mine/合同.docx" && name == "合同.docx"));
        // A folder made in it is looked into, then added whole.
        rt.update(|s, _| ask(s, "@"));
        tap(&mut rt, "mention-option-space");
        tap(&mut rt, "mention-option-space:mine");
        tap(&mut rt, "mention-option-space:mine/项目");
        assert!(matches!(&rt.state.space.pending.last().unwrap().op,
            Op::List(path) if path == "mine/项目"));
        // A folder that could not be read is asked for again when walked into again.
        rt.update(|s, _| {
            let list = s.space.pending.last().cloned().unwrap();
            receive(s, list, Err("断了".into()));
        });
        tap(&mut rt, "mention-option-space-parent");
        tap(&mut rt, "mention-option-space:mine/项目");
        assert!(matches!(&rt.state.space.pending.last().unwrap().op,
            Op::List(path) if path == "mine/项目"));
        rt.update(|s, _| {
            s.space.pending.clear();
            super::scenes::folder(
                s,
                "mine/项目",
                json!([
                    {"path": "mine/项目/计划.md", "name": "计划.md", "kind": "page", "size": 10},
                ]),
            );
        });
        rt.frame(0.0);
        assert!(rt.find("mention-option-space:mine/项目/计划.md").is_some());
        tap(&mut rt, "mention-option-space-whole");
        assert_eq!(rt.state.composer.text, "");
        assert!(matches!(&rt.state.space.pending.last().unwrap().op,
            Op::ToChat { path, name, folder: true, .. }
                if path == "mine/项目" && name == "项目.zip"));
    }

    #[test]
    fn dragging_a_file_onto_chat_while_disconnected_does_not_leak_attachment_hold() {
        let mut rt = shelf((1180.0, 800.0));
        rt.update(|s, _| {
            fixture(s, "mine");
            s.bots = vec![json!({"id": "b1", "name": "小助手", "provider": "claude"})];
            s.selected = Some("b1".into());
            s.space.session = None;
        });
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let from = rt.find("space-item-mine/合同.docx").unwrap();
        let ([left, top, width, height], _) = rt.presented("chat-surface").unwrap();
        let to = (left + width * 0.5, top + height * 0.4);
        rt.pointer_down(from.0, from.1);
        rt.pointer_move(from.0 + 40.0, from.1 + 20.0);
        rt.frame(0.0);
        rt.pointer_move(to.0, to.1);
        rt.frame(0.0);
        rt.pointer_up(to.0, to.1);
        rt.frame(0.0);
        assert!(!rt.state.attachment_busy());
        assert!(rt.state.space.pending.is_empty());
        assert!(
            !rt.state
                .actions
                .iter()
                .any(|action| matches!(action, Action::Space(_)))
        );
    }

    #[test]
    fn stale_to_chat_reply_after_session_switch_releases_hold_without_uploading_or_erroring() {
        let mut s = State {
            ready: true,
            fixture: true,
            bots: vec![json!({"id": "b1", "name": "小助手", "provider": "claude"})],
            selected: Some("b1".into()),
            backend_session: Some(7),
            ..State::default()
        };
        s.space.begin(Some(7));
        let scope = s.attachment_scope().unwrap();

        // Stale Ok(Reply::Bytes) after switching to session 8 releases any leftover hold,
        // does not dispatch UploadBytes, and leaves space.error untouched.
        let key_ok = s.hold_attachment(&scope, "合同.docx".into(), None).unwrap();
        let Some(Action::Space(req_ok)) = s.space.queue(Op::ToChat {
            path: "mine/合同.docx".into(),
            name: "合同.docx".into(),
            scope: scope.clone(),
            key: key_ok,
            folder: false,
        }) else {
            panic!("missing ToChat request");
        };
        assert!(s.attachment_busy());
        s.space.begin(Some(8));
        s.actions.clear();
        assert!(receive(&mut s, req_ok, Ok(Reply::Bytes(b"docx".to_vec()))));
        assert!(!s.attachment_busy());
        assert!(s.space.error.is_none());
        assert!(
            !s.actions
                .iter()
                .any(|action| matches!(action, Action::UploadBytes { .. }))
        );

        // Stale Err(...) from session 7 while on session 8 releases any leftover hold,
        // does not dispatch UploadBytes, and does not write the old error into the new session.
        s.space.begin(Some(7));
        let key_err = s
            .hold_attachment(&scope, "报价单.pdf".into(), None)
            .unwrap();
        let Some(Action::Space(req_err)) = s.space.queue(Op::ToChat {
            path: "mine/报价单.pdf".into(),
            name: "报价单.pdf".into(),
            scope,
            key: key_err,
            folder: false,
        }) else {
            panic!("missing ToChat request");
        };
        assert!(s.attachment_busy());
        s.space.begin(Some(8));
        s.actions.clear();
        assert!(receive(&mut s, req_err, Err("打不开".into())));
        assert!(!s.attachment_busy());
        assert!(s.space.error.is_none());
        assert!(s.error.is_none());
        assert!(
            !s.actions
                .iter()
                .any(|action| matches!(action, Action::UploadBytes { .. }))
        );
    }

    #[test]
    fn detached_space_menus_use_window_local_coordinates() {
        let size = (1180.0, 800.0);
        let mut rt = rune::App::new(rune::AppSpec::new(
            "Workbench",
            size,
            || State {
                ready: true,
                fixture: true,
                ..State::default()
            },
            crate::view::view,
        ))
        .turn_scope_with_key(crate::view::popout::enter, crate::view::popout::leave)
        .headless_runtime(size, Env::new(false, 1.0));
        rt.frame(0.0);
        rt.update(|s, tx| {
            fixture(s, "mine");
            assert_eq!(menu_anchor(s, ADD).as_deref(), Some(ADD));
            crate::view::island_dock::fixture_detach(s, BOOKMARK, tx);
        });
        rt.frame(0.0);
        let key = rt.shared_window_keys()[0].to_owned();
        rt.with_window(&key, |w| right_click(w, "space-item-mine/周报.md"))
            .unwrap();
        rt.frame(0.0);
        assert_eq!(rt.state.panel.as_deref(), Some(MENU));
        assert!(rt.state.menu_at.is_some());
        assert!(rt.find("menu-layer").is_none());
        rt.with_window(&key, |w| {
            w.frame(0.0);
            assert!(w.find("menu-layer").is_some());
        })
        .unwrap();
        assert_eq!(
            menu_anchor(&rt.state, ADD).as_deref(),
            Some("island-more-space")
        );
        assert_eq!(menu_anchor(&rt.state, CRUMBS).as_deref(), Some(CRUMBS));
    }

    #[test]
    fn the_bookmark_walks_into_folders_opens_a_page_with_the_server_and_leaves_it() {
        let mut rt = shelf((1180.0, 800.0));
        rt.update(|s, _| fixture(s, ""));
        rt.frame(0.0);
        assert!(rt.find("space-pane").is_some());
        // The top is the server's categories: nothing to add, rename or delete there.
        assert!(rt.find(ADD).is_none());
        right_click(&mut rt, "space-item-mine");
        assert_ne!(rt.state.panel.as_deref(), Some(MENU));
        tap(&mut rt, "space-item-mine");
        assert_eq!(rt.state.space.folder(), "mine");
        assert!(rt.find(ADD).is_some());
        tap(&mut rt, "space-item-mine/周报.md");
        assert_eq!(rt.state.space_shown().as_deref(), Some("mine/周报.md"));
        // The page opens in a card over the window; the pane stays on its folder.
        assert_eq!(rt.state.panel.as_deref(), Some(CARD));
        assert!(rt.find("space-card-title").is_some());
        assert!(rt.find("space-item-mine/周报.md").is_some());
        // The controller's poll keeps the shown page open with the server.
        rt.update(|s, _| {
            poll(s, &mut Tx::default());
        });
        assert!(rt.state.opening.contains("mine/周报.md"));
        assert!(
            rt.state.actions.iter().any(
                |action| matches!(action, Action::OpenDocument(path) if path == "mine/周报.md")
            )
        );
        tap(&mut rt, "space-card-close");
        rt.update(|s, _| {
            poll(s, &mut Tx::default());
        });
        assert!(rt.state.space.shown.is_none());
        assert!(rt.state.panel.is_none());
        assert!(
            !rt.state.opening.contains("mine/周报.md"),
            "closing it closes it"
        );
        tap(&mut rt, "space-back");
        assert_eq!(rt.state.space.folder(), "");
        tap(&mut rt, "space-minimize");
        assert!(rt.find("space-pane").is_none());
        assert!(sent(&rt).is_empty(), "a scene reads nothing");
    }

    #[test]
    fn new_rename_and_delete_go_to_the_server_and_delete_asks_first() {
        let mut rt = shelf((1180.0, 800.0));
        rt.update(|s, _| fixture(s, "mine"));
        rt.frame(0.0);
        tap(&mut rt, ADD);
        tap(&mut rt, "space-new-table");
        assert_eq!(
            sent(&rt),
            [Op::New {
                folder: "mine".into(),
                kind: "table",
                name: None,
            }]
        );
        rt.update(|s, _| {
            s.actions.clear();
            s.space.pending.clear();
        });
        right_click(&mut rt, "space-item-mine/报价单.pdf");
        tap(&mut rt, "space-rename");
        assert!(rt.find("space-rename-input").is_some());
        rt.update(|s, _| s.space.name = TextEdit::new("报价单 v2.pdf"));
        tap(&mut rt, "space-rename-save");
        assert_eq!(
            sent(&rt),
            [Op::Rename {
                path: "mine/报价单.pdf".into(),
                name: "报价单 v2.pdf".into()
            }]
        );
        rt.update(|s, _| {
            s.actions.clear();
            s.space.pending.clear();
            s.space.renaming = None;
        });
        right_click(&mut rt, "space-item-mine/项目");
        tap(&mut rt, "space-delete");
        assert!(
            sent(&rt).is_empty(),
            "nothing is deleted before the confirmation"
        );
        tap(&mut rt, "space-delete-confirm");
        assert_eq!(sent(&rt), [Op::Delete("mine/项目".into())]);
    }

    /// Answers what the pane sent last with `reply`.
    fn answer(rt: &mut Runtime<State>, reply: Value) {
        let request = rt
            .state
            .space
            .pending
            .last()
            .cloned()
            .expect("nothing sent");
        rt.update(|s, _| {
            receive(s, request, Ok(Reply::Json(reply)));
        });
        rt.frame(0.0);
    }

    #[test]
    fn search_goes_where_a_result_is() {
        let mut rt = shelf((1180.0, 800.0));
        rt.update(|s, _| fixture(s, ""));
        tap(&mut rt, "space-search");
        rt.update(|s, _| {
            if let Some(edit) = &mut s.space.search {
                *edit = TextEdit::new("合同");
            }
            find(s);
        });
        assert_eq!(
            sent(&rt),
            [Op::Search {
                words: "合同".into(),
                company: false
            }]
        );
        answer(
            &mut rt,
            json!({"items": [{"path": "mine/项目/合同.md", "name": "合同.md", "kind": "page", "snippet": "签了合同"}]}),
        );
        assert!(rt.find("space-found-mine/项目/合同.md").is_some());
        tap(&mut rt, "space-found-mine/项目/合同.md");
        assert_eq!(rt.state.space_shown().as_deref(), Some("mine/项目/合同.md"));
        assert_eq!(rt.state.space.folder(), "mine/项目");
        assert!(rt.state.space.search.is_none());
    }

    #[test]
    fn only_the_search_asked_last_is_answered() {
        let mut rt = shelf((1180.0, 800.0));
        rt.update(|s, _| fixture(s, ""));
        tap(&mut rt, "space-search");
        let ask = |rt: &mut Runtime<State>, words: &'static str| {
            rt.update(move |s, _| {
                s.space.search = Some(TextEdit::new(words));
                find(s);
            });
        };
        ask(&mut rt, "甲");
        let first = rt.state.space.pending.last().cloned().unwrap();
        ask(&mut rt, "乙");
        rt.update(|s, _| {
            receive(s, first, Ok(Reply::Json(json!({"items": []}))));
        });
        assert!(rt.state.space.found.is_none());
        answer(&mut rt, json!({"items": []}));
        assert_eq!(rt.state.space.found.as_ref().unwrap().0, "乙");
    }

    #[test]
    fn the_trash_puts_back_and_deletes_for_good_after_asking() {
        let mut rt = shelf((1180.0, 800.0));
        rt.update(|s, _| fixture(s, ""));
        tap(&mut rt, "space-item-trash");
        rt.update(|s, _| {
            s.space.trash = Some(Ok(vec![
                json!({"id": "a1", "path": "mine/旧.md", "name": "旧.md", "kind": "page", "deleted": 1}),
            ]));
        });
        tap(&mut rt, "space-restore-a1");
        assert_eq!(
            sent(&rt),
            [Op::Restore {
                path: "mine/旧.md".into(),
                id: "a1".into()
            }]
        );
        answer(&mut rt, json!({"path": "mine/旧.md"}));
        assert!(rt.state.space.trash.is_none(), "read again");
        rt.update(|s, _| {
            s.actions.clear();
            s.space.trash = Some(Ok(vec![
                json!({"id": "a1", "path": "mine/旧.md", "name": "旧.md", "kind": "page", "deleted": 1}),
            ]));
        });
        tap(&mut rt, "space-purge-a1");
        assert!(sent(&rt).is_empty(), "nothing goes before the confirmation");
        tap(&mut rt, "space-delete-confirm");
        assert_eq!(
            sent(&rt),
            [Op::Purge {
                path: "mine/旧.md".into(),
                id: "a1".into()
            }]
        );
    }

    #[test]
    fn a_file_is_moved_to_the_folder_walked_to() {
        let mut rt = shelf((1180.0, 800.0));
        rt.update(|s, _| fixture(s, "mine"));
        rt.update(|s, _| {
            s.space
                .listings
                .insert("mine/项目".into(), Ok((Vec::new(), true)));
        });
        right_click(&mut rt, "space-item-mine/周报.md");
        tap(&mut rt, "space-move");
        assert!(rt.find("space-moving").is_some());
        tap(&mut rt, "space-item-mine/项目");
        tap(&mut rt, "space-move-here");
        assert_eq!(
            sent(&rt),
            [Op::Move {
                path: "mine/周报.md".into(),
                to: "mine/项目".into()
            }]
        );
        answer(
            &mut rt,
            json!({"path": "mine/项目/周报.md", "name": "周报.md", "kind": "page"}),
        );
        assert!(rt.state.space.moving.is_none());
    }

    #[test]
    fn an_earlier_version_is_looked_at_and_brought_back() {
        let mut rt = shelf((1180.0, 800.0));
        rt.update(|s, _| fixture(s, "mine"));
        tap(&mut rt, "space-item-mine/周报.md");
        tap(&mut rt, "space-history");
        assert_eq!(rt.state.space_shown().as_deref(), Some("mine/周报.md"));
        rt.update(|s, _| {
            s.space.versions = Some(Ok(vec![
                json!({"id": "9", "at": 1789000000, "who": ["小助手"]}),
                json!({"id": "8", "at": 1788990000, "who": []}),
            ]));
        });
        tap(&mut rt, "space-version-9");
        assert_eq!(
            sent(&rt),
            [Op::HistoryVersion {
                path: "mine/周报.md".into(),
                id: "9".into()
            }]
        );
        answer(
            &mut rt,
            json!({"text": "# 上周\n小结", "owners": ["", "小助手"]}),
        );
        assert!(rt.find("space-version-who-1").is_some());
        rt.update(|s, _| s.actions.clear());
        tap(&mut rt, "space-version-undo");
        assert_eq!(
            sent(&rt),
            [Op::VersionBack {
                path: "mine/周报.md".into(),
                id: "9".into(),
                undo: true,
            }]
        );
        rt.update(|s, _| {
            s.space.pending.clear();
            s.actions.clear();
        });
        tap(&mut rt, "space-version-back");
        assert_eq!(
            sent(&rt),
            [Op::VersionBack {
                path: "mine/周报.md".into(),
                id: "9".into(),
                undo: false,
            }]
        );
        answer(&mut rt, json!({"ok": true}));
        assert_eq!(rt.state.space.shown.as_ref().unwrap()["kind"], "page");
        assert_eq!(
            table_lines(r#"{"fields":[{"id":"f","name":"名称"}],"rows":[{"id":"r","f":"甲"}]}"#),
            "名称: 甲"
        );
    }

    fn writing(text: &str) -> Runtime<State> {
        let mut rt = shelf((1180.0, 800.0));
        rt.update(|s, _| {
            fixture(s, "mine");
            s.bots = vec![json!({"id": "b1", "name": "小助手", "provider": "claude"})];
            s.selected = Some("b1".into());
            page::scene(s, "mine/周报.md", text, &[]);
        });
        rt.frame(0.0);
        rt
    }

    fn page_text(rt: &Runtime<State>) -> (String, String) {
        let replica = rt.state.documents["mine/周报.md"].shared.lock().unwrap();
        let replica = replica.replica.as_ref().unwrap().text();
        (rt.state.pages["mine/周报.md"].edit.text.clone(), replica)
    }

    #[test]
    fn only_an_owned_claude_bot_can_offer_a_rewrite() {
        let mut rt = writing("选区");
        rt.update(|s, _| {
            s.bots = vec![
                json!({"id":"traded", "provider":"claude", "market":{"listing":"x"}}),
                json!({"id":"other", "provider":"opencode"}),
            ];
            s.selected = Some("traded".into());
            assert_eq!(page::rewriter(s), None);
            s.bots
                .push(json!({"id":"own", "name":"自己的", "provider":"claude"}));
            assert_eq!(page::rewriter(s), Some(("own".into(), "自己的".into())));
        });
    }

    #[test]
    fn up_and_down_leave_a_block_only_from_its_edge() {
        let path = "mine/周报.md";
        let mut rt = writing("甲\n乙\n\n丙");
        tap(&mut rt, "page-block-0");
        let key = |rt: &mut Runtime<State>, key| {
            rt.key(rune::KeyEvent {
                key,
                mods: rune::Mods::default(),
            });
            rt.frame(0.0);
            let mut redraw = false;
            rt.update(|s, _| {
                redraw = page::poll(s);
            });
            rt.frame(0.0);
            (rt.state.pages[path].block.text.clone(), redraw)
        };
        assert_eq!(key(&mut rt, rune::Key::Up), ("甲\n乙".into(), false));
        assert_eq!(key(&mut rt, rune::Key::Down), ("甲\n乙".into(), false));
        assert_eq!(key(&mut rt, rune::Key::Down), ("丙".into(), true));
        assert_eq!(key(&mut rt, rune::Key::Up), ("甲\n乙".into(), true));
    }

    #[test]
    fn selecting_in_the_block_shows_its_bar_with_ask_and_a_quoting_comment_before_poll() {
        let path = "mine/周报.md";
        let mut rt = writing("甲\n乙\n\n丙");
        tap(&mut rt, "page-block-0");
        rt.update(|s, _| {
            let block = &mut s.pages.get_mut(path).unwrap().block;
            let at = "甲\n".len();
            block.set_selection(at, at + "乙".len());
        });
        rt.frame(0.0);
        let edit = &rt.state.pages[path].edit;
        assert_eq!(edit.anchor, edit.focus, "poll has not mirrored yet");
        assert!(rt.find("page-ask").is_some(), "ask appears immediately");
        tap(&mut rt, "page-ask");
        assert!(
            rt.state.pages[path].ask.is_some(),
            "clicking ask mirrors the block selection"
        );
        tap(&mut rt, "page-ask-drop");

        tap(&mut rt, "page-block-0");
        rt.update(|s, _| {
            let block = &mut s.pages.get_mut(path).unwrap().block;
            block.set_selection(0, "甲".len());
        });
        rt.frame(0.0);
        let edit = &rt.state.pages[path].edit;
        assert_eq!(edit.anchor, edit.focus, "poll has not mirrored yet");
        tap(&mut rt, "page-comment");
        assert!(rt.state.pages[path].notes.open);
        assert_eq!(rt.state.pages[path].notes.quote.as_deref(), Some("甲"));
    }

    #[test]
    fn a_read_only_page_keeps_its_comment_button_for_readers() {
        let path = "mine/周报.md";
        let mut rt = writing("甲");
        assert!(
            rt.find("page-notes").is_none(),
            "writers start from the 功能条"
        );
        rt.update(|s, _| {
            let mut shared = s.documents[path].shared.lock().unwrap();
            shared.replica.as_mut().unwrap().writable = false;
        });
        rt.frame(0.0);
        tap(&mut rt, "page-notes");
        assert!(rt.state.pages[path].notes.open);
    }

    #[test]
    fn an_empty_page_says_start_writing_on_its_paper_and_a_press_there_starts() {
        let path = "mine/周报.md";
        let mut rt = writing("");
        rt.settle_all();
        rt.frame(0.0);
        let paper = rt.presented("page-text").unwrap().0;
        let hint = rt.presented("page-start").unwrap().0;
        assert!(
            paper[1] < hint[1] && hint[1] + hint[3] < paper[1] + paper[3],
            "{hint:?} {paper:?}"
        );
        tap(&mut rt, "page-start");
        assert!(rt.state.pages[path].block.focused);
    }

    #[test]
    fn pressing_a_block_or_page_end_after_a_concurrent_shrink_does_not_panic() {
        let path = "mine/周报.md";
        let mut rt = writing("甲\n\n乙丙");
        rt.settle_all();
        rt.frame(0.0);
        let (end_x, end_y) = rt.find("page-end").unwrap();
        rt.state
            .pages
            .get_mut(path)
            .unwrap()
            .edit
            .replace_text("甲");
        rt.pointer_down(end_x, end_y);
        rt.pointer_up(end_x, end_y);
        rt.frame(0.0);
        assert_eq!(rt.state.pages[path].block.text, "甲");

        let mut rt = writing("甲\n\n乙丙");
        rt.settle_all();
        rt.frame(0.0);
        let (blk_x, blk_y) = rt.find("page-block-1").unwrap();
        rt.state
            .pages
            .get_mut(path)
            .unwrap()
            .edit
            .replace_text("甲");
        rt.pointer_down(blk_x, blk_y);
        rt.pointer_up(blk_x, blk_y);
        rt.frame(0.0);
        assert_eq!(rt.state.pages[path].block.text, "甲");

        // Rendering while a focused block's span is stale or mid-UTF-8 must not panic.
        let mut rt = writing("甲\n\n乙丙");
        tap(&mut rt, "page-block-1");
        rt.update(|s, _| {
            s.pages.get_mut(path).unwrap().edit.replace_text("你好");
        });
        rt.frame(0.0);
    }

    #[test]
    fn a_bot_rewrites_the_selection_and_it_goes_in_only_when_accepted() {
        let path = "mine/周报.md";
        let mut rt = writing("一\n二三\n");
        assert!(rt.find("page-ask").is_none(), "nothing selected");
        rt.update(|s, _| {
            let at = "一\n".len();
            page::select(s.pages.get_mut(path).unwrap(), at, at + "二三".len());
        });
        let block = &rt.state.pages[path].block;
        assert_eq!(
            &block.text[block.anchor..block.focus],
            "二三",
            "the block has the selection"
        );
        tap(&mut rt, "page-ask");
        rt.update(|s, _| {
            s.pages.get_mut(path).unwrap().ask.as_mut().unwrap().edit = TextEdit::new("短一点");
        });
        tap(&mut rt, "page-ask-go");
        assert_eq!(
            sent(&rt),
            [Op::Rewrite {
                request_id: rt.state.pages[path]
                    .ask
                    .as_ref()
                    .unwrap()
                    .request_id
                    .clone()
                    .unwrap(),
                path: path.into(),
                bot: "b1".into(),
                text: "二三".into(),
                ask: "短一点".into()
            }]
        );
        answer(&mut rt, json!({"text": "二"}));
        assert_eq!(page_text(&rt).0, "一\n二三\n", "only shown so far");
        // Someone typed before it meanwhile: it still replaces those words.
        rt.update(|s, _| {
            let ed = s.pages.get_mut(path).unwrap();
            ed.edit.set_caret(0);
            ed.edit.insert("零");
        });
        tap(&mut rt, "page-ask-accept");
        assert_eq!(
            page_text(&rt),
            ("零一\n二\n".to_owned(), "零一\n二\n".to_owned())
        );
        assert!(rt.state.pages[path].ask.is_none());
    }

    #[test]
    fn reopening_an_identical_rewrite_waits_for_its_own_reply() {
        let path = "mine/周报.md";
        for second_bot in ["b1", "b2"] {
            let mut rt = writing("二三");
            rt.update(|s, _| {
                s.bots
                    .push(json!({"id": "b2", "name": "另一个", "provider": "claude"}));
            });
            let submit = |rt: &mut Runtime<State>| {
                rt.update(|s, _| {
                    page::select(s.pages.get_mut(path).unwrap(), 0, "二三".len());
                });
                tap(rt, "page-ask");
                rt.update(|s, _| {
                    s.pages.get_mut(path).unwrap().ask.as_mut().unwrap().edit =
                        TextEdit::new("短一点");
                });
                tap(rt, "page-ask-go");
                assert!(rt.find("page-ask-go").is_none());
                rt.state.space.pending.last().cloned().unwrap()
            };
            let old = submit(&mut rt);
            tap(&mut rt, "page-ask-drop");
            rt.update(|s, _| s.selected = Some(second_bot.into()));
            let current = submit(&mut rt);
            assert_eq!(sent(&rt).len(), 2);
            rt.update(|s, _| {
                let mut foreign = current.clone();
                foreign.session += 1;
                assert!(!receive(s, foreign.clone(), Err("other session".into())));
                s.backend_session = Some(foreign.session);
                assert!(!receive(s, current.clone(), Err("previous session".into())));
                s.backend_session = Some(current.session);
                receive(s, old, Ok(Reply::Json(json!({"text": "旧答复"}))));
            });
            assert!(rt.state.pages[path].ask.as_ref().unwrap().said.is_none());
            rt.update(|s, _| {
                assert!(receive(
                    s,
                    current.clone(),
                    Ok(Reply::Json(json!({"text": "新答复"})))
                ));
                assert!(!receive(s, current, Err("duplicate".into())));
            });
            assert_eq!(page_text(&rt).0, "二三");
            tap(&mut rt, "page-ask-accept");
            assert_eq!(page_text(&rt).0, "新答复");
        }
    }

    #[test]
    fn a_rewrite_lands_only_on_the_words_selected_and_only_from_its_own_ask() {
        let path = "mine/周报.md";
        let mut rt = writing("二三\n二三\n");
        let ask = |rt: &mut Runtime<State>, words: &str| {
            rt.update(|s, _| {
                let at = "二三\n".len();
                page::select(s.pages.get_mut(path).unwrap(), at, at + "二三".len());
            });
            tap(rt, "page-ask");
            let words = words.to_owned();
            rt.update(move |s, _| {
                s.pages.get_mut(path).unwrap().ask.as_mut().unwrap().edit = TextEdit::new(&words);
            });
            tap(rt, "page-ask-go");
        };
        ask(&mut rt, "短一点");
        let first = rt.state.space.pending.last().cloned().unwrap();
        tap(&mut rt, "page-ask-drop");
        ask(&mut rt, "长一点");
        rt.update(|s, _| {
            receive(s, first, Ok(Reply::Json(json!({"text": "二"}))));
        });
        assert!(
            rt.state.pages[path].ask.as_ref().unwrap().said.is_none(),
            "the card let go of gets no answer here"
        );
        answer(&mut rt, json!({"text": "二三四"}));
        rt.update(|s, _| {
            let ed = s.pages.get_mut(path).unwrap();
            ed.edit.set_caret("二三\n二".len());
            ed.edit.insert("五");
        });
        tap(&mut rt, "page-ask-accept");
        let changed = "二三\n二五三\n".to_owned();
        assert_eq!(page_text(&rt), (changed.clone(), changed));
        assert!(rt.state.space.error.is_some());
    }

    #[test]
    fn a_page_says_who_changed_it_since_last_time_and_shows_what() {
        let path = "mine/周报.md";
        let mut rt = writing("一\n二\n");
        read_marker(&mut rt, "5");
        tap(&mut rt, "space-changed-look");
        assert!(
            matches!(sent(&rt).as_slice(), [Op::ReadBaseline {path: asked, baseline}]
            if asked == path && baseline.id == "5")
        );
        answer(&mut rt, json!({"text": "一\n"}));
        assert!(rt.state.space.version.is_none());
        assert!(rt.find("space-changed-lines").is_some());
        // A different marker on this document only shows its own comparison.
        for then in ["7", "5"] {
            read_marker(&mut rt, then);
            rt.frame(0.0);
            assert_eq!(rt.find("space-changed-lines").is_some(), then == "5");
            assert_eq!(rt.find("space-changed-look").is_some(), then == "7");
        }
        tap(&mut rt, "space-changed-close");
        assert!(rt.find("space-changed").is_none());
        assert!(rt.state.pages[path].earlier.is_none());
    }

    fn read_marker(rt: &mut Runtime<State>, then: &str) {
        rt.update(|s, _| {
            let mut shared = s.documents["mine/周报.md"].shared.lock().unwrap();
            shared.replica.as_mut().unwrap().changed =
                Some(json!({"who": ["小助手"], "then": then}));
        });
    }

    fn request_by_tapping(rt: &mut Runtime<State>, key: &str) -> Request {
        let before = sent(rt).len();
        tap(rt, key);
        assert_eq!(
            sent(rt).len(),
            before + 1,
            "{key} must send its own request"
        );
        rt.state.space.pending.last().unwrap().clone()
    }

    #[test]
    fn history_and_read_baseline_replies_can_arrive_in_either_order() {
        for (id, history_first) in [("9", false), ("9", true), ("5", false), ("5", true)] {
            let mut rt = writing("一\n二\n");
            tap(&mut rt, "space-history");
            rt.update(|s, _| {
                s.space.versions = Some(Ok(vec![json!({"id": id, "at": 1789000000})]));
            });
            let history = request_by_tapping(&mut rt, &format!("space-version-{id}"));
            tap(&mut rt, "space-card-back");
            read_marker(&mut rt, "5");
            let baseline = request_by_tapping(&mut rt, "space-changed-look");

            let history_reply = if id == "5" {
                Err("历史版本读取失败".into())
            } else {
                Ok(Reply::Json(json!({"text": "历史版本九"})))
            };
            let mut replies = [
                (baseline, Ok(Reply::Json(json!({"text": "一\n"})))),
                (history, history_reply),
            ];
            if history_first {
                replies.reverse();
            }
            for (i, (request, reply)) in replies.into_iter().enumerate() {
                rt.update(|s, _| {
                    receive(s, request, reply);
                });
                rt.frame(0.0);
                let has_baseline = i == 1 || !history_first;
                assert_eq!(rt.find("space-changed-lines").is_some(), has_baseline);
                assert_eq!(rt.find("space-changed-look").is_some(), !has_baseline);
                assert_eq!(
                    rt.state.pages["mine/周报.md"].earlier.is_some(),
                    has_baseline
                );
                assert!(rt.state.space.error.is_none());
                assert!(rt.state.space.version.is_none());
            }
        }
    }

    #[test]
    fn a_read_baseline_reply_requires_the_open_notice_and_its_original_document() {
        let path = "mine/周报.md";
        let mut rt = writing("一\n二\n");
        read_marker(&mut rt, "5");
        let closed = request_by_tapping(&mut rt, "space-changed-look");
        tap(&mut rt, "space-changed-close");
        rt.update(|s, _| {
            receive(s, closed, Err("提示已关闭".into()));
        });
        assert!(rt.state.pages[path].earlier.is_none());
        assert!(rt.state.space.error.is_none());

        read_marker(&mut rt, "5");
        let superseded = request_by_tapping(&mut rt, "space-changed-look");
        read_marker(&mut rt, "7");
        rt.update(|s, _| {
            receive(s, superseded, Ok(Reply::Json(json!({"text": "旧基准"}))));
        });
        assert!(rt.state.pages[path].earlier.is_none());
        let left = request_by_tapping(&mut rt, "space-changed-look");
        tap(&mut rt, "space-history");
        rt.update(|s, _| {
            receive(s, left, Err("已经离开页面".into()));
        });
        assert!(rt.state.space.version.is_none());
        assert!(rt.state.space.error.is_none());
        assert!(rt.state.pages[path].earlier.is_none());
        tap(&mut rt, "space-card-back");
        let previous_visit = request_by_tapping(&mut rt, "space-changed-look");

        tap(&mut rt, "space-card-close");
        tap(&mut rt, "space-item-mine/周报.md");
        rt.update(|s, _| {
            page::scene(s, path, "一\n二\n", &[]);
        });
        read_marker(&mut rt, "7");
        let current = request_by_tapping(&mut rt, "space-changed-look");
        rt.update(|s, _| {
            receive(s, previous_visit, Err("上次打开时的错误".into()));
        });
        rt.frame(0.0);
        assert!(rt.find("space-changed-look").is_some());
        assert!(rt.state.pages[path].earlier.is_none());
        assert!(rt.state.space.error.is_none());
        rt.update(|s, _| {
            receive(s, current, Ok(Reply::Json(json!({"text": "一\n"}))));
        });
        rt.frame(0.0);
        assert!(rt.find("space-changed-lines").is_some());
    }

    #[test]
    fn chatting_about_a_file_names_it_in_the_bots_chat() {
        let mut rt = writing("一\n");
        // The open chat's Bot was bought: it may not read the space, the next one may.
        rt.update(|s, _| {
            close_card(s);
            s.bots.insert(
                0,
                json!({"id": "b0", "name": "买来的", "provider": "claude", "market": {}}),
            );
            s.selected = Some("b0".into());
        });
        right_click(&mut rt, "space-item-mine/周报.md");
        tap(&mut rt, "space-chat");
        assert_eq!(rt.state.selected.as_deref(), Some("b1"));
        assert_eq!(rt.state.composer.text, "资料空间里的「周报.md」 ");
        assert!(rt.state.composer.focused);
    }

    #[test]
    fn a_history_card_is_titled_with_its_file() {
        let mut rt = shelf((1180.0, 800.0));
        rt.update(|s, _| fixture(s, "mine"));
        tap(&mut rt, "space-item-mine/周报.md");
        tap(&mut rt, "space-history");
        let title = rt
            .elements()
            .iter()
            .find(|e| e.key.as_deref() == Some("space-card-title"))
            .and_then(|e| e.text.clone());
        assert_eq!(title.as_deref(), Some("历史 · 周报.md"));
    }

    #[test]
    fn a_version_asked_for_by_a_history_since_closed_goes_nowhere() {
        let mut rt = shelf((1180.0, 800.0));
        rt.update(|s, _| fixture(s, "mine"));
        tap(&mut rt, "space-item-mine/周报.md");
        tap(&mut rt, "space-history");
        rt.update(|s, _| {
            s.space.versions = Some(Ok(vec![json!({"id": "9", "at": 1789000000})]));
        });
        tap(&mut rt, "space-version-9");
        rt.update(|s, _| {
            s.space.versions = None;
            s.space.shown =
                Some(json!({"path": "mine/别的.md", "name": "历史", "kind": "history"}));
        });
        answer(&mut rt, json!({"text": "# 上周\n"}));
        assert!(rt.state.space.version.is_none());
    }

    #[test]
    fn an_open_page_moved_by_someone_else_is_followed_with_its_comment_draft() {
        use base64::{Engine, engine::general_purpose::STANDARD as B64};
        use genmubot_client_core::collab::{self, Kind, live::Replica};
        let doc = collab::load(Kind::Page, "一\n").unwrap();
        let reply = json!({"generation": "g", "kind": "page", "writable": true, "peers": [],
            "state": B64.encode(collab::state(&doc)), "seq": 0});
        let link = Link::detached("mine/计划.md", Replica::join(&reply).unwrap());
        link.shared.lock().unwrap().path = "mine/归档/计划.md".into();
        let mut s = State::default();
        s.documents.insert("mine/计划.md".into(), Arc::new(link));
        let mut page = page::Editor::default();
        page.notes.edit = TextEdit::new("还没发的");
        s.pages.insert("mine/计划.md".into(), page);
        s.space.live = Some("mine/计划.md".into());
        s.space.shown = Some(json!({"path": "mine/计划.md", "name": "计划.md", "kind": "page"}));
        follow(&mut s);
        let shown = s.space.shown.as_ref().unwrap();
        assert_eq!(shown["path"], "mine/归档/计划.md");
        assert!(s.documents.contains_key("mine/归档/计划.md"));
        assert_eq!(s.pages["mine/归档/计划.md"].notes.edit.text, "还没发的");
        assert_eq!(s.space.live.as_deref(), Some("mine/归档/计划.md"));
    }

    fn move_request(s: &mut State, op: Op) -> Request {
        keep_live(s);
        let Some(Action::Space(request)) = s.space.queue(op) else {
            panic!("missing move request");
        };
        request
    }

    #[test]
    fn a_move_reply_and_live_notice_keep_the_open_page_in_either_order() {
        let old = "mine/周报.md";
        for (op, new) in [
            (
                Op::Rename {
                    path: old.into(),
                    name: "定稿.md".into(),
                },
                "mine/定稿.md",
            ),
            (
                Op::Move {
                    path: old.into(),
                    to: "mine/归档".into(),
                },
                "mine/归档/周报.md",
            ),
        ] {
            for (notice_first, poll_between) in
                [(true, true), (true, false), (false, false), (false, true)]
            {
                let mut rt = writing("正文");
                let s = &mut rt.state;
                let request = move_request(s, op.clone());
                let link = Arc::clone(&s.documents[old]);
                s.pages.get_mut(old).unwrap().notes.edit = TextEdit::new("还没发的");
                let notice = || link.shared.lock().unwrap().path = new.into();
                let tick = |s: &mut State| {
                    poll(s, &mut Tx::default());
                    page::poll(s);
                };
                if notice_first {
                    notice();
                    if poll_between {
                        tick(s);
                    }
                }
                let item =
                    json!({"path": new, "kind": "page", "name": new.rsplit('/').next().unwrap()});
                assert!(receive(s, request, Ok(Reply::Json(item))));
                if !notice_first {
                    if poll_between {
                        tick(s);
                        assert!(
                            s.documents
                                .get(old)
                                .is_some_and(|open| Arc::ptr_eq(open, &link))
                        );
                        assert_eq!(s.pages[old].notes.edit.text, "还没发的");
                    }
                    notice();
                }
                tick(s);
                assert_eq!(shown_document(s), Some(new));
                assert_eq!(s.space.live.as_deref(), Some(new));
                assert!(
                    s.documents
                        .get(new)
                        .is_some_and(|open| Arc::ptr_eq(open, &link))
                );
                assert_eq!(s.pages[new].notes.edit.text, "还没发的");
                assert!(!s.documents.contains_key(old));
                assert!(!s.opening.contains(new));
            }
        }
    }

    #[test]
    fn switching_pages_during_a_move_keeps_the_page_the_user_selected() {
        let old = "mine/周报.md";
        let new = "mine/改名.md";
        for (other, leave_before_reply) in [
            ("mine/其他.md", true),
            ("mine/其他.md", false),
            (new, false),
        ] {
            let mut rt = writing("原文");
            let s = &mut rt.state;
            let request = move_request(
                s,
                Op::Rename {
                    path: old.into(),
                    name: "改名.md".into(),
                },
            );
            let link = Arc::clone(&s.documents[old]);
            let select = |s: &mut State| {
                page::scene(s, other, "另一份正文", &[]);
                press(
                    s,
                    &json!({"path": other, "kind": "page", "name": "其他.md"}),
                );
            };
            if leave_before_reply {
                select(s);
            }
            let moved = json!({"path": new, "kind": "page", "name": "改名.md"});
            assert!(receive(s, request, Ok(Reply::Json(moved))));
            if !leave_before_reply {
                poll(s, &mut Tx::default());
                select(s);
            }
            link.shared.lock().unwrap().path = new.into();
            poll(s, &mut Tx::default());
            page::poll(s);
            assert_eq!(shown_document(s), Some(other));
            assert_eq!(s.space.live.as_deref(), Some(other));
            assert_eq!(s.pages[other].edit.text, "另一份正文");
            assert!(!Arc::ptr_eq(&link, &s.documents[other]));
            assert!(!s.documents.contains_key(old));
        }
    }

    #[test]
    fn a_renamed_table_keeps_its_open_replica_and_linked_table() {
        let mut s = State::default();
        crate::fixtures::space_table(&mut s);
        let old = "mine/进货.table";
        let new = "mine/本周进货.table";
        let link = Arc::clone(&s.documents[old]);
        link.shared.lock().unwrap().path = new.into();
        s.space.live = Some(old.into());
        s.space.shown = Some(json!({"path": old, "kind": "table"}));
        follow(&mut s);
        assert_eq!(s.space.live.as_deref(), Some(new));
        assert_eq!(s.space.shown.as_ref().unwrap()["path"], new);
        assert!(Arc::ptr_eq(&s.documents[new], &link));
        assert!(s.documents.contains_key("mine/供应商.table"));
    }

    fn pasting_image() -> Runtime<State> {
        let mut rt = writing("草稿");
        tap(&mut rt, "page-block-0");
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(1, 1)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let image = rune::ClipboardImage::from_png(png.into_inner()).unwrap();
        rt.paste_content(rune::ClipboardContent::new("").with_image(image));
        rt.frame(0.0);
        assert!(matches!(sent(&rt).as_slice(), [Op::Paste { folder, .. }] if folder == "mine"));
        rt
    }

    #[test]
    fn pasted_image_follows_the_same_replica_after_a_rename_in_its_folder() {
        let mut rt = pasting_image();
        let old = "mine/周报.md";
        let new = "mine/改名.md";
        rt.update(|s, _| {
            {
                let mut shared = s.documents[old].shared.lock().unwrap();
                shared.path = new.into();
                shared.error = Some("previous transient error".into());
            }
            s.space.live = Some(old.into());
            follow(s);
        });
        answer(
            &mut rt,
            json!({"path": "mine/图 (2).png", "name": "图 (2).png"}),
        );
        let text = "草稿\n![](<图 (2).png>)\n";
        let live_text = rt.state.documents[new]
            .shared
            .lock()
            .unwrap()
            .replica
            .as_ref()
            .unwrap()
            .text();
        assert_eq!(live_text, text);
        assert_eq!(rt.state.pages[new].edit.text, text);
        assert!(rt.state.space.unlinked_images.is_empty());
    }

    #[test]
    fn pasted_image_reports_its_saved_path_when_the_original_page_cannot_take_it() {
        let path = "mine/周报.md";
        for case in [
            "left",
            "other",
            "moved",
            "replaced",
            "read-only",
            "deleted",
            "closed",
        ] {
            let mut rt = pasting_image();
            rt.update(|s, _| match case {
                "left" => close_card(s),
                "other" => {
                    let other = "mine/计划.md";
                    page::scene(s, other, "计划", &[]);
                    press(
                        s,
                        &json!({"kind": "page", "path": other, "name": "计划.md"}),
                    );
                }
                "moved" => {
                    s.documents[path].shared.lock().unwrap().path = "mine/归档/周报.md".into()
                }
                "replaced" => page::scene(s, path, "新页面", &[]),
                "read-only" => {
                    s.documents[path]
                        .shared
                        .lock()
                        .unwrap()
                        .replica
                        .as_mut()
                        .unwrap()
                        .writable = false;
                }
                "deleted" => s.documents[path].shared.lock().unwrap().gone = true,
                "closed" => close(s, path),
                _ => unreachable!(),
            });
            let saved = "mine/图 (2).png";
            answer(&mut rt, json!({"path": saved, "name": "图 (2).png"}));
            assert_eq!(rt.state.space.unlinked_images, [saved], "{case}");
            if case == "other" {
                assert!(
                    rt.find("space-unlinked-images-close").is_some(),
                    "{case}: notice is visible"
                );
            }
            if case == "other" {
                assert_eq!(rt.state.pages["mine/计划.md"].edit.text, "计划");
            }
            if case == "closed" {
                assert_eq!(rt.state.pages[path].edit.text, "草稿", "{case}");
            } else {
                let expected = if case == "replaced" {
                    "新页面"
                } else {
                    "草稿"
                };
                let (edit, replica) = page_text(&rt);
                assert_eq!(edit, expected, "{case}");
                assert_eq!(replica, expected, "{case}");
            }
        }
    }

    #[test]
    fn the_version_clicked_last_is_the_one_shown_and_company_answers_get_their_prefix() {
        let mut rt = shelf((1180.0, 800.0));
        rt.update(|s, _| fixture(s, "mine"));
        tap(&mut rt, "space-item-mine/周报.md");
        tap(&mut rt, "space-history");
        rt.update(|s, _| {
            s.space.versions = Some(Ok(vec![
                json!({"id": "9", "at": 1789000000}),
                json!({"id": "8", "at": 1788000000}),
            ]));
        });
        tap(&mut rt, "space-version-9");
        let first = rt.state.space.pending.last().cloned().unwrap();
        tap(&mut rt, "space-version-8");
        answer(&mut rt, json!({"text": "八\n"}));
        rt.update(|s, _| {
            receive(s, first, Ok(Reply::Json(json!({"text": "九\n"}))));
        });
        assert_eq!(rt.state.space.version.as_ref().unwrap().0, "8");
        let Reply::Json(item) = answered("/team/space", json!({"path": "销售/a.md"})) else {
            panic!("an item");
        };
        assert_eq!(item["path"], "company/销售/a.md");
    }

    #[test]
    fn a_version_brought_back_after_leaving_its_history_leaves_the_view_alone() {
        let mut rt = shelf((1180.0, 800.0));
        rt.update(|s, _| fixture(s, "mine"));
        tap(&mut rt, "space-item-mine/周报.md");
        tap(&mut rt, "space-history");
        rt.update(|s, _| {
            s.space.versions = Some(Ok(vec![json!({"id": "9", "at": 1789000000})]));
        });
        tap(&mut rt, "space-version-9");
        answer(&mut rt, json!({"text": "# 上周\n"}));
        tap(&mut rt, "space-version-back");
        let other = json!({"path": "mine/别的.md", "name": "历史", "kind": "history"});
        let shown = other.clone();
        rt.update(move |s, _| s.space.shown = Some(shown));
        answer(&mut rt, json!({"ok": true}));
        assert_eq!(rt.state.space.shown, Some(other));
    }

    #[test]
    fn a_bot_s_space_page_lists_its_folder_there_and_the_documents_the_chat_cites() {
        let mut rt = shelf((1180.0, 800.0));
        rt.update(|s, _| {
            s.space.begin(Some(1));
            s.bots = vec![json!({"id": "b1", "name": "小助手", "project": "/x/Bot/小助手"})];
            s.selected = Some("b1".into());
            s.messages = vec![
                json!({"role": "assistant", "text": "见 [周报](<genmubot-space:mine/周报.md>)"}),
            ];
            s.chat_side = true;
        });
        rt.frame(0.0);
        tap(&mut rt, "bot-tab-library");
        assert!(sent(&rt).contains(&Op::List("bots/b1".into())));
        answer(
            &mut rt,
            json!({"items": [{"path": "bots/b1/outputs", "name": "成果物", "kind": "folder", "fixed": true}]}),
        );
        // Its folder there stands for its working folder, and the cited document is beside the files.
        assert!(rt.find("bot-library-toggle").is_none());
        assert!(rt.find("bot-library-doc-mine/周报.md").is_some());
        assert!(rt.find("chat-side-doc-mine/周报.md").is_none());
        tap(&mut rt, "bot-library-space-bots/b1/outputs");
        assert!(rt.find("space-pane").is_some());
        // A Bot working in a folder of the owner's has none there, and that folder instead.
        rt.update(|s, _| {
            s.space
                .listings
                .insert("bots/b1".into(), Err("没有".into()));
            s.chat_side = true;
            s.bot_details.tab = Some(crate::view::bot_details::Tab::Library);
        });
        rt.frame(0.0);
        assert!(rt.find("bot-library-toggle").is_some());
        assert!(rt.find("bot-library-space-bots/b1/outputs").is_none());
    }

    #[test]
    fn persona_memory_and_shared_memory_open_here_and_the_phone_shows_it() {
        let mut rt = shelf((390.0, 844.0));
        rt.update(|s, _| {
            s.bots = vec![json!({"id": "b1", "name": "小助手"})];
            reveal(s, "bots/b1/persona");
        });
        rt.frame(0.0);
        assert!(rt.find("space-pane").is_some());
        assert_eq!(rt.state.space_shown().as_deref(), Some("bots/b1/persona"));
        assert_eq!(rt.state.space.folder(), "bots/b1");
        tap(&mut rt, "space-back");
        assert_eq!(
            rt.state.space.trail.last().map(|(_, name)| name.as_str()),
            Some("小助手")
        );
        rt.update(|s, _| reveal(s, "shared"));
        assert_eq!(rt.state.space.folder(), "");
        assert_eq!(rt.state.space_shown().as_deref(), Some("shared"));
    }

    #[test]
    fn space_caches_cap_pictures_and_listings_and_clear_pictures_on_close() {
        let mut s = State::default();
        let images = rune::ImageCache::new(Arc::new(|| {}));
        let pixel = base64::Engine::decode(
            &base64::engine::general_purpose::STANDARD,
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8/5+hHgAHggJ/PchI7wAAAABJRU5ErkJggg==",
        )
        .unwrap();

        for i in 0..(MAX_SPACE_PICTURES + 6) {
            s.space
                .insert_picture(format!("mine/pic-{i}.png"), Ok(images.load(pixel.clone())));
        }
        assert_eq!(s.space.pictures.len(), MAX_SPACE_PICTURES);
        assert!(!s.space.pictures.contains_key("mine/pic-0.png"));
        assert!(!s.space.pictures.contains_key("mine/pic-5.png"));
        assert!(s.space.pictures.contains_key("mine/pic-6.png"));

        close_card(&mut s);
        assert!(s.space.pictures.is_empty());
        assert!(s.space.picture_order.is_empty());

        for i in 0..(MAX_SPACE_LISTINGS + 10) {
            s.space
                .insert_listing(format!("mine/dir-{i}"), Ok((Vec::new(), true)));
        }
        assert_eq!(s.space.listings.len(), MAX_SPACE_LISTINGS);
        assert!(!s.space.listings.contains_key("mine/dir-0"));
        assert!(!s.space.listings.contains_key("mine/dir-9"));
        assert!(s.space.listings.contains_key("mine/dir-10"));
    }

    #[test]
    fn space_pictures_never_evict_currently_visible_page_images_above_cap() {
        let mut s = State::default();
        let images = rune::ImageCache::new(Arc::new(|| {}));
        let pixel = base64::Engine::decode(
            &base64::engine::general_purpose::STANDARD,
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8/5+hHgAHggJ/PchI7wAAAABJRU5ErkJggg==",
        )
        .unwrap();

        let visible: Vec<String> = (0..(MAX_SPACE_PICTURES + 6))
            .map(|i| format!("mine/visible-{i}.png"))
            .collect();
        s.space.set_active_pictures(&visible);
        for path in &visible {
            s.space
                .insert_picture(path.clone(), Ok(images.load(pixel.clone())));
        }
        // All 22 visible images remain cached so repeated polls never re-queue Op::Image.
        assert_eq!(s.space.pictures.len(), MAX_SPACE_PICTURES + 6);
        assert!(visible.iter().all(|p| s.space.pictures.contains_key(p)));

        // Switching to a page with 2 active pictures evicts stale ones down to MAX_SPACE_PICTURES
        // while keeping the active ones pinned.
        let keep = vec![
            "mine/visible-0.png".to_owned(),
            "mine/visible-1.png".to_owned(),
        ];
        s.space.set_active_pictures(&keep);
        assert_eq!(s.space.pictures.len(), MAX_SPACE_PICTURES);
        assert!(s.space.pictures.contains_key("mine/visible-0.png"));
        assert!(s.space.pictures.contains_key("mine/visible-1.png"));
    }

    #[test]
    fn company_space_and_outputs_files_support_bot_chat_handoff_from_menu_and_card() {
        let mut rt = shelf((1180.0, 800.0));
        rt.update(|s, _| {
            fixture(s, "");
            s.bots = vec![json!({"id": "b1", "name": "小助手", "provider": "claude"})];
            s.selected = Some("b1".into());
            s.space.trail = trail_of(s, "company/市场");
            s.space.insert_listing(
                "company/市场".into(),
                Ok((
                    vec![json!({
                        "path": "company/市场/方案.md",
                        "name": "方案.md",
                        "kind": "page",
                        "size": 1200,
                    })],
                    false,
                )),
            );
        });
        rt.frame(0.0);
        right_click(&mut rt, "space-item-company/市场/方案.md");
        tap(&mut rt, "space-chat");
        assert_eq!(rt.state.selected.as_deref(), Some("b1"));
        assert_eq!(
            rt.state.composer.text,
            "公司空间里的「市场/方案.md」 (scope: company) "
        );
        assert!(rt.state.composer.focused);

        rt.update(|s, _| {
            s.composer = TextEdit::default();
            crate::view::island_dock::fixture_show(s, BOOKMARK);
            page::scene(s, "company/市场/方案.md", "# 方案", &[]);
            s.space.shown = Some(json!({
                "path": "company/市场/方案.md",
                "name": "方案.md",
                "kind": "page",
            }));
            s.panel = Some(CARD.into());
        });
        rt.frame(0.0);
        assert!(rt.find("space-card-chat").is_some());
        tap(&mut rt, "space-card-chat");
        assert_eq!(
            rt.state.composer.text,
            "公司空间里的「市场/方案.md」 (scope: company) "
        );

        // Bot outputs file preserves verbatim bots/<id>/outputs/... path for Bot space tools.
        rt.update(|s, _| {
            s.composer = TextEdit::default();
            crate::view::island_dock::fixture_show(s, BOOKMARK);
            s.space.trail = trail_of(s, "bots/b1/outputs");
            s.space.insert_listing(
                "bots/b1/outputs".into(),
                Ok((
                    vec![json!({
                        "path": "bots/b1/outputs/周报汇总.md",
                        "name": "周报汇总.md",
                        "kind": "page",
                        "size": 900,
                    })],
                    true,
                )),
            );
        });
        rt.frame(0.0);
        right_click(&mut rt, "space-item-bots/b1/outputs/周报汇总.md");
        tap(&mut rt, "space-chat");
        assert_eq!(
            rt.state.composer.text,
            "成果物里的「bots/b1/outputs/周报汇总.md」 "
        );
    }

    #[test]
    fn talk_about_excludes_team_special_and_room_bots_and_prefers_outputs_owner() {
        let mut s = State {
            bots: vec![
                json!({"id": "team1", "name": "团队助手", "provider": "claude", "team": {"role": "member"}}),
                json!({"id": "spec1", "name": "引导助手", "provider": "claude", "special": "guide"}),
                json!({"id": "room1", "name": "讨论群", "provider": "claude", "members": ["b1"]}),
                json!({"id": "mkt1", "name": "市场助手", "provider": "claude", "market": {"id": "m1"}}),
            ],
            selected: Some("team1".into()),
            ..State::default()
        };
        assert_eq!(page::reader(&s), None);
        assert_eq!(page::reader_for(&s, "bots/team1/outputs/report.md"), None);

        // Eligible personal bots are chosen instead of the currently selected Team Bot.
        s.bots
            .push(json!({"id": "b1", "name": "小一", "provider": "claude"}));
        s.bots
            .push(json!({"id": "b2", "name": "小二", "provider": "claude"}));
        assert_eq!(page::reader(&s), Some(("b1".into(), "小一".into())));
        assert_eq!(
            page::reader_for(&s, "bots/b2/outputs/周报.md"),
            Some(("b2".into(), "小二".into()))
        );
        // Non-eligible outputs owner falls back to an eligible personal bot.
        assert_eq!(
            page::reader_for(&s, "bots/team1/outputs/共享.md"),
            Some(("b1".into(), "小一".into()))
        );

        // talk_about prefers eligible outputs owner and preserves full verbatim outputs path.
        s.selected = Some("b1".into());
        talk_about(&mut s, "b1", "bots/b2/outputs/周报.md");
        assert_eq!(s.selected.as_deref(), Some("b2"));
        assert_eq!(s.composer.text, "成果物里的「bots/b2/outputs/周报.md」 ");

        // Fallback bot keeps verbatim path for another bot's outputs.
        s.composer = TextEdit::default();
        s.selected = Some("b1".into());
        talk_about(&mut s, "b1", "bots/team1/outputs/共享.md");
        assert_eq!(s.selected.as_deref(), Some("b1"));
        assert_eq!(s.composer.text, "成果物里的「bots/team1/outputs/共享.md」 ");
    }

    #[test]
    fn recent_view_loads_renders_sources_opens_items_and_exposes_menu() {
        let mut rt = shelf((1180.0, 800.0));
        rt.update(|s, _| {
            fixture(s, "");
            s.bots = vec![json!({"id": "b1", "name": "小助手", "provider": "claude"})];
            s.selected = Some("b1".into());
            s.space.company = Some(true);
        });
        rt.frame(0.0);
        assert!(rt.find("space-recent").is_some());
        assert!(rt.find("space-item-recent").is_some());

        // Toggle recent view from top toolbar and verify Op::Recent is queued when not in fixture mode.
        tap(&mut rt, "space-recent");
        assert_eq!(rt.state.space_shown().as_deref(), Some("recent"));
        rt.update(|s, tx| {
            s.fixture = false;
            poll(s, tx);
            s.fixture = true;
        });
        assert!(sent(&rt).contains(&Op::Recent { company: true }));

        let now = chrono::Utc::now().timestamp();
        answer(
            &mut rt,
            json!({
                "items": [
                    {
                        "path": "mine/周报.md",
                        "name": "周报.md",
                        "kind": "page",
                        "modified": now - 120,
                        "size": 4210,
                        "source": "mine"
                    },
                    {
                        "path": "bots/b1/outputs/调研.md",
                        "name": "调研.md",
                        "kind": "page",
                        "modified": now - 3600,
                        "size": 2048,
                        "source": "outputs",
                        "bot": "b1",
                        "bot_name": "小助手"
                    },
                    {
                        "path": "company/市场/方案.md",
                        "name": "方案.md",
                        "kind": "page",
                        "modified": now - 90000,
                        "size": 1024,
                        "source": "company"
                    }
                ]
            }),
        );
        rt.frame(0.0);
        assert!(rt.find("space-recent-item-mine/周报.md").is_some());
        assert!(rt.find("space-recent-source-mine/周报.md").is_some());
        assert!(
            rt.find("space-recent-item-bots/b1/outputs/调研.md")
                .is_some()
        );
        assert!(
            rt.find("space-recent-source-bots/b1/outputs/调研.md")
                .is_some()
        );
        assert!(rt.find("space-recent-item-company/市场/方案.md").is_some());
        assert!(
            rt.find("space-recent-source-company/市场/方案.md")
                .is_some()
        );

        // Right-click menu offers Download and Chat, not inline folder edit actions.
        right_click(&mut rt, "space-recent-item-company/市场/方案.md");
        assert!(rt.find("space-download").is_some());
        assert!(rt.find("space-chat").is_some());
        assert!(rt.find("space-rename").is_none());
        assert!(rt.find("space-delete").is_none());

        // Clicking a recent item opens it directly in the Space card viewer.
        rt.update(|s, _| super::super::panels::close(s));
        rt.frame(0.0);
        tap(&mut rt, "space-recent-item-mine/周报.md");
        assert_eq!(rt.state.space_shown().as_deref(), Some("mine/周报.md"));
        assert!(rt.find("space-card-title").is_some());
    }

    #[test]
    fn large_folders_mount_visible_rows_and_select_by_path_after_reordering() {
        let mut rt = shelf((1180.0, 800.0));
        rt.update(|s, _| {
            fixture(s, "mine");
            let files = (0..500)
                .map(|i| json!({"path": format!("mine/{i}.md"), "name": format!("{i}.md"), "kind": "page"}))
                .collect();
            s.space.insert_listing("mine".into(), Ok((files, true)));
        });
        rt.frame(0.0);
        tap(&mut rt, "space-select-toggle");
        assert!(rt.find("space-item-mine/0.md").is_some());
        assert!(rt.find("space-item-mine/499.md").is_none());
        rt.update(|_, tx| tx.scroll_into_view("space-item-mine/499.md"));
        tap(&mut rt, "space-item-mine/499.md");
        assert_eq!(selected_for_batch(&rt.state), ["mine/499.md"]);
        rt.update(|s, tx| {
            let (items, _) = s.space.listings.get_mut("mine").unwrap().as_mut().unwrap();
            items.reverse();
            tx.scroll_into_view("space-item-mine/0.md");
        });
        tap(&mut rt, "space-item-mine/0.md");
        assert_eq!(selected_for_batch(&rt.state), ["mine/0.md", "mine/499.md"]);
    }

    #[test]
    fn multi_select_mode_batches_move_and_delete_and_clears_on_folder_switch() {
        let mut rt = shelf((1180.0, 800.0));
        // Root folder does not show multi-select toggle.
        rt.update(|s, _| fixture(s, ""));
        rt.frame(0.0);
        assert!(rt.find("space-select-toggle").is_none());

        // Read-only Bot fixed folder does not show multi-select toggle.
        rt.update(|s, _| fixture(s, "bot"));
        rt.frame(0.0);
        assert!(rt.find("space-select-toggle").is_none());

        // Editable folder shows multi-select toggle.
        rt.update(|s, _| {
            fixture(s, "mine");
            s.space.recent = Some(Ok(Vec::new()));
            s.space
                .insert_listing("mine/项目".into(), Ok((Vec::new(), true)));
        });
        rt.frame(0.0);
        assert!(rt.find("space-select-toggle").is_some());

        // Enter multi-select, toggle two items, and verify select-all / deselect-all.
        tap(&mut rt, "space-select-toggle");
        assert!(rt.state.space.selecting);
        assert!(rt.find("space-selection-bar").is_some());
        tap(&mut rt, "space-item-mine/周报.md");
        tap(&mut rt, "space-item-mine/报价单.pdf");
        assert_eq!(rt.state.space.selected_paths.len(), 2);

        tap(&mut rt, "space-select-all");
        assert!(rt.state.space.selected_paths.len() > 2);
        tap(&mut rt, "space-select-all");
        assert!(rt.state.space.selected_paths.is_empty());

        tap(&mut rt, "space-item-mine/周报.md");
        tap(&mut rt, "space-item-mine/报价单.pdf");
        tap(&mut rt, "space-batch-move");
        assert!(rt.state.space.batch_moving);
        assert!(rt.find("space-batch-move-to-mine/项目").is_some());
        tap(&mut rt, "space-batch-move-to-mine/项目");
        assert_eq!(
            sent(&rt).last(),
            Some(&Op::Batch {
                action: "move",
                paths: vec!["mine/周报.md".into(), "mine/报价单.pdf".into()],
                to: Some("mine/项目".into()),
            })
        );

        // Partial failure surfaces error summary, invalidates listings & recent, and exits selection.
        answer(
            &mut rt,
            json!({
                "succeeded": ["mine/周报.md"],
                "failed": [{"path": "mine/报价单.pdf", "error": "同名文件已存在"}]
            }),
        );
        assert!(!rt.state.space.selecting);
        assert!(rt.state.space.selected_paths.is_empty());
        assert!(!rt.state.space.listings.contains_key("mine"));
        assert!(!rt.state.space.listings.contains_key("mine/项目"));
        assert!(rt.state.space.recent.is_none());
        assert!(
            rt.state
                .space
                .error
                .as_deref()
                .is_some_and(|e| e.contains("报价单.pdf"))
        );

        // Re-populate listing, select an item, confirm batch delete.
        rt.update(|s, _| {
            fixture(s, "mine");
            s.space.error = None;
        });
        rt.frame(0.0);
        tap(&mut rt, "space-select-toggle");
        tap(&mut rt, "space-item-mine/周报.md");
        tap(&mut rt, "space-batch-delete");
        assert!(rt.state.space.batch_confirm_delete);
        assert!(rt.find("space-batch-delete-confirm").is_some());
        tap(&mut rt, "space-batch-delete-confirm");
        assert_eq!(
            sent(&rt).last(),
            Some(&Op::Batch {
                action: "delete",
                paths: vec!["mine/周报.md".into()],
                to: None,
            })
        );
        answer(
            &mut rt,
            json!({"succeeded": ["mine/周报.md"], "failed": []}),
        );
        assert!(!rt.state.space.selecting);
        assert!(rt.state.space.error.is_none());

        // Switching folder clears selection state immediately.
        rt.update(|s, _| fixture(s, "mine"));
        rt.frame(0.0);
        tap(&mut rt, "space-select-toggle");
        tap(&mut rt, "space-item-mine/周报.md");
        tap(&mut rt, "space-batch-move");
        assert!(rt.state.space.selecting);
        assert!(!rt.state.space.selected_paths.is_empty());
        assert!(rt.state.space.batch_moving);
        tap(&mut rt, "space-back");
        assert!(!rt.state.space.selecting);
        assert!(rt.state.space.selected_paths.is_empty());
        assert!(!rt.state.space.batch_moving);
        assert!(!rt.state.space.batch_confirm_delete);
    }

    #[test]
    fn space_poll_schedules_no_periodic_wake_when_idle_and_wakes_on_live_news() {
        use base64::{Engine, engine::general_purpose::STANDARD as B64};
        use genmubot_client_core::collab::{self, Kind, live::Replica};
        use std::sync::atomic::{AtomicUsize, Ordering};

        let mut rt = shelf((1180.0, 800.0));
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_cb = Arc::clone(&wakes);
        let path = "mine/计划.md";
        let doc = collab::load(Kind::Page, "一\n").unwrap();
        let reply = json!({
            "generation": "g",
            "kind": "page",
            "writable": true,
            "peers": [],
            "state": B64.encode(collab::state(&doc)),
            "seq": 0,
        });
        let link = Arc::new(Link::detached_with_wake(
            path,
            Replica::join(&reply).unwrap(),
            Arc::new(move || {
                wakes_cb.fetch_add(1, Ordering::Relaxed);
            }),
        ));
        let link_for_state = Arc::clone(&link);
        rt.update(|s, _| {
            fixture(s, "mine");
            s.documents.insert(path.into(), link_for_state);
            s.space.live = Some(path.into());
            s.space.shown = Some(json!({"path": path, "name": "计划.md", "kind": "page"}));
            s.panel = Some(CARD.into());
        });
        rt.settle_all();
        rt.frame(0.0);

        // Idle open document: poll returns false and schedules NO periodic wake timer.
        let mut changed = true;
        rt.update(|s, tx| {
            changed = poll(s, tx);
        });
        assert!(!changed);
        rt.frame(0.0);
        assert_eq!(rt.wake_deadline(), None);
        assert_eq!(wakes.load(Ordering::Relaxed), 0);

        // Live news fires the wake callback immediately, and poll drains it cleanly without polling.
        link.notify_news();
        assert_eq!(wakes.load(Ordering::Relaxed), 1);
        rt.update(|s, tx| {
            changed = poll(s, tx);
        });
        assert!(changed);
        rt.frame(0.0);
        assert_eq!(rt.wake_deadline(), None);

        // Subsequent idle poll stays quiet with zero timer scheduled.
        rt.update(|s, tx| {
            changed = poll(s, tx);
        });
        assert!(!changed);
        rt.frame(0.0);
        assert_eq!(rt.wake_deadline(), None);
    }

    #[test]
    fn batch_filters_stale_selection_enforces_limit_hides_company_move_and_evicts_subtrees() {
        let mut rt = shelf((1180.0, 800.0));
        rt.update(|s, _| {
            fixture(s, "mine");
            s.space.selecting = true;
            s.space.selected_paths.insert("mine/周报.md".into());
            s.space.selected_paths.insert("mine/已删.md".into());
        });
        rt.frame(0.0);
        tap(&mut rt, "space-batch-delete");
        tap(&mut rt, "space-batch-delete-confirm");
        assert_eq!(
            sent(&rt).last(),
            Some(&Op::Batch {
                action: "delete",
                paths: vec!["mine/周报.md".into()],
                to: None,
            })
        );
        answer(
            &mut rt,
            json!({"succeeded": ["mine/周报.md"], "failed": []}),
        );

        // Op::List refresh retains only editable items still present in the current folder.
        rt.update(|s, _| {
            s.space.selecting = true;
            s.space.selected_paths.clear();
            s.space.selected_paths.insert("mine/周报.md".into());
            s.space.selected_paths.insert("mine/已删.md".into());
            let Some(Action::Space(list_req)) = s.space.queue(Op::List("mine".into())) else {
                panic!("missing list");
            };
            assert!(receive(
                s,
                list_req,
                Ok(Reply::Json(json!({
                    "items": [{"path": "mine/周报.md", "name": "周报.md", "kind": "page"}],
                    "writable": true,
                }))),
            ));
        });
        assert_eq!(rt.state.space.selected_paths.len(), 1);
        assert!(rt.state.space.selected_paths.contains("mine/周报.md"));

        // Company root hides batch move and exposes no batch destinations.
        rt.update(|s, _| {
            s.space.exit_selection();
            s.space.trail = trail_of(s, "company");
            s.space.insert_listing(
                "company".into(),
                Ok((
                    vec![json!({
                        "path": "company/市场",
                        "name": "市场",
                        "kind": "folder",
                        "manage": true,
                    })],
                    false,
                )),
            );
            s.space.selecting = true;
            s.space.selected_paths.insert("company/市场".into());
        });
        rt.frame(0.0);
        assert!(rt.find("space-batch-move").is_none());
        assert!(rt.find("space-batch-delete").is_some());
        assert!(batch_destinations(&rt.state).is_empty());

        // Known read-only listings are excluded from batch_destinations.
        rt.update(|s, _| {
            s.space.exit_selection();
            s.space.trail = trail_of(s, "company/市场");
            s.space.insert_listing(
                "company/市场".into(),
                Ok((
                    vec![
                        json!({"path": "company/市场/公告.md", "name": "公告.md", "kind": "page"}),
                        json!({"path": "company/市场/公开", "name": "公开", "kind": "folder"}),
                        json!({"path": "company/市场/草稿", "name": "草稿", "kind": "folder"}),
                    ],
                    true,
                )),
            );
            s.space
                .insert_listing("company/市场/公开".into(), Ok((Vec::new(), false)));
            s.space
                .insert_listing("company/市场/草稿".into(), Ok((Vec::new(), true)));
            s.space.selecting = true;
            s.space.selected_paths.insert("company/市场/公告.md".into());
        });
        let dests: Vec<String> = batch_destinations(&rt.state)
            .into_iter()
            .map(|(p, _)| p)
            .collect();
        assert!(!dests.contains(&"company/市场/公开".to_owned()));
        assert!(dests.contains(&"company/市场/草稿".to_owned()));

        // Select-all caps at BATCH_LIMIT (50) and surfaces a clean localized error.
        rt.update(|s, _| {
            s.space.exit_selection();
            s.space.error = None;
            s.space.trail = trail_of(s, "mine");
            let many: Vec<Value> = (0..55)
                .map(|i| {
                    json!({
                        "path": format!("mine/file-{i:02}.md"),
                        "name": format!("file-{i:02}.md"),
                        "kind": "page",
                    })
                })
                .collect();
            s.space.insert_listing("mine".into(), Ok((many, true)));
            s.space.selecting = true;
        });
        rt.frame(0.0);
        tap(&mut rt, "space-select-all");
        assert_eq!(rt.state.space.selected_paths.len(), BATCH_LIMIT);
        assert_eq!(rt.state.space.error.as_deref(), Some(BATCH_LIMIT_ERROR));

        // Op::Batch delete evicts subtree listings and clears space.shown for descendants.
        let mut s = State::default();
        s.space.begin(Some(1));
        s.space
            .insert_listing("mine".into(), Ok((Vec::new(), true)));
        s.space
            .insert_listing("mine/目录".into(), Ok((Vec::new(), true)));
        s.space
            .insert_listing("mine/目录/子".into(), Ok((Vec::new(), true)));
        s.space.shown = Some(json!({
            "path": "mine/目录/子/文档.md",
            "name": "文档.md",
            "kind": "page",
        }));
        let Some(Action::Space(del_req)) = s.space.queue(Op::Batch {
            action: "delete",
            paths: vec!["mine/目录".into()],
            to: None,
        }) else {
            panic!("missing batch delete");
        };
        assert!(receive(
            &mut s,
            del_req,
            Ok(Reply::Json(
                json!({"succeeded": ["mine/目录"], "failed": []})
            )),
        ));
        assert!(!s.space.listings.contains_key("mine/目录"));
        assert!(!s.space.listings.contains_key("mine/目录/子"));
        assert!(s.space.shown.is_none());

        // Op::Batch move evicts subtree listings and updates space.shown for descendants.
        s.space
            .insert_listing("mine/目录".into(), Ok((Vec::new(), true)));
        s.space
            .insert_listing("mine/目录/子".into(), Ok((Vec::new(), true)));
        s.space.shown = Some(json!({
            "path": "mine/目录/子/文档.md",
            "name": "文档.md",
            "kind": "page",
        }));
        let Some(Action::Space(move_req)) = s.space.queue(Op::Batch {
            action: "move",
            paths: vec!["mine/目录".into()],
            to: Some("mine/归档".into()),
        }) else {
            panic!("missing batch move");
        };
        assert!(receive(
            &mut s,
            move_req,
            Ok(Reply::Json(
                json!({"succeeded": ["mine/目录"], "failed": []})
            )),
        ));
        assert!(!s.space.listings.contains_key("mine/目录"));
        assert!(!s.space.listings.contains_key("mine/目录/子"));
        assert_eq!(
            s.space_shown().as_deref(),
            Some("mine/归档/目录/子/文档.md")
        );
    }

    #[test]
    fn recent_invalidates_and_ignores_stale_reply_when_company_resolves() {
        let mut s = State::default();
        s.space.begin(Some(1));
        let Some(Action::Space(early_recent)) = s.space.queue(Op::Recent { company: false }) else {
            panic!("missing early recent");
        };
        let Some(Action::Space(company_list)) = s.space.queue(Op::List("company".into())) else {
            panic!("missing company list");
        };
        assert!(receive(
            &mut s,
            early_recent,
            Ok(Reply::Json(
                json!({"items": [{"path": "mine/a.md", "kind": "page"}]})
            )),
        ));
        assert!(s.space.recent.is_some());

        // Company listing resolves -> space.company becomes Some(true) and invalidates space.recent.
        assert!(receive(
            &mut s,
            company_list,
            Ok(Reply::Json(json!({"items": [], "writable": false}))),
        ));
        assert_eq!(s.space.company, Some(true));
        assert!(s.space.recent.is_none());

        // A stale company:false Recent reply arriving after company=Some(true) is ignored.
        let Some(Action::Space(stale_recent)) = s.space.queue(Op::Recent { company: false }) else {
            panic!("missing stale recent");
        };
        assert!(receive(
            &mut s,
            stale_recent,
            Ok(Reply::Json(
                json!({"items": [{"path": "mine/a.md", "kind": "page"}]})
            )),
        ));
        assert!(s.space.recent.is_none());

        // A matching company:true Recent reply populates space.recent.
        let Some(Action::Space(fresh_recent)) = s.space.queue(Op::Recent { company: true }) else {
            panic!("missing fresh recent");
        };
        assert!(receive(
            &mut s,
            fresh_recent,
            Ok(Reply::Json(
                json!({"items": [{"path": "company/市场/方案.md", "kind": "page"}]})
            )),
        ));
        assert!(matches!(s.space.recent, Some(Ok(ref items)) if items.len() == 1));
    }

    #[test]
    fn space_pane_scroll_clips_rows_strictly_inside_pane_bounds() {
        let mut s = State {
            ready: true,
            ..State::default()
        };
        let items: Vec<Value> = [
            ("mine", "我的资料", "folder"),
            ("bots", "Bot", "folder"),
            ("shared", "共享记忆", "page"),
            ("company", "公司资料", "folder"),
            ("company_space", "公司空间", "folder"),
            ("archive", "归档", "folder"),
        ]
        .into_iter()
        .map(|(path, name, kind)| json!({"path": path, "name": name, "kind": kind}))
        .collect();
        s.space.listings.insert(String::new(), Ok((items, false)));
        let mut rt = Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::for_state(s);
                col().w(240.0).h(220.0).child(pane(s, &k))
            },
            (280.0, 260.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let elements = rt.elements();
        let pane_rect = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("space-pane"))
            .expect("space-pane")
            .rect;
        let scroll_rect = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("space-scroll"))
            .expect("space-scroll")
            .rect;
        assert!(
            scroll_rect[0] >= pane_rect[0] - 0.01
                && scroll_rect[1] >= pane_rect[1] - 0.01
                && scroll_rect[0] + scroll_rect[2] <= pane_rect[0] + pane_rect[2] + 0.01
                && scroll_rect[1] + scroll_rect[3] <= pane_rect[1] + pane_rect[3] + 0.01,
            "space-scroll {scroll_rect:?} must stay strictly inside space-pane {pane_rect:?}"
        );
        let pane_bottom = pane_rect[1] + pane_rect[3];
        for e in &elements {
            if e.key
                .as_deref()
                .is_some_and(|k| k.starts_with("space-item-"))
                && e.visible[3] > 0.0
            {
                assert!(
                    e.visible[1] + e.visible[3] <= pane_bottom + 0.01,
                    "row {:?} visible rect {:?} overflowed space-pane bottom {pane_bottom}",
                    e.key,
                    e.visible
                );
            }
        }
    }
}
