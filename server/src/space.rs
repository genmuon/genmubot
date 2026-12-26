//! Space (docs/space.md): the owner's files, their Bots' persona, memory and skills, the memory
//! every Bot shares and the company's folders, in one tree. Files stay files; Genmubot only
//! carries them, and a page or table open on several devices is edited together (`live.rs`).
use super::*;
use crate::attachments::workspace_files as workspace_fs;
use axum::body::Bytes;
use axum::handler::Handler;
use axum::http::header;
use genmubot_collab::{self as collab, Kind};
use std::path::{Path as FsPath, PathBuf};

pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// Pluggable extension for company-scoped space operations (e.g. entry socket proxy in enterprise).
pub trait SpaceExtension: Send + Sync {
    fn resource_folders(
        &self,
        _a: &crate::App,
        _scope: &str,
    ) -> Result<Vec<crate::bot_resources::Choice>, String> {
        Err(crate::bot_resources::UNAVAILABLE.into())
    }
    fn resource_reader(&self, _a: &crate::App, _bot: &str, _task: &str) -> Result<(), String> {
        Err(crate::bot_resources::PRIVATE.into())
    }
    fn check_resource_write(
        &self,
        _a: &crate::App,
        _bot: &str,
        _task: &str,
        _folders: &[crate::bot_resources::Target],
    ) -> Result<(), String> {
        Err(crate::bot_resources::UNAVAILABLE.into())
    }
    fn read_resource<'a>(
        &'a self,
        _a: &'a crate::App,
        _bot: &'a str,
        _task: &'a str,
        _scope: &'a str,
        _name: &'a str,
        _args: &'a Value,
    ) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async { Err(crate::bot_resources::UNAVAILABLE.into()) })
    }
    fn approval_connector(&self) -> &'static str {
        "company-space"
    }
    fn writable_turn(&self, _c: &Connection, _bot: &str, _task: &str) -> rusqlite::Result<bool> {
        Ok(false)
    }
    fn run_approved<'a>(
        &'a self,
        _a: &'a crate::App,
        _bot: &'a str,
        _task: &'a str,
        _id: &'a str,
    ) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async { Err("not available".into()) })
    }
    fn available_socket<'a>(&'a self, _a: &'a crate::App) -> BoxFuture<'a, Option<PathBuf>> {
        Box::pin(async { None })
    }
    fn available_for_private_turn<'a>(
        &'a self,
        _a: &'a crate::App,
        _bot: &'a str,
        _task: &'a str,
    ) -> BoxFuture<'a, bool> {
        Box::pin(async { false })
    }
    fn private_turn_socket(
        &self,
        _a: &crate::App,
        _bot: &str,
        _task: &str,
    ) -> Result<PathBuf, String> {
        Err("not available".into())
    }
    fn at(&self, route: &str, _key: &str, _value: &str) -> String {
        route.to_owned()
    }
    fn ask_at<'a>(
        &'a self,
        _socket: &'a FsPath,
        _method: &'a str,
        _route: &'a str,
        _body: Option<Value>,
    ) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async { Err("not available".into()) })
    }
    fn items(&self, _answer: Value, _keep: &[&str]) -> Vec<Value> {
        Vec::new()
    }
}

/// Default OSS extension with no company space backend.
#[allow(dead_code)]
pub struct NoopSpaceExtension;
impl SpaceExtension for NoopSpaceExtension {}

pub mod keep;
pub mod live;
pub mod recent;
pub mod root;
pub mod search;
pub mod sheet;
#[cfg(test)]
mod tests;
pub mod tools;

pub const PAGE_LIMIT: usize = 2 * 1024 * 1024;
const TABLE_LIMIT: usize = 8 * 1024 * 1024;
/// A change posted while editing together: a whole table's update, with room to spare.
pub const LIVE_LIMIT: usize = TABLE_LIMIT * 3 + 1024;
pub const UPLOAD_LIMIT: usize = crate::attachments::FILE_LIMIT;
/// Read whole into memory to send, so bigger ones are refused.
pub const SEND_LIMIT: u64 = 200 * 1024 * 1024;
const DEPTH: usize = 32;
pub const BATCH_LIMIT: usize = 50;

/// Where the space is on this server, and who has what open.
pub struct Hub {
    /// `~/Genmubot`: a plain folder the owner can also open in Finder, and that a Bot below full
    /// access can read but not write.
    pub root: PathBuf,
    /// The company folders a NAS mounts (`team::FILES`).
    pub files: PathBuf,
    pub live: Arc<live::Sessions>,
}

impl Hub {
    /// A space that keeps nothing of what changes: deleting is for good. Tests only, mostly.
    pub fn new(root: PathBuf, files: PathBuf) -> Self {
        Hub {
            root,
            files,
            live: Default::default(),
        }
    }

    /// The space a server runs, keeping versions and deleted things in `keep` (`keep.rs`).
    pub fn kept(root: PathBuf, files: PathBuf, keep: PathBuf) -> Self {
        Hub {
            root,
            files,
            live: Arc::new(live::Sessions::kept(keep)),
        }
    }
}

pub fn not_found() -> ApiError {
    ApiError(StatusCode::NOT_FOUND, "找不到这份资料".into())
}

fn read_only() -> ApiError {
    ApiError(StatusCode::FORBIDDEN, "这里的资料只能看".into())
}

pub fn file_name(path: &FsPath) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// One name in a path: what a person could type as a file name, never a way out or a hidden file.
pub fn segment(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.starts_with('.')
        && name.trim() == name
        && !name.contains(['/', '\\', '\0', ':'])
        && !name.chars().any(char::is_control)
}

pub fn parts(path: &str) -> Result<Vec<&str>, ApiError> {
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() > DEPTH || parts.iter().any(|p| !segment(p)) {
        return Err(not_found());
    }
    Ok(parts)
}

/// `parts` under `root`, refusing a link anywhere on the way: someone who can write the folder
/// could otherwise point a name at anything. The last part may not exist yet.
pub fn under(root: &FsPath, parts: &[&str]) -> Result<PathBuf, ApiError> {
    let mut path = root.to_owned();
    for part in parts {
        if !segment(part) {
            return Err(not_found());
        }
        path.push(part);
        let entry = workspace_fs::PinnedPath::entry(&path).map_err(|_| not_found())?;
        if entry
            .as_path()
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_symlink())
        {
            return Err(not_found());
        }
    }
    Ok(path)
}

pub fn kind_name(name: &str, folder: bool) -> &'static str {
    if folder {
        return "folder";
    }
    match Kind::of(name) {
        Some(Kind::Page) => "page",
        Some(Kind::Table) => "table",
        None => {
            let lower = name.to_lowercase();
            if lower.ends_with(".pdf") {
                "pdf"
            } else if [".png", ".jpg", ".jpeg", ".gif", ".webp"]
                .iter()
                .any(|end| lower.ends_with(end))
            {
                "image"
            } else {
                "file"
            }
        }
    }
}

pub fn content_type(name: &str) -> &'static str {
    let lower = name.to_lowercase();
    match lower.rsplit('.').next().unwrap_or("") {
        "md" | "markdown" => "text/markdown; charset=utf-8",
        "txt" => "text/plain; charset=utf-8",
        "table" => "application/json",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => "application/octet-stream",
    }
}

fn modified(metadata: &std::fs::Metadata) -> Option<u64> {
    Some(
        metadata
            .modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_secs(),
    )
}

pub fn item(path: &str, name: &str, metadata: &std::fs::Metadata) -> Value {
    let folder = metadata.is_dir();
    let mut item = json!({"path": path, "name": name, "kind": kind_name(name, folder)});
    if !folder {
        item["size"] = metadata.len().into();
    }
    if let Some(at) = modified(metadata) {
        item["modified"] = at.into();
    }
    item
}

fn fixed(path: &str, name: &str, kind: &str) -> Value {
    json!({"path": path, "name": name, "kind": kind, "fixed": true})
}

/// `name` in the folder at `prefix`, which is empty at the top.
pub fn join(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_owned()
    } else {
        format!("{prefix}/{name}")
    }
}

/// What is in `dir`, folders first, as paths under `prefix`. A missing folder is empty.
pub fn folder(
    dir: &FsPath,
    prefix: &str,
    only: impl Fn(&str, &std::fs::Metadata) -> bool,
) -> Vec<Value> {
    let Ok(pinned) = workspace_fs::PinnedPath::directory(dir) else {
        return Vec::new();
    };
    let mut found: Vec<(bool, String, Value)> = std::fs::read_dir(pinned.as_path())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let metadata = std::fs::symlink_metadata(entry.path()).ok()?;
            if !segment(&name) || metadata.file_type().is_symlink() || !only(&name, &metadata) {
                return None;
            }
            let path = join(prefix, &name);
            Some((
                !metadata.is_dir(),
                name.to_lowercase(),
                item(&path, &name, &metadata),
            ))
        })
        .collect();
    found.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    found.into_iter().map(|(_, _, item)| item).collect()
}

pub const OUTPUTS: &str = "outputs";

/// What a path names.
#[derive(Debug)]
pub enum Place {
    Root,
    Mine(PathBuf, usize),
    Bots,
    Bot(String),
    /// AGENTS.md or MEMORY.md of a Bot.
    BotFile {
        bot: String,
        path: PathBuf,
        name: &'static str,
    },
    Skills(PathBuf),
    Skill(PathBuf),
    Shared,
    Files(PathBuf, usize),
}

/// The Bots with a folder Genmubot made, in the order they were made. A special Bot keeps its
/// own to itself.
pub fn bots(c: &Connection) -> Result<Vec<(String, String)>, ApiError> {
    visible_bots(c, None)
}

