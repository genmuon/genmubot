//! Files handed to a bot, kept in its working directory so every engine can open them.
use super::*;
use rusqlite::OptionalExtension;
use std::collections::HashSet;
use std::path::{Component, Path as FsPath, PathBuf};

pub mod workspace_files;
mod workspace_search;
pub use workspace_files::file_checksum;
pub use workspace_files::{draft_from_workspace, file_download, files, share};
#[cfg(unix)]
pub use workspace_files::{open_bounded_regular_file, serve_shared};
#[cfg(target_os = "linux")]
pub use workspace_files::{open_directory_no_follow, read_regular_file};
pub use workspace_files::{read_text_no_follow, write_no_follow};

pub const FILE_LIMIT: usize = 25 * 1024 * 1024;
const COUNT_LIMIT: usize = 10;
const LISTING_LIMIT: usize = 500;

pub fn init(c: &Connection) -> rusqlite::Result<()> {
    // A named draft can exist before its first message opens the conversation.
    c.execute_batch("CREATE TABLE IF NOT EXISTS attachments(id TEXT PRIMARY KEY,bot_id TEXT NOT NULL REFERENCES bots(id),filename TEXT NOT NULL,content BLOB NOT NULL,size_bytes INTEGER NOT NULL,sha256 TEXT NOT NULL,status TEXT NOT NULL CHECK(status IN ('draft','sent')),created_at TEXT NOT NULL DEFAULT(strftime('%Y-%m-%dT%H:%M:%fZ','now')),stored_path TEXT);
CREATE TABLE IF NOT EXISTS attachment_mail(attachment_id TEXT PRIMARY KEY REFERENCES attachments(id) ON DELETE CASCADE,summary TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS attachment_threads(attachment_id TEXT PRIMARY KEY REFERENCES attachments(id) ON DELETE CASCADE,thread_id TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS attachment_upload_requests(bot_id TEXT NOT NULL REFERENCES bots(id),request_id TEXT NOT NULL,attachment_id TEXT NOT NULL,filename TEXT NOT NULL,sha256 TEXT NOT NULL,PRIMARY KEY(bot_id,request_id));
CREATE INDEX IF NOT EXISTS attachments_bot_status ON attachments(bot_id,status);
CREATE TABLE IF NOT EXISTS task_attachments(task_id TEXT NOT NULL REFERENCES tasks(id),attachment_id TEXT NOT NULL REFERENCES attachments(id),position INTEGER NOT NULL,PRIMARY KEY(task_id,position),UNIQUE(task_id,attachment_id));
CREATE TRIGGER IF NOT EXISTS immutable_attachment_content BEFORE UPDATE OF id,bot_id,filename,content,size_bytes,sha256,created_at ON attachments BEGIN SELECT RAISE(ABORT,'Attachment content is immutable'); END;
CREATE TRIGGER IF NOT EXISTS immutable_sent_attachment BEFORE UPDATE OF status ON attachments WHEN OLD.status='sent' BEGIN SELECT RAISE(ABORT,'Sent attachment is immutable'); END;")?;
    c.execute(crate::schema::RETAIN_SENT_ATTACHMENT_TRIGGER, [])?;
    Ok(())
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Upload {
    filename: String,
    #[serde(default)]
    request_id: Option<String>,
    #[serde(default)]
    thread: String,
}
pub(super) fn validate_name(filename: &str) -> Result<(), ApiError> {
    if filename.is_empty()
        || filename.len() > 255
        || filename == "."
        || filename == ".."
        || filename
            .chars()
            .any(|c| c.is_control() || c == '/' || c == '\\')
    {
        return Err(bad("文件名不能带路径或控制字符（1–255 字节）"));
    }
    Ok(())
}
/// `name` as this system can store it. Windows refuses these in a file name; names written on
/// other systems have them.
pub(super) fn storable_name(name: String) -> String {
    if cfg!(windows) {
        name.replace(['<', '>', ':', '"', '|', '?', '*'], "_")
    } else {
        name
    }
}
fn metadata_at(r: &rusqlite::Row, offset: usize) -> rusqlite::Result<Value> {
    let mut file = json!({
        "id": r.get::<_, String>(offset)?,
        "bot_id": r.get::<_, String>(offset + 1)?,
        "filename": r.get::<_, String>(offset + 2)?,
        "size_bytes": r.get::<_, i64>(offset + 3)?,
        "sha256": r.get::<_, String>(offset + 4)?,
        "status": r.get::<_, String>(offset + 5)?,
        "created_at": r.get::<_, String>(offset + 6)?,
        "stored_path": r.get::<_, Option<String>>(offset + 7)?,
    });
    if let Some(summary) = r
        .get::<_, Option<String>>(offset + 8)?
        .and_then(|raw| serde_json::from_str(&raw).ok())
    {
        file["mail"] = summary;
    }
    Ok(file)
}
fn metadata(r: &rusqlite::Row) -> rusqlite::Result<Value> {
    metadata_at(r, 0)
}
const COLUMNS: &str = "a.id,a.bot_id,a.filename,a.size_bytes,a.sha256,a.status,a.created_at,a.stored_path,
    CASE WHEN a.filename LIKE '%.eml' THEN (SELECT summary FROM attachment_mail WHERE attachment_id=a.id) END";
const DRAFT_THREAD: &str =
    "COALESCE((SELECT thread_id FROM attachment_threads WHERE attachment_id=a.id),'')";

fn attachment_thread(c: &Connection, id: &str) -> rusqlite::Result<String> {
    c.query_row(
        "SELECT COALESCE((SELECT thread_id FROM attachment_threads WHERE attachment_id=?1),'')",
        [id],
        |row| row.get(0),
    )
}

fn validate_draft_thread(c: &Connection, bot: &Value, thread: &str) -> Result<(), ApiError> {
    if !thread.is_empty() && bot["provider"] == rooms::PROVIDER {
        return Err(bad("协作只有一段对话"));
    }
    bot_workbench::validate_thread(c, bot["id"].as_str().unwrap(), thread)
}

fn check_draft_limit(c: &Connection, bot: &str, thread: &str) -> Result<(), ApiError> {
    let count: i64 = c.query_row(
        &format!("SELECT count(*) FROM attachments a WHERE bot_id=?1 AND status='draft' AND {DRAFT_THREAD}=?2"),
        params![bot, thread],
        |r| r.get(0),
    )?;
    if count >= COUNT_LIMIT as i64 {
        return Err(bad("一条消息最多带 10 个文件，请先移除一个"));
    }
    Ok(())
}

fn missing() -> ApiError {
    ApiError(StatusCode::NOT_FOUND, "这个 Bot 没有这个附件".into())
}
/// The conversations where a file was uploaded, attached, or sent by a Bot.
fn attachment_in(
    c: &Connection,
    id: &str,
    matches: impl Fn(&str) -> bool,
) -> rusqlite::Result<bool> {
    let mut statement = c.prepare_cached(
        "SELECT COALESCE((SELECT thread_id FROM attachment_threads WHERE attachment_id=a.id),'')
           FROM attachments a WHERE a.id=?1
           AND NOT EXISTS(SELECT 1 FROM events e WHERE e.kind='bot_file' AND json_extract(e.data,'$.file.id')=a.id)
           AND (EXISTS(SELECT 1 FROM attachment_threads WHERE attachment_id=a.id)
                OR NOT EXISTS(SELECT 1 FROM task_attachments WHERE attachment_id=a.id))
         UNION SELECT COALESCE(x.thread_id,'') FROM task_attachments t LEFT JOIN thread_tasks x ON x.task_id=t.task_id
           WHERE t.attachment_id=?1
         UNION SELECT COALESCE(
             (SELECT COALESCE(px.thread_id,'') FROM background_runs b LEFT JOIN thread_tasks px ON px.task_id=b.parent_task WHERE b.task_id=e.task_id),
             x.thread_id,
             ''
         ) FROM events e LEFT JOIN thread_tasks x ON x.task_id=e.task_id
           WHERE e.kind='bot_file' AND json_extract(e.data,'$.file.id')=?1",
    )?;
    let mut rows = statement.query([id])?;
    while let Some(row) = rows.next()? {
        if matches(row.get_ref(0)?.as_str()?) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn only_in(c: &Connection, ids: &[String], thread: &str) -> Result<(), ApiError> {
    for id in ids {
        if !attachment_in(c, id, |found| found == thread)? {
            return Err(missing());
        }
    }
    Ok(())
}

fn mine(a: &crate::App, c: &Connection, headers: &HeaderMap, id: &str) -> Result<(), ApiError> {
    if a.hooks.policy().admin(headers) || a.hooks.policy().author(a, headers).is_none() {
        return Ok(());
    }
    attachment_in(c, id, |thread| {
        a.hooks.policy().central_can_see_thread(a, headers, thread)
    })?
    .then_some(())
    .ok_or_else(missing)
}
fn get(c: &Connection, bot: &str, id: &str) -> Result<Value, ApiError> {
    c.query_row(
        &format!("SELECT {COLUMNS} FROM attachments a WHERE bot_id=?1 AND id=?2"),
        params![bot, id],
        metadata,
    )
    .map_err(|e| match e {
        rusqlite::Error::QueryReturnedNoRows => missing(),
        e => e.into(),
    })
}
pub const ATTACHMENTS: &str = ".genmubot/attachments";
/// In a team Bot's conversation home, the folder the Bot works in when its own folder is
/// read-only to the turn (a member's), and sends files from.
pub const WORK: &str = "work";

/// Named tabs in the team Bots' workbench are visible only to their participants and admins.
/// The home below is the same directory Docker mounts for a turn in this tab.
pub fn attachment_home(a: &App, thread: &str) -> Result<Option<PathBuf>, ApiError> {
    if !a.hooks.policy().shared(a) || thread.is_empty() {
        return Ok(None);
    }
    let check = thread
        .strip_prefix(crate::fleet::background::THREAD_PREFIX)
        .unwrap_or(thread);
    if check.is_empty()
        || check.len() > 64
        || !check
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err(missing());
    }
    Ok(Some(
        a.profile
            .home
            .join(a.hooks.execution().tab_home_name(thread)),
    ))
}

/// Both uploads and deletion must stay in real directories, even if the bot replaced one.
fn attachment_parent(a: &App, project: &str, thread: &str) -> Result<PathBuf, ApiError> {
    let root = match attachment_home(a, thread)? {
        Some(home) => home,
        None => inside(a, project, "").map_err(|error| {
            if a.hooks.policy().member(a).is_none() && error.0 == StatusCode::NOT_FOUND {
                bad("Bot 的工作目录不可用")
            } else {
                error
            }
        })?,
    };
    let parent = root.join(ATTACHMENTS);
    let root = parent.parent().expect("attachments has a parent");
    for path in [root, parent.as_path()] {
        match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.is_dir() => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Err(bad("附件目录必须在 Bot 的工作目录里")),
        }
    }
    Ok(parent)
}
/// A stored path is relative to the project for public files, or absolute within its tab's home.
pub fn store(
    a: &App,
    project: &str,
    thread: &str,
    id: &str,
    filename: &str,
    bytes: &[u8],
) -> Result<String, ApiError> {
    let unavailable = || bad("没能把文件存进 Bot 的工作目录");
    let parent = attachment_parent(a, project, thread)?;
    workspace_files::create_dir_no_follow(&parent).map_err(|_| unavailable())?;
    let ignore_path = parent.with_file_name(".gitignore");
    let ignore = workspace_files::PinnedPath::entry(&ignore_path).map_err(|_| unavailable())?;
    let ignore = ignore.as_path();
    match std::fs::symlink_metadata(ignore) {
        Ok(meta) if meta.is_file() => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(ignore)
                .map_err(|_| unavailable())?;
            std::io::Write::write_all(&mut file, b"*\n").map_err(|_| unavailable())?;
        }
        _ => return Err(unavailable()),
    }
    let dir = parent.join(id);
    let pinned = workspace_files::PinnedPath::entry(&dir).map_err(|_| unavailable())?;
    std::fs::create_dir(pinned.as_path()).map_err(|_| unavailable())?;
    let path = dir.join(filename);
    let written = if a.hooks.policy().in_team(a) {
        crate::space::write_new_for_sandbox(&path, bytes)
    } else {
        crate::space::write_new(&path, bytes)
    };
    if written.is_err() {
        let _ = std::fs::remove_dir_all(pinned.as_path());
        return Err(unavailable());
    }
    if attachment_home(a, thread)?.is_some() {
        Ok(path.to_string_lossy().into_owned())
    } else {
        Ok(format!("{ATTACHMENTS}/{id}/{filename}"))
    }
}
pub(super) fn check_central_draft_write(
    a: &App,
    headers: &HeaderMap,
    thread: &str,
) -> Result<(), ApiError> {
    if a.hooks.policy().shared(a)
        && !a.hooks.policy().admin(headers)
        && !a.hooks.policy().central_can_see_thread(a, headers, thread)
    {
        return Err(missing());
    }
    Ok(())
}

pub async fn upload_route(
    State(a): State<App>,
    Path(bot): Path<String>,
    headers: HeaderMap,
    Query(file): Query<Upload>,
    bytes: axum::body::Bytes,
) -> ApiResult {
    crate::memory::check_bot_allowed(&a, &headers, &bot)?;
    check_central_draft_write(&a, &headers, &file.thread)?;
    upload(State(a), Path(bot), Query(file), bytes).await
}
pub async fn upload(
    State(a): State<App>,
    Path(bot): Path<String>,
    Query(file): Query<Upload>,
    bytes: axum::body::Bytes,
) -> ApiResult {
    tokio::task::spawn_blocking(move || save_draft(&a, bot, file, &bytes))
        .await
        .map_err(|_| bad("没能把文件存进 Bot 的工作目录"))?
}

// Keep the stored digest format while using the same accelerated SHA-256 path for every handoff.
fn content_sha256(bytes: &[u8]) -> String {
    crate::checkpoints::hex(ring::digest::digest(&ring::digest::SHA256, bytes).as_ref())
}

pub fn check_chat_file(name: &str, bytes: &[u8]) -> Result<(), ApiError> {
    if crate::chat_secrets::contains(name.as_bytes()) || crate::chat_secrets::contains(bytes) {
        return Err(bad(crate::chat_secrets::REJECTED));
    }
    Ok(())
}

fn save_draft(a: &App, bot: String, mut file: Upload, bytes: &[u8]) -> ApiResult {
    validate_name(&file.filename)?;
    file.filename = storable_name(file.filename);
    if bytes.len() > FILE_LIMIT {
        return Err(bad("超过 25 MiB 的文件不能发进聊天"));
    }
    if file
        .request_id
        .as_ref()
        .is_some_and(|key| key.is_empty() || key.len() > 128)
    {
        return Err(bad("上传的 request_id 须为 1–128 字节"));
    }
    if file
        .request_id
        .as_deref()
        .is_some_and(|id| crate::chat_secrets::contains(id.as_bytes()))
    {
        return Err(bad(crate::chat_secrets::REJECTED));
    }
    check_chat_file(&file.filename, bytes)?;
    let mail = file
        .filename
        .ends_with(".eml")
        .then(|| mail::attachment_summary(bytes))
        .flatten();
    let hash = content_sha256(bytes);
    let (project, generation) = {
        let c = a.db.lock().unwrap();
        let owner = bot_workbench::bot(a, &c, &bot)?;
        validate_draft_thread(&c, &owner, &file.thread)?;
        if let Some(key) = &file.request_id {
            let previous=c.query_row("SELECT attachment_id,filename,sha256 FROM attachment_upload_requests WHERE bot_id=?1 AND request_id=?2",params![bot,key],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?))).optional()?;
            if let Some((id, name, digest)) = previous {
                let previous =
                    get(&c, &bot, &id).map_err(|_| conflict("上传已取消，请换一个新的请求 ID"))?;
                if name != file.filename
                    || digest != hash
                    || attachment_thread(&c, &id)? != file.thread
                {
                    return Err(conflict("这个上传请求 ID 已用于别的内容"));
                }
                return Ok(Json(previous));
            }
        }
        check_draft_limit(&c, &bot, &file.thread)?;
        let project = owner["project"].as_str().unwrap().to_owned();
        let generation = if !project.is_empty() && attachment_home(a, &file.thread)?.is_none() {
            if a.hooks.execution().returning(a, &c, &bot)? {
                return Err(conflict(bot_workbench::WORK_COPYING));
            }
            Some(task_context::generation(&c, &bot)?)
        } else {
            None
        };
        (project, generation)
    };
    let id = Uuid::new_v4().to_string();
    // A 25 MiB write must not hold the database lock the chat polls need.
    // A group has no directory: the file waits here until a member's turn copies it over.
    let stored = if project.is_empty() {
        None
    } else {
        Some(store(
            a,
            &project,
            &file.thread,
            &id,
            &file.filename,
            bytes,
        )?)
    };
    let kept: &[u8] = if stored.is_none() { bytes } else { &[] };
    let result = (|| {
        let mut c = a.db.lock().unwrap();
        let tx = c.transaction()?;
        if let Some(generation) = generation {
            if a.hooks.execution().returning(a, &tx, &bot)?
                || task_context::generation(&tx, &bot)? != generation
            {
                return Err(conflict(bot_workbench::WORK_COPYING));
            }
        }
        // The Bot or tab may have gone while the file was being written.
        bot_workbench::bot(a, &tx, &bot)?;
        bot_workbench::validate_thread(&tx, &bot, &file.thread)?;
        check_draft_limit(&tx, &bot, &file.thread)?;
        tx.execute("INSERT INTO attachments(id,bot_id,filename,content,size_bytes,sha256,status,stored_path) VALUES(?1,?2,?3,?7,?4,?5,'draft',?6)",params![id,bot,file.filename,bytes.len() as i64,hash,stored,kept])?;
        if let Some(summary) = mail {
            tx.execute(
                "INSERT INTO attachment_mail(attachment_id,summary) VALUES(?1,?2)",
                params![id, summary.to_string()],
            )?;
        }
        if !file.thread.is_empty() {
            tx.execute(
                "INSERT INTO attachment_threads(attachment_id,thread_id) VALUES(?1,?2)",
                params![id, file.thread],
            )?;
        }
        if let Some(key) = &file.request_id {
            tx.execute("INSERT INTO attachment_upload_requests(bot_id,request_id,attachment_id,filename,sha256) VALUES(?1,?2,?3,?4,?5)",params![bot,key,id,file.filename,hash])?;
        }
        let result = get(&tx, &bot, &id)?;
        tx.commit()?;
        Ok(Json(result))
    })();
    if result.is_err() && stored.is_some() {
        if let Ok(parent) = attachment_parent(a, &project, &file.thread) {
            if let Ok(dir) = workspace_files::PinnedPath::entry(&parent.join(&id)) {
                let _ = std::fs::remove_dir_all(dir.as_path());
            }
        }
    }
    result
}
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListQuery {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    thread: String,
}
pub async fn list_route(
    State(a): State<App>,
    Path(bot): Path<String>,
    headers: HeaderMap,
    Query(query): Query<ListQuery>,
    widget_read: Option<axum::Extension<crate::islands::own::SharedWidgetRead>>,
) -> ApiResult {
    crate::memory::check_bot_allowed(&a, &headers, &bot)?;
    let shared_widget = widget_read.is_some() && a.hooks.policy().shared(&a);
    list_for(a, bot, query, Some(&headers), shared_widget).await
}
pub async fn list(
    State(a): State<App>,
    Path(bot): Path<String>,
    Query(query): Query<ListQuery>,
) -> ApiResult {
    list_for(a, bot, query, None, false).await
}
async fn list_for(
    a: App,
    bot: String,
    query: ListQuery,
    headers: Option<&HeaderMap>,
    shared_widget: bool,
) -> ApiResult {
    let status = query.status.as_deref().unwrap_or("sent");
    if !["draft", "sent"].contains(&status) {
        return Err(bad("附件状态只能是 draft 或 sent"));
    }
    let c = a.read_db();
    let owner = bot_workbench::bot(&a, &c, &bot)?;
    if shared_widget && status == "draft" {
        return Ok(Json(json!({"attachments":[]})));
    }
    let restrict_member = !shared_widget
        && headers.is_some_and(|h| a.hooks.policy().shared(&a) && !a.hooks.policy().admin(h));
    // What was sent is the library; a draft is still in the owner's composer.
    if status == "sent" {
        special::walled(&c, &bot)?;
    } else {
        if restrict_member
            && !headers.is_some_and(|h| {
                a.hooks
                    .policy()
                    .central_can_see_thread(&a, h, &query.thread)
            })
        {
            return Err(missing());
        }
        validate_draft_thread(&c, &owner, &query.thread)?;
    }
    let draft_thread = (status == "draft").then_some(query.thread.as_str());
    let mut q = c.prepare(&format!(
        "SELECT {COLUMNS} FROM attachments a WHERE bot_id=?1 AND status=?2 AND (?3 IS NULL OR {DRAFT_THREAD}=?3) ORDER BY created_at,rowid"
    ))?;
    let mut attachments = q
        .query_map(params![bot, status, draft_thread], metadata)?
        .collect::<Result<Vec<_>, _>>()?;
    if shared_widget {
        let mut visible = Vec::with_capacity(attachments.len());
        for file in attachments {
            let id = file["id"].as_str().unwrap_or_default();
            if !attachment_in(&c, id, |thread| thread.starts_with("u-"))? {
                visible.push(file);
            }
        }
        attachments = visible;
    } else if restrict_member && status == "sent" {
        let h = headers.expect("restrict_member implies headers");
        let mut visible = Vec::with_capacity(attachments.len());
        for file in attachments {
            let id = file["id"].as_str().unwrap_or_default();
            if attachment_in(&c, id, |thread| {
                a.hooks.policy().central_can_see_thread(&a, h, thread)
            })? {
                visible.push(file);
            }
        }
        attachments = visible;
    }
    // The library shows both ways: what the bot put in the chat came through send_file.
    // Drafts are only ever the owner's: share() saves what a bot sends as 'sent'.
    let theirs: HashSet<String> = if status == "sent" {
        c.prepare("SELECT json_extract(data,'$.file.id') FROM events WHERE kind='bot_file' AND json_extract(data,'$.file.bot_id')=?1")?
            .query_map([&bot], |r| r.get(0))?
            .collect::<Result<_, _>>()?
    } else {
        HashSet::new()
    };
    for file in &mut attachments {
        let from = if theirs.contains(file["id"].as_str().unwrap_or_default()) {
            "bot"
        } else {
            "owner"
        };
        file["from"] = json!(from);
    }
    Ok(Json(json!({"attachments":attachments})))
}
pub async fn delete(
    State(a): State<App>,
    Path((bot, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> ApiResult {
    crate::memory::check_bot_allowed(&a, &headers, &bot)?;
    tokio::task::spawn_blocking(move || -> ApiResult {
        let c = a.db.lock().unwrap();
        let file = get(&c, &bot, &id)?;
        mine(&a, &c, &headers, &id)?;
        if file["status"] != "draft" {
            return Err(conflict("已发送的附件会保留，不能删除"));
        }
        let project = bot_workbench::bot(&a, &c, &bot)?;
        if let Some(path) = file["stored_path"].as_str() {
            let filename = file["filename"].as_str().unwrap();
            let thread = attachment_thread(&c, &id)?;
            if attachment_home(&a, &thread)?.is_none()
                && a.hooks.execution().returning(&a, &c, &bot)?
            {
                return Err(conflict(bot_workbench::WORK_COPYING));
            }
            let dir =
                attachment_parent(&a, project["project"].as_str().unwrap(), &thread)?.join(&id);
            let relative = stored_relative(&a, &thread, path)?;
            if relative != FsPath::new(ATTACHMENTS).join(&id).join(filename) {
                return Err(bad("附件路径无效"));
            }
            let dir =
                workspace_files::PinnedPath::entry(&dir).map_err(|_| bad("没能删除附件文件"))?;
            match std::fs::remove_dir_all(dir.as_path()) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err(bad("没能删除附件文件")),
            }
        }
        c.execute(
            "DELETE FROM attachments WHERE bot_id=?1 AND id=?2 AND status='draft'",
            params![bot, id],
        )?;
        Ok(Json(json!({"deleted":true,"id":id})))
    })
    .await
    .map_err(|_| bad("没能删除附件文件"))?
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DownloadQuery {
    #[serde(default)]
    inline: bool,
}
fn image_type(filename: &str) -> Option<&'static str> {
    // SVG stays out: it can carry scripts, so it is only ever a download.
    match filename.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}
fn file_response(bytes: Vec<u8>, filename: &str, inline: bool) -> Response {
    let image = image_type(filename).filter(|_| inline);
    let mut response = bytes.into_response();
    let headers = response.headers_mut();
    headers.insert(
        "content-type",
        image.unwrap_or("application/octet-stream").parse().unwrap(),
    );
    // Never interpolate the untrusted original filename into response headers.
    headers.insert(
        "content-disposition",
        if image.is_some() {
            "inline".parse().unwrap()
        } else {
            "attachment; filename=\"attachment\"".parse().unwrap()
        },
    );
    headers.insert("x-content-type-options", "nosniff".parse().unwrap());
    headers.insert("cache-control", "no-store".parse().unwrap());
    response
}
/// Resolves a project-relative path, refusing anything that ends up outside the project.
pub fn inside(a: &App, project: &str, relative: &str) -> Result<PathBuf, ApiError> {
    let path = FsPath::new(relative);
    if path
        .components()
        .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(bad("路径必须在 Bot 的工作目录里"));
    }
    if a.hooks.policy().member(a).is_some() {
        let root = FsPath::new(project);
        a.hooks
            .execution()
            .workload_child(&a.workspace_root, root, true)
            .map_err(|_| missing())?;
        workspace_files::check_workspace_entry(root, path)?;
        return Ok(root.join(path));
    }
    let root = FsPath::new(project).canonicalize().map_err(|_| missing())?;
    let target = root.join(path).canonicalize().map_err(|_| missing())?;
    if !target.starts_with(&root) {
        return Err(bad("路径必须在 Bot 的工作目录里"));
    }
    Ok(target)
}
pub async fn download(
    State(a): State<App>,
    Path((bot, id)): Path<(String, String)>,
    Query(query): Query<DownloadQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    crate::memory::check_bot_allowed(&a, &headers, &bot)?;
    mine(&a, &a.read_db(), &headers, &id)?;
    let (filename, bytes) = load(&a, &bot, &id, false).await?;
    Ok(file_response(bytes, &filename, query.inline))
}
pub async fn bytes(a: &App, bot: &str, id: &str) -> Result<Vec<u8>, ApiError> {
    Ok(load(a, bot, id, true).await?.1)
}
async fn load(a: &App, bot: &str, id: &str, for_chat: bool) -> Result<(String, Vec<u8>), ApiError> {
    let (file, project, thread, content) = {
        let c = a.read_db();
        let file = get(&c, bot, id)?;
        let project = bot_workbench::bot(a, &c, bot)?["project"]
            .as_str()
            .unwrap()
            .to_owned();
        let content: Vec<u8> = c.query_row(
            "SELECT content FROM attachments WHERE bot_id=?1 AND id=?2",
            params![bot, id],
            |r| r.get(0),
        )?;
        (file, project, attachment_thread(&c, id)?, content)
    };
    let bytes = match file["stored_path"].as_str() {
        Some(path) => read_stored(a, &project, &thread, path).await?,
        None => content,
    };
    // Hash the very buffer we hand off, outside the DB lock and the async worker.
    tokio::task::spawn_blocking(move || {
        let name = file["filename"].as_str().unwrap();
        if for_chat {
            check_chat_file(name, &bytes)?;
        }
        if file["size_bytes"].as_u64() != Some(bytes.len() as u64)
            || file["sha256"] != content_sha256(&bytes)
        {
            return Err(conflict("上传文件已变更，请重新提交。"));
        }
        Ok((name.to_owned(), bytes))
    })
    .await
    .map_err(|_| missing())?
}
/// Interpret a stored path only in its original storage scope. The relative form also names
/// the file in an authorized desktop's local copy of the Bot's folder.
pub fn stored_relative<'a>(a: &App, thread: &str, path: &'a str) -> Result<&'a FsPath, ApiError> {
    let path = FsPath::new(path);
    let relative = if path.is_absolute() {
        let home = attachment_home(a, thread)?.ok_or_else(missing)?;
        path.strip_prefix(home).map_err(|_| missing())?
    } else {
        path
    };
    if relative
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
        || !relative.starts_with(ATTACHMENTS)
    {
        return Err(missing());
    }
    Ok(relative)
}

