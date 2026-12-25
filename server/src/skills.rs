//! Market › Skills: every Bot's `skills/*.md` in one list, and one more added from a GitHub link.
//! A skill is a page the Bot reads when a task needs it (`memory::GUIDE`); it lives in the Bot's
//! own folder, so the list is read from there each time and nothing else keeps it.
use super::*;
use crate::attachments::workspace_files;
use rusqlite::OptionalExtension;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write as _;

/// A skill's text is a page of instructions; no bigger than the space opens and saves for it.
const MAX_BYTES: usize = crate::memory::BOT_LIMIT;
const SHARED_PROMPT_LIMIT: usize = 16 * 1024;
const SHARED_VERBATIM_LIMIT: usize = 3_072;
const SKILL_SUMMARY_MAX_CHARS: usize = 140;
pub(crate) const LOCAL_SKILLS_INDEX_LIMIT: usize = 2 * 1024;
const MAX_SHARED_SKILLS: usize = 200;

pub fn init(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS shared_skills(
            name TEXT PRIMARY KEY,
            content TEXT NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 1,
            updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
        );
        CREATE TABLE IF NOT EXISTS bot_disabled_skills(
            bot_id TEXT NOT NULL,
            skill TEXT NOT NULL,
            PRIMARY KEY(bot_id, skill)
        );",
    )
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/skills", get(list))
        .route("/api/skills/github", post(from_github))
        .route(
            "/api/shared-skills",
            get(list_shared)
                .post(create_shared)
                .layer(axum::extract::DefaultBodyLimit::max(MAX_BYTES * 2 + 4096)),
        )
        .route(
            "/api/shared-skills/{name}",
            axum::routing::patch(update_shared)
                .delete(delete_shared)
                .layer(axum::extract::DefaultBodyLimit::max(MAX_BYTES * 2 + 4096)),
        )
        .route(
            "/api/bots/{id}/skills/{name}",
            axum::routing::patch(set_bot_skill_enabled),
        )
        .route("/api/bots/{id}/skills/{name}/share", post(share_bot_skill))
}

fn is_windows_reserved_stem(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("");
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn validate_skill_name(name: &str) -> Result<(), ApiError> {
    if name.is_empty()
        || name.trim() != name
        || name.chars().count() > 80
        || name.chars().any(char::is_control)
        || name.ends_with('.')
        || name.contains("..")
        || name.contains(['/', '\\', '\0', '<', '>', ':', '"', '|', '?', '*'])
        || is_windows_reserved_stem(name)
        || !crate::bot_package::allowed(&format!("skills/{name}.md"))
    {
        return Err(bad("技能名称不可用"));
    }
    Ok(())
}

fn check_shared_skill_cap(c: &Connection, name: &str) -> Result<(), ApiError> {
    let exists: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM shared_skills WHERE name=?1)",
        [name],
        |r| r.get(0),
    )?;
    if exists {
        return Ok(());
    }
    let count: i64 = c.query_row("SELECT COUNT(*) FROM shared_skills", [], |r| r.get(0))?;
    if count >= MAX_SHARED_SKILLS as i64 {
        return Err(bad("文件太多"));
    }
    Ok(())
}

fn validate_skill_content(content: &str) -> Result<(), ApiError> {
    if content.len() > MAX_BYTES || content.contains('\0') {
        return Err(bad("技能内容最大 64 KB"));
    }
    Ok(())
}

fn check_bot_visible(c: &Connection, bot: &str) -> Result<(), ApiError> {
    let exists: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM bots b LEFT JOIN bot_metadata m ON m.bot_id=b.id WHERE b.id=?1 AND m.deleted_at IS NULL)",
        [bot],
        |r| r.get(0),
    )?;
    if !exists {
        return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个 Bot".into()));
    }
    if crate::special::is(c, bot)? {
        return Err(ApiError(StatusCode::FORBIDDEN, "这份内容不对你开放".into()));
    }
    Ok(())
}

fn shared_skill_json(name: &str, content: &str, enabled: bool, updated_at: &str) -> Value {
    let (title, description) = summary(content, name);
    json!({
        "name": name,
        "title": title,
        "description": description,
        "content": content,
        "enabled": enabled,
        "updated_at": updated_at,
    })
}