pub(crate) fn visible_bots(
    c: &Connection,
    only: Option<&str>,
) -> Result<Vec<(String, String)>, ApiError> {
    let mut query = c.prepare(
        "SELECT b.id,b.name FROM bots b JOIN managed_bot_workspaces w ON w.bot_id=b.id
         LEFT JOIN bot_metadata m ON m.bot_id=b.id
         WHERE m.deleted_at IS NULL AND (?1 IS NULL OR b.id=?1)
         ORDER BY b.created_at,b.id",
    )?;
    let all = query
        .query_map([only], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<(String, String)>>>()?;
    let mut shown = Vec::new();
    for (id, name) in all {
        if !special::is(c, &id)? {
            shown.push((id, name));
        }
    }
    Ok(shown)
}

/// The company folders this server may show: every folder a NAS mounts, or for a team member's
/// workbench the ones the entry gave it (each folder's rule says who sees it).
pub fn company_folders(a: &crate::App) -> Vec<String> {
    let Ok(root) = a.space.files.canonicalize() else {
        return Vec::new();
    };
    let granted = a
        .hooks
        .policy()
        .member(a)
        .map(|_| a.hooks.policy().folders(a));
    let Ok(pinned) = workspace_fs::PinnedPath::directory(&root) else {
        return Vec::new();
    };
    let mut names: Vec<String> = std::fs::read_dir(pinned.as_path())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let metadata = std::fs::symlink_metadata(entry.path()).ok()?;
            (segment(&name) && metadata.is_dir()).then_some(name)
        })
        .filter(|name| {
            granted
                .as_ref()
                .is_none_or(|granted| granted.contains(name))
        })
        .collect();
    names.sort();
    names
}

#[derive(Clone)]
struct BotWorkspaceInfo {
    id: String,
    name: String,
    project: PathBuf,
    persona_visible: bool,
}

#[derive(Clone)]
struct SpaceDbView {
    bots: Vec<BotWorkspaceInfo>,
    language: &'static str,
}

impl SpaceDbView {
    fn empty() -> Self {
        Self {
            bots: Vec::new(),
            language: "zh",
        }
    }

    fn load_bots(c: &Connection) -> Result<Vec<BotWorkspaceInfo>, ApiError> {
        let mut out = Vec::new();
        for (id, name) in bots(c)? {
            let Ok(project) = crate::memory::file(c, &id, "") else {
                continue;
            };
            let persona_visible = crate::memory::hidden(c, &id, true).is_ok();
            out.push(BotWorkspaceInfo {
                id,
                name,
                project,
                persona_visible,
            });
        }
        Ok(out)
    }

    fn load_all(c: &Connection, need_language: bool) -> Result<Self, ApiError> {
        Ok(Self {
            bots: Self::load_bots(c)?,
            language: if need_language {
                settings::language(c).map_or("zh", |(code, _)| code)
            } else {
                "zh"
            },
        })
    }

    fn for_paths(c: &Connection, paths: &[&str], need_language: bool) -> Result<Self, ApiError> {
        let mut need_bots = false;
        for path in paths {
            let segs = parts(path)?;
            if segs.is_empty() || segs[0] == "bots" {
                need_bots = true;
            }
        }
        Ok(Self {
            bots: if need_bots {
                Self::load_bots(c)?
            } else {
                Vec::new()
            },
            language: if need_language {
                settings::language(c).map_or("zh", |(code, _)| code)
            } else {
                "zh"
            },
        })
    }
}

pub fn place(a: &crate::App, c: &Connection, path: &str) -> Result<Place, ApiError> {
    let view = SpaceDbView::for_paths(c, &[path], false)?;
    place_with_view(a, &view, path)
}

fn place_with_view(a: &crate::App, view: &SpaceDbView, path: &str) -> Result<Place, ApiError> {
    let parts = parts(path)?;
    Ok(match parts.as_slice() {
        [] => Place::Root,
        // The Bots' own folders are under 「Bot」 instead.
        ["mine", top, ..] if root::is_bots(top) => return Err(not_found()),
        ["mine", rest @ ..] => Place::Mine(under(&a.space.root, rest)?, rest.len()),
        ["bots"] => Place::Bots,
        ["bots", bot, rest @ ..] => {
            let Some(info) = view.bots.iter().find(|info| info.id == *bot) else {
                return Err(not_found());
            };
            let bot = (*bot).to_owned();
            match rest {
                [] => Place::Bot(bot),
                ["persona"] => {
                    if !info.persona_visible {
                        return Err(not_found());
                    }
                    Place::BotFile {
                        bot,
                        path: info.project.join("AGENTS.md"),
                        name: "AGENTS.md",
                    }
                }
                ["memory"] => Place::BotFile {
                    bot,
                    path: info.project.join("MEMORY.md"),
                    name: "MEMORY.md",
                },
                ["outputs", more @ ..] => {
                    let dir = info.project.join(OUTPUTS);
                    if std::fs::symlink_metadata(&dir).is_ok_and(|m| m.file_type().is_symlink()) {
                        return Err(not_found());
                    }
                    Place::Mine(under(&dir, more)?, more.len())
                }
                ["skills", more @ ..] => {
                    let dir = info.project.join("skills");
                    // A Bot may have swapped its skills folder for a link to anywhere.
                    if std::fs::symlink_metadata(&dir).is_ok_and(|m| m.file_type().is_symlink()) {
                        return Err(not_found());
                    }
                    match more {
                        [] => Place::Skills(dir),
                        [name] => Place::Skill(under(&dir, &[name])?),
                        _ => return Err(not_found()),
                    }
                }
                _ => return Err(not_found()),
            }
        }
        ["shared"] => Place::Shared,
        ["files", rest @ ..] => {
            if let Some(first) = rest.first() {
                if !company_folders(a).iter().any(|name| name == first) {
                    return Err(not_found());
                }
            }
            let root = a.space.files.canonicalize().map_err(|_| not_found())?;
            Place::Files(under(&root, rest)?, rest.len())
        }
        _ => return Err(not_found()),
    })
}

#[derive(Deserialize)]
pub struct At {
    #[serde(default)]
    pub path: String,
}

enum ListingPlan {
    Ready(Vec<Value>, bool),
    Mine {
        dir: PathBuf,
        path: String,
        top: bool,
    },
    Skills {
        dir: PathBuf,
        path: String,
    },
    Files {
        dir: PathBuf,
        path: String,
        allowed: Option<Vec<String>>,
    },
}

fn plan_listing_with_view(
    a: &crate::App,
    view: &SpaceDbView,
    path: &str,
) -> Result<ListingPlan, ApiError> {
    let path = parts(path)?.join("/");
    Ok(match place_with_view(a, view, &path)? {
        Place::Root => {
            let mut items = vec![fixed("mine", "我的资料", "folder")];
            if !view.bots.is_empty() {
                items.push(fixed("bots", "Bot", "folder"));
            }
            items.push(fixed("shared", "共享记忆", "page"));
            if !company_folders(a).is_empty() {
                items.push(fixed("files", "公司资料", "folder"));
            }
            ListingPlan::Ready(items, false)
        }
        Place::Mine(dir, depth) => {
            let top = depth == 0 && path == "mine";
            ListingPlan::Mine { dir, path, top }
        }
        Place::Bots => ListingPlan::Ready(
            view.bots
                .iter()
                .map(|info| {
                    json!({"path": format!("bots/{}", info.id), "name": info.name, "kind": "folder", "bot": info.id})
                })
                .collect(),
            false,
        ),
        Place::Bot(bot) => {
            let persona_visible = view
                .bots
                .iter()
                .find(|info| info.id == bot)
                .is_some_and(|info| info.persona_visible);
            let mut items = vec![fixed(&format!("{path}/outputs"), "成果物", "folder")];
            if persona_visible {
                items.push(fixed(&format!("{path}/persona"), "人格", "page"));
            }
            items.push(fixed(&format!("{path}/memory"), "记忆", "page"));
            items.push(fixed(&format!("{path}/skills"), "技能", "folder"));
            ListingPlan::Ready(items, false)
        }
        Place::Skills(dir) => ListingPlan::Skills { dir, path },
        Place::Files(dir, depth) => ListingPlan::Files {
            dir,
            path,
            allowed: (depth == 0).then(|| company_folders(a)),
        },
        Place::BotFile { .. } | Place::Skill(..) | Place::Shared => {
            return Err(bad("这不是文件夹"))
        }
    })
}

fn finish_listing(plan: ListingPlan) -> Result<Value, ApiError> {
    let (items, writable) = match plan {
        ListingPlan::Ready(items, writable) => (items, writable),
        ListingPlan::Mine { dir, path, top } => {
            if dir.exists() && !dir.is_dir() {
                return Err(bad("这不是文件夹"));
            }
            (
                folder(&dir, &path, |name, _| !(top && root::is_bots(name))),
                true,
            )
        }
        ListingPlan::Skills { dir, path } => (
            folder(&dir, &path, |name, m| {
                m.is_file() && Kind::of(name) == Some(Kind::Page)
            }),
            true,
        ),
        ListingPlan::Files { dir, path, allowed } => match allowed {
            Some(names) => (
                folder(&dir, &path, |name, _| names.iter().any(|n| n == name)),
                false,
            ),
            None => (folder(&dir, &path, |_, _| true), false),
        },
    };
    Ok(json!({"items": items, "writable": writable}))
}

pub fn listing(a: &crate::App, c: &Connection, path: &str) -> Result<Value, ApiError> {
    let view = SpaceDbView::for_paths(c, &[path], false)?;
    finish_listing(plan_listing_with_view(a, &view, path)?)
}

pub async fn list(State(a): State<App>, headers: HeaderMap, Query(at): Query<At>) -> ApiResult {
    let view = {
        let c = a.read_db();
        SpaceDbView::for_paths(&c, &[&at.path], false)?
    };
    let is_files = parts(&at.path)?.join("/") == "files";
    let show_manage =
        is_files && a.hooks.policy().member(&a).is_some() && a.hooks.policy().admin(&headers);
    let path = at.path;
    let mut answer = tokio::task::spawn_blocking(move || {
        finish_listing(plan_listing_with_view(&a, &view, &path)?)
    })
    .await
    .map_err(|_| bad("出错了"))??;
    // An admin says who sees each company folder; the entry checks that again.
    if show_manage {
        for item in answer["items"].as_array_mut().into_iter().flatten() {
            item["manage"] = true.into();
        }
    }
    Ok(Json(answer))
}