pub async fn read_stored(
    a: &App,
    project: &str,
    thread: &str,
    path: &str,
) -> Result<Vec<u8>, ApiError> {
    let relative = stored_relative(a, thread, path)?.to_owned();
    let root = if FsPath::new(path).is_absolute() {
        attachment_home(a, thread)?.ok_or_else(missing)?
    } else {
        let a = a.clone();
        let project = project.to_owned();
        tokio::task::spawn_blocking(move || inside(&a, &project, ""))
            .await
            .map_err(|_| missing())??
    };
    Ok(workspace_files::read_under(root, relative).await?.1)
}

/// The bot's folder, for the library. A special bot's holds who it is and what it remembers, so
/// it is not shown, like the rest of its library.
pub fn workspace(a: &crate::App, c: &Connection, bot: &str) -> Result<String, ApiError> {
    special::walled(c, bot)?;
    Ok(bot_workbench::bot(a, c, bot)?["project"]
        .as_str()
        .unwrap()
        .to_owned())
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileQuery {
    #[serde(default)]
    path: String,
    #[serde(default)]
    inline: bool,
}
#[derive(Debug)]
pub struct Prepared {
    pub metadata: Value,
    pub path: String,
    pub id: String,
}

/// A selected library item may predate upload screening. Read its current bytes without
/// holding the database lock. Submission rechecks the links in its own transaction.
pub(super) async fn check_for_message(
    a: &App,
    bot_id: &str,
    thread: &str,
    ids: &[String],
    member: bool,
) -> Result<(), ApiError> {
    if ids.is_empty() {
        return Ok(());
    }
    let (project, prepared) = {
        let c = a.read_db();
        let bot = bot_workbench::bot(a, &c, bot_id)?;
        let project = bot["project"].as_str().unwrap_or_default().to_owned();
        bot_workbench::validate_thread(&c, bot_id, thread)?;
        if member {
            only_in(&c, ids, thread)?;
        }
        let prepared = prepare(&c, &bot, thread, ids)?;
        (project, prepared)
    };
    let mut workspace_root: Option<PathBuf> = None;
    for item in &prepared {
        let meta = &item.metadata;
        let fast_draft = meta["status"] == "draft"
            && meta["sha256"].as_str().is_some_and(|s| !s.is_empty())
            && meta["stored_path"].as_str().is_some()
            && meta["size_bytes"].as_u64().is_some();
        if fast_draft {
            let stored = meta["stored_path"].as_str().unwrap();
            let expected_size = meta["size_bytes"].as_u64().unwrap();
            if let Ok(relative) = stored_relative(a, thread, stored) {
                let relative = relative.to_owned();
                let root = if FsPath::new(stored).is_absolute() {
                    attachment_home(a, thread)?.ok_or_else(missing)?
                } else if let Some(cached) = &workspace_root {
                    cached.clone()
                } else {
                    let a_io = a.clone();
                    let project_io = project.clone();
                    let resolved =
                        tokio::task::spawn_blocking(move || inside(&a_io, &project_io, ""))
                            .await
                            .map_err(|_| missing())??;
                    workspace_root = Some(resolved.clone());
                    resolved
                };
                let verified = tokio::task::spawn_blocking(move || -> bool {
                    let mut cur = root;
                    let mut parts = relative.components().peekable();
                    while let Some(part) = parts.next() {
                        cur.push(part);
                        let Ok(stat) = std::fs::symlink_metadata(&cur) else {
                            return false;
                        };
                        if workspace_files::is_link(&stat) {
                            return false;
                        }
                        if parts.peek().is_some() {
                            if !stat.file_type().is_dir() {
                                return false;
                            }
                        } else {
                            return stat.file_type().is_file() && stat.len() == expected_size;
                        }
                    }
                    false
                })
                .await
                .unwrap_or(false);
                if verified {
                    continue;
                }
            }
        }
        bytes(a, bot_id, &item.id).await?;
    }
    Ok(())
}

pub fn prepare(
    c: &Connection,
    bot: &Value,
    thread: &str,
    ids: &[String],
) -> Result<Vec<Prepared>, ApiError> {
    if ids.len() > COUNT_LIMIT {
        return Err(bad("最多发送 10 个附件"));
    }
    let bot_id = bot["id"].as_str().unwrap();
    let project = bot["project"].as_str().unwrap();
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for id in ids {
        if !seen.insert(id) {
            return Err(bad("附件 ID 不能重复"));
        }
        let metadata = get(c, bot_id, id)?;
        let private = metadata["stored_path"]
            .as_str()
            .is_some_and(|p| FsPath::new(p).is_absolute());
        if (private || metadata["status"] == "draft") && attachment_thread(c, id)? != thread {
            return Err(missing());
        }
        let path = match metadata["stored_path"].as_str() {
            Some(path) => path.to_owned(),
            None if project.is_empty() => metadata["filename"].as_str().unwrap().to_owned(),
            None => return Err(bad("附件文件不见了，请重新上传")),
        };
        result.push(Prepared {
            path,
            id: id.clone(),
            metadata,
        });
    }
    Ok(result)
}
/// Caller owns the enclosing message/task transaction, so marking and linking are atomic.
pub fn attach(c: &Connection, task: &str, items: &[Prepared]) -> Result<(), ApiError> {
    let bot: String = c.query_row("SELECT bot_id FROM tasks WHERE id=?1", [task], |r| r.get(0))?;
    for (position, item) in items.iter().enumerate() {
        let owns: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM attachments WHERE id=?1 AND bot_id=?2)",
            params![item.id, bot],
            |r| r.get(0),
        )?;
        if !owns {
            return Err(conflict("这个附件不属于这个 Bot"));
        }
        c.execute(
            "UPDATE attachments SET status='sent' WHERE id=?1 AND bot_id=?2 AND status='draft'",
            params![item.id, bot],
        )?;
        c.execute(
            "INSERT INTO task_attachments(task_id,attachment_id,position) VALUES(?1,?2,?3)",
            params![task, item.id, position as i64],
        )?;
    }
    Ok(())
}
/// A group's files for one message, copied into a member's directory where its engine can open
/// them.
pub fn hand_over(
    a: &App,
    c: &Connection,
    task: &str,
    project: &str,
) -> rusqlite::Result<Vec<String>> {
    let (_, source, _) = task_context::get(c, task)?;
    if (!source.is_empty() && inside(a, &source, "").is_err()) || inside(a, project, "").is_err() {
        return Ok(Vec::new());
    }
    let mut q = c.prepare("SELECT a.id,a.filename,a.content FROM task_attachments t JOIN attachments a ON a.id=t.attachment_id WHERE t.task_id=?1 ORDER BY t.position")?;
    let rows = q.query_map([task], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Vec<u8>>(2)?,
        ))
    })?;
    let mut paths = Vec::new();
    for row in rows {
        let (id, filename, bytes) = row?;
        if check_chat_file(&filename, &bytes).is_err() {
            continue;
        }
        // Bots can share a directory, and then the first one already brought it.
        let path = format!(".genmubot/attachments/{id}/{filename}");
        if FsPath::new(project).join(&path).exists() {
            paths.push(path);
            continue;
        }
        match store(a, project, "", &id, &filename, &bytes) {
            Ok(path) => paths.push(path),
            Err(e) => eprintln!("group file {id} not copied: {}", e.1),
        }
    }
    Ok(paths)
}
pub fn for_task(c: &Connection, task: &str) -> rusqlite::Result<Vec<Value>> {
    let mut q = c.prepare_cached(&format!("SELECT {COLUMNS} FROM task_attachments ta JOIN attachments a ON a.id=ta.attachment_id WHERE ta.task_id=?1 ORDER BY ta.position"))?;
    let rows = q.query_map([task], metadata)?.collect();
    rows
}

pub fn for_tasks(
    c: &Connection,
    task_ids: &[&str],
) -> rusqlite::Result<HashMap<String, Vec<Value>>> {
    if task_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut q = c.prepare_cached(&format!(
        "SELECT ta.task_id,{COLUMNS}
         FROM task_attachments ta
         JOIN attachments a ON a.id=ta.attachment_id
         WHERE ta.task_id IN (SELECT value FROM json_each(?1))
         ORDER BY ta.task_id,ta.position",
    ))?;
    let mut out: HashMap<String, Vec<Value>> = HashMap::new();
    let mut rows = q.query([json!(task_ids).to_string()])?;
    while let Some(r) = rows.next()? {
        let task_id: String = r.get(0)?;
        out.entry(task_id).or_default().push(metadata_at(r, 1)?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