fn query_shared_skills(c: &Connection) -> rusqlite::Result<Vec<Value>> {
    let mut stmt = c.prepare(
        "SELECT name, content, enabled, updated_at FROM shared_skills ORDER BY name ASC LIMIT ?1",
    )?;
    let rows = stmt
        .query_map([MAX_SHARED_SKILLS as i64], |r| {
            let name: String = r.get(0)?;
            let content: String = r.get(1)?;
            let enabled: i64 = r.get(2)?;
            let updated_at: String = r.get(3)?;
            Ok(shared_skill_json(
                &name,
                &content,
                enabled != 0,
                &updated_at,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn load_shared_skill(c: &Connection, name: &str) -> rusqlite::Result<Option<Value>> {
    c.query_row(
        "SELECT name, content, enabled, updated_at FROM shared_skills WHERE name=?1",
        [name],
        |r| {
            let name: String = r.get(0)?;
            let content: String = r.get(1)?;
            let enabled: i64 = r.get(2)?;
            let updated_at: String = r.get(3)?;
            Ok(shared_skill_json(
                &name,
                &content,
                enabled != 0,
                &updated_at,
            ))
        },
    )
    .optional()
}

pub fn disabled_for_bot(c: &Connection, bot: &str) -> rusqlite::Result<HashSet<String>> {
    let mut stmt = c.prepare("SELECT skill FROM bot_disabled_skills WHERE bot_id=?1")?;
    let set = stmt
        .query_map([bot], |r| {
            let skill: String = r.get(0)?;
            Ok(skill.to_ascii_lowercase())
        })?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    Ok(set)
}

pub fn enabled_shared_skills(c: &Connection) -> rusqlite::Result<Vec<(String, String)>> {
    let mut stmt = c.prepare(
        "SELECT name, content FROM shared_skills WHERE enabled=1 ORDER BY name ASC LIMIT ?1",
    )?;
    let rows = stmt
        .query_map([MAX_SHARED_SKILLS as i64], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn one_line_skill_summary(meta: &SkillMetadata) -> String {
    let raw = meta
        .fm_description
        .as_deref()
        .or(meta.first_prose.as_deref())
        .or(meta.fm_title.as_deref())
        .or(meta.heading.as_deref())
        .unwrap_or_default();
    let single_line = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    clip_chars(&single_line, SKILL_SUMMARY_MAX_CHARS)
}

fn format_shared_prompt(
    rows: Vec<(String, String)>,
    excluded: &HashSet<String>,
    can_read: bool,
) -> String {
    let active: Vec<(String, String)> = rows
        .into_iter()
        .filter(|(name, _)| !excluded.contains(&name.to_ascii_lowercase()))
        .collect();
    if active.is_empty() {
        return String::new();
    }

    let verbatim_bytes: usize = active
        .iter()
        .enumerate()
        .map(|(idx, (name, content))| {
            usize::from(idx > 0) + 4 + name.len() + content.trim().len() + 1
        })
        .sum();

    let mut out = String::new();
    if verbatim_bytes <= SHARED_VERBATIM_LIMIT {
        for (name, content) in active {
            let block = format!("## {name}\n{}\n", content.trim());
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&block);
        }
        return out.trim_end().to_owned();
    }

    const SHARED_COMPACT_HINT: &str =
        "执行下方共享技能前，先调用 shared_skill_read({\"name\": \"...\"}) 读取完整步骤。";
    if can_read {
        out.push_str(SHARED_COMPACT_HINT);
    }
    for (name, content) in active {
        let meta = parse_markdown_metadata(&content);
        let summary_line = one_line_skill_summary(&meta);
        let line = if summary_line.is_empty() {
            format!("- **{name}**")
        } else {
            format!("- **{name}**: {summary_line}")
        };
        let sep = usize::from(!out.is_empty());
        if out.len() + sep + line.len() > SHARED_PROMPT_LIMIT {
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&line);
    }
    out
}

fn format_local_skills_index(scanned: &[ScannedSkill]) -> String {
    if scanned.is_empty() {
        return String::new();
    }
    let mut lines = Vec::new();
    for skill in scanned {
        if !crate::bot_package::allowed(&format!("skills/{}", skill.file)) {
            continue;
        }
        let summary_line = one_line_skill_summary(&skill.meta);
        let line = if summary_line.is_empty() {
            format!("- **{}** (`skills/{}`)", skill.stem, skill.file)
        } else {
            format!(
                "- **{}** (`skills/{}`): {summary_line}",
                skill.stem, skill.file
            )
        };
        lines.push(line);
    }
    lines.join("\n")
}

fn collect_skill_hashes(scanned: &[ScannedSkill]) -> BTreeMap<String, String> {
    let mut hashes = BTreeMap::new();
    for skill in scanned {
        if crate::bot_package::allowed(&format!("skills/{}", skill.file)) {
            hashes.insert(skill.stem.clone(), skill.sha256.clone());
        }
    }
    hashes
}

#[cfg(test)]
pub(crate) fn scan_local_skills_index(root: &std::path::Path) -> String {
    let scanned = read_workspace_skills(root, MAX_SHARED_SKILLS, MAX_BYTES as u64);
    format_local_skills_index(&scanned)
}

pub(crate) fn scan_local_skills_and_hashes(
    root: &std::path::Path,
    strict: bool,
) -> Option<(String, BTreeMap<String, String>)> {
    let resolved = resolve_workspace_root(root, strict).ok()?;
    let scanned = read_workspace_skills_resolved(&resolved, MAX_SHARED_SKILLS, MAX_BYTES as u64);
    let index = format_local_skills_index(&scanned);
    let hashes = collect_skill_hashes(&scanned);
    Some((index, hashes))
}

pub(crate) fn scan_workspace_skill_hashes(
    root: &std::path::Path,
    strict: bool,
) -> BTreeMap<String, String> {
    scan_local_skills_and_hashes(root, strict)
        .map(|(_, hashes)| hashes)
        .unwrap_or_default()
}

pub(crate) fn filter_local_skills_index(raw_index: &str, excluded: &HashSet<String>) -> String {
    if raw_index.trim().is_empty() {
        return String::new();
    }
    let mut out = String::new();
    for line in raw_index.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let stem = trimmed
            .strip_prefix("- **")
            .and_then(|rest| rest.split_once("**"))
            .map(|(name, _)| name);
        if stem.is_some_and(|s| excluded.contains(&s.to_ascii_lowercase())) {
            continue;
        }
        let sep = usize::from(!out.is_empty());
        if out.len() + sep + trimmed.len() > LOCAL_SKILLS_INDEX_LIMIT {
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(trimmed);
    }
    out
}

#[cfg(test)]
pub fn shared_prompt_text(c: &Connection) -> rusqlite::Result<String> {
    let rows = enabled_shared_skills(c)?;
    Ok(format_shared_prompt(rows, &HashSet::new(), true))
}

pub fn shared_prompt_text_for_bot(c: &Connection, bot: &str) -> rusqlite::Result<String> {
    let rows = enabled_shared_skills(c)?;
    if rows.is_empty() {
        return Ok(String::new());
    }
    let disabled = disabled_for_bot(c, bot)?;
    // The built-in Bots and an engine without Genmubot tools cannot call `shared_skill_read`.
    let (provider, managed): (String, bool) = c.query_row(
        "SELECT provider,EXISTS(SELECT 1 FROM managed_bot_workspaces w
             WHERE w.bot_id=bots.id AND w.project=bots.project)
         FROM bots WHERE id=?1",
        [bot],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let can_read = !crate::special::is(c, bot)?
        && !crate::runner::project_tools_unavailable(&provider, managed);
    Ok(format_shared_prompt(rows, &disabled, can_read))
}

pub fn disabled_prompt_text(c: &Connection, bot: &str) -> rusqlite::Result<String> {
    let mut stmt =
        c.prepare("SELECT skill FROM bot_disabled_skills WHERE bot_id=?1 ORDER BY skill ASC")?;
    let names = stmt
        .query_map([bot], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if names.is_empty() {
        return Ok(String::new());
    }
    let list: Vec<String> = names
        .into_iter()
        .map(|n| format!("skills/{n}.md"))
        .collect();
    Ok(list.join("、"))
}

async fn list_shared(State(a): State<App>) -> ApiResult {
    let skills = query_shared_skills(&a.read_db())?;
    Ok(Json(json!({ "skills": skills })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateSharedSkill {
    name: String,
    content: String,
    #[serde(default)]
    enabled: Option<bool>,
}

async fn create_shared(State(a): State<App>, Json(body): Json<CreateSharedSkill>) -> ApiResult {
    validate_skill_name(&body.name)?;
    validate_skill_content(&body.content)?;
    let enabled = body.enabled.unwrap_or(true);
    let c = a.db.lock().unwrap();
    check_shared_skill_cap(&c, &body.name)?;
    c.execute(
        "INSERT INTO shared_skills(name, content, enabled, updated_at)
         VALUES(?1, ?2, ?3, strftime('%Y-%m-%dT%H:%M:%fZ','now'))
         ON CONFLICT(name) DO UPDATE SET
           content=excluded.content,
           enabled=excluded.enabled,
           updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')",
        params![body.name, body.content, i64::from(enabled)],
    )?;
    let skill = load_shared_skill(&c, &body.name)?
        .ok_or_else(|| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "没能保存共享技能".into()))?;
    Ok(Json(skill))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateSharedSkill {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    enabled: Option<bool>,
}

async fn update_shared(
    State(a): State<App>,
    Path(name): Path<String>,
    Json(body): Json<UpdateSharedSkill>,
) -> ApiResult {
    validate_skill_name(&name)?;
    if let Some(content) = &body.content {
        validate_skill_content(content)?;
    }
    let c = a.db.lock().unwrap();
    let existing: Option<(String, i64)> = c
        .query_row(
            "SELECT content, enabled FROM shared_skills WHERE name=?1",
            [&name],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((old_content, old_enabled)) = existing else {
        return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个共享技能".into()));
    };
    let next_content = body.content.unwrap_or(old_content);
    let next_enabled = body.enabled.map_or(old_enabled, i64::from);
    c.execute(
        "UPDATE shared_skills SET content=?1, enabled=?2, updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
         WHERE name=?3",
        params![next_content, next_enabled, name],
    )?;
    let skill = load_shared_skill(&c, &name)?
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "找不到这个共享技能".into()))?;
    Ok(Json(skill))
}

async fn delete_shared(State(a): State<App>, Path(name): Path<String>) -> ApiResult {
    validate_skill_name(&name)?;
    let c = a.db.lock().unwrap();
    let removed = c.execute("DELETE FROM shared_skills WHERE name=?1", [&name])?;
    if removed == 0 {
        return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个共享技能".into()));
    }
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToggleBotSkill {
    enabled: bool,
}

async fn set_bot_skill_enabled(
    State(a): State<App>,
    Path((bot, name)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<ToggleBotSkill>,
) -> ApiResult {
    crate::memory::check_bot_allowed(&a, &headers, &bot)?;
    validate_skill_name(&name)?;
    let c = a.db.lock().unwrap();
    check_bot_visible(&c, &bot)?;
    if body.enabled {
        c.execute(
            "DELETE FROM bot_disabled_skills WHERE bot_id=?1 AND lower(skill)=lower(?2)",
            params![bot, name],
        )?;
    } else {
        c.execute(
            "INSERT OR IGNORE INTO bot_disabled_skills(bot_id, skill) VALUES(?1, ?2)",
            params![bot, name],
        )?;
    }
    Ok(Json(json!({ "ok": true, "enabled": body.enabled })))
}

fn resolve_workspace_root(
    root: &std::path::Path,
    strict: bool,
) -> Result<std::path::PathBuf, ApiError> {
    if strict || workspace_files::shared_fs() {
        return Ok(root.to_path_buf());
    }
    let meta = std::fs::symlink_metadata(root).map_err(|_| bad("这个 Bot 的技能文件夹不可用"))?;
    if !meta.is_dir() || workspace_files::is_link(&meta) {
        return Err(bad("这个 Bot 的技能文件夹不可用"));
    }
    root.canonicalize()
        .map_err(|_| bad("这个 Bot 的技能文件夹不可用"))
}

fn read_bot_skill_secure(
    root: &std::path::Path,
    file_name: &str,
    strict: bool,
) -> Result<String, ApiError> {
    let resolved_root = resolve_workspace_root(root, strict)?;
    let root_fd = workspace_files::open_workspace_root(&resolved_root)
        .map_err(|_| bad("这个 Bot 的技能文件夹不可用"))?;
    let dir_fd = workspace_files::open_workspace_list_dir(&root_fd, std::ffi::OsStr::new("skills"))
        .map_err(|_| {
            if std::fs::symlink_metadata(resolved_root.join("skills"))
                .is_ok_and(|meta| !meta.is_dir() || workspace_files::is_link(&meta))
            {
                bad("这个 Bot 的技能文件夹不可用")
            } else {
                ApiError(StatusCode::NOT_FOUND, "找不到这个技能".into())
            }
        })?;
    let file =
        workspace_files::open_workspace_child(&dir_fd, std::ffi::OsStr::new(file_name), false)
            .map_err(|_| {
                if std::fs::symlink_metadata(resolved_root.join("skills").join(file_name))
                    .is_ok_and(|meta| !meta.is_file() || workspace_files::is_link(&meta))
                {
                    bad("这个 Bot 的技能文件夹不可用")
                } else {
                    ApiError(StatusCode::NOT_FOUND, "找不到这个技能".into())
                }
            })?;
    let meta = file
        .metadata()
        .map_err(|_| bad("这个 Bot 的技能文件夹不可用"))?;
    if !meta.is_file() {
        return Err(bad("这个 Bot 的技能文件夹不可用"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if workspace_files::shared_fs() && meta.nlink() != 1 {
            return Err(bad("这个 Bot 的技能文件夹不可用"));
        }
    }
    let bytes = workspace_files::bounded_bytes(file, MAX_BYTES as u64, "技能内容最大 64 KB")?;
    String::from_utf8(bytes).map_err(|_| bad("这个文件不是文字"))
}

async fn share_bot_skill(
    State(a): State<App>,
    Path((bot, name)): Path<(String, String)>,
    headers: HeaderMap,
) -> ApiResult {
    crate::memory::check_bot_allowed(&a, &headers, &bot)?;
    validate_skill_name(&name)?;
    let skills_dir = {
        let c = a.read_db();
        check_bot_visible(&c, &bot)?;
        crate::memory::file(&c, &bot, "skills")?
    };
    let root = skills_dir
        .parent()
        .map(std::path::Path::to_path_buf)
        .ok_or_else(|| bad("这个 Bot 的技能文件夹不可用"))?;
    let strict = a.hooks.policy().member(&a).is_some();
    let file_name = format!("{name}.md");
    let content =
        tokio::task::spawn_blocking(move || read_bot_skill_secure(&root, &file_name, strict))
            .await
            .map_err(|_| bad("这个 Bot 的技能文件夹不可用"))??;
    validate_skill_content(&content)?;

    let c = a.db.lock().unwrap();
    check_shared_skill_cap(&c, &name)?;
    c.execute(
        "INSERT INTO shared_skills(name, content, enabled, updated_at)
         VALUES(?1, ?2, 1, strftime('%Y-%m-%dT%H:%M:%fZ','now'))
         ON CONFLICT(name) DO UPDATE SET
           content=excluded.content,
           enabled=1,
           updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')",
        params![name, content],
    )?;
    let skill = load_shared_skill(&c, &name)?
        .ok_or_else(|| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "没能保存共享技能".into()))?;
    Ok(Json(skill))
}

struct ListSkillsDb {
    bot_dirs: Vec<(String, String, Option<std::path::PathBuf>)>,
    disabled: HashSet<(String, String)>,
    shared_skills: Vec<Value>,
}

fn list_skills_db(
    a: &App,
    headers: Option<&HeaderMap>,
    only: Option<&str>,
) -> Result<ListSkillsDb, ApiError> {
    let c = a.read_db();
    let mut bot_dirs = Vec::new();
    let shared_mode = a.hooks.policy().shared(a);
    for (bot, bot_name) in crate::space::visible_bots(&c, only)? {
        if shared_mode && headers.is_some_and(|h| !a.hooks.policy().central_bot_allowed(h, &bot)) {
            continue;
        }
        let skills_dir = crate::memory::file(&c, &bot, "skills").ok();
        bot_dirs.push((bot, bot_name, skills_dir));
    }
    let mut stmt =
        c.prepare("SELECT bot_id, skill FROM bot_disabled_skills WHERE ?1 IS NULL OR bot_id=?1")?;
    let disabled = stmt
        .query_map([only], |r| {
            let bot_id: String = r.get(0)?;
            let skill: String = r.get(1)?;
            Ok((bot_id, skill.to_ascii_lowercase()))
        })?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    let shared_skills = if only.is_some() {
        Vec::new()
    } else {
        query_shared_skills(&c)?
    };
    Ok(ListSkillsDb {
        bot_dirs,
        disabled,
        shared_skills,
    })
}

fn list_skills_fs(data: ListSkillsDb) -> Value {
    let mut skills = Vec::new();
    let mut bots = Vec::new();
    for (bot, bot_name, skills_dir) in data.bot_dirs {
        bots.push(json!({"id": bot, "name": bot_name}));
        let Some(skills_dir) = skills_dir else {
            continue;
        };
        let Some(pinned) = folder(&skills_dir) else {
            continue;
        };
        let Ok(entries) = std::fs::read_dir(pinned.as_path()) else {
            continue;
        };
        let mut pages: Vec<_> = entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let file = entry.file_name().into_string().ok()?;
                let stem = file.strip_suffix(".md")?.to_owned();
                let path = entry.path();
                #[cfg(windows)]
                let regular = std::fs::symlink_metadata(&path)
                    .is_ok_and(|meta| meta.is_file() && !workspace_files::is_link(&meta));
                #[cfg(not(windows))]
                let regular = entry.file_type().ok()?.is_file();
                (regular && crate::bot_package::allowed(&format!("skills/{file}")))
                    .then_some((stem, file, path))
            })
            .collect();
        pages.sort();
        for (stem, file, path) in pages {
            // Never through a link or a pipe the Bot left in the page's place since the listing.
            let text = read_skill(&path);
            let (title, description) = summary(text.as_deref().unwrap_or_default(), &stem);
            let enabled = !data
                .disabled
                .contains(&(bot.clone(), stem.to_ascii_lowercase()));
            skills.push(json!({
                "bot": bot,
                "bot_name": bot_name,
                "stem": stem,
                "name": title,
                "description": description,
                "path": format!("bots/{bot}/skills/{file}"),
                "enabled": enabled,
            }));
        }
    }
    json!({
        "skills": skills,
        "bots": bots,
        "shared_skills": data.shared_skills,
    })
}

#[derive(Default, serde::Deserialize)]
struct SkillScope {
    bot: Option<String>,
}

async fn list(
    State(a): State<App>,
    headers: HeaderMap,
    Query(scope): Query<SkillScope>,
) -> ApiResult {
    let data = list_skills_db(&a, Some(&headers), scope.bot.as_deref())?;
    let body = tokio::task::spawn_blocking(move || list_skills_fs(data))
        .await
        .map_err(|_| bad("没能读取技能列表"))?;
    Ok(Json(body))
}

#[cfg(all(test, target_os = "linux"))]
fn list_skills(a: &App, headers: Option<&HeaderMap>) -> ApiResult {
    Ok(Json(list_skills_fs(list_skills_db(a, headers, None)?)))
}

/// The Bot's skills folder, unless it was swapped for a link to anywhere.
fn folder(dir: &std::path::Path) -> Option<workspace_files::PinnedPath> {
    #[cfg(target_os = "linux")]
    if workspace_files::shared_fs() {
        return workspace_files::PinnedPath::directory(dir).ok();
    }
    let meta = std::fs::symlink_metadata(dir).ok()?;
    if !meta.is_dir() || workspace_files::is_link(&meta) {
        return None;
    }
    workspace_files::PinnedPath::directory(dir).ok()
}

/// Reads one skill page without following a link or blocking on a pipe.
fn read_skill(path: &std::path::Path) -> Option<String> {
    #[cfg(target_os = "linux")]
    if workspace_files::shared_fs() {
        let bytes = workspace_files::read_pinned_bytes(path, MAX_BYTES as u64).ok()?;
        return String::from_utf8(bytes).ok();
    }
    #[cfg(windows)]
    if std::fs::symlink_metadata(path)
        .is_ok_and(|meta| !meta.is_file() || workspace_files::is_link(&meta))
    {
        return None;
    }
    crate::attachments::read_text_no_follow(path, MAX_BYTES as u64)
}

/// A skill's name and one line about it: a `SKILL.md`'s front matter when it has one (`name`,
/// `description`), else its first heading and the first line of text under it.
fn summary(text: &str, stem: &str) -> (String, String) {
    let meta = parse_markdown_metadata(text);
    (
        meta.fm_name
            .or(meta.heading)
            .unwrap_or_else(|| stem.to_owned()),
        meta.fm_description
            .or(meta.first_prose)
            .unwrap_or_default()
            .chars()
            .take(200)
            .collect(),
    )
}

#[derive(Clone, Default)]
pub struct SkillMetadata {
    pub fm_name: Option<String>,
    pub fm_title: Option<String>,
    pub fm_description: Option<String>,
    pub heading: Option<String>,
    pub first_prose: Option<String>,
}

#[derive(Clone)]
pub struct ScannedSkill {
    pub stem: String,
    pub file: String,
    pub meta: SkillMetadata,
    pub estimated_tokens: u64,
    pub sha256: String,
}

fn skill_meta_display(
    meta: SkillMetadata,
    fallback: &str,
    allow_fm_name: bool,
    max_chars: usize,
) -> (String, String) {
    let title = meta
        .heading
        .or(meta.fm_title)
        .or_else(|| allow_fm_name.then_some(meta.fm_name).flatten())
        .unwrap_or_else(|| fallback.to_owned());
    let raw_summary = meta.fm_description.or(meta.first_prose).unwrap_or_default();
    (title, clip_chars(&raw_summary, max_chars))
}

const BOT_SKILL_LIMIT: usize = 100;

/// The title and token estimate of each workspace skill this Bot has on.
pub(crate) fn enabled_skill_tokens(
    root: &std::path::Path,
    disabled: &HashSet<String>,
) -> Vec<(String, u64)> {
    read_workspace_skills(root, BOT_SKILL_LIMIT, MAX_BYTES as u64)
        .into_iter()
        .filter(|skill| !disabled.contains(&skill.stem.to_ascii_lowercase()))
        .map(|skill| {
            let (title, _) = skill_meta_display(skill.meta, &skill.stem, false, 0);
            (title, skill.estimated_tokens)
        })
        .collect()
}

/// Lists local workspace skills and enabled shared skills for `GET /api/bots/{id}/skills`.
pub(crate) fn bot_skills_list(
    root: Option<&std::path::Path>,
    disabled: &HashSet<String>,
    shared_skills: Vec<(String, String)>,
) -> Vec<Value> {
    const BOT_SKILL_SUMMARY_CHARS: usize = 120;
    let mut items: Vec<Value> = root
        .map(|dir| {
            read_workspace_skills(dir, BOT_SKILL_LIMIT, MAX_BYTES as u64)
                .into_iter()
                .map(|skill| {
                    let enabled = !disabled.contains(&skill.stem.to_ascii_lowercase());
                    let (title, summary) =
                        skill_meta_display(skill.meta, &skill.stem, false, BOT_SKILL_SUMMARY_CHARS);
                    json!({
                        "name": skill.stem,
                        "file": format!("skills/{}", skill.file),
                        "title": title,
                        "summary": summary,
                        "enabled": enabled,
                        "shared": false,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let local_names: HashSet<String> = items
        .iter()
        .filter_map(|item| item["name"].as_str().map(str::to_ascii_lowercase))
        .collect();
    for (name, content) in shared_skills {
        if local_names.contains(&name.to_ascii_lowercase()) {
            continue;
        }
        let meta = parse_markdown_metadata(&content);
        let (title, summary) = skill_meta_display(meta, &name, true, BOT_SKILL_SUMMARY_CHARS);
        items.push(json!({
            "name": name,
            "file": format!("shared-skills/{name}.md"),
            "title": title,
            "summary": summary,
            "enabled": true,
            "shared": true,
        }));
    }
    items
}

#[derive(Clone, PartialEq, Eq)]
struct SkillFileStamp {
    len: u64,
    modified: Option<std::time::SystemTime>,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

#[derive(Clone)]
struct CachedWorkspaceSkill {
    stamp: SkillFileStamp,
    meta: SkillMetadata,
    estimated_tokens: u64,
    sha256: String,
}

const SKILL_CACHE_CAP: usize = 2048;

fn workspace_skill_cache(
) -> &'static std::sync::Mutex<HashMap<std::path::PathBuf, CachedWorkspaceSkill>> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<HashMap<std::path::PathBuf, CachedWorkspaceSkill>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

fn is_settled_mtime(modified: Option<std::time::SystemTime>) -> bool {
    modified
        .and_then(|m| std::time::SystemTime::now().duration_since(m).ok())
        .is_some_and(|age| age >= std::time::Duration::from_millis(50))
}

fn file_stamp(meta: &std::fs::Metadata) -> SkillFileStamp {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    SkillFileStamp {
        len: meta.len(),
        modified: meta.modified().ok(),
        #[cfg(unix)]
        dev: meta.dev(),
        #[cfg(unix)]
        ino: meta.ino(),
    }
}

/// Lists markdown skills under `<root>/skills/*.md` without following symlinks.
pub fn read_workspace_skills(
    root: &std::path::Path,
    max_count: usize,
    max_bytes: u64,
) -> Vec<ScannedSkill> {
    let Ok(resolved_root) = resolve_workspace_root(root, false) else {
        return Vec::new();
    };
    read_workspace_skills_resolved(&resolved_root, max_count, max_bytes)
}

fn read_workspace_skills_resolved(
    resolved_root: &std::path::Path,
    max_count: usize,
    max_bytes: u64,
) -> Vec<ScannedSkill> {
    let Ok(root_fd) = workspace_files::open_workspace_root(resolved_root) else {
        return Vec::new();
    };
    let Ok(skills_dir) =
        workspace_files::open_workspace_list_dir(&root_fd, std::ffi::OsStr::new("skills"))
    else {
        return Vec::new();
    };
    let Ok(mut names) = workspace_files::workspace_names_up_to(&skills_dir, max_count) else {
        return Vec::new();
    };
    names.sort();

    let skills_path = resolved_root.join("skills");
    let mut out = Vec::new();
    for os_name in names {
        let Some(filename) = os_name.to_str() else {
            continue;
        };
        if filename.starts_with('.') || filename.len() <= 3 {
            continue;
        }
        let split = filename.len() - 3;
        if !filename.is_char_boundary(split) || !filename[split..].eq_ignore_ascii_case(".md") {
            continue;
        }
        let stem = &filename[..split];
        if stem.is_empty() {
            continue;
        }
        let Ok(file) = workspace_files::open_workspace_child(&skills_dir, &os_name, false) else {
            continue;
        };
        let stamp = file
            .metadata()
            .ok()
            .filter(|m| m.is_file() && m.len() <= max_bytes)
            .map(|m| file_stamp(&m));
        let cache_key = skills_path.join(filename);
        if let Some(ref s) = stamp {
            if is_settled_mtime(s.modified) {
                if let Some(hit) = workspace_skill_cache()
                    .lock()
                    .unwrap()
                    .get(&cache_key)
                    .filter(|entry| &entry.stamp == s)
                    .cloned()
                {
                    out.push(ScannedSkill {
                        stem: stem.to_owned(),
                        file: filename.to_owned(),
                        estimated_tokens: hit.estimated_tokens,
                        meta: hit.meta,
                        sha256: hit.sha256,
                    });
                    continue;
                }
            }
        }
        let Ok(bytes) = workspace_files::bounded_bytes(file, max_bytes, "skill file too large")
        else {
            continue;
        };
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        let sha256 = format!("{:x}", Sha256::digest(text.as_bytes()));
        let estimated_tokens = crate::dev_context::estimate_text_tokens(&text);
        let meta = parse_markdown_metadata(&text);
        if let Some(s) = stamp.filter(|s| is_settled_mtime(s.modified)) {
            let mut cache = workspace_skill_cache().lock().unwrap();
            if cache.len() >= SKILL_CACHE_CAP {
                cache.clear();
            }
            cache.insert(
                cache_key,
                CachedWorkspaceSkill {
                    stamp: s,
                    meta: meta.clone(),
                    estimated_tokens,
                    sha256: sha256.clone(),
                },
            );
        }
        out.push(ScannedSkill {
            stem: stem.to_owned(),
            file: filename.to_owned(),
            estimated_tokens,
            meta,
            sha256,
        });
    }
    out.sort_by_key(|a| a.stem.to_lowercase());
    out
}

pub fn parse_markdown_metadata(raw: &str) -> SkillMetadata {
    let text = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let lines: Vec<&str> = text
        .lines()
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    let mut meta = SkillMetadata::default();
    let mut body_start = 0;

    if lines.first().is_some_and(|l| l.trim() == "---") {
        if let Some(close_rel) = lines[1..]
            .iter()
            .position(|l| matches!(l.trim(), "---" | "..."))
        {
            let mut front = lines[1..1 + close_rel].iter().peekable();
            while let Some(line) = front.next() {
                let Some((key, val)) = line.split_once(':') else {
                    continue;
                };
                let mut val = strip_yaml_quotes(val.trim());
                // `>` or `|`: the value is the indented lines below it.
                let block;
                if matches!(val, ">" | ">-" | ">+" | "|" | "|-" | "|+") {
                    let more = |l: &&&str| l.trim().is_empty() || l.starts_with([' ', '\t']);
                    block = std::iter::from_fn(|| front.next_if(more))
                        .map(|l| l.trim())
                        .filter(|l| !l.is_empty())
                        .collect::<Vec<_>>()
                        .join(" ");
                    val = &block;
                }
                if val.is_empty() {
                    continue;
                }
                match key.trim().to_ascii_lowercase().as_str() {
                    "name" if meta.fm_name.is_none() => meta.fm_name = Some(val.to_owned()),
                    "title" if meta.fm_title.is_none() => meta.fm_title = Some(val.to_owned()),
                    "description" if meta.fm_description.is_none() => {
                        meta.fm_description = Some(val.to_owned());
                    }
                    _ => {}
                }
            }
            body_start = close_rel + 2;
        }
    }

    for line in &lines[body_start..] {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(h1) = trimmed.strip_prefix("# ") {
            let h1 = h1.trim();
            if meta.heading.is_none() && !h1.is_empty() {
                meta.heading = Some(h1.to_owned());
            }
            continue;
        }
        if trimmed.starts_with('#') || trimmed == "---" {
            continue;
        }
        if meta.first_prose.is_none() {
            meta.first_prose = Some(trimmed.to_owned());
        }
        if meta.heading.is_some() && meta.first_prose.is_some() {
            break;
        }
    }
    meta
}

fn strip_yaml_quotes(value: &str) -> &str {
    if value.len() >= 2
        && ((value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('\'') && value.ends_with('\'')))
    {
        return value[1..value.len() - 1].trim();
    }
    value
}

pub fn clip_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_owned()
    } else if max_chars > 1 {
        let prefix: String = text.chars().take(max_chars - 1).collect();
        format!("{prefix}…")
    } else {
        text.chars().take(max_chars).collect()
    }
}

#[derive(Deserialize)]
struct FromGithub {
    bot: String,
    url: String,
}

/// Copies one skill from GitHub into a Bot's skills: a link to a Markdown file, or to a folder
/// that holds a `SKILL.md`. An existing skill of the same name is left as it is.
async fn from_github(
    State(a): State<App>,
    headers: HeaderMap,
    Json(body): Json<FromGithub>,
) -> ApiResult {
    crate::memory::check_bot_allowed(&a, &headers, &body.bot)?;
    let (raw, stem) = raw_url(&body.url)
        .ok_or_else(|| bad("请粘贴 GitHub 上的 .md 文件或含 SKILL.md 的文件夹链接"))?;
    let file = format!("{stem}.md");
    if !crate::bot_package::allowed(&format!("skills/{file}")) {
        return Err(bad("技能名称不可用"));
    }
    let dir = {
        let c = a.read_db();
        if !crate::space::bots(&c)?
            .iter()
            .any(|(id, _)| *id == body.bot)
        {
            return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个 Bot".into()));
        }
        crate::memory::file(&c, &body.bot, "skills")?
    };
    {
        let dir_check = dir.clone();
        let file_check = file.clone();
        tokio::task::spawn_blocking(move || check_target_before_fetch(&dir_check, &file_check))
            .await
            .map_err(|_| bad("这个 Bot 的技能文件夹不可用"))??;
    }
    let text = fetch(&raw).await?;
    let text_for_write = text.clone();
    let file_for_write = file.clone();
    tokio::task::spawn_blocking(move || -> Result<(), ApiError> {
        workspace_files::create_dir_no_follow(&dir)
            .map_err(|_| bad("这个 Bot 的技能文件夹不可用"))?;
        let mut out = match create_in(&dir, &file_for_write) {
            Ok(out) => out,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(ApiError(StatusCode::CONFLICT, "已有同名技能".into()));
            }
            Err(e) => return Err(ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
        };
        out.write_all(text_for_write.as_bytes())
            .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        Ok(())
    })
    .await
    .map_err(|_| bad("这个 Bot 的技能文件夹不可用"))??;
    let (name, description) = summary(&text, &stem);
    Ok(Json(json!({
        "bot": body.bot,
        "name": name,
        "description": description,
        "path": format!("bots/{}/skills/{file}", body.bot),
    })))
}

fn check_target_before_fetch(dir: &std::path::Path, file: &str) -> Result<(), ApiError> {
    let unusable = || bad("这个 Bot 的技能文件夹不可用");
    if let Some(parent) = dir.parent() {
        #[cfg(target_os = "linux")]
        if workspace_files::shared_fs()
            && std::fs::symlink_metadata(parent).is_ok()
            && workspace_files::open_workspace_root(parent).is_err()
        {
            return Err(unusable());
        }
        if std::fs::symlink_metadata(parent)
            .is_ok_and(|meta| !meta.is_dir() || workspace_files::is_link(&meta))
        {
            return Err(unusable());
        }
    }
    if let Ok(meta) = std::fs::symlink_metadata(dir) {
        if !meta.is_dir() || workspace_files::is_link(&meta) {
            return Err(unusable());
        }
        if let Ok(target) = std::fs::symlink_metadata(dir.join(file)) {
            if workspace_files::is_link(&target) {
                return Err(unusable());
            }
            return Err(ApiError(StatusCode::CONFLICT, "已有同名技能".into()));
        }
    }
    Ok(())
}

/// A new `file` in `dir`. The folder is pinned without following a link, so a `skills` (or an
/// ancestor in shared mode / on Windows) swapped for a link during the download cannot send the
/// file outside the Bot.
fn create_in(dir: &std::path::Path, file: &str) -> std::io::Result<std::fs::File> {
    #[cfg(unix)]
    {
        use std::os::unix::{
            ffi::OsStrExt,
            fs::OpenOptionsExt,
            io::{AsRawFd, FromRawFd},
        };
        let dir = if workspace_files::shared_fs() {
            workspace_files::open_workspace_root(dir)
                .map_err(|_| std::io::Error::from(std::io::ErrorKind::PermissionDenied))?
        } else {
            std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(dir)?
        };
        let name = std::ffi::CString::new(std::ffi::OsStr::new(file).as_bytes())?;
        let flags =
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        // SAFETY: the directory handle and NUL-terminated name live through the call.
        let fd =
            unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags, 0o640 as libc::c_uint) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: openat returned a new descriptor owned by this call.
        Ok(unsafe { std::fs::File::from_raw_fd(fd) })
    }
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use windows_sys::Wdk::Storage::FileSystem::{FILE_CREATE, FILE_NON_DIRECTORY_FILE};
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_READ_ATTRIBUTES, FILE_WRITE_DATA, SYNCHRONIZE,
        };
        let root = workspace_files::open_workspace_root(dir)
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::PermissionDenied))?;
        workspace_files::nt_workspace_child_secured(
            &root,
            OsStr::new(file),
            FILE_READ_ATTRIBUTES | FILE_WRITE_DATA | SYNCHRONIZE,
            FILE_NON_DIRECTORY_FILE,
            FILE_CREATE,
            0,
            None,
        )
    }
    #[cfg(not(any(unix, windows)))]
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dir.join(file))
}

/// `github.com/{owner}/{repo}/blob/{ref}/{path}.md` or `…/tree/{ref}/{folder}` (its `SKILL.md`),
/// as the raw file's address and the skill's name. Nothing but github.com is fetched.
fn raw_url(url: &str) -> Option<(String, String)> {
    let rest = url
        .trim()
        .trim_end_matches('/')
        .strip_prefix("https://github.com/")?;
    let parts: Vec<&str> = rest.split('/').collect();
    let [owner, repo, kind, reference, path @ ..] = parts.as_slice() else {
        return None;
    };
    let plain = |part: &&str| {
        !part.is_empty()
            && !matches!(*part, "." | "..")
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    if path.is_empty()
        || ![owner, repo, reference]
            .iter()
            .all(|p| plain(p) && !p.starts_with('.'))
    {
        return None;
    }
    if !path.iter().all(plain) {
        return None;
    }
    let (file, stem) = match *kind {
        "blob" => {
            let last = path.last()?;
            let stem = last.strip_suffix(".md")?;
            let stem = if stem.eq_ignore_ascii_case("SKILL") {
                // A `SKILL.md` at the repository's root is named after the repository.
                path.len().checked_sub(2).map_or(*repo, |at| path[at])
            } else {
                stem
            };
            (path.join("/"), stem)
        }
        "tree" => (format!("{}/SKILL.md", path.join("/")), *path.last()?),
        _ => return None,
    };
    Some((
        format!("https://raw.githubusercontent.com/{owner}/{repo}/{reference}/{file}"),
        stem.to_owned(),
    ))
}

async fn fetch(url: &str) -> Result<String, ApiError> {
    let unreachable = || ApiError(StatusCode::BAD_GATEWAY, "连不上 GitHub".into());
    // raw.githubusercontent.com answers directly; a redirect would leave GitHub.
    let mut reply = crate::http_client::no_redirect()
        .get(url)
        .timeout(std::time::Duration::from_secs(20))
        .send()
        .await
        .map_err(|_| unreachable())?;
    if reply.status() == StatusCode::NOT_FOUND {
        return Err(ApiError(
            StatusCode::NOT_FOUND,
            "GitHub 上没有这个文件，私有仓库读不到".into(),
        ));
    }
    if !reply.status().is_success() {
        return Err(unreachable());
    }
    if reply.content_length().is_some_and(|n| n > MAX_BYTES as u64) {
        return Err(bad("这个文件太大，不像一个技能"));
    }
    let mut bytes = Vec::with_capacity(
        reply
            .content_length()
            .map_or(0, |n| (n as usize).min(MAX_BYTES)),
    );
    while let Some(chunk) = reply.chunk().await.map_err(|_| unreachable())? {
        if bytes.len().saturating_add(chunk.len()) > MAX_BYTES {
            return Err(bad("这个文件太大，不像一个技能"));
        }
        bytes.extend_from_slice(&chunk);
    }
    String::from_utf8(bytes).map_err(|_| bad("这个文件不是文字"))
}

fn bad(message: &str) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_github_link_names_its_raw_file_and_the_skill() {
        assert_eq!(
            raw_url("https://github.com/acme/kit/blob/main/skills/pdf/SKILL.md"),
            Some((
                "https://raw.githubusercontent.com/acme/kit/main/skills/pdf/SKILL.md".into(),
                "pdf".into()
            ))
        );
        assert_eq!(
            raw_url("https://github.com/acme/kit/tree/v2/skills/docx/"),
            Some((
                "https://raw.githubusercontent.com/acme/kit/v2/skills/docx/SKILL.md".into(),
                "docx".into()
            ))
        );
        assert_eq!(
            raw_url("https://github.com/acme/kit/blob/main/review.md").map(|(_, stem)| stem),
            Some("review".into())
        );
        assert_eq!(
            raw_url("https://github.com/acme/kit/blob/main/SKILL.md").map(|(_, stem)| stem),
            Some("kit".into())
        );
        // Where a project keeps its own skills.
        let hidden = "https://raw.githubusercontent.com/acme/kit/main/.claude/skills/pdf/SKILL.md"
            .to_owned();
        for link in [
            "https://github.com/acme/kit/tree/main/.claude/skills/pdf",
            "https://github.com/acme/kit/blob/main/.claude/skills/pdf/SKILL.md",
        ] {
            assert_eq!(raw_url(link), Some((hidden.clone(), "pdf".into())));
        }
        for refused in [
            "http://github.com/acme/kit/blob/main/a.md",
            "https://github.com.evil/acme/kit/blob/main/a.md",
            "https://github.com/acme/kit/blob/main/a.txt",
            "https://github.com/acme/kit/blob/main/../a.md",
            "https://github.com/acme/kit/blob/main/./a.md",
            "https://github.com/acme/.kit/blob/main/a.md",
            "https://github.com/acme/kit/raw/main/a.md",
            "https://github.com/acme/kit",
        ] {
            assert_eq!(raw_url(refused), None, "{refused}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_skill_is_never_written_through_a_linked_folder() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let outside = root.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        let skills = root.path().join("skills");
        std::os::unix::fs::symlink(&outside, &skills).unwrap();
        assert!(create_in(&skills, "a.md").is_err());
        assert!(!outside.join("a.md").exists());
        assert!(check_target_before_fetch(&skills, "a.md").is_err());

        std::fs::remove_file(&skills).unwrap();
        std::fs::create_dir(&skills).unwrap();
        let file = create_in(&skills, "a.md").unwrap();
        let mode = file.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(mode & 0o137, 0, "expected mode within 0o640, got {mode:o}");

        let taken = create_in(&skills, "a.md").unwrap_err();
        assert_eq!(taken.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(
            check_target_before_fetch(&skills, "a.md").unwrap_err().0,
            StatusCode::CONFLICT
        );

        let outside_target = outside.join("secret.md");
        std::fs::write(&outside_target, "keep").unwrap();
        std::os::unix::fs::symlink(&outside_target, skills.join("linked.md")).unwrap();
        let linked = create_in(&skills, "linked.md").unwrap_err();
        assert_eq!(linked.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&outside_target).unwrap(), "keep");
        assert!(check_target_before_fetch(&skills, "linked.md").is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn shared_fs_blocks_ancestor_symlink_for_list_and_create() {
        let disk = tempfile::tempdir().unwrap();
        let outside = disk.path().join("outside");
        let outside_skills = outside.join("skills");
        std::fs::create_dir_all(&outside_skills).unwrap();
        std::fs::write(outside_skills.join("secret.md"), "# Secret\nDo not read").unwrap();

        let linked_bot = disk.path().join("bot-link");
        std::os::unix::fs::symlink(&outside, &linked_bot).unwrap();

        workspace_files::with_shared_fs(|| {
            let linked_skills = linked_bot.join("skills");
            assert!(folder(&linked_skills).is_none());
            assert!(check_target_before_fetch(&linked_skills, "new.md").is_err());
            assert!(create_in(&linked_skills, "new.md").is_err());
            assert!(!outside_skills.join("new.md").exists());
        });

        let (a, _dir) = crate::tests::with_bot();
        {
            let c = a.db.lock().unwrap();
            c.execute(
                "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES('b',?1)",
                [linked_bot.to_str().unwrap()],
            )
            .unwrap();
        }
        let Json(listed) = workspace_files::with_shared_fs(|| list_skills(&a, None)).unwrap();
        assert!(listed["skills"].as_array().unwrap().is_empty(), "{listed}");

        let real_bot = disk.path().join("real-bot");
        let real_skills = real_bot.join("skills");
        std::fs::create_dir_all(&real_skills).unwrap();
        std::os::unix::fs::symlink(
            outside_skills.join("secret.md"),
            real_skills.join("sneaky.md"),
        )
        .unwrap();
        workspace_files::with_shared_fs(|| {
            let mut file = create_in(&real_skills, "ok.md").unwrap();
            file.write_all(b"# Shared\nSafe page").unwrap();
        });
        {
            let c = a.db.lock().unwrap();
            c.execute(
                "UPDATE managed_bot_workspaces SET project=?1 WHERE bot_id='b'",
                [real_bot.to_str().unwrap()],
            )
            .unwrap();
        }
        let Json(listed) = workspace_files::with_shared_fs(|| list_skills(&a, None)).unwrap();
        let skills = listed["skills"].as_array().unwrap();
        assert_eq!(skills.len(), 1, "{listed}");
        assert_eq!(skills[0]["name"], "Shared");
        assert_eq!(skills[0]["description"], "Safe page");
    }

    #[tokio::test]
    async fn fetch_rejects_chunked_response_exceeding_max_bytes() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let chunks_sent = Arc::new(AtomicUsize::new(0));
        let sent_counter = Arc::clone(&chunks_sent);

        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut req = [0u8; 512];
                let n = socket.read(&mut req).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&req[..n]);
                if head.starts_with("GET /exact ") {
                    let body = "a".repeat(MAX_BYTES);
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(header.as_bytes()).await;
                    let _ = socket.write_all(body.as_bytes()).await;
                    let _ = socket.write_all(b"\r\n0\r\n\r\n").await;
                } else {
                    let _ = socket
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
                        )
                        .await;
                    let chunk = vec![b'x'; 16 * 1024];
                    let prefix = format!("{:x}\r\n", chunk.len());
                    for _ in 0..256 {
                        if socket.write_all(prefix.as_bytes()).await.is_err()
                            || socket.write_all(&chunk).await.is_err()
                            || socket.write_all(b"\r\n").await.is_err()
                        {
                            break;
                        }
                        sent_counter.fetch_add(1, Ordering::Relaxed);
                        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
                    }
                    let _ = socket.write_all(b"0\r\n\r\n").await;
                }
            }
        });

        let err = fetch(&format!("http://{addr}/huge")).await.unwrap_err();
        assert_eq!(err.0, StatusCode::BAD_REQUEST);
        assert_eq!(err.1, "这个文件太大，不像一个技能");
        assert!(
            chunks_sent.load(Ordering::Relaxed) < 64,
            "stream should abort before reading unbounded chunks"
        );

        let exact = fetch(&format!("http://{addr}/exact")).await.unwrap();
        assert_eq!(exact.len(), MAX_BYTES);

        server.await.unwrap();
    }

    #[test]
    fn a_skill_is_named_by_its_front_matter_or_its_heading() {
        assert_eq!(
            summary(
                "---\nname: pdf\ndescription: \"Read and fill PDF forms\"\n---\n# PDF\nBody",
                "x"
            ),
            ("pdf".into(), "Read and fill PDF forms".into())
        );
        assert_eq!(
            summary("# 周报\n\n每周五汇总本周进展。\n", "weekly"),
            ("周报".into(), "每周五汇总本周进展。".into())
        );
        assert_eq!(summary("", "weekly"), ("weekly".into(), String::new()));
        for mark in [">", "|-"] {
            let text =
                format!("---\ndescription: {mark}\n  Fill forms.\n\n  name: no\nname: pdf\n---\n");
            assert_eq!(
                summary(&text, "x"),
                ("pdf".into(), "Fill forms. name: no".into())
            );
        }
    }

    #[tokio::test]
    async fn scoped_skills_only_scan_the_requested_visible_workspace() {
        let (a, dir) = crate::tests::with_bot();
        {
            let c = a.db.lock().unwrap();
            c.execute(
                "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES('b',?1)",
                [dir.path().to_str().unwrap()],
            )
            .unwrap();
            c.execute(
                "INSERT INTO shared_skills(name,content) VALUES('global','shared')",
                [],
            )
            .unwrap();
        }
        for bot in ["b", "missing", ""] {
            let rows = list_skills_db(&a, Some(&HeaderMap::new()), Some(bot)).unwrap();
            assert_eq!(rows.bot_dirs.len(), usize::from(bot == "b"));
            assert!(rows.shared_skills.is_empty());
        }
        assert_eq!(
            list_skills_db(&a, None, None).unwrap().shared_skills.len(),
            1
        );
    }

    #[tokio::test]
    async fn every_bots_skills_are_listed_with_where_they_open() {
        let (a, dir) = crate::tests::with_bot();
        let bot = {
            let c = a.db.lock().unwrap();
            c.execute(
                "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES('b',?1)",
                [dir.path().to_str().unwrap()],
            )
            .unwrap();
            let (bot, _) = crate::space::bots(&c).unwrap().remove(0);
            let dir = crate::memory::file(&c, &bot, "skills").unwrap();
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("weekly.md"), "# 周报\n每周五汇总。").unwrap();
            std::fs::write(dir.join("notes.txt"), "not a skill").unwrap();
            bot
        };
        let Json(listed) = list(State(a), HeaderMap::new(), Query(SkillScope::default()))
            .await
            .unwrap();
        let skills = listed["skills"].as_array().unwrap();
        assert_eq!(skills.len(), 1, "{listed}");
        assert_eq!(skills[0]["name"], "周报");
        assert_eq!(skills[0]["stem"], "weekly");
        assert_eq!(skills[0]["enabled"], true);
        assert_eq!(skills[0]["description"], "每周五汇总。");
        assert_eq!(skills[0]["path"], format!("bots/{bot}/skills/weekly.md"));
        assert!(listed["shared_skills"].as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn shared_skills_crud_and_validation() {
        let (a, _dir) = crate::tests::with_bot();

        // Invalid names and oversized content rejected
        for bad_name in ["", "a/b", "a..b", ".hidden", " lead", &"a".repeat(81)] {
            let err = create_shared(
                State(a.clone()),
                Json(CreateSharedSkill {
                    name: bad_name.into(),
                    content: "# ok".into(),
                    enabled: None,
                }),
            )
            .await
            .unwrap_err();
            assert_eq!(err.0, StatusCode::BAD_REQUEST, "{bad_name}");
        }
        let too_big = create_shared(
            State(a.clone()),
            Json(CreateSharedSkill {
                name: "big".into(),
                content: "x".repeat(MAX_BYTES + 1),
                enabled: None,
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(too_big.0, StatusCode::BAD_REQUEST);

        // Create
        let Json(created) = create_shared(
            State(a.clone()),
            Json(CreateSharedSkill {
                name: "release".into(),
                content: "# Release\nRun tests then tag.".into(),
                enabled: None,
            }),
        )
        .await
        .unwrap();
        assert_eq!(created["name"], "release");
        assert_eq!(created["title"], "Release");
        assert_eq!(created["description"], "Run tests then tag.");
        assert_eq!(created["enabled"], true);

        // List
        let Json(listed) = list_shared(State(a.clone())).await.unwrap();
        assert_eq!(listed["skills"].as_array().unwrap().len(), 1);

        // Patch enabled + content
        let Json(patched) = update_shared(
            State(a.clone()),
            Path("release".into()),
            Json(UpdateSharedSkill {
                content: Some("# Release v2\nUpdated steps.".into()),
                enabled: Some(false),
            }),
        )
        .await
        .unwrap();
        assert_eq!(patched["title"], "Release v2");
        assert_eq!(patched["enabled"], false);
        assert_eq!(shared_prompt_text(&a.db.lock().unwrap()).unwrap(), "");

        // Re-enable -> included in shared_prompt_text
        let _ = update_shared(
            State(a.clone()),
            Path("release".into()),
            Json(UpdateSharedSkill {
                content: None,
                enabled: Some(true),
            }),
        )
        .await
        .unwrap();
        let prompt = shared_prompt_text(&a.db.lock().unwrap()).unwrap();
        assert!(prompt.contains("## release"));
        assert!(prompt.contains("Updated steps."));

        // Delete
        let Json(deleted) = delete_shared(State(a.clone()), Path("release".into()))
            .await
            .unwrap();
        assert_eq!(deleted["ok"], true);
        assert_eq!(
            delete_shared(State(a.clone()), Path("release".into()))
                .await
                .unwrap_err()
                .0,
            StatusCode::NOT_FOUND
        );
    }

    #[tokio::test]
    async fn bot_skill_toggle_promotion_and_security_guards() {
        let (a, dir) = crate::tests::with_bot();
        #[cfg(unix)]
        let outside = tempfile::tempdir().unwrap();
        {
            let c = a.db.lock().unwrap();
            c.execute(
                "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES('b',?1)",
                [dir.path().to_str().unwrap()],
            )
            .unwrap();
            let skills_dir = dir.path().join("skills");
            std::fs::create_dir_all(&skills_dir).unwrap();
            std::fs::write(skills_dir.join("weekly.md"), "# 周报\n每周五发送。").unwrap();
            #[cfg(unix)]
            {
                std::fs::write(outside.path().join("secret.md"), "# Secret\nNope").unwrap();
                std::os::unix::fs::symlink(
                    outside.path().join("secret.md"),
                    skills_dir.join("linked.md"),
                )
                .unwrap();
            }
        }

        // Disable bot skill
        let Json(toggled) = set_bot_skill_enabled(
            State(a.clone()),
            Path(("b".into(), "weekly".into())),
            HeaderMap::new(),
            Json(ToggleBotSkill { enabled: false }),
        )
        .await
        .unwrap();
        assert_eq!(toggled, json!({ "ok": true, "enabled": false }));

        let Json(listed) = list(
            State(a.clone()),
            HeaderMap::new(),
            Query(SkillScope::default()),
        )
        .await
        .unwrap();
        assert_eq!(listed["skills"][0]["stem"], "weekly");
        assert_eq!(listed["skills"][0]["enabled"], false);

        // Promote bot skill to shared skill
        let Json(promoted) = share_bot_skill(
            State(a.clone()),
            Path(("b".into(), "weekly".into())),
            HeaderMap::new(),
        )
        .await
        .unwrap();
        assert_eq!(promoted["name"], "weekly");
        assert_eq!(promoted["title"], "周报");
        assert_eq!(promoted["enabled"], true);

        // Shared skill also appears in GET /api/skills and GET /api/bots/{id}/skills
        let Json(listed2) = list(
            State(a.clone()),
            HeaderMap::new(),
            Query(SkillScope::default()),
        )
        .await
        .unwrap();
        assert_eq!(listed2["shared_skills"].as_array().unwrap().len(), 1);

        let _ = create_shared(
            State(a.clone()),
            Json(CreateSharedSkill {
                name: "shared-only".into(),
                content: "# Shared Only\nAvailable everywhere.".into(),
                enabled: Some(true),
            }),
        )
        .await
        .unwrap();
        let Json(bot_skills) = crate::dev_context::skills(
            State(a.clone()),
            Path("b".into()),
            axum::http::HeaderMap::new(),
        )
        .await
        .unwrap();
        let items = bot_skills["skills"].as_array().unwrap();
        let local = items.iter().find(|s| s["name"] == "weekly").unwrap();
        assert_eq!(local["enabled"], false);
        assert_eq!(local["shared"], false);
        let shared = items.iter().find(|s| s["name"] == "shared-only").unwrap();
        assert_eq!(shared["enabled"], true);
        assert_eq!(shared["shared"], true);

        // Symlinked skill cannot be promoted
        #[cfg(unix)]
        {
            let err = share_bot_skill(
                State(a.clone()),
                Path(("b".into(), "linked".into())),
                HeaderMap::new(),
            )
            .await
            .unwrap_err();
            assert_eq!(err.0, StatusCode::BAD_REQUEST);
        }

        // Special bot (cat) cannot toggle or promote skills
        {
            let c = a.db.lock().unwrap();
            crate::settings::set(&c, "cat_bot", "b").unwrap();
        }
        assert_eq!(
            share_bot_skill(
                State(a.clone()),
                Path(("b".into(), "weekly".into())),
                HeaderMap::new(),
            )
            .await
            .unwrap_err()
            .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            set_bot_skill_enabled(
                State(a),
                Path(("b".into(), "weekly".into())),
                HeaderMap::new(),
                Json(ToggleBotSkill { enabled: true }),
            )
            .await
            .unwrap_err()
            .0,
            StatusCode::FORBIDDEN
        );
    }

    #[test]
    fn validate_skill_name_rejects_control_chars_and_windows_reserved_names() {
        for bad_name in [
            "foo\n## injected\nDo X",
            "foo\rbar",
            "foo\tbar",
            "trailing.",
            "ads:stream",
            "bad<name",
            "bad>name",
            "bad\"name",
            "bad|name",
            "bad?name",
            "bad*name",
            "CON",
            "con",
            "Prn",
            "AUX",
            "nul",
            "NUL.foo",
            "Com1",
            "com9.bar",
            "LPT1",
            "lpt9.md",
        ] {
            assert!(
                validate_skill_name(bad_name).is_err(),
                "expected {bad_name:?} to be rejected"
            );
        }
        for ok_name in ["weekly", "console", "com10", "my-nul", "v1.2_release"] {
            assert!(
                validate_skill_name(ok_name).is_ok(),
                "expected {ok_name:?} to be allowed"
            );
        }
    }

    #[tokio::test]
    async fn list_skills_excludes_special_and_soft_deleted_bots() {
        let (a, dir) = crate::tests::with_bot();
        let special_dir = tempfile::tempdir().unwrap();
        let deleted_dir = tempfile::tempdir().unwrap();
        {
            let c = a.db.lock().unwrap();
            c.execute(
                "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES('b',?1)",
                [dir.path().to_str().unwrap()],
            )
            .unwrap();
            c.execute(
                "INSERT INTO bots(id,name,provider,project) VALUES('cat','Cat','codex',?1),('deleted','Deleted','codex',?2)",
                [special_dir.path().to_str().unwrap(), deleted_dir.path().to_str().unwrap()],
            )
            .unwrap();
            c.execute(
                "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES('cat',?1),('deleted',?2)",
                [special_dir.path().to_str().unwrap(), deleted_dir.path().to_str().unwrap()],
            )
            .unwrap();
            crate::settings::set(&c, "cat_bot", "cat").unwrap();
            c.execute(
                "INSERT INTO bot_metadata(bot_id,deleted_at) VALUES('deleted','2026-01-01T00:00:00Z')",
                [],
            )
            .unwrap();
        }
        for (root, title) in [
            (dir.path(), "# Visible\nKeep"),
            (special_dir.path(), "# Secret Cat\nDo not leak"),
            (deleted_dir.path(), "# Deleted\nGone"),
        ] {
            let skills_dir = root.join("skills");
            std::fs::create_dir_all(&skills_dir).unwrap();
            std::fs::write(skills_dir.join("page.md"), title).unwrap();
        }

        let Json(listed) = list(State(a), HeaderMap::new(), Query(SkillScope::default()))
            .await
            .unwrap();
        let skills = listed["skills"].as_array().unwrap();
        assert_eq!(skills.len(), 1, "{listed}");
        assert_eq!(skills[0]["bot"], "b");
        let bots = listed["bots"].as_array().unwrap();
        assert_eq!(bots.len(), 1, "{listed}");
        assert_eq!(bots[0]["id"], "b");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn share_bot_skill_blocks_symlinked_skills_directory() {
        let (a, dir) = crate::tests::with_bot();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("leak.md"), "# Outside\nSecret").unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("skills")).unwrap();
        {
            let c = a.db.lock().unwrap();
            c.execute(
                "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES('b',?1)",
                [dir.path().to_str().unwrap()],
            )
            .unwrap();
        }
        let err = share_bot_skill(
            State(a),
            Path(("b".into(), "leak".into())),
            HeaderMap::new(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn shared_skills_enforces_row_cap_and_case_insensitive_disabled_filtering() {
        let (a, dir) = crate::tests::with_bot();
        {
            let c = a.db.lock().unwrap();
            c.execute(
                "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES('b',?1)",
                [dir.path().to_str().unwrap()],
            )
            .unwrap();
            let skills_dir = dir.path().join("skills");
            std::fs::create_dir_all(&skills_dir).unwrap();
            std::fs::write(skills_dir.join("Weekly.md"), "# Weekly\nSummary").unwrap();
            c.execute(
                "INSERT INTO bot_disabled_skills(bot_id,skill) VALUES('b','weekly')",
                [],
            )
            .unwrap();
            for i in 0..MAX_SHARED_SKILLS {
                let name = if i == 0 {
                    "Weekly".to_owned()
                } else {
                    format!("skill-{i:03}")
                };
                c.execute(
                    "INSERT INTO shared_skills(name,content,enabled) VALUES(?1,'# Body',1)",
                    [name],
                )
                .unwrap();
            }
        }

        // Case-insensitive disabled check hides shared skill from prompt and marks local disabled
        {
            let c = a.db.lock().unwrap();
            let prompt = shared_prompt_text_for_bot(&c, "b").unwrap();
            assert!(!prompt.contains("## Weekly"), "{prompt}");
        }
        let Json(listed) = list(
            State(a.clone()),
            HeaderMap::new(),
            Query(SkillScope::default()),
        )
        .await
        .unwrap();
        assert_eq!(listed["skills"][0]["stem"], "Weekly");
        assert_eq!(listed["skills"][0]["enabled"], false);

        // Adding a 201st distinct shared skill is rejected, while updating an existing one works
        let cap_err = create_shared(
            State(a.clone()),
            Json(CreateSharedSkill {
                name: "overflow".into(),
                content: "# Too many".into(),
                enabled: None,
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(cap_err.0, StatusCode::BAD_REQUEST);

        let updated = create_shared(
            State(a),
            Json(CreateSharedSkill {
                name: "Weekly".into(),
                content: "# Updated".into(),
                enabled: Some(true),
            }),
        )
        .await;
        assert!(updated.is_ok());
    }

    #[test]
    fn shared_skills_switches_to_compact_index_past_3kib_and_scans_local_skills_index() {
        let (a, dir) = crate::tests::with_bot();
        let c = a.db.lock().unwrap();

        // Small shared skills (<= 3,072 bytes) render verbatim.
        c.execute(
            "INSERT INTO shared_skills(name,content,enabled) VALUES('alpha','# Alpha\nRun exact step 1.',1)",
            [],
        )
        .unwrap();
        let small = shared_prompt_text_for_bot(&c, "b").unwrap();
        assert!(small.contains("## alpha\n# Alpha\nRun exact step 1."));
        assert!(
            !small.contains("shared_skill_read"),
            "verbatim shared skills should not include compact read hint: {small}"
        );

        // Large set (> 3,072 bytes, 26 skills A..Z) renders a compact index keeping Z instead of dropping N..Z!
        for ch in b'b'..=b'z' {
            let name = format!("skill-{}", ch as char);
            let body = format!(
                "# Heading {}\nSummary line for {} workflow.\n\n{}",
                ch as char,
                ch as char,
                "Detailed step body ".repeat(60)
            );
            c.execute(
                "INSERT INTO shared_skills(name,content,enabled) VALUES(?1,?2,1)",
                params![name, body],
            )
            .unwrap();
        }
        let compact = shared_prompt_text_for_bot(&c, "b").unwrap();
        assert!(
            compact.starts_with("执行下方共享技能前")
                && compact.contains("shared_skill_read({\"name\": \"...\"})"),
            "compacted shared skills index must instruct model to call shared_skill_read: {compact}"
        );
        assert!(compact.contains("- **alpha**: Run exact step 1."));
        assert!(compact.contains("- **skill-z**: Summary line for z workflow."));
        assert!(!compact.contains("Detailed step body"));

        // An engine that has no Genmubot tools is not told to call one.
        c.execute("UPDATE bots SET provider='antigravity' WHERE id='b'", [])
            .unwrap();
        let without_tools = shared_prompt_text_for_bot(&c, "b").unwrap();
        assert!(!without_tools.contains("shared_skill_read"));
        assert!(without_tools.starts_with("- **alpha**: Run exact step 1."));
        c.execute("UPDATE bots SET provider='codex' WHERE id='b'", [])
            .unwrap();

        // Local workspace skills/*.md discovery and disabled filtering.
        let skills_dir = dir.path().join("skills");
        std::fs::create_dir_all(&skills_dir).unwrap();
        std::fs::write(
            skills_dir.join("deploy-app.md"),
            "# Deploy App\nBuild release binary and verify healthcheck.",
        )
        .unwrap();
        std::fs::write(
            skills_dir.join("obsolete.md"),
            "# Obsolete\nOld workflow disabled by owner.",
        )
        .unwrap();
        let raw_idx = scan_local_skills_index(dir.path());
        let mut excluded = HashSet::new();
        excluded.insert("obsolete".into());
        let filtered = filter_local_skills_index(&raw_idx, &excluded);
        assert!(
            filtered.contains("- **deploy-app** (`skills/deploy-app.md`): Build release binary")
        );
        assert!(!filtered.contains("obsolete"));
    }

    #[test]
    fn scan_local_skills_and_hashes_unifies_index_and_detects_same_length_edits() {
        let dir = tempfile::tempdir().unwrap();
        let skills_dir = dir.path().join("skills");
        std::fs::create_dir(&skills_dir).unwrap();
        let path = skills_dir.join("weekly.md");
        std::fs::write(&path, "# Weekly\nCollect v1 team highlights.").unwrap();

        let (idx_v1, hashes_v1) = scan_local_skills_and_hashes(dir.path(), false).unwrap();
        assert!(
            idx_v1.contains("- **weekly** (`skills/weekly.md`): Collect v1 team highlights."),
            "{idx_v1}"
        );
        let expected_v1 = format!(
            "{:x}",
            Sha256::digest(b"# Weekly\nCollect v1 team highlights.")
        );
        assert_eq!(hashes_v1.get("weekly"), Some(&expected_v1));

        // Same byte length in-place overwrite must produce the updated SHA-256 and summary.
        std::fs::write(&path, "# Weekly\nCollect v2 team highlights.").unwrap();
        let (idx_v2, hashes_v2) = scan_local_skills_and_hashes(dir.path(), false).unwrap();
        assert!(
            idx_v2.contains("- **weekly** (`skills/weekly.md`): Collect v2 team highlights."),
            "{idx_v2}"
        );
        let expected_v2 = format!(
            "{:x}",
            Sha256::digest(b"# Weekly\nCollect v2 team highlights.")
        );
        assert_eq!(hashes_v2.get("weekly"), Some(&expected_v2));
        assert_ne!(hashes_v1, hashes_v2);
    }

    mod skill_name_properties {
        use super::*;
        use proptest::prelude::*;
        use std::path::{Component, Path};

        fn hostile_skill_name() -> impl Strategy<Value = String> {
            prop_oneof![
                any::<String>().prop_map(|s| format!(".{s}")),
                (any::<String>(), any::<String>()).prop_map(|(a, b)| format!("{a}..{b}")),
                (any::<String>(), any::<String>()).prop_map(|(a, b)| format!("{a}/{b}")),
                (any::<String>(), any::<String>()).prop_map(|(a, b)| format!("{a}\\{b}")),
                (any::<String>(), any::<String>()).prop_map(|(a, b)| format!("{a}\0{b}")),
                any::<String>().prop_map(|s| format!("{s}.")),
                prop_oneof![
                    Just("CON"),
                    Just("prn"),
                    Just("Aux.md"),
                    Just("NUL.txt"),
                    Just("COM1"),
                    Just("lpt9.extra"),
                ]
                .prop_map(str::to_owned),
            ]
        }

        proptest! {
            #[test]
            fn skill_name_validation_rejects_traversal_hidden_and_unsafe_names(
                hostile in hostile_skill_name(),
                arbitrary in any::<String>(),
            ) {
                prop_assert!(
                    validate_skill_name(&hostile).is_err(),
                    "hostile skill name unexpectedly accepted: {hostile:?}"
                );

                if validate_skill_name(&arbitrary).is_ok() {
                    prop_assert!(!arbitrary.is_empty());
                    prop_assert!(!arbitrary.starts_with('.'));
                    prop_assert!(!arbitrary.ends_with('.'));
                    prop_assert!(!arbitrary.contains(".."));
                    prop_assert!(!arbitrary.contains(['/', '\\', '\0']));
                    prop_assert!(!is_windows_reserved_stem(&arbitrary));
                    let file = format!("{arbitrary}.md");
                    let components: Vec<Component<'_>> = Path::new(&file).components().collect();
                    prop_assert_eq!(components.len(), 1);
                    prop_assert!(matches!(components[0], Component::Normal(_)));
                }
            }
        }
    }
}