/// The file behind a place, when it is one.
fn file_of(place: &Place) -> Option<&PathBuf> {
    match place {
        Place::Mine(path, depth) | Place::Files(path, depth) if *depth > 0 => Some(path),
        Place::BotFile { path, .. } | Place::Skill(path) => Some(path),
        _ => None,
    }
}

pub async fn send_file(path: &FsPath) -> Result<Response, ApiError> {
    let name = file_name(path);
    let owned = path.to_owned();
    let bytes = tokio::task::spawn_blocking(move || {
        #[cfg(target_os = "linux")]
        {
            crate::attachments::read_regular_file(&owned, SEND_LIMIT, "文件太大，打不开").map_err(
                |error| {
                    if error.0 == StatusCode::NOT_FOUND {
                        not_found()
                    } else {
                        error
                    }
                },
            )
        }
        #[cfg(not(target_os = "linux"))]
        {
            let metadata = std::fs::symlink_metadata(&owned).map_err(|_| not_found())?;
            if !metadata.is_file() {
                return Err(not_found());
            }
            if metadata.len() > SEND_LIMIT {
                return Err(bad("文件太大，打不开"));
            }
            std::fs::read(&owned).map_err(|_| not_found())
        }
    })
    .await
    .map_err(|_| not_found())??;
    Ok((
        [
            (header::CONTENT_TYPE, content_type(&name)),
            (header::CACHE_CONTROL, "no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    )
        .into_response())
}

pub async fn file(State(a): State<App>, Query(at): Query<At>) -> Result<Response, ApiError> {
    let norm = parts(&at.path)?.join("/");
    if norm == "shared" {
        let text = crate::memory::shared_text(&a.read_db())?;
        return Ok((
            [(header::CONTENT_TYPE, "text/markdown; charset=utf-8")],
            text,
        )
            .into_response());
    }
    let view = {
        let c = a.read_db();
        SpaceDbView::for_paths(&c, &[&at.path], false)?
    };
    let app = a.clone();
    let raw_path = at.path;
    let path = tokio::task::spawn_blocking(move || -> Result<PathBuf, ApiError> {
        let place = place_with_view(&app, &view, &raw_path)?;
        file_of(&place).cloned().ok_or_else(not_found)
    })
    .await
    .map_err(|_| not_found())??;
    send_file(&path).await
}

fn reserved_mine_name(prefix: &str, name: &str) -> bool {
    prefix == "mine" && root::is_bots(name)
}

/// A name nobody in `dir` has: `name`, then `name 2`, `name 3`… before the extension.
#[cfg(unix)]
pub fn free_name(dir: &FsPath, name: &str) -> String {
    free_name_in(dir, "", name)
}

fn free_name_in(dir: &FsPath, prefix: &str, name: &str) -> String {
    let (stem, extension) = match name.rfind('.') {
        Some(at) if at > 0 => (&name[..at], &name[at..]),
        _ => (name, ""),
    };
    let mut candidate = name.to_owned();
    let mut n = 2;
    while reserved_mine_name(prefix, &candidate)
        || std::fs::symlink_metadata(dir.join(&candidate)).is_ok()
    {
        candidate = format!("{stem} {n}{extension}");
        n += 1;
    }
    candidate
}

/// Names for what a new page, table or folder is called, in the owner's language.
fn untitled_for(language: &str, kind: &str) -> &'static str {
    match (kind, language) {
        ("table", "en") => "Untitled table",
        ("table", "ja") => "無題のテーブル",
        ("table", _) => "未命名表格",
        ("folder", "en") => "New folder",
        ("folder", "ja") => "新しいフォルダ",
        ("folder", _) => "新建文件夹",
        (_, "en") => "Untitled",
        (_, "ja") => "無題",
        _ => "未命名",
    }
}

/// A new table's fields, in the owner's language.
fn starter_table_for(language: &str) -> String {
    let (name, status, date, options) = match language {
        "en" => ("Name", "Status", "Date", ["To do", "In progress", "Done"]),
        "ja" => ("名前", "ステータス", "日付", ["未着手", "進行中", "完了"]),
        _ => ("名称", "状态", "日期", ["待办", "进行中", "完成"]),
    };
    collab::table::to_text(&collab::table::Table {
        fields: vec![
            collab::table::Field {
                id: "f1".into(),
                name: name.into(),
                kind: "text".into(),
                options: Vec::new(),
            },
            collab::table::Field {
                id: "f2".into(),
                name: status.into(),
                kind: "select".into(),
                options: options.map(str::to_owned).to_vec(),
            },
            collab::table::Field {
                id: "f3".into(),
                name: date.into(),
                kind: "date".into(),
                options: Vec::new(),
            },
        ],
        ..Default::default()
    })
}

fn is_files_path(path: &str) -> bool {
    path == "files" || path.starts_with("files/")
}

/// Ensures `dir` is an existing non-link directory (not missing, a file, or a symlink/junction).
pub fn require_existing_dir(dir: &FsPath) -> Result<(), ApiError> {
    let m = std::fs::symlink_metadata(dir).map_err(|_| not_found())?;
    if workspace_fs::is_link(&m) {
        return Err(not_found());
    }
    if !m.is_dir() {
        return Err(bad("这不是文件夹"));
    }
    Ok(())
}

fn writable_folder(
    a: &crate::App,
    c: &Connection,
    folder: &str,
) -> Result<(PathBuf, String, bool), ApiError> {
    let view = SpaceDbView::for_paths(c, &[folder], false)?;
    writable_folder_with_view(a, &view, folder)
}

/// Where new things in `folder` go, and the path prefix they get there.
fn writable_folder_with_view(
    a: &crate::App,
    view: &SpaceDbView,
    folder: &str,
) -> Result<(PathBuf, String, bool), ApiError> {
    let folder = parts(folder)?.join("/");
    if is_files_path(&folder) {
        return Err(read_only());
    }
    match place_with_view(a, view, &folder)? {
        Place::Mine(dir, depth) => {
            if depth == 0 {
                make_dir(&dir)?;
            }
            Ok((dir, folder, false))
        }
        Place::Skills(dir) => Ok((dir, folder, true)),
        Place::Files(..) => Err(read_only()),
        _ => Err(bad("这里不能放东西")),
    }
}

/// Destination for a batch move: `depth == 0` roots may be created on first use, while nested
/// destinations (`depth > 0`) must already exist as non-link directories.
fn batch_dest_folder_with_view(
    a: &crate::App,
    view: &SpaceDbView,
    folder: &str,
) -> Result<(PathBuf, String, bool), ApiError> {
    let (dir, folder, skills) = writable_folder_with_view(a, view, folder)?;
    if folder == "mine" {
        // The space itself may be a link.
        if !std::fs::metadata(&dir).is_ok_and(|m| m.is_dir()) {
            return Err(bad("这不是文件夹"));
        }
    } else if !skills || std::fs::symlink_metadata(&dir).is_ok() {
        require_existing_dir(&dir)?;
    }
    Ok((dir, folder, skills))
}

pub fn make_dir(dir: &FsPath) -> Result<(), ApiError> {
    workspace_fs::create_dir_no_follow(dir).map_err(|_| bad("没能建文件夹"))
}

pub fn write_new(path: &FsPath, bytes: &[u8]) -> Result<(), ApiError> {
    write_new_with_mode(path, bytes, false)
}

pub fn write_new_for_sandbox(path: &FsPath, bytes: &[u8]) -> Result<(), ApiError> {
    write_new_with_mode(path, bytes, true)
}

fn write_new_with_mode(path: &FsPath, bytes: &[u8], group_read: bool) -> Result<(), ApiError> {
    use std::io::Write;
    let pinned = workspace_fs::PinnedPath::entry(path).map_err(|_| bad("没能保存"))?;
    let path = pinned.as_path();
    let parent = path.parent().ok_or_else(not_found)?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|_| bad("没能保存"))?;
    file.write_all(bytes).map_err(|_| bad("没能保存"))?;
    #[cfg(unix)]
    if group_read {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o640))
            .map_err(|_| bad("没能保存"))?;
    }
    #[cfg(not(unix))]
    let _ = group_read;
    // Refuses to replace anything that appeared meanwhile.
    file.persist_noclobber(path)
        .map_err(|_| conflict("已经有同名的了"))?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct New {
    pub folder: String,
    pub kind: String,
    #[serde(default)]
    pub name: Option<String>,
}

/// A new page, table or folder in `dir`, the folder at `prefix`. `c` only says the language.
pub fn make(
    c: &Connection,
    dir: &FsPath,
    prefix: &str,
    kind: &str,
    name: Option<&str>,
) -> Result<Value, ApiError> {
    let language = settings::language(c).map_or("zh", |(code, _)| code);
    make_with_language(language, dir, prefix, kind, name)
}

fn make_with_language(
    language: &str,
    dir: &FsPath,
    prefix: &str,
    kind: &str,
    name: Option<&str>,
) -> Result<Value, ApiError> {
    let base = name
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or(untitled_for(language, kind));
    let extension = match kind {
        "page" => ".md",
        "table" => collab::table::EXTENSION,
        "folder" => "",
        _ => return Err(bad("不认识的类型")),
    };
    let wanted = if Kind::of(base).is_some() || extension.is_empty() {
        base.to_owned()
    } else {
        format!("{base}{extension}")
    };
    if !segment(&wanted) {
        return Err(bad("名字里不能有 / \\ : 或以 . 开头"));
    }
    make_dir(dir)?;
    let name = free_name_in(dir, prefix, &wanted);
    let path = dir.join(&name);
    match kind {
        "folder" => {
            let pinned = workspace_fs::PinnedPath::entry(&path).map_err(|_| bad("没能建文件夹"))?;
            std::fs::create_dir(pinned.as_path()).map_err(|_| bad("没能建文件夹"))?;
        }
        "table" => write_new(&path, starter_table_for(language).as_bytes())?,
        _ => write_new(&path, b"")?,
    }
    let metadata = std::fs::symlink_metadata(&path).map_err(|_| not_found())?;
    Ok(item(&join(prefix, &name), &name, &metadata))
}

pub async fn create(State(a): State<App>, Json(new): Json<New>) -> ApiResult {
    let view = {
        let c = a.read_db();
        SpaceDbView::for_paths(&c, &[&new.folder], true)?
    };
    let app = a.clone();
    let made = on_disk(&a.space.live, move || {
        let (dir, prefix, skills) = writable_folder_with_view(&app, &view, &new.folder)?;
        if skills && new.kind != "page" {
            return Err(bad("技能只能是文档"));
        }
        make_with_language(view.language, &dir, &prefix, &new.kind, new.name.as_deref())
    })
    .await?;
    touched(&a.space, &made);
    Ok(Json(made))
}

fn touched(hub: &Hub, made: &Value) {
    if let Some(path) = made["path"].as_str().filter(|p| p.starts_with("mine/")) {
        hub.live.touched(path);
    }
}

#[derive(Deserialize)]
pub struct Upload {
    pub folder: String,
    pub name: String,
}

/// The files a request changes, worked on off the async threads and outside the database lock,
/// which every other request is waiting on meanwhile; one change at a time, as when that lock
/// was its turn. What it may touch is looked up under the lock first.
pub async fn on_disk<T: Send + 'static>(
    live: &live::Sessions,
    work: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    let turn = live.turn.clone();
    tokio::task::spawn_blocking(move || {
        let _turn = turn.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        work()
    })
    .await
    .map_err(|_| bad("没能保存"))?
}

/// A file someone sent, put in `dir`, the folder at `prefix`.
pub fn put(dir: &FsPath, prefix: &str, name: &str, bytes: &[u8]) -> Result<Value, ApiError> {
    if bytes.len() > UPLOAD_LIMIT {
        return Err(bad("文件最大 25 MB"));
    }
    let name = name.trim();
    if !segment(name) {
        return Err(bad("名字里不能有 / \\ : 或以 . 开头"));
    }
    // Links below the root never get here (`under`); the root itself may be one.
    if !std::fs::metadata(dir).is_ok_and(|m| m.is_dir()) {
        return Err(bad("原来的文件夹已经不在了"));
    }
    let name = free_name_in(dir, prefix, name);
    let path = dir.join(&name);
    write_new(&path, bytes)?;
    let metadata = std::fs::symlink_metadata(&path).map_err(|_| not_found())?;
    Ok(item(&join(prefix, &name), &name, &metadata))
}

pub async fn upload(State(a): State<App>, Query(up): Query<Upload>, body: Bytes) -> ApiResult {
    let view = {
        let c = a.read_db();
        SpaceDbView::for_paths(&c, &[&up.folder], false)?
    };
    let app = a.clone();
    let put = on_disk(&a.space.live, move || {
        let (dir, prefix, skills) = writable_folder_with_view(&app, &view, &up.folder)?;
        if skills {
            return Err(bad("技能只能是文档"));
        }
        put(&dir, &prefix, &up.name, &body)
    })
    .await?;
    touched(&a.space, &put);
    Ok(Json(put))
}

fn movable(a: &crate::App, c: &Connection, path: &str) -> Result<(PathBuf, String), ApiError> {
    let view = SpaceDbView::for_paths(c, &[path], false)?;
    movable_with_view(a, &view, path)
}

/// The file or folder someone may rename or delete, and the folder it is in.
fn movable_with_view(
    a: &crate::App,
    view: &SpaceDbView,
    path: &str,
) -> Result<(PathBuf, String), ApiError> {
    let path = parts(path)?.join("/");
    if is_files_path(&path) {
        return Err(read_only());
    }
    match place_with_view(a, view, &path)? {
        Place::Mine(file, depth) if depth > 0 => Ok((file, path)),
        Place::Skill(file) => Ok((file, path)),
        Place::Files(..) => Err(read_only()),
        _ => Err(bad("这一项不能改名或删除")),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rename {
    pub path: String,
    pub name: String,
}

pub fn rename_at(
    a: &crate::App,
    c: &Connection,
    path: &str,
    name: &str,
) -> Result<Value, ApiError> {
    let view = SpaceDbView::for_paths(c, &[path], false)?;
    let (file, path) = movable_with_view(a, &view, path)?;
    let renamed = rename_file(&a.space.live, &file, &path, name, |_| Ok(()))?;
    follow(a, c, &path, &renamed);
    Ok(renamed)
}

/// The routines watching what was at `from` follow it to where it is now, `moved`. It has moved
/// either way, so a failure here is only logged.
fn follow(a: &crate::App, c: &Connection, from: &str, moved: &Value) {
    let to = moved["path"].as_str().unwrap_or(from);
    if let Err(error) = crate::routines::follow(a, c, from, to) {
        eprintln!("A routine did not follow the file it watches: {error}");
    }
}

/// Explicit partial results (such as a complete copy with a source left over) reach the caller.
fn move_error(message: &str, error: std::io::Error) -> ApiError {
    if error.kind() == std::io::ErrorKind::Other {
        bad(error.to_string())
    } else {
        bad(message)
    }
}

/// `file`, at `path`, renamed to `name`, and whoever has it open follows it.
pub fn rename_file(
    live: &live::Sessions,
    file: &FsPath,
    path: &str,
    name: &str,
    before_move: impl FnOnce(&str) -> Result<(), ApiError>,
) -> Result<Value, ApiError> {
    let metadata = std::fs::symlink_metadata(file).map_err(|_| not_found())?;
    let old = file_name(file);
    let mut name = name.trim().to_owned();
    // A page keeps being a page: the extension stays unless a new one is given.
    if metadata.is_file() {
        if let Some(at) = old.rfind('.').filter(|at| *at > 0) {
            if Kind::of(&name).is_none() && kind_name(&name, false) == "file" && !name.contains('.')
            {
                name.push_str(&old[at..]);
            }
        }
    }
    if !segment(&name) {
        return Err(bad("名字里不能有 / \\ : 或以 . 开头"));
    }
    let to = file.with_file_name(&name);
    let new_path = match path.rfind('/') {
        Some(at) => format!("{}/{name}", &path[..at]),
        None => name.clone(),
    };
    if name == old {
        return Ok(item(path, &old, &metadata));
    }
    if reserved_mine_name(parent_key(path), &name) {
        return Err(conflict("已经有同名的了"));
    }
    // Only the case changes: the same file renamed in place on a disk that ignores case, but a
    // disk that tells cases apart may hold another file by exactly that name.
    let taken = if name.to_lowercase() == old.to_lowercase() {
        let pinned = workspace_fs::PinnedPath::directory(file.parent().unwrap_or(file))
            .map_err(|_| not_found())?;
        let folder = std::fs::read_dir(pinned.as_path());
        folder.is_ok_and(|mut all| all.any(|e| e.is_ok_and(|e| e.file_name() == name.as_str())))
    } else {
        std::fs::symlink_metadata(&to).is_ok()
    };
    if taken {
        return Err(conflict("已经有同名的了"));
    }
    before_move(&name)?;
    live.rename(path, &new_path, file, &to)
        .map_err(|e| move_error("没能改名", e))?;
    let metadata = std::fs::symlink_metadata(&to).map_err(|_| not_found())?;
    Ok(item(&new_path, &name, &metadata))
}

pub async fn rename(State(a): State<App>, Json(rename): Json<Rename>) -> ApiResult {
    let view = {
        let c = a.read_db();
        SpaceDbView::for_paths(&c, &[&rename.path], false)?
    };
    let app = a.clone();
    let renamed = on_disk(&a.space.live, move || {
        let (file, path) = movable_with_view(&app, &view, &rename.path)?;
        let renamed = rename_file(&app.space.live, &file, &path, &rename.name, |_| Ok(()))?;
        follow(&app, &app.db(), &path, &renamed);
        Ok(renamed)
    })
    .await?;
    Ok(Json(renamed))
}

/// `file`, at `path`, into the trash with everything in it (`extra` kept beside it), and the
/// documents open there closed. Where nothing is kept, gone for good.
pub fn delete_file(live: &live::Sessions, file: &FsPath, path: &str, extra: Value) -> ApiResult {
    let metadata = std::fs::symlink_metadata(file).map_err(|_| not_found())?;
    live.delete(path, || match &live.keep {
        Some(keep) => keep::discard(keep, file, path, extra),
        None => {
            let pinned = workspace_fs::PinnedPath::entry(file)?;
            if metadata.is_dir() {
                std::fs::remove_dir_all(pinned.as_path())
            } else {
                std::fs::remove_file(pinned.as_path())
            }
        }
    })
    .map_err(|e| move_error("没能删除", e))?;
    Ok(Json(json!({"ok": true})))
}

pub async fn delete(State(a): State<App>, Json(at): Json<At>) -> ApiResult {
    let view = {
        let c = a.read_db();
        SpaceDbView::for_paths(&c, &[&at.path], false)?
    };
    let app = a.clone();
    on_disk(&a.space.live, move || {
        let (file, path) = movable_with_view(&app, &view, &at.path)?;
        delete_file(&app.space.live, &file, &path, Value::Null)
    })
    .await
}

// ---- Moving ----

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Move {
    pub path: String,
    pub to: String,
}

/// `file`, at `path`, moved into a writable folder: a page stays one, under its new folder's
/// size limit. Takes the database for the routines watching it.
fn move_into(
    a: &crate::App,
    file: &FsPath,
    path: &str,
    (dir, prefix, skills): (&FsPath, &str, bool),
) -> Result<Value, ApiError> {
    let metadata = std::fs::symlink_metadata(file).map_err(|_| not_found())?;
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    if skills && (metadata.is_dir() || Kind::of(&name) != Some(Kind::Page)) {
        return Err(bad("技能只能是文档"));
    }
    let page = !metadata.is_dir() && Kind::of(&name) == Some(Kind::Page);
    let live = &a.space.live;
    let moved = move_file(live, file, path, dir, prefix)?;
    follow(a, &a.db(), path, &moved);
    if page {
        let limit = if skills {
            crate::memory::BOT_LIMIT
        } else {
            PAGE_LIMIT
        };
        live.limit(moved["path"].as_str().unwrap_or_default(), limit);
    }
    Ok(moved)
}

/// `file`, at `path`, moved into `dir`, the folder at `prefix`, keeping its name or taking the
/// next free one. Whoever has it open follows it, and so do its versions.
pub fn move_file(
    live: &live::Sessions,
    file: &FsPath,
    path: &str,
    dir: &FsPath,
    prefix: &str,
) -> Result<Value, ApiError> {
    let metadata = std::fs::symlink_metadata(file).map_err(|_| not_found())?;
    let name = file_name(file);
    if parent_key(path) == prefix {
        return Ok(item(path, &name, &metadata));
    }
    if prefix == path || prefix.starts_with(&format!("{path}/")) {
        return Err(bad("不能移到它自己里面"));
    }
    let above = prefix.split('/').filter(|p| !p.is_empty()).count();
    if above + 1 + levels(file, DEPTH) > DEPTH {
        return Err(bad("移过去层数太多了"));
    }
    make_dir(dir)?;
    let name = free_name_in(dir, prefix, &name);
    let to = dir.join(&name);
    let new_path = join(prefix, &name);
    live.rename(path, &new_path, file, &to)
        .map_err(|e| move_error("没能移动", e))?;
    let metadata = std::fs::symlink_metadata(&to).map_err(|_| not_found())?;
    Ok(item(&new_path, &name, &metadata))
}

/// How many levels of files and folders are inside `dir`, counted up to `most`.
fn levels(dir: &FsPath, most: usize) -> usize {
    if most == 0 || !std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
        return 0;
    }
    let Ok(pinned) = workspace_fs::PinnedPath::directory(dir) else {
        return 0;
    };
    std::fs::read_dir(pinned.as_path())
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| 1 + levels(&dir.join(entry.file_name()), most - 1))
        .max()
        .unwrap_or(0)
}

fn parent_key(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

pub async fn move_to(State(a): State<App>, Json(at): Json<Move>) -> ApiResult {
    let view = {
        let c = a.read_db();
        SpaceDbView::for_paths(&c, &[&at.path, &at.to], false)?
    };
    let app = a.clone();
    let moved = on_disk(&a.space.live, move || {
        let (file, path) = movable_with_view(&app, &view, &at.path)?;
        let (dir, prefix, skills) = writable_folder_with_view(&app, &view, &at.to)?;
        move_into(&app, &file, &path, (&dir, &prefix, skills))
    })
    .await?;
    touched(&a.space, &moved);
    Ok(Json(moved))
}

// ---- Batch move and delete ----

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchRequest {
    pub action: String,
    pub paths: Vec<String>,
    #[serde(default)]
    pub to: Option<String>,
}

pub enum BatchAction {
    Delete,
    Move(String),
}

pub enum BatchEntry {
    Valid { path: String, depth: usize },
    Invalid(String),
}

pub fn validate_batch(req: &BatchRequest) -> Result<BatchAction, ApiError> {
    let action = match req.action.as_str() {
        "delete" => BatchAction::Delete,
        "move" => {
            let to = req
                .to
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .ok_or_else(|| bad("请选择目标文件夹"))?;
            BatchAction::Move(to.to_owned())
        }
        _ => return Err(bad("不支持的批量操作")),
    };
    if req.paths.is_empty() || req.paths.len() > BATCH_LIMIT {
        return Err(bad("一次最多批量操作 50 项"));
    }
    Ok(action)
}

pub fn prepare_batch_paths(paths: &[String]) -> Vec<BatchEntry> {
    let mut seen_valid = std::collections::HashSet::new();
    let mut seen_invalid = std::collections::HashSet::new();
    let mut valid = Vec::new();
    let mut invalid = Vec::new();
    for raw in paths {
        match parts(raw) {
            Ok(segs) => {
                let norm = segs.join("/");
                if seen_valid.insert(norm.clone()) {
                    valid.push(BatchEntry::Valid {
                        depth: segs.len(),
                        path: norm,
                    });
                }
            }
            Err(_) => {
                if seen_invalid.insert(raw.clone()) {
                    invalid.push(BatchEntry::Invalid(raw.clone()));
                }
            }
        }
    }
    // Stable sort shallowest-first so deleting/moving a parent folder runs before its descendants.
    valid.sort_by_key(|entry| match entry {
        BatchEntry::Valid { depth, .. } => *depth,
        BatchEntry::Invalid(_) => usize::MAX,
    });
    valid.extend(invalid);
    valid
}

pub fn is_descendant_of_any(path: &str, ancestors: &[String]) -> bool {
    ancestors.iter().any(|anc| {
        !anc.is_empty()
            && path.len() > anc.len()
            && path.starts_with(anc.as_str())
            && path.as_bytes()[anc.len()] == b'/'
    })
}

pub async fn batch(State(a): State<App>, Json(req): Json<BatchRequest>) -> ApiResult {
    let action = validate_batch(&req)?;
    let entries = prepare_batch_paths(&req.paths);
    let view = {
        let c = a.read_db();
        SpaceDbView::load_all(&c, false)?
    };
    let app = a.clone();
    let (succeeded, failed, moved_items) = on_disk(&a.space.live, move || {
        let dest = match &action {
            BatchAction::Delete => None,
            BatchAction::Move(to) => Some(batch_dest_folder_with_view(&app, &view, to)?),
        };
        let mut queued = Vec::new();
        let mut failed = Vec::new();
        for entry in entries {
            match entry {
                BatchEntry::Valid { path, .. } => match movable_with_view(&app, &view, &path) {
                    Ok((file, norm)) => queued.push((file, norm)),
                    Err(err) => failed.push(json!({"path": path, "error": err.1})),
                },
                BatchEntry::Invalid(raw) => {
                    failed.push(json!({"path": raw, "error": not_found().1}));
                }
            }
        }
        let live = &app.space.live;
        let mut succeeded = Vec::new();
        let mut removed_ancestors = Vec::new();
        let mut moved_items = Vec::new();
        for (file, path) in queued {
            if is_descendant_of_any(&path, &removed_ancestors) {
                continue;
            }
            match &dest {
                None => match delete_file(live, &file, &path, Value::Null) {
                    Ok(_) => {
                        removed_ancestors.push(path.clone());
                        succeeded.push(path);
                    }
                    Err(err) => failed.push(json!({"path": path, "error": err.1})),
                },
                Some((dir, prefix, skills)) => {
                    match move_into(&app, &file, &path, (dir, prefix, *skills)) {
                        Ok(moved) => {
                            if moved["path"].as_str() != Some(path.as_str()) {
                                removed_ancestors.push(path.clone());
                            }
                            moved_items.push(moved);
                            succeeded.push(path);
                        }
                        Err(err) => failed.push(json!({"path": path, "error": err.1})),
                    }
                }
            }
        }
        Ok((succeeded, failed, moved_items))
    })
    .await?;
    for moved in &moved_items {
        touched(&a.space, moved);
    }
    Ok(Json(json!({"succeeded": succeeded, "failed": failed})))
}

// ---- Trash and versions ----

pub fn keep_dir(live: &live::Sessions) -> Result<&FsPath, ApiError> {
    live.keep
        .as_deref()
        .ok_or_else(|| bad("这台主服务器不留历史"))
}

pub fn trash_list(live: &live::Sessions, include: impl Fn(&keep::Discarded) -> bool) -> ApiResult {
    let keep = keep_dir(live)?;
    let items: Vec<Value> = keep::trash(keep)
        .iter()
        .filter(|(_, meta)| include(meta))
        .map(|(id, meta)| keep::item(id, meta, ""))
        .collect();
    Ok(Json(json!({"items": items})))
}

pub fn purge_kept(
    live: &live::Sessions,
    id: &str,
    check: impl FnOnce(&keep::Discarded) -> Result<(), ApiError>,
) -> ApiResult {
    let keep = keep_dir(live)?;
    let meta = keep::discarded(keep, id).ok_or_else(not_found)?;
    check(&meta)?;
    keep::purge(keep, id).map_err(|_| bad("没能删除"))?;
    Ok(Json(json!({"ok": true})))
}

pub async fn trash(State(a): State<App>) -> ApiResult {
    // One trash change at a time, with restoring, which takes the turn too.
    let live = a.space.live.clone();
    on_disk(&a.space.live, move || trash_list(&live, |_| true)).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Kept {
    pub id: String,
}

/// Returned only after the restored payload has been published with its destination permissions.
pub struct Restored {
    item: Value,
    completion: std::io::Result<()>,
}

impl Restored {
    pub fn finish(self) -> Result<Value, ApiError> {
        self.completion.map_err(|error| bad(error.to_string()))?;
        Ok(self.item)
    }
}

/// Restores to the exact name selected by the caller, which may already have reserved its ACL.
pub fn put_back(
    keep: &FsPath,
    id: &str,
    name: &str,
    dir: &FsPath,
    prefix: &str,
) -> Result<Restored, ApiError> {
    // Links below the root never get here (`under`); the root itself may be one.
    if !std::fs::metadata(dir).is_ok_and(|m| m.is_dir()) {
        return Err(bad("原来的文件夹已经不在了"));
    }
    let to = dir.join(name);
    let path = join(prefix, name);
    let (metadata, completion) =
        keep::take_back(keep, id, &to, &path).map_err(|error| move_error("没能放回去", error))?;
    Ok(Restored {
        item: item(&path, name, &metadata),
        completion,
    })
}

pub async fn restore(State(a): State<App>, Json(kept): Json<Kept>) -> ApiResult {
    let live = a.space.live.clone();
    let meta = {
        let (live, id) = (live.clone(), kept.id.clone());
        on_disk(&a.space.live, move || {
            keep::discarded(keep_dir(&live)?, &id).ok_or_else(not_found)
        })
        .await?
    };
    let parent = parent_key(&meta.path).to_owned();
    let view = {
        let c = a.read_db();
        SpaceDbView::for_paths(&c, &[&parent], false).map_err(|_| bad("原来的文件夹已经不在了"))?
    };
    let app = a.clone();
    on_disk(&a.space.live, move || {
        let (dir, prefix, skills) = writable_folder_with_view(&app, &view, &parent)
            .map_err(|_| bad("原来的文件夹已经不在了"))?;
        if skills && meta.kind != "page" {
            return Err(bad("技能只能是文档"));
        }
        let keep = keep_dir(&live)?;
        if skills {
            // A Bot's skills folder is made when its first skill is.
            make_dir(&dir)?;
        }
        let name = free_name_in(&dir, &prefix, &meta.name);
        let restored = put_back(keep, &kept.id, &name, &dir, &prefix)?;
        touched(&app.space, &restored.item);
        Ok(Json(restored.finish()?))
    })
    .await
}

pub async fn purge(State(a): State<App>, Json(kept): Json<Kept>) -> ApiResult {
    let live = a.space.live.clone();
    on_disk(&a.space.live, move || {
        purge_kept(&live, &kept.id, |_| Ok(()))
    })
    .await
}

#[derive(Deserialize)]
pub struct Versioned {
    pub path: String,
    #[serde(default)]
    pub id: String,
}

pub fn history_of(live: &live::Sessions, key: &str) -> ApiResult {
    Ok(Json(
        json!({"versions": keep::versions(keep_dir(live)?, key)}),
    ))
}

pub fn version_of(live: &live::Sessions, key: &str, kind: Kind, id: &str) -> ApiResult {
    let keep = keep_dir(live)?;
    let text = keep::version(keep, key, id).ok_or_else(not_found)?;
    Ok(Json(said_then(keep, key, kind, id, text)))
}

fn sheet_writable_with_view(
    a: &crate::App,
    view: &SpaceDbView,
    path: &str,
) -> Result<(String, PathBuf), ApiError> {
    let path = parts(path)?.join("/");
    match place_with_view(a, view, &path)? {
        Place::Mine(file, depth) if depth > 0 && sheet::is_sheet(&file) => Ok((path, file)),
        Place::Files(file, depth) if depth > 0 && sheet::is_sheet(&file) => Err(read_only()),
        _ => Err(bad("这份文件不能在这里编辑")),
    }
}

pub async fn history(State(a): State<App>, Query(at): Query<Versioned>) -> ApiResult {
    let view = {
        let c = a.read_db();
        SpaceDbView::for_paths(&c, &[&at.path], false)?
    };
    tokio::task::spawn_blocking(move || {
        let key = match sheet_writable_with_view(&a, &view, &at.path) {
            Ok((key, _)) => key,
            Err(_) => document_with_view(&a, &view, &at.path)?.0,
        };
        history_of(&a.space.live, &key)
    })
    .await
    .map_err(|_| bad("出错了"))?
}

pub async fn version(State(a): State<App>, Query(at): Query<Versioned>) -> ApiResult {
    let view = {
        let c = a.read_db();
        SpaceDbView::for_paths(&c, &[&at.path], false)?
    };
    tokio::task::spawn_blocking(move || {
        let (key, kind, ..) = document_with_view(&a, &view, &at.path)?;
        version_of(&a.space.live, &key, kind, &at.id)
    })
    .await
    .map_err(|_| bad("出错了"))?
}

/// A version's text and, for a page, who wrote each of its lines.
pub fn said_then(keep: &FsPath, key: &str, kind: Kind, id: &str, text: String) -> Value {
    match kind {
        Kind::Page => json!({"text": text, "owners": keep::owners(keep, key, id)}),
        Kind::Table => json!({"text": text}),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Back {
    pub path: String,
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub undo: bool,
}

/// The document open at `key` made to say what version `id` said, by `who`; with `undo`, the
/// change into `id` taken back out of what it says now.
pub fn bring_back(
    live: &Arc<live::Sessions>,
    db: &Arc<Mutex<Connection>>,
    (key, kind, store, writable): (String, Kind, live::Store, bool),
    id: &str,
    who: keep::Author,
    undo: bool,
) -> ApiResult {
    if !writable {
        return Err(read_only());
    }
    let keep = keep_dir(live)?;
    let text = keep::version(keep, &key, id).ok_or_else(not_found)?;
    let earlier = if undo {
        Some(keep::before(keep, &key, id).ok_or_else(|| bad("这是最早的一版"))?)
    } else {
        None
    };
    let session = live.open(&key, kind, store, writable, db)?;
    session
        .local(who, |doc| match &earlier {
            Some(earlier) => collab::rebase(kind, &text, earlier, doc),
            None => collab::set(doc, kind, &text),
        })
        .map_err(bad)?;
    Ok(Json(json!({"ok": true})))
}

pub async fn version_back(
    State(a): State<App>,
    reader: Reader,
    Json(back): Json<Back>,
) -> ApiResult {
    let (_, who) = live::viewer("restore", &back.name)?;
    let who = keep::Author {
        name: who,
        reader: reader.0,
    };
    let view = {
        let c = a.read_db();
        SpaceDbView::for_paths(&c, &[&back.path], false)?
    };
    let app = a.clone();
    on_disk(&a.space.live, move || {
        if let Ok((key, file)) = sheet_writable_with_view(&app, &view, &back.path) {
            if back.undo {
                return Err(bad("表格文件只能恢复整版"));
            }
            let keep = keep_dir(&app.space.live)?.to_owned();
            let restored = sheet::restore_at(&keep, &key, &file, &back.id, who)?;
            app.space.live.touched(&key);
            return Ok(restored);
        }
        let document = document_with_view(&app, &view, &back.path)?;
        bring_back(&app.space.live, &app.db, document, &back.id, who, back.undo)
    })
    .await
}

// ---- Comments ----

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Said {
    pub path: String,
    pub text: String,
    #[serde(default)]
    pub quote: String,
    /// The name beside this device's caret; the entry fills its own.
    #[serde(default)]
    pub name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settle {
    pub path: String,
    pub id: String,
    /// Resolved or open again; left out to delete it.
    #[serde(default)]
    pub done: Option<bool>,
}

/// A comment shelf uses the displayed path as its key. Each physical name below the space
/// root must match the directory entry, including on case-insensitive filesystems.
pub fn existing_comment_file(file: &FsPath, depth: usize) -> Result<(), ApiError> {
    if !file
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.is_file())
    {
        return Err(not_found());
    }
    for part in file.ancestors().take(depth) {
        let name = part.file_name().ok_or_else(not_found)?;
        let directory = part.parent().ok_or_else(not_found)?;
        let pinned = workspace_fs::PinnedPath::directory(directory).map_err(|_| not_found())?;
        if !pinned
            .as_path()
            .read_dir()
            .is_ok_and(|entries| entries.flatten().any(|e| e.file_name() == name))
        {
            return Err(not_found());
        }
    }
    Ok(())
}

fn comment_key_with_view(
    a: &crate::App,
    view: &SpaceDbView,
    path: &str,
) -> Result<String, ApiError> {
    let (key, _, store, _) = document_with_view(a, view, path)?;
    if let live::Store::File {
        path, bot: None, ..
    } = store
    {
        // Below `mine`, or below a Bot's `skills` or `outputs`.
        let depth = key.matches('/').count() - if key.starts_with("bots/") { 2 } else { 0 };
        existing_comment_file(&path, depth)?;
    }
    Ok(key)
}

pub fn comments_of(
    live: &live::Sessions,
    key: &str,
    viewer: &str,
    people: Vec<String>,
) -> ApiResult {
    let keep = keep_dir(live)?;
    Ok(Json(
        json!({"comments": keep::comments(keep, key, viewer), "people": people}),
    ))
}

pub fn post_comment(
    live: &live::Sessions,
    key: &str,
    who: (&str, &str),
    text: &str,
    quote: &str,
) -> Result<Value, ApiError> {
    keep::comment(keep_dir(live)?, key, who, text, quote).map_err(bad)
}

pub fn settle_comment_of(
    live: &live::Sessions,
    key: &str,
    id: &str,
    viewer: &str,
    done: Option<bool>,
) -> ApiResult {
    keep::settle(keep_dir(live)?, key, id, viewer, done).map_err(bad)?;
    Ok(Json(json!({"ok": true})))
}

/// On a person's own server every comment is theirs, whichever device wrote it.
pub async fn comments(State(a): State<App>, Query(at): Query<At>) -> ApiResult {
    let view = {
        let c = a.read_db();
        SpaceDbView::for_paths(&c, &[&at.path], false)?
    };
    tokio::task::spawn_blocking(move || {
        let key = comment_key_with_view(&a, &view, &at.path)?;
        comments_of(&a.space.live, &key, "", Vec::new())
    })
    .await
    .map_err(|_| bad("出错了"))?
}

pub async fn comment(State(a): State<App>, Json(said): Json<Said>) -> ApiResult {
    let (_, who) = live::viewer("comment", &said.name)?;
    let view = {
        let c = a.read_db();
        SpaceDbView::for_paths(&c, &[&said.path], false)?
    };
    on_disk(&a.space.live.clone(), move || {
        let key = comment_key_with_view(&a, &view, &said.path)?;
        Ok(Json(post_comment(
            &a.space.live,
            &key,
            (&who, ""),
            &said.text,
            &said.quote,
        )?))
    })
    .await
}

pub async fn settle_comment(State(a): State<App>, Json(settle): Json<Settle>) -> ApiResult {
    let view = {
        let c = a.read_db();
        SpaceDbView::for_paths(&c, &[&settle.path], false)?
    };
    on_disk(&a.space.live.clone(), move || {
        let key = comment_key_with_view(&a, &view, &settle.path)?;
        settle_comment_of(&a.space.live, &key, &settle.id, "", settle.done)
    })
    .await
}

// ---- A Bot rewriting what is selected ----

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rewrite {
    request_id: String,
    bot: String,
    text: String,
    ask: String,
}

/// The most of a page one rewrite takes.
const REWRITE_LIMIT: usize = 8000;

/// What the Bot made of `text` as `ask` says: only shown, the person decides whether it goes in.
pub async fn rewrite(State(a): State<App>, Json(r): Json<Rewrite>) -> ApiResult {
    if r.request_id.trim().is_empty() || r.request_id.len() > 128 {
        return Err(bad("无效的请求编号"));
    }
    let ask = r.ask.trim();
    if r.text.trim().is_empty() || r.text.chars().count() > REWRITE_LIMIT {
        return Err(bad("选一段八千字以内的文字"));
    }
    if ask.is_empty() || ask.chars().count() > 500 {
        return Err(bad("说说想怎么改"));
    }
    let prompt = format!(
        "Rewrite the text below as asked. Reply with the rewritten text only: no quotes, no \
         explanation, keeping its language and Markdown unless asked otherwise.\n\n\
         Asked: {ask}\n\nText:\n{}",
        r.text
    );
    let said = crate::reactions::rewrite(&a, &r.bot, &prompt)
        .await
        .map_err(|error| bad(&error))?;
    let said = unfenced(&said);
    if said.trim().is_empty() {
        return Err(bad("Bot 没有改出来，再试一次"));
    }
    Ok(Json(
        json!({"request_id": r.request_id, "text": bounded(&r.text, said)}),
    ))
}

/// `said` in place of `selected`, with the selection's own leading and trailing whitespace:
/// the newline before the next paragraph, a code block's indent.
fn bounded(selected: &str, said: &str) -> String {
    let lead = &selected[..selected.len() - selected.trim_start().len()];
    let trail = &selected[selected.trim_end().len()..];
    format!("{lead}{}{trail}", said.trim())
}

/// A reply in one ``` block, without the block.
fn unfenced(said: &str) -> &str {
    let trimmed = said.trim();
    trimmed
        .strip_prefix("```")
        .and_then(|rest| rest.split_once('\n'))
        .and_then(|(_, rest)| rest.trim_end().strip_suffix("```"))
        .filter(|inner| !inner.contains("```"))
        .map_or(trimmed, |inner| inner.trim_end_matches('\n'))
}

// ---- Searching ----

#[derive(Deserialize)]
pub struct Find {
    #[serde(default)]
    pub q: String,
}

/// Everything this server keeps: My files, the Bots' persona, memory and skills, the shared
/// memory and the company folders.
pub async fn find(State(a): State<App>, Query(find): Query<Find>) -> ApiResult {
    let mut search = search::Search::new(&find.q)?;
    let (bots, shared) = {
        let c = a.read_db();
        let mut bots = Vec::new();
        for (id, name) in self::bots(&c)? {
            let persona = crate::memory::hidden(&c, &id, true).ok();
            let memory = crate::memory::hidden(&c, &id, false).ok();
            let skills = crate::memory::file(&c, &id, "skills").ok();
            let outputs = crate::memory::file(&c, &id, OUTPUTS).ok();
            bots.push((id, name, persona, memory, skills, outputs));
        }
        let shared = crate::memory::shared_text(&c).unwrap_or_default();
        (bots, shared)
    };
    let app = a.clone();
    let found = tokio::task::spawn_blocking(move || {
        let hub = &app.space;
        let company = company_folders(&app);
        search.mine(&hub.root, "mine");
        for (id, name, persona, memory, skills, outputs) in bots {
            for (file, part, title) in [(persona, "persona", "人格"), (memory, "memory", "记忆")]
            {
                let Some(file) = file else { continue };
                // Never through a link a Bot put in place of its file (`memory::read`).
                let text = Some(crate::memory::read(&file));
                let item = json!({"path": format!("bots/{id}/{part}"), "name": title,
                    "kind": "page", "fixed": true, "bot": name});
                search.text(item, text.as_deref(), false);
            }
            if let Some(skills) =
                skills.filter(|dir| std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()))
            {
                search.tree(&skills, &format!("bots/{id}/skills"));
            }
            if let Some(outputs) =
                outputs.filter(|dir| std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()))
            {
                search.tree(&outputs, &format!("bots/{id}/outputs"));
            }
        }
        let item = json!({"path": "shared", "name": "共享记忆", "kind": "page", "fixed": true});
        search.text(item, Some(&shared), false);
        if let Ok(files) = hub.files.canonicalize() {
            for name in company {
                let dir = files.join(&name);
                search.file(&dir, &format!("files/{name}"), &name);
                search.tree(&dir, &format!("files/{name}"));
            }
        }
        search.found()
    })
    .await
    .map_err(|_| bad("没能找"))?;
    Ok(Json(json!({"items": found})))
}

pub async fn recent(State(a): State<App>) -> ApiResult {
    let bots = {
        let c = a.read_db();
        let mut bots = Vec::new();
        for (id, name) in self::bots(&c)? {
            if let Ok(outputs) = crate::memory::file(&c, &id, OUTPUTS) {
                bots.push((id, name, outputs));
            }
        }
        bots
    };
    let hub = a.space.clone();
    let items = tokio::task::spawn_blocking(move || {
        let bot_roots: Vec<(String, String, PathBuf)> = bots
            .into_iter()
            .filter(|(_, _, outputs)| {
                std::fs::symlink_metadata(outputs)
                    .is_ok_and(|m| m.is_dir() && !workspace_fs::is_link(&m))
            })
            .collect();
        let files = hub.files.canonicalize().unwrap_or_default();
        let company_roots: Vec<(String, PathBuf)> = company_folders(&a)
            .into_iter()
            .filter_map(|name| {
                let dir = files.join(&name);
                std::fs::symlink_metadata(&dir)
                    .is_ok_and(|m| m.is_dir() && !workspace_fs::is_link(&m))
                    .then_some((name, dir))
            })
            .collect();

        let mut collector = recent::Collector::new();
        let mut remaining_sources =
            1 + usize::from(!bot_roots.is_empty()) + usize::from(!company_roots.is_empty());

        if !bot_roots.is_empty() {
            let mut bots_left = recent::share(collector.remaining(), remaining_sources);
            for (idx, (id, name, outputs)) in bot_roots.iter().enumerate() {
                let budget = recent::share(bots_left, bot_roots.len() - idx);
                let before = collector.visited();
                collector.tree(
                    outputs,
                    &format!("bots/{id}/outputs"),
                    "outputs",
                    Some((id.as_str(), name.as_str())),
                    budget,
                );
                bots_left = bots_left.saturating_sub(collector.visited() - before);
            }
            remaining_sources -= 1;
        }

        let mine_budget = recent::share(collector.remaining(), remaining_sources);
        collector.mine(&hub.root, "mine", mine_budget);

        if !company_roots.is_empty() {
            let mut company_left = collector.remaining();
            for (idx, (name, dir)) in company_roots.iter().enumerate() {
                let budget = recent::share(company_left, company_roots.len() - idx);
                let before = collector.visited();
                collector.tree(dir, &format!("files/{name}"), "company", None, budget);
                company_left = company_left.saturating_sub(collector.visited() - before);
            }
        }
        collector.finish()
    })
    .await
    .map_err(|_| bad("没能加载最近文件"))?;
    Ok(Json(json!({"items": items})))
}

fn file_kind(file: &FsPath) -> Result<Kind, ApiError> {
    Kind::editable(&file_name(file)).ok_or_else(|| bad("这份文件不能在这里编辑"))
}

/// Read the latest text of an open document, or from disk when nobody has it open.
pub fn read_open_text(live: &live::Sessions, key: &str, file: &FsPath) -> Option<String> {
    match live.get(key) {
        Some(session) => session.text(),
        None if workspace_fs::shared_fs() => {
            crate::attachments::read_text_no_follow(file, TABLE_LIMIT as u64)
        }
        None => std::fs::read_to_string(file).ok(),
    }
}

/// A page or table someone may edit in place, kept in `file`.
pub fn file_store(file: &FsPath) -> Result<(Kind, live::Store), ApiError> {
    let kind = file_kind(file)?;
    let limit = if kind == Kind::Table {
        TABLE_LIMIT
    } else if collab::plain(&file_name(file)) {
        let size = std::fs::symlink_metadata(file).map_or(0, |m| m.len());
        if size > collab::PLAIN_LIMIT as u64 {
            return Err(bad("文件太大，不能在这里编辑"));
        }
        if file.is_file()
            && crate::attachments::read_text_no_follow(file, collab::PLAIN_LIMIT as u64).is_none()
        {
            return Err(bad("这份文件不是 UTF-8 文本，不能在这里编辑"));
        }
        collab::PLAIN_LIMIT
    } else {
        PAGE_LIMIT
    };
    Ok((
        kind,
        live::Store::file(file.to_owned(), limit, None).ok_or_else(not_found)?,
    ))
}

/// What an open document is: its kind, where its text is kept and whether it may change.
pub fn document(
    a: &crate::App,
    c: &Connection,
    path: &str,
) -> Result<(String, Kind, live::Store, bool), ApiError> {
    let view = SpaceDbView::for_paths(c, &[path], false)?;
    document_with_view(a, &view, path)
}

fn document_with_view(
    a: &crate::App,
    view: &SpaceDbView,
    path: &str,
) -> Result<(String, Kind, live::Store, bool), ApiError> {
    let path = parts(path)?.join("/");
    let place = place_with_view(a, view, &path)?;
    // A Bot's persona or memory that was never written opens empty and is made on the first save.
    if let Place::BotFile { path: file, .. } = &place {
        if std::fs::symlink_metadata(file).is_err() {
            let _ = write_new(file, b"");
        }
    }
    let (kind, store, writable) = match &place {
        Place::Mine(file, depth) if *depth > 0 => {
            let (kind, store) = file_store(file)?;
            (kind, store, true)
        }
        Place::Files(file, depth) if *depth > 0 => (
            file_kind(file)?,
            live::Store::file(file.clone(), TABLE_LIMIT, None).ok_or_else(not_found)?,
            false,
        ),
        Place::BotFile { bot, path, name } => (
            Kind::Page,
            live::Store::file(
                path.clone(),
                crate::memory::BOT_LIMIT,
                Some((bot.clone(), *name)),
            )
            .ok_or_else(not_found)?,
            true,
        ),
        Place::Skill(file) => {
            Kind::of(&file_name(file)).ok_or_else(|| bad("这份文件不能在这里编辑"))?;
            (
                Kind::Page,
                live::Store::file(file.clone(), crate::memory::BOT_LIMIT, None)
                    .ok_or_else(not_found)?,
                true,
            )
        }
        Place::Shared => (Kind::Page, live::Store::Shared, true),
        _ => return Err(bad("这份文件不能在这里编辑")),
    };
    Ok((path, kind, store, writable))
}

/// The same identity on every open from this device or authenticated member workbench.
pub struct Reader(Option<String>);

impl axum::extract::FromRequestParts<App> for Reader {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        app: &App,
    ) -> Result<Self, ApiError> {
        if let Some(device) = parts.extensions.get::<crate::hooks::Peer>() {
            return Ok(Self(crate::computer::device_id(&device.0)));
        }
        if app.hooks.policy().member(app).is_some() {
            // Only the entry reaches a member workbench, and it names the member itself after
            // stripping client-supplied headers.
            let member = parts
                .headers
                .get(crate::hooks::TEAM_USER_HEADER)
                .and_then(|s| s.to_str().ok());
            return Ok(Self(member.map(|id| format!("member:{id}"))));
        }
        // A different desktop taking over as primary has its own host id. With no
        // proven device or caller, collaboration still works without a read marker.
        Ok(Self(
            app.desktop_primary
                .as_ref()
                .map(|p| format!("primary:{}", p.id)),
        ))
    }
}

pub async fn live_join(
    State(a): State<App>,
    reader: Reader,
    Json(join): Json<live::Join>,
) -> ApiResult {
    let viewer = live::Viewer::new(reader.0, &join.client, &join.name)?;
    let view = {
        let c = a.read_db();
        SpaceDbView::for_paths(&c, &[&join.path], false)?
    };
    let app = a.clone();
    let path = join.path;
    tokio::task::spawn_blocking(move || {
        let document = document_with_view(&app, &view, &path);
        let opened = document.and_then(|(key, kind, store, writable)| {
            app.space.live.open(&key, kind, store, writable, &app.db)
        });
        joined(opened, &viewer)
    })
    .await
    .map_err(|_| bad("没能保存"))?
}

/// A viewer arriving at what `opened` found. Deleted, maybe while this viewer wasn't asking:
/// told in the body, as with a reset. The company entry answers the same way.
pub fn joined(opened: Result<Arc<live::Session>, ApiError>, viewer: &live::Viewer) -> ApiResult {
    match opened {
        Ok(session) => Ok(Json(session.join(viewer))),
        Err(error) if error.0 == StatusCode::NOT_FOUND => Ok(Json(json!({"gone": true}))),
        Err(error) => Err(error),
    }
}

/// Company folders follow the team's grants, which may change while a document is open.
fn still_granted(a: &App, key: &str) -> Result<(), ApiError> {
    if key.starts_with("files/") {
        place_with_view(a, &SpaceDbView::empty(), key)?;
    }
    Ok(())
}

/// Taken away from this viewer: as good as deleted.
pub fn taken_away(after: u64) -> ApiResult {
    Ok(Json(json!({"lines": [{"gone": true}], "seq": after})))
}

/// The session open at `key`, or the one it moved to.
pub fn session_at(live: &live::Sessions, key: &str) -> Option<Arc<live::Session>> {
    live.get(key).or_else(|| live.went(key).map(|w| w.1))
}

pub async fn live_poll(
    State(a): State<App>,
    reader: Reader,
    Query(poll): Query<live::Poll>,
) -> ApiResult {
    let viewer = live::Viewer::new(reader.0, &poll.client, &poll.name)?;
    let key = parts(&poll.path)?.join("/");
    poll_at(&a.space.live, &key, &viewer, &poll, || {
        Ok(still_granted(&a, &key).is_ok())
    })
    .await
}

/// What happened at `key` since the viewer last asked. `allow` is checked before parking and
/// again whenever the poll wakes up or is about to return lines.
pub async fn poll_at(
    live: &live::Sessions,
    key: &str,
    viewer: &live::Viewer,
    poll: &live::Poll,
    allow: impl Fn() -> Result<bool, ApiError>,
) -> ApiResult {
    let allowed = allow();
    if !matches!(allowed, Ok(true)) {
        if let Some(session) = session_at(live, key) {
            session.leave(&viewer.client, None);
        }
        return match allowed {
            Ok(false) => taken_away(poll.after),
            Err(error) => Err(error),
            Ok(true) => unreachable!(),
        };
    }
    let Some(session) = live.get(key) else {
        // Moved while this viewer wasn't asking: it asks there next.
        if let Some((to, _)) = live.went(key) {
            return Ok(Json(json!({"lines": [{"moved": to}], "seq": poll.after})));
        }
        // Ended, or the server started again since: join again.
        return Ok(Json(json!({"reset": true})));
    };
    session
        .poll(viewer, &poll.generation, poll.after, allow)
        .await
}

pub async fn live_post(
    State(a): State<App>,
    reader: Reader,
    Query(join): Query<live::Join>,
    Json(post): Json<live::Post>,
) -> ApiResult {
    let viewer = live::Viewer::new(reader.0, &join.client, &join.name)?;
    let key = parts(&join.path)?.join("/");
    still_granted(&a, &key)?;
    post_at(&a.space.live, &key, &viewer, post)
}

pub fn post_at(
    live: &live::Sessions,
    key: &str,
    viewer: &live::Viewer,
    post: live::Post,
) -> ApiResult {
    let Some(session) = session_at(live, key) else {
        return Ok(Json(json!({"reset": true})));
    };
    session.post(viewer, post)
}

pub fn leave_at(live: &live::Sessions, viewer: &live::Viewer, leave: &live::Leave) -> ApiResult {
    let key = parts(&leave.view.path)?.join("/");
    if let Some(session) = session_at(live, &key) {
        session.leave(&viewer.client, leave.cursor());
    }
    Ok(Json(json!({"ok": true})))
}

pub async fn live_leave(
    State(a): State<App>,
    reader: Reader,
    Json(leave): Json<live::Leave>,
) -> ApiResult {
    let viewer = live::Viewer::new(reader.0, &leave.view.client, "")?;
    leave_at(&a.space.live, &viewer, &leave)
}

/// The local desktop settings show the default for a space that has not been created yet.
/// An existing link whose disk is offline must stay distinguishable from that case.
pub async fn kept_at(State(a): State<App>, headers: HeaderMap) -> ApiResult {
    root::kept_here(&a, &headers)?;
    let at = a.space.root.clone();
    let data_dir = a.data_dir();
    let (path, failed) = tokio::task::spawn_blocking(move || {
        let path = match std::fs::symlink_metadata(&at) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(at),
            Ok(_) => at.canonicalize().ok().filter(|path| path.is_dir()),
            Err(_) => None,
        };
        (path, root::failed(&data_dir))
    })
    .await
    .map_err(|_| bad("出错了"))?;
    Ok(Json(json!({
        "path": path.as_deref().map(root::shown),
        "failed": failed,
    })))
}

/// Shared space route table mounted by both personal space and company space.
#[macro_export]
macro_rules! space_routes {
    ($prefix:literal, $sheet:expr) => {
        Router::new()
            .route($prefix, get(list))
            .route(concat!($prefix, "/file"), get(file))
            .route(concat!($prefix, "/new"), post(create))
            .route(
                concat!($prefix, "/upload"),
                post(upload).layer(DefaultBodyLimit::max($crate::space::UPLOAD_LIMIT + 1024)),
            )
            .route(concat!($prefix, "/rename"), post(rename))
            .route(concat!($prefix, "/delete"), post(delete))
            .route(concat!($prefix, "/move"), post(move_to))
            .route(concat!($prefix, "/batch"), post(batch))
            .route(concat!($prefix, "/recent"), get(recent))
            .route(concat!($prefix, "/search"), get(find))
            .route(concat!($prefix, "/trash"), get(trash))
            .route(concat!($prefix, "/trash/restore"), post(restore))
            .route(concat!($prefix, "/trash/purge"), post(purge))
            .route(
                concat!($prefix, "/sheet"),
                post($sheet).layer(DefaultBodyLimit::max($crate::space::sheet::BODY_LIMIT)),
            )
            .route(concat!($prefix, "/history"), get(history))
            .route(concat!($prefix, "/history/version"), get(version))
            .route(concat!($prefix, "/history/restore"), post(version_back))
            .route(concat!($prefix, "/comments"), get(comments).post(comment))
            .route(concat!($prefix, "/comments/settle"), post(settle_comment))
            .route(concat!($prefix, "/live/join"), post(live_join))
            .route(concat!($prefix, "/live/poll"), get(live_poll))
            .route(concat!($prefix, "/live/leave"), post(live_leave))
            .route(
                concat!($prefix, "/live"),
                post(live_post.layer(DefaultBodyLimit::max($crate::space::LIVE_LIMIT))),
            )
    };
}
pub use crate::space_routes;

/// Routes, with uploads allowed their size.
pub fn routes() -> Router<App> {
    space_routes!("/api/space", sheet::save).route("/api/space/rewrite", post(rewrite))
}
