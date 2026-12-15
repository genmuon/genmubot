//! Developer workbench context: bot skills, git/PR/node context, and paired turn step details.
use crate::attachments::workspace_files::{
    bounded_bytes, open_workspace_child, open_workspace_root, shared_fs,
};
use crate::{unknown, ApiError, ApiResult, App};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use std::ffi::OsStr;
use std::path::{Component, Path as FsPath, PathBuf};

const SKILL_LIMIT_COUNT: usize = 100;
const SKILL_FILE_LIMIT: u64 = 64 * 1024;
const SKILL_SUMMARY_CHARS: usize = 120;
const GIT_FILE_LIMIT: u64 = 4 * 1024;

const CAP_COMMAND: usize = 4 * 1024;
const CAP_INPUT: usize = 8 * 1024;
const CAP_OUTPUT: usize = 24 * 1024;
const CAP_ERROR: usize = 24 * 1024;
const CAP_DIFF: usize = 24 * 1024;
const REDACT_PRE_CAP: usize = 256 * 1024;

#[derive(Default, Deserialize)]
pub struct ThreadQuery {
    #[serde(default)]
    pub thread: String,
}

// ============================================================================
// GET /api/bots/{id}/skills
// ============================================================================

/// Lists markdown skills under `<workspace>/skills/*.md` without following symlinks.
/// Hidden bots (market traded bots and special bots like the cat) return an empty list.
pub async fn skills(
    State(a): State<App>,
    Path(bot): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    if a.hooks.policy().shared(&a) && !a.hooks.policy().central_bot_allowed(&headers, &bot) {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "无权访问这个 Bot 的技能".into(),
        ));
    }

    let (project, disabled, shared_skills) = {
        let c = a.read_db();
        let info = crate::bot_workbench::bot(&a, &c, &bot)?;
        if is_skills_hidden(&c, &bot)? {
            return Ok(Json(json!({ "skills": [] })));
        }
        let disabled = crate::skills::disabled_for_bot(&c, &bot)?;
        let shared_skills = crate::skills::enabled_shared_skills(&c)?;
        (
            info["project"].as_str().unwrap_or_default().to_owned(),
            disabled,
            shared_skills,
        )
    };

    let mut items = if !project.is_empty() {
        if let Ok(resolved) = crate::attachments::inside(&a, &project, "") {
            let root = if a.hooks.policy().member(&a).is_some() {
                PathBuf::from(project)
            } else {
                resolved
            };
            tokio::task::spawn_blocking(move || read_skills_dir(&root, &disabled))
                .await
                .map_err(|_| {
                    ApiError(StatusCode::INTERNAL_SERVER_ERROR, "没能读取技能列表".into())
                })?
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    let local_names: std::collections::HashSet<String> = items
        .iter()
        .filter_map(|item| item["name"].as_str().map(str::to_ascii_lowercase))
        .collect();
    for (name, content) in shared_skills {
        if local_names.contains(&name.to_ascii_lowercase()) {
            continue;
        }
        let meta = crate::skills::parse_markdown_metadata(&content);
        let title = meta
            .heading
            .or(meta.fm_title)
            .or(meta.fm_name)
            .unwrap_or_else(|| name.clone());
        let raw_summary = meta.fm_description.or(meta.first_prose).unwrap_or_default();
        items.push(json!({
            "name": name,
            "file": format!("shared-skills/{name}.md"),
            "title": title,
            "summary": crate::skills::clip_chars(&raw_summary, SKILL_SUMMARY_CHARS),
            "enabled": true,
            "shared": true,
        }));
    }

    Ok(Json(json!({ "skills": items })))
}

fn is_skills_hidden(c: &Connection, bot: &str) -> Result<bool, ApiError> {
    if crate::special::is(c, bot)? || crate::market::traded(c, bot).is_some() {
        return Ok(true);
    }
    // Also honor `memory::hidden(..., true)` when the bot has a managed workspace.
    let managed: bool = c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM managed_bot_workspaces WHERE bot_id=?1)",
            [bot],
            |r| r.get(0),
        )
        .unwrap_or(false);
    Ok(managed && crate::memory::hidden(c, bot, true).is_err())
}

fn read_skills_dir(root: &FsPath, disabled: &std::collections::HashSet<String>) -> Vec<Value> {
    crate::skills::read_workspace_skills(root, SKILL_LIMIT_COUNT, SKILL_FILE_LIMIT)
        .into_iter()
        .map(|skill| {
            let enabled = !disabled.contains(&skill.stem.to_ascii_lowercase());
            let title = skill
                .meta
                .heading
                .or(skill.meta.fm_title)
                .unwrap_or_else(|| skill.stem.clone());
            let raw_summary = skill
                .meta
                .fm_description
                .or(skill.meta.first_prose)
                .unwrap_or_default();
            json!({
                "name": skill.stem,
                "file": format!("skills/{}", skill.file),
                "title": title,
                "summary": crate::skills::clip_chars(&raw_summary, SKILL_SUMMARY_CHARS),
                "enabled": enabled,
                "shared": false,
            })
        })
        .collect()
}

// ============================================================================
// GET /api/bots/{id}/dev-context?thread=
// ============================================================================

/// Returns developer context for a bot + thread: repository, git branch/worktree,
/// tracked PR, execution node status, file access tier, and PR auto-follow setting.
pub async fn dev_context(
    State(a): State<App>,
    Path(bot): Path<String>,
    Query(q): Query<ThreadQuery>,
    headers: HeaderMap,
) -> ApiResult {
    let shared = a.hooks.policy().shared(&a);
    if shared
        && (!crate::bot_pulls::thread_visible_for_pulls(&a, &headers, &bot, &q.thread)
            || !a
                .hooks
                .policy()
                .central_can_see_thread(&a, &headers, &q.thread))
    {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "无权查看这段对话的开发环境".into(),
        ));
    }

    let thread_work_dir = if shared && !q.thread.is_empty() {
        crate::attachments::attachment_home(&a, &q.thread)
            .ok()
            .flatten()
            .map(|home| home.join(crate::attachments::WORK))
    } else {
        None
    };

    let (project, access, follow_pulls, computer, node, pull_json, raw_clones, context) = {
        let c = a.read_db();
        let info = crate::bot_workbench::bot(&a, &c, &bot)?;
        let project = info["project"].as_str().unwrap_or_default().to_owned();
        let (access_tier, raw_connectors) = crate::bot_config::run_settings(&c, &bot)?;
        let access = access_tier.as_str().to_owned();
        let follow_pulls = crate::bot_pulls::follow::on(&c, &bot);
        let computer = a.hooks.execution().chosen(&a, &c, &bot);

        let node = resolve_node(&a, computer.as_deref());

        let main_thread = a.hooks.policy().central_main_thread(&a, &bot)?;
        let mut pull = crate::bot_pulls::latest_for_thread(&c, &bot, &q.thread)?;
        if pull.is_none() {
            if q.thread.is_empty() && !main_thread.is_empty() {
                pull = crate::bot_pulls::latest_for_thread(&c, &bot, &main_thread)?;
            } else if !shared && !q.thread.is_empty() && q.thread == main_thread {
                pull = crate::bot_pulls::latest_for_thread(&c, &bot, "")?;
            }
        }
        let pull_json = match pull {
            Some(p) => json!({
                "repo": p.repo,
                "number": p.number,
                "head_branch": p.head_branch,
                "following": p.following,
                "working": p.working,
            }),
            None => Value::Null,
        };

        let raw_clones = load_bot_clones_db(&c, &bot)?;

        let bot_name = info["name"].as_str().unwrap_or("Bot").to_owned();
        let context = compute_thread_context(
            &a,
            &c,
            &bot,
            &q.thread,
            &bot_name,
            &project,
            access_tier,
            raw_connectors,
            computer.is_none(),
        )?;

        (
            project,
            access,
            follow_pulls,
            computer,
            node,
            pull_json,
            raw_clones,
            context,
        )
    };

    let (repo, branch, worktree, context) = {
        let a_clone = a.clone();
        let headers_clone = headers.clone();
        let bot_clone = bot.clone();
        let thread_clone = q.thread.clone();
        let project_clone = project.clone();
        let inspect_git = computer.is_none();
        let strict_no_canonicalize = shared_fs() || a.hooks.policy().member(&a).is_some();

        tokio::task::spawn_blocking(move || {
            let canon_home = a_clone.profile.home.canonicalize().ok();
            let (repo, clone_dir, _) = resolve_repo_and_clone_fs(
                &a_clone,
                &headers_clone,
                &bot_clone,
                &thread_clone,
                &project_clone,
                thread_work_dir.as_deref(),
                canon_home.as_deref(),
                &raw_clones,
            );
            let project_path = (!project_clone.is_empty()).then(|| PathBuf::from(&project_clone));
            let candidates: Vec<(PathBuf, PathBuf)> = if inspect_git {
                let canon_project = project_path.as_deref().and_then(|p| p.canonicalize().ok());
                let canon_work = thread_work_dir
                    .as_deref()
                    .and_then(|p| p.canonicalize().ok());
                let under_root = |path: &FsPath, root: &FsPath, canon_root: Option<&FsPath>| {
                    path.starts_with(root)
                        || canon_root.is_some_and(|cr| {
                            path.starts_with(cr)
                                || path
                                    .canonicalize()
                                    .ok()
                                    .is_some_and(|cp| cp.starts_with(cr))
                        })
                };

                let mut out = Vec::new();
                if let Some(dir) = clone_dir {
                    let allowed_root = thread_work_dir
                        .as_deref()
                        .filter(|work| under_root(&dir, work, canon_work.as_deref()))
                        .map(FsPath::to_path_buf)
                        .or_else(|| {
                            project_path
                                .as_deref()
                                .filter(|proj| under_root(&dir, proj, canon_project.as_deref()))
                                .map(FsPath::to_path_buf)
                        })
                        .unwrap_or_else(|| dir.clone());
                    out.push((dir, allowed_root));
                }
                if let Some(work) = thread_work_dir {
                    out.push((work.clone(), work));
                }
                if let Some(proj) = project_path {
                    out.push((proj.clone(), proj));
                }
                out
            } else {
                Vec::new()
            };

            let mut git_info = (None, false);
            for (candidate, allowed_root) in candidates {
                if let Some(info) =
                    inspect_git_head(&candidate, &allowed_root, strict_no_canonicalize)
                {
                    git_info = info;
                    break;
                }
            }
            let context_json = finalize_thread_context(context);
            (repo, git_info.0, git_info.1, context_json)
        })
        .await
        .unwrap_or((None, None, false, Value::Null))
    };

    Ok(Json(json!({
        "bot_id": bot,
        "thread": q.thread,
        "repo": repo,
        "branch": branch,
        "worktree": worktree,
        "pull": pull_json,
        "node": node,
        "access": access,
        "follow_pulls": follow_pulls,
        "context": context,
    })))
}

const CONTEXT_BREAKDOWN_ITEM_LIMIT: usize = 30;
const CONTEXT_SHARED_SKILLS_LIMIT: usize = 16 * 1024;

/// CJK-aware token estimate (~4 ASCII chars/token, ~1.5 non-ASCII chars/token).
pub(crate) fn estimate_text_tokens(text: &str) -> u64 {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return 0;
    }
    let mut ascii = 0u64;
    let mut non_ascii = 0u64;
    for ch in trimmed.chars() {
        if ch.is_ascii() {
            ascii += 1;
        } else {
            non_ascii += 1;
        }
    }
    ((ascii.saturating_mul(25) + non_ascii.saturating_mul(67) + 50) / 100).max(1)
}

struct ContextBreakdownInputs {
    workspace_root: Option<PathBuf>,
    bot_name: String,
    traded: bool,
    skills_hidden: bool,
    disabled_skills: std::collections::HashSet<String>,
    shared_skills: Vec<(String, String)>,
    shared_memory: String,
    team_context: String,
    managed_projects_dir: Option<PathBuf>,
    cat_manual: Option<String>,
    connectors: Vec<(String, u64)>,
    system_tools: Vec<(String, u64)>,
}

struct ThreadContextCore {
    used_tokens: u64,
    max_tokens: Option<u64>,
    pct: Option<u64>,
    turns: u64,
    model: Option<String>,
    continuation: bool,
    last_compacted_at: Option<String>,
    breakdown_inputs: Option<ContextBreakdownInputs>,
}

fn batch_last_replies(
    c: &Connection,
    tasks: &[(&str, &str)],
) -> rusqlite::Result<std::collections::HashMap<String, String>> {
    let mut out = std::collections::HashMap::new();
    if tasks.is_empty() {
        return Ok(out);
    }
    let mut providers: std::collections::HashMap<&str, &str> =
        std::collections::HashMap::with_capacity(tasks.len());
    let mut ids: Vec<&str> = Vec::with_capacity(tasks.len());
    for &(id, provider) in tasks {
        if providers.insert(id, provider).is_none() {
            ids.push(id);
        }
    }
    let ids_json = serde_json::to_string(&ids).unwrap_or_else(|_| "[]".into());
    let mut stmt = c.prepare_cached(
        "SELECT task_id, data
         FROM (
             SELECT e.task_id,
                    e.data,
                    ROW_NUMBER() OVER (PARTITION BY e.task_id ORDER BY e.id DESC) AS rn
             FROM events e
             WHERE e.task_id IN (SELECT value FROM json_each(?1))
               AND e.kind = 'output'
         )
         WHERE rn <= 400
         ORDER BY task_id, rn",
    )?;
    let mut rows = stmt.query([ids_json])?;
    while let Some(row) = rows.next()? {
        let task_id = row.get_ref(0)?.as_str()?;
        if out.contains_key(task_id) {
            continue;
        }
        let Some(&provider) = providers.get(task_id) else {
            continue;
        };
        if let Ok(v) = serde_json::from_str::<Value>(row.get_ref(1)?.as_str()?) {
            if let Some(reply) = crate::runner::final_reply(provider, &v) {
                out.insert(task_id.to_owned(), reply);
            }
        }
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn compute_thread_context(
    a: &App,
    c: &Connection,
    bot: &str,
    thread: &str,
    bot_name: &str,
    project: &str,
    access_tier: crate::runner::Access,
    raw_connectors: Option<Vec<String>>,
    on_server: bool,
) -> rusqlite::Result<ThreadContextCore> {
    let thread_sql = crate::bot_workbench::thread_sql("t.id");
    let bot_provider: String = c
        .query_row("SELECT provider FROM bots WHERE id = ?1", [bot], |r| {
            r.get(0)
        })
        .unwrap_or_default();

    // Latest completed in-place compaction boundary in this thread, if any.
    // Turns and usage before/at this boundary belonged to the old bloated session; the next turn
    // starts fresh seeded only with the compact summary.
    let latest_compact: Option<(String, String, i64, String)> = c
        .query_row(
            &format!(
                "SELECT t.id, t.created_at, t.rowid, COALESCE(tc.provider, ?3)
                 FROM tasks t
                 JOIN bot_messages bm ON bm.task_id = t.id
                 LEFT JOIN task_context tc ON tc.task_id = t.id
                 WHERE t.bot_id = ?1
                   AND {thread_sql} = ?2
                   AND bm.origin = 'compact'
                   AND t.status = 'completed'
                   AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)
                 ORDER BY t.created_at DESC, t.rowid DESC
                 LIMIT 1"
            ),
            params![bot, thread, bot_provider],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;

    let turns: u64 = if let Some((_, ref compact_at, compact_rowid, _)) = latest_compact {
        c.query_row(
            &format!(
                "SELECT COUNT(*)
                 FROM tasks t
                 LEFT JOIN bot_messages bm ON bm.task_id = t.id
                 WHERE t.bot_id = ?1
                   AND t.status <> 'usage'
                   AND {thread_sql} = ?2
                   AND (t.created_at > ?3 OR (t.created_at = ?3 AND t.rowid > ?4))
                   AND (bm.task_id IS NULL OR (bm.origin NOT IN ('notice', 'compact') AND json_extract(bm.payload, '$.hidden') IS NULL))
                   AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)"
            ),
            params![bot, thread, compact_at, compact_rowid],
            |r| r.get::<_, i64>(0),
        )? as u64
    } else {
        c.query_row(
            &format!(
                "SELECT COUNT(*)
                 FROM tasks t
                 LEFT JOIN bot_messages bm ON bm.task_id = t.id
                 WHERE t.bot_id = ?1
                   AND t.status <> 'usage'
                   AND {thread_sql} = ?2
                   AND (bm.task_id IS NULL OR (bm.origin NOT IN ('notice', 'compact') AND json_extract(bm.payload, '$.hidden') IS NULL))
                   AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)"
            ),
            params![bot, thread],
            |r| r.get::<_, i64>(0),
        )? as u64
    };

    let latest_event_model: Option<String> = c
        .query_row(
            &format!(
                "SELECT json_extract(e.data, '$.model')
                 FROM events e
                 JOIN tasks t ON t.id = e.task_id
                 WHERE t.bot_id = ?1
                   AND {thread_sql} = ?2
                   AND e.kind IN ('running', 'fallback')
                   AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)
                   AND json_extract(e.data, '$.model') IS NOT NULL
                   AND json_extract(e.data, '$.model') <> ''
                 ORDER BY e.id DESC
                 LIMIT 1"
            ),
            params![bot, thread],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten()
        .filter(|m| !m.trim().is_empty() && m.trim() != "—");

    let configured_model = crate::bot_workbench::thread_choice(a, c, bot, thread)
        .model
        .filter(|m| !m.trim().is_empty());
    let model = latest_event_model.or(configured_model);

    let latest_usage: Option<(String, String)> =
        if let Some((_, ref compact_at, compact_rowid, _)) = latest_compact {
            c.query_row(
                &format!(
                    "SELECT json_extract(e.data, '$.type'), json_extract(e.data, '$.usage')
                     FROM events e
                     JOIN tasks t ON t.id = e.task_id
                     LEFT JOIN bot_messages bm ON bm.task_id = t.id
                     WHERE t.bot_id = ?1
                       AND {thread_sql} = ?2
                       AND (t.created_at > ?3 OR (t.created_at = ?3 AND t.rowid > ?4))
                       AND (bm.task_id IS NULL OR bm.origin <> 'compact')
                       AND e.kind = 'output'
                       AND json_extract(e.data, '$.type') IN ('result', 'turn.completed')
                       AND json_type(e.data, '$.usage') = 'object'
                       AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)
                     ORDER BY e.id DESC
                     LIMIT 1"
                ),
                params![bot, thread, compact_at, compact_rowid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
        } else {
            c.query_row(
                &format!(
                    "SELECT json_extract(e.data, '$.type'), json_extract(e.data, '$.usage')
                     FROM events e
                     JOIN tasks t ON t.id = e.task_id
                     LEFT JOIN bot_messages bm ON bm.task_id = t.id
                     WHERE t.bot_id = ?1
                       AND {thread_sql} = ?2
                       AND (bm.task_id IS NULL OR bm.origin <> 'compact')
                       AND e.kind = 'output'
                       AND json_extract(e.data, '$.type') IN ('result', 'turn.completed')
                       AND json_type(e.data, '$.usage') = 'object'
                       AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)
                     ORDER BY e.id DESC
                     LIMIT 1"
                ),
                params![bot, thread],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
        };

    let mut used_tokens: u64 = 0;
    if let Some((kind, usage_str)) = latest_usage {
        if let Ok(usage) = serde_json::from_str::<Value>(&usage_str) {
            let tok = |k: &str| usage[k].as_i64().unwrap_or(0).max(0) as u64;
            used_tokens = if kind == "turn.completed" {
                let input = tok("input_tokens");
                if input > 0 {
                    input
                } else {
                    tok("cached_input_tokens").saturating_add(tok("cache_write_input_tokens"))
                }
            } else {
                let input = tok("input_tokens");
                let cached = tok("cache_read_input_tokens")
                    .max(tok("reported_cache_read_tokens"))
                    .max(tok("cache_read_tokens"));
                let write = tok("cache_creation_input_tokens")
                    .max(tok("cache_write_input_tokens"))
                    .max(tok("cache_write_tokens"));
                input.saturating_add(cached).saturating_add(write)
            };
        }
    }

    // Fallback: rough char estimate across active context (compact summary + post-compact turns,
    // or thread messages when no usage event exists yet).
    if used_tokens == 0 && (turns > 0 || latest_compact.is_some()) {
        let mut total_chars: usize = 0;
        if let Some((ref compact_id, ref compact_at, compact_rowid, ref compact_provider)) =
            latest_compact
        {
            let mut stmt = c.prepare(&format!(
                "SELECT t.id, t.prompt, COALESCE(tc.provider, ?3)
                 FROM tasks t
                 LEFT JOIN task_context tc ON tc.task_id = t.id
                 LEFT JOIN bot_messages bm ON bm.task_id = t.id
                 WHERE t.bot_id = ?1
                   AND t.status <> 'usage'
                   AND {thread_sql} = ?2
                   AND (t.created_at > ?4 OR (t.created_at = ?4 AND t.rowid > ?5))
                   AND (bm.task_id IS NULL OR (bm.origin NOT IN ('notice', 'compact') AND json_extract(bm.payload, '$.hidden') IS NULL))
                   AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)
                 ORDER BY t.created_at DESC, t.rowid DESC
                 LIMIT 200"
            ))?;
            let rows: Vec<(String, String, String)> = stmt
                .query_map(
                    params![bot, thread, bot_provider, compact_at, compact_rowid],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )?
                .collect::<rusqlite::Result<_>>()?;
            let mut batch_input: Vec<(&str, &str)> = Vec::with_capacity(rows.len() + 1);
            batch_input.push((compact_id.as_str(), compact_provider.as_str()));
            for (task_id, _, provider) in &rows {
                batch_input.push((task_id.as_str(), provider.as_str()));
            }
            let replies = batch_last_replies(c, &batch_input)?;
            if let Some(summary) = replies.get(compact_id) {
                total_chars = total_chars.saturating_add(summary.chars().count());
            }
            for (task_id, prompt, _) in &rows {
                total_chars = total_chars.saturating_add(prompt.chars().count());
                if let Some(reply) = replies.get(task_id) {
                    total_chars = total_chars.saturating_add(reply.chars().count());
                }
            }
            used_tokens = ((total_chars / 3) as u64).max(1);
        } else {
            let mut stmt = c.prepare(&format!(
                "SELECT t.id, t.prompt, COALESCE(tc.provider, ?3)
                 FROM tasks t
                 LEFT JOIN task_context tc ON tc.task_id = t.id
                 LEFT JOIN bot_messages bm ON bm.task_id = t.id
                 WHERE t.bot_id = ?1
                   AND t.status <> 'usage'
                   AND {thread_sql} = ?2
                   AND (bm.task_id IS NULL OR (bm.origin <> 'notice' AND json_extract(bm.payload, '$.hidden') IS NULL))
                   AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)
                 ORDER BY t.created_at DESC, t.rowid DESC
                 LIMIT 200"
            ))?;
            let rows: Vec<(String, String, String)> = stmt
                .query_map(params![bot, thread, bot_provider], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?
                .collect::<rusqlite::Result<_>>()?;
            let batch_input: Vec<(&str, &str)> = rows
                .iter()
                .map(|(task_id, _, provider)| (task_id.as_str(), provider.as_str()))
                .collect();
            let replies = batch_last_replies(c, &batch_input)?;
            for (task_id, prompt, _) in &rows {
                total_chars = total_chars.saturating_add(prompt.chars().count());
                if let Some(reply) = replies.get(task_id) {
                    total_chars = total_chars.saturating_add(reply.chars().count());
                }
            }
            used_tokens = (total_chars / 3) as u64;
        }
    }

    let max_tokens = model.as_deref().and_then(|m| a.usage.context_window_for(m));
    let pct = max_tokens
        .filter(|&m| m > 0)
        .map(|m| (used_tokens.saturating_mul(100) / m).min(100));

    let has_session: bool = if turns > 0 || latest_compact.is_some() {
        true
    } else {
        c.query_row(
            &format!(
                "SELECT EXISTS(
                     SELECT 1 FROM events e
                     JOIN tasks t ON t.id = e.task_id
                     WHERE t.bot_id = ?1
                       AND {thread_sql} = ?2
                       AND e.kind = 'output'
                       AND json_extract(e.data, '$.type') IN ('thread.started', 'system', 'result')
                       AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)
                 )"
            ),
            params![bot, thread],
            |r| r.get(0),
        )?
    };

    let last_compacted_at = latest_compact.as_ref().map(|(_, at, _, _)| at.clone());

    let breakdown_inputs = if used_tokens > 0 || turns > 0 || has_session {
        let is_cat = crate::cat::is(c, bot).unwrap_or(false);
        let traded = crate::market::traded(c, bot).is_some();
        let skills_hidden = is_skills_hidden(c, bot).unwrap_or(true);
        let workspace_root = if !project.is_empty() && !skills_hidden {
            crate::attachments::inside(a, project, "")
                .ok()
                .map(|resolved| {
                    if a.hooks.policy().member(a).is_some() {
                        PathBuf::from(project)
                    } else {
                        resolved
                    }
                })
        } else {
            None
        };
        let disabled_skills = if skills_hidden {
            std::collections::HashSet::new()
        } else {
            crate::skills::disabled_for_bot(c, bot).unwrap_or_default()
        };
        let shared_skills = if skills_hidden || traded {
            Vec::new()
        } else {
            crate::skills::enabled_shared_skills(c).unwrap_or_default()
        };
        let shared_memory = if traded {
            String::new()
        } else {
            crate::memory::shared_text(c).unwrap_or_default()
        };
        let team_context = if traded {
            String::new()
        } else {
            c.query_row(
                "SELECT value FROM app_settings WHERE key=?1",
                [crate::hooks::TEAM_CONTEXT],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .ok()
            .flatten()
            .unwrap_or_default()
        };
        let managed_projects_dir = if !traded && !a.hooks.policy().shared(a) {
            c.query_row(
                "SELECT project FROM managed_bot_workspaces WHERE bot_id=?1",
                [bot],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .ok()
            .flatten()
            .and_then(|p| crate::space::root::projects(FsPath::new(&p).parent()?))
        } else {
            None
        };
        let cat_manual = is_cat.then(|| crate::cat::manual_for(a, c));
        let allowed_connectors = crate::bot_config::connector_selection(a, raw_connectors);
        let connectors: Vec<(String, u64)> = if is_cat {
            Vec::new()
        } else {
            let mut items: Vec<(String, u64)> = a
                .connectors
                .for_bot(a, allowed_connectors.as_deref())
                .into_iter()
                .map(|entry| {
                    let name = entry["name"]
                        .as_str()
                        .or_else(|| entry["id"].as_str())
                        .unwrap_or("MCP")
                        .to_owned();
                    let tokens = estimate_text_tokens(&entry.to_string());
                    (name, tokens)
                })
                .collect();
            items.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            items.truncate(CONTEXT_BREAKDOWN_ITEM_LIMIT);
            items
        };

        let computer_use = crate::bot_config::computer_use(c, bot);
        let widgets = crate::bot_config::widgets_enabled(c, bot);
        let mut tool_defs = if is_cat {
            crate::bot_tools::cat_definitions()
        } else {
            let team = !traded;
            let mut tools = crate::bot_tools::definitions_with_provider(
                a.tool_provider.as_ref(),
                computer_use,
                team,
                false,
                widgets,
            );
            if crate::runner::asks_permission(access_tier, false, traded) {
                if let Some(arr) = tools.as_array_mut() {
                    arr.push(crate::approvals::permission::definition());
                }
            }
            if access_tier != crate::runner::Access::ReadOnly
                && !traded
                && computer_use
                && on_server
                && !a.hooks.policy().in_team(a)
                && crate::virtual_browser::browser_available()
            {
                if let Some(arr) = tools.as_array_mut() {
                    arr.extend(crate::virtual_browser::bridge::browser_tool_schemas());
                }
            }
            tools
        };
        let mut system_tools: Vec<(String, u64)> = tool_defs
            .as_array_mut()
            .map(|arr| {
                arr.iter()
                    .map(|tool| {
                        let name = tool["name"].as_str().unwrap_or("tool").to_owned();
                        let tokens = estimate_text_tokens(&tool.to_string());
                        (name, tokens)
                    })
                    .collect()
            })
            .unwrap_or_default();
        system_tools.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        system_tools.truncate(CONTEXT_BREAKDOWN_ITEM_LIMIT);

        Some(ContextBreakdownInputs {
            workspace_root,
            bot_name: bot_name.to_owned(),
            traded,
            skills_hidden,
            disabled_skills,
            shared_skills,
            shared_memory,
            team_context,
            managed_projects_dir,
            cat_manual,
            connectors,
            system_tools,
        })
    } else {
        None
    };

    Ok(ThreadContextCore {
        used_tokens,
        max_tokens,
        pct,
        turns,
        model,
        continuation: has_session,
        last_compacted_at,
        breakdown_inputs,
    })
}

fn read_workspace_text_file(root: &FsPath, filename: &str, max_bytes: u64) -> String {
    let Ok(root_fd) = open_workspace_root(root) else {
        return String::new();
    };
    let Ok(file) = open_workspace_child(&root_fd, OsStr::new(filename), false) else {
        return String::new();
    };
    let Ok(bytes) = bounded_bytes(file, max_bytes, "workspace text file too large") else {
        return String::new();
    };
    String::from_utf8(bytes).unwrap_or_default()
}

fn scale_breakdown_tokens(weights: &[u64], total: u64) -> Vec<u64> {
    let sum: u64 = weights.iter().copied().sum();
    if sum == 0 || total == 0 {
        return vec![0; weights.len()];
    }
    let mut scaled = Vec::with_capacity(weights.len());
    let mut remainders: Vec<(usize, u128)> = Vec::with_capacity(weights.len());
    let mut assigned = 0u64;
    for (idx, &w) in weights.iter().enumerate() {
        let num = u128::from(w) * u128::from(total);
        let floor = (num / u128::from(sum)) as u64;
        let rem = num % u128::from(sum);
        scaled.push(floor);
        assigned = assigned.saturating_add(floor);
        remainders.push((idx, rem));
    }
    let mut leftover = total.saturating_sub(assigned) as usize;
    remainders.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    for (idx, _) in remainders {
        if leftover == 0 {
            break;
        }
        if weights[idx] > 0 {
            scaled[idx] = scaled[idx].saturating_add(1);
            leftover -= 1;
        }
    }
    scaled
}

fn finalize_thread_context(core: ThreadContextCore) -> Value {
    let free_tokens = core
        .max_tokens
        .map(|max| max.saturating_sub(core.used_tokens));
    let breakdown = core
        .breakdown_inputs
        .filter(|_| core.used_tokens > 0)
        .map(|inp| build_context_breakdown(core.used_tokens, core.turns, inp));

    let mut out = json!({
        "used_tokens": core.used_tokens,
        "max_tokens": core.max_tokens,
        "pct": core.pct,
        "turns": core.turns,
        "model": core.model,
        "continuation": core.continuation,
    });
    if let Some(at) = core.last_compacted_at {
        out["last_compacted_at"] = json!(at);
    }
    if let Some(free) = free_tokens {
        out["free_tokens"] = json!(free);
    }
    if let Some(breakdown) = breakdown {
        out["breakdown"] = json!(breakdown);
    }
    out
}

fn build_context_breakdown(
    used_tokens: u64,
    turns: u64,
    inp: ContextBreakdownInputs,
) -> Vec<Value> {
    // 1. MCP tools / connected services
    let mcp_items: Vec<Value> = inp
        .connectors
        .iter()
        .map(|(name, tokens)| json!({ "name": name, "tokens": tokens }))
        .collect();
    let raw_mcp: u64 = inp.connectors.iter().map(|(_, t)| *t).sum();

    // 2. System tools (built-in Genmubot MCP schemas)
    let system_tool_items: Vec<Value> = inp
        .system_tools
        .iter()
        .map(|(name, tokens)| json!({ "name": name, "tokens": tokens }))
        .collect();
    let raw_system_tools: u64 = inp.system_tools.iter().map(|(_, t)| *t).sum();

    // 3. System prompt (AGENTS.md + Genmubot runtime guide + MCP instructions + team/cat docs)
    let mut prompt_pairs: Vec<(String, u64)> = Vec::new();
    let mut memory_pairs: Vec<(String, u64)> = Vec::new();
    let mut skill_entries: Vec<(String, u64, bool)> = Vec::new();

    if let Some(root) = inp.workspace_root.as_deref() {
        let agents_md =
            read_workspace_text_file(root, "AGENTS.md", crate::memory::BOT_LIMIT as u64);
        let agents_tokens = estimate_text_tokens(&agents_md);
        if agents_tokens > 0 {
            prompt_pairs.push(("AGENTS.md".into(), agents_tokens));
        }

        let memory_md_raw =
            read_workspace_text_file(root, "MEMORY.md", crate::memory::BOT_LIMIT as u64);
        let memory_trimmed = memory_md_raw.trim();
        if !memory_trimmed.is_empty() {
            let injected = if memory_trimmed.len() > crate::memory::PROMPT_LIMIT {
                &memory_trimmed[..memory_trimmed.floor_char_boundary(crate::memory::PROMPT_LIMIT)]
            } else {
                memory_trimmed
            };
            let mem_tokens = estimate_text_tokens(injected);
            if mem_tokens > 0 {
                memory_pairs.push(("MEMORY.md".into(), mem_tokens));
            }
        }

        if !inp.skills_hidden {
            for skill in
                crate::skills::read_workspace_skills(root, SKILL_LIMIT_COUNT, SKILL_FILE_LIMIT)
            {
                if inp
                    .disabled_skills
                    .contains(&skill.stem.to_ascii_lowercase())
                {
                    continue;
                }
                if skill.estimated_tokens > 0 {
                    let label = skill
                        .meta
                        .heading
                        .or(skill.meta.fm_title)
                        .unwrap_or(skill.stem);
                    skill_entries.push((label, skill.estimated_tokens, false));
                }
            }
        }
    }

    let guide_text = crate::memory::guide(&inp.bot_name, inp.managed_projects_dir.as_deref());
    let runtime_tokens =
        estimate_text_tokens(&guide_text) + estimate_text_tokens(crate::mcp::INSTRUCTIONS);
    if runtime_tokens > 0 {
        prompt_pairs.push(("Genmubot 运行指令".into(), runtime_tokens));
    }
    let team_tokens = estimate_text_tokens(&inp.team_context);
    if team_tokens > 0 {
        prompt_pairs.push(("公司说明".into(), team_tokens));
    }
    if let Some(manual) = inp.cat_manual.as_deref() {
        let manual_tokens = estimate_text_tokens(manual);
        if manual_tokens > 0 {
            prompt_pairs.push(("操作手册".into(), manual_tokens));
        }
    }
    prompt_pairs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let raw_system_prompt: u64 = prompt_pairs.iter().map(|(_, t)| *t).sum();
    let system_prompt_items: Vec<Value> = prompt_pairs
        .into_iter()
        .map(|(name, tokens)| json!({ "name": name, "tokens": tokens }))
        .collect();

    // 4. Skills (shared skills capped at SHARED_PROMPT_LIMIT + local skills)
    let local_names: std::collections::HashSet<String> = skill_entries
        .iter()
        .map(|(name, _, _)| name.to_ascii_lowercase())
        .collect();
    let mut shared_bytes = 0usize;
    for (name, content) in inp.shared_skills {
        let low = name.to_ascii_lowercase();
        if inp.disabled_skills.contains(&low) || local_names.contains(&low) {
            continue;
        }
        let trimmed = content.trim();
        if trimmed.is_empty() {
            continue;
        }
        let remaining = CONTEXT_SHARED_SKILLS_LIMIT.saturating_sub(shared_bytes);
        if remaining == 0 {
            break;
        }
        let slice = if trimmed.len() > remaining {
            &trimmed[..trimmed.floor_char_boundary(remaining)]
        } else {
            trimmed
        };
        shared_bytes = shared_bytes.saturating_add(slice.len());
        let tokens = estimate_text_tokens(slice);
        if tokens > 0 {
            skill_entries.push((name, tokens, true));
        }
    }
    skill_entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    skill_entries.truncate(CONTEXT_BREAKDOWN_ITEM_LIMIT);
    let raw_skills: u64 = skill_entries.iter().map(|(_, t, _)| *t).sum();
    let skill_items: Vec<Value> = skill_entries
        .into_iter()
        .map(|(name, tokens, shared)| json!({ "name": name, "tokens": tokens, "shared": shared }))
        .collect();

    // 5. Memory files (MEMORY.md + shared memory)
    if !inp.traded {
        let shared_mem_tokens = estimate_text_tokens(&inp.shared_memory);
        if shared_mem_tokens > 0 {
            memory_pairs.push(("共享记忆".into(), shared_mem_tokens));
        }
    }
    memory_pairs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let raw_memory: u64 = memory_pairs.iter().map(|(_, t)| *t).sum();
    let memory_items: Vec<Value> = memory_pairs
        .into_iter()
        .map(|(name, tokens)| json!({ "name": name, "tokens": tokens }))
        .collect();

    // Reconcile category totals with provider-reported used_tokens so sum(tokens) == used_tokens.
    let raw_static = raw_mcp
        .saturating_add(raw_system_tools)
        .saturating_add(raw_system_prompt)
        .saturating_add(raw_skills)
        .saturating_add(raw_memory);

    let (messages_tok, mcp_tok, tools_tok, prompt_tok, skills_tok, memory_tok) =
        if used_tokens >= raw_static {
            (
                used_tokens.saturating_sub(raw_static),
                raw_mcp,
                raw_system_tools,
                raw_system_prompt,
                raw_skills,
                raw_memory,
            )
        } else {
            let msg_weight = if turns > 0 {
                used_tokens.max(1)
            } else {
                used_tokens / 4
            };
            let scaled = scale_breakdown_tokens(
                &[
                    msg_weight,
                    raw_mcp,
                    raw_system_tools,
                    raw_system_prompt,
                    raw_skills,
                    raw_memory,
                ],
                used_tokens,
            );
            (
                scaled[0], scaled[1], scaled[2], scaled[3], scaled[4], scaled[5],
            )
        };

    let mut categories = Vec::with_capacity(6);
    if messages_tok > 0 || turns > 0 {
        categories.push(json!({ "key": "messages", "tokens": messages_tok }));
    }
    if mcp_tok > 0 || !mcp_items.is_empty() {
        categories.push(json!({ "key": "mcp_tools", "tokens": mcp_tok, "items": mcp_items }));
    }
    if tools_tok > 0 || !system_tool_items.is_empty() {
        categories.push(
            json!({ "key": "system_tools", "tokens": tools_tok, "items": system_tool_items }),
        );
    }
    if prompt_tok > 0 || !system_prompt_items.is_empty() {
        categories.push(
            json!({ "key": "system_prompt", "tokens": prompt_tok, "items": system_prompt_items }),
        );
    }
    if skills_tok > 0 || !skill_items.is_empty() {
        categories.push(json!({ "key": "skills", "tokens": skills_tok, "items": skill_items }));
    }
    if memory_tok > 0 || !memory_items.is_empty() {
        categories.push(json!({ "key": "memory", "tokens": memory_tok, "items": memory_items }));
    }
    categories
}

// ============================================================================
// GET /api/dev-overview (and alias GET /api/team/dev-overview)
// ============================================================================

fn overview_thread_visible(
    a: &App,
    headers: &HeaderMap,
    bot: &str,
    main_thread: &str,
    thread: &str,
) -> bool {
    if thread.starts_with(crate::fleet::background::THREAD_PREFIX) {
        return false;
    }
    if !a.hooks.policy().shared(a) {
        return true;
    }
    if a.hooks.policy().central_archived_main(thread, main_thread) {
        return false;
    }
    crate::bot_pulls::thread_visible_for_pulls(a, headers, bot, thread)
}

fn filter_base_branch(base: &str) -> Option<String> {
    let trimmed = base.trim();
    (!trimmed.is_empty()
        && !((trimmed.len() == 40 || trimmed.len() == 64)
            && trimmed.bytes().all(|ch| ch.is_ascii_hexdigit())))
    .then(|| base.to_owned())
}

struct PullRow {
    repo: String,
    number: u64,
    thread_id: String,
    head_branch: Option<String>,
    following: bool,
    working: bool,
    updated_at: String,
}

#[derive(Default)]
struct RawCloneData {
    clones: Vec<(String, String, String)>,
    fallback_repo: Option<String>,
}

fn load_bot_clones_db(c: &Connection, bot: &str) -> rusqlite::Result<RawCloneData> {
    let mut clones = Vec::new();
    if crate::schema::table_exists(c, "github_clones")? {
        let mut stmt = c.prepare(
            "SELECT path, repo, base FROM github_clones WHERE bot_id=?1 ORDER BY rowid DESC",
        )?;
        clones = stmt
            .query_map([bot], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
    }
    let fallback_repo =
        crate::bot_config::github_repos(c, bot).and_then(|repos| repos.into_iter().next());
    Ok(RawCloneData {
        clones,
        fallback_repo,
    })
}

/// Read-only multi-bot developer overview across all visible non-special, non-traded bots.
/// Zero external network calls; respects team shared mode bot and thread visibility boundaries.
pub async fn dev_overview(State(a): State<App>, headers: HeaderMap) -> ApiResult {
    let shared = a.hooks.policy().shared(&a);
    if shared
        && !a.hooks.policy().admin(&headers)
        && a.hooks.policy().central_bot_header(&headers).is_none()
    {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "没有权限打开这个工作台".into(),
        ));
    }

    let (
        visible_bots,
        tasks_by_bot,
        actions_by_bot,
        pulls_by_bot,
        clones_by_bot,
        repos_by_bot,
        chosen_map,
    ) = {
        let c = a.read_db();
        let mut tables = std::collections::HashSet::new();
        {
            let mut stmt = c.prepare_cached(
                "SELECT name FROM sqlite_schema
                 WHERE type='table'
                   AND name IN ('bot_tracked_pulls','connector_actions','github_clones','market_bots','bot_github_repos')",
            )?;
            for name in stmt.query_map([], |r| r.get::<_, String>(0))? {
                tables.insert(name?);
            }
        }
        let has_pulls = tables.contains("bot_tracked_pulls");
        let has_actions = tables.contains("connector_actions");
        let has_clones = tables.contains("github_clones");
        let has_market_bots = tables.contains("market_bots");
        let has_github_repos = tables.contains("bot_github_repos");
        let now = crate::approvals::now();

        let cat_id = crate::cat::id(&c)?;
        let mut traded_bots = std::collections::HashSet::new();
        if has_market_bots {
            let mut stmt = c.prepare_cached("SELECT bot_id FROM market_bots")?;
            for bot_id in stmt.query_map([], |r| r.get::<_, String>(0))? {
                traded_bots.insert(bot_id?);
            }
        }

        let mut bot_stmt = c.prepare_cached(
            "SELECT b.id, b.name, b.project, b.created_at
             FROM bots b
             LEFT JOIN bot_metadata m ON m.bot_id = b.id
             WHERE m.deleted_at IS NULL AND b.provider <> ?1
             ORDER BY b.created_at, b.rowid",
        )?;
        let raw_bots: Vec<(String, String, String, String)> = bot_stmt
            .query_map([crate::rooms::PROVIDER], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .collect::<rusqlite::Result<_>>()?;

        let visible_bots: Vec<(String, String, String, String)> = raw_bots
            .into_iter()
            .filter(|(bot_id, _, _, _)| {
                cat_id.as_deref() != Some(bot_id.as_str())
                    && !traded_bots.contains(bot_id)
                    && (!shared || a.hooks.policy().central_bot_allowed(&headers, bot_id))
            })
            .collect();

        if visible_bots.is_empty() {
            return Ok(Json(json!({
                "bots": [],
                "summary": {
                    "running": 0,
                    "waiting_approval": 0,
                    "failed": 0,
                    "idle": 0,
                    "tracked_prs": 0,
                },
            })));
        }

        let bot_ids: Vec<&str> = visible_bots.iter().map(|(id, ..)| id.as_str()).collect();
        let bot_ids_json = serde_json::to_string(&bot_ids).unwrap_or_else(|_| "[]".into());
        let chosen_map = a.hooks.execution().chosen_all(&a, &c)?;

        let mut tasks_by_bot: std::collections::HashMap<String, Vec<(String, String, String)>> =
            std::collections::HashMap::new();
        {
            let mut task_stmt = c.prepare_cached(
                "SELECT bot_id, status, updated_at, thread_id
                 FROM (
                     SELECT t.bot_id,
                            t.status,
                            t.updated_at,
                            COALESCE(tt.thread_id, '') AS thread_id,
                            ROW_NUMBER() OVER (PARTITION BY t.bot_id ORDER BY t.updated_at DESC, t.rowid DESC) AS rn
                     FROM tasks t
                     LEFT JOIN thread_tasks tt ON tt.task_id = t.id
                     LEFT JOIN bot_messages bm ON bm.task_id = t.id
                     WHERE t.bot_id IN (SELECT value FROM json_each(?1))
                       AND t.status <> 'usage'
                       AND (bm.task_id IS NULL OR json_extract(bm.payload, '$.hidden') IS NULL)
                       AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)
                       AND (tt.thread_id IS NULL OR NOT EXISTS(SELECT 1 FROM closed_bot_threads cb WHERE cb.thread_id = tt.thread_id))
                 )
                 WHERE rn <= 100
                 ORDER BY bot_id, rn",
            )?;
            for row in task_stmt.query_map([&bot_ids_json], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })? {
                let (bot_id, status, updated_at, thread_id) = row?;
                tasks_by_bot
                    .entry(bot_id)
                    .or_default()
                    .push((status, updated_at, thread_id));
            }
        }

        let mut actions_by_bot: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        if has_actions {
            let mut act_stmt = c.prepare_cached(
                "SELECT ca.bot_id, COALESCE(tt.thread_id, '')
                 FROM connector_actions ca
                 LEFT JOIN thread_tasks tt ON tt.task_id = ca.task_id
                 WHERE ca.bot_id IN (SELECT value FROM json_each(?1))
                   AND ca.status = 'pending'
                   AND ca.expires_at > ?2
                   AND (tt.thread_id IS NULL OR NOT EXISTS(SELECT 1 FROM closed_bot_threads cb WHERE cb.thread_id = tt.thread_id))",
            )?;
            for row in act_stmt.query_map(params![&bot_ids_json, now], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })? {
                let (bot_id, thread) = row?;
                actions_by_bot.entry(bot_id).or_default().push(thread);
            }
        }

        let mut pulls_by_bot: std::collections::HashMap<String, Vec<PullRow>> =
            std::collections::HashMap::new();
        if has_pulls {
            let mut pr_stmt = c.prepare_cached(
                "SELECT p.bot_id, p.repo, p.number, p.thread_id, p.head_branch,
                        f.bot_id IS NOT NULL,
                        EXISTS(
                            SELECT 1 FROM tasks t
                            LEFT JOIN thread_tasks tt ON tt.task_id = t.id
                            WHERE t.bot_id = p.bot_id
                              AND t.status IN ('queued', 'running')
                              AND COALESCE(tt.thread_id, '') = p.thread_id
                        ),
                        p.updated_at
                 FROM bot_tracked_pulls p
                 LEFT JOIN bot_pull_follows f ON f.bot_id = p.bot_id
                 WHERE p.bot_id IN (SELECT value FROM json_each(?1))
                   AND (p.thread_id = '' OR NOT EXISTS(SELECT 1 FROM closed_bot_threads cb WHERE cb.thread_id = p.thread_id))
                 ORDER BY p.bot_id, p.updated_at DESC, p.rowid DESC",
            )?;
            for row in pr_stmt.query_map([&bot_ids_json], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    PullRow {
                        repo: r.get(1)?,
                        number: r.get::<_, i64>(2)? as u64,
                        thread_id: r.get(3)?,
                        head_branch: r.get(4)?,
                        following: r.get(5)?,
                        working: r.get(6)?,
                        updated_at: r.get(7)?,
                    },
                ))
            })? {
                let (bot_id, pr) = row?;
                pulls_by_bot.entry(bot_id).or_default().push(pr);
            }
        }

        let mut clones_by_bot: std::collections::HashMap<String, Vec<(String, String, String)>> =
            std::collections::HashMap::new();
        if has_clones {
            let mut clone_stmt = c.prepare_cached(
                "SELECT bot_id, path, repo, base
                 FROM github_clones
                 WHERE bot_id IN (SELECT value FROM json_each(?1))
                 ORDER BY bot_id, rowid DESC",
            )?;
            for row in clone_stmt.query_map([&bot_ids_json], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })? {
                let (bot_id, path, repo, base) = row?;
                clones_by_bot
                    .entry(bot_id)
                    .or_default()
                    .push((path, repo, base));
            }
        }

        let mut repos_by_bot: std::collections::HashMap<String, Option<String>> =
            std::collections::HashMap::new();
        if has_github_repos {
            let mut repo_stmt = c.prepare_cached(
                "SELECT bot_id, repos
                 FROM bot_github_repos
                 WHERE bot_id IN (SELECT value FROM json_each(?1))",
            )?;
            for row in repo_stmt.query_map([&bot_ids_json], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })? {
                let (bot_id, raw_repos) = row?;
                let first = serde_json::from_str::<Vec<String>>(&raw_repos)
                    .ok()
                    .and_then(|repos| repos.into_iter().next());
                repos_by_bot.insert(bot_id, first);
            }
        }

        (
            visible_bots,
            tasks_by_bot,
            actions_by_bot,
            pulls_by_bot,
            clones_by_bot,
            repos_by_bot,
            chosen_map,
        )
    };

    tokio::task::spawn_blocking(move || -> ApiResult {
        struct OverviewEntry {
            status_rank: u8,
            updated_at: String,
            bot_id: String,
            json: Value,
        }

        let canon_home = if clones_by_bot.is_empty() {
            None
        } else {
            a.profile.home.canonicalize().ok()
        };

        let mut entries: Vec<OverviewEntry> = Vec::with_capacity(visible_bots.len());
        let mut running_count: u64 = 0;
        let mut waiting_count: u64 = 0;
        let mut failed_count: u64 = 0;
        let mut idle_count: u64 = 0;
        let mut tracked_prs_count: u64 = 0;

        for (bot_id, name, project, created_at) in visible_bots {
            let main_thread = if shared {
                a.hooks.policy().central_main_thread(&a, &bot_id)?
            } else {
                String::new()
            };

            let mut has_running = false;
            let mut latest_status: Option<String> = None;
            let mut latest_updated_at: Option<String> = None;
            let mut latest_thread: Option<String> = None;
            for (st, updated, thread) in tasks_by_bot.get(&bot_id).into_iter().flatten() {
                if !overview_thread_visible(&a, &headers, &bot_id, &main_thread, thread) {
                    continue;
                }
                if st == "running" || st == "queued" {
                    has_running = true;
                }
                if latest_status.is_none() {
                    latest_status = Some(st.clone());
                    latest_updated_at = Some(updated.clone());
                    latest_thread = Some(thread.clone());
                }
            }

            let mut pending_approvals: u64 = 0;
            for thread in actions_by_bot.get(&bot_id).into_iter().flatten() {
                if overview_thread_visible(&a, &headers, &bot_id, &main_thread, thread) {
                    pending_approvals += 1;
                }
            }

            let mut visible_pulls: Vec<&PullRow> = Vec::new();
            for pr in pulls_by_bot.get(&bot_id).into_iter().flatten() {
                if overview_thread_visible(&a, &headers, &bot_id, &main_thread, &pr.thread_id) {
                    visible_pulls.push(pr);
                }
            }
            tracked_prs_count += visible_pulls.len() as u64;

            let chosen_pr = latest_thread
                .as_deref()
                .and_then(|t| visible_pulls.iter().copied().find(|p| p.thread_id == t))
                .or_else(|| visible_pulls.first().copied());

            let thread_id = latest_thread
                .or_else(|| chosen_pr.map(|p| p.thread_id.clone()))
                .unwrap_or_else(|| main_thread.clone());

            let thread_work_dir = if shared && !thread_id.is_empty() {
                crate::attachments::attachment_home(&a, &thread_id)
                    .ok()
                    .flatten()
                    .map(|home| home.join(crate::attachments::WORK))
            } else {
                None
            };

            let raw_clones = RawCloneData {
                clones: clones_by_bot.get(&bot_id).cloned().unwrap_or_default(),
                fallback_repo: repos_by_bot.get(&bot_id).cloned().flatten(),
            };
            let (clone_repo, _, clone_base) = resolve_repo_and_clone_fs(
                &a,
                &headers,
                &bot_id,
                &thread_id,
                &project,
                thread_work_dir.as_deref(),
                canon_home.as_deref(),
                &raw_clones,
            );
            let repo = chosen_pr.map(|p| p.repo.clone()).or(clone_repo);
            let branch = chosen_pr.and_then(|p| p.head_branch.clone()).or(clone_base);

            let computer = chosen_map.get(&bot_id).cloned();

            let (status, status_rank) = if has_running {
                running_count += 1;
                ("running", 0u8)
            } else if pending_approvals > 0 {
                waiting_count += 1;
                ("waiting_approval", 1u8)
            } else if latest_status.as_deref() == Some("failed") {
                failed_count += 1;
                ("failed", 2u8)
            } else {
                idle_count += 1;
                ("idle", 3u8)
            };

            let updated_at = [
                latest_updated_at.as_deref(),
                chosen_pr.map(|p| p.updated_at.as_str()),
                Some(created_at.as_str()),
            ]
            .into_iter()
            .flatten()
            .max()
            .unwrap_or(&created_at)
            .to_owned();

            let pr_json = |p: &PullRow| {
                json!({
                    "repo": p.repo,
                    "number": p.number,
                    "url": format!("https://github.com/{}/pull/{}", p.repo, p.number),
                    "head_branch": p.head_branch,
                    "following": p.following,
                    "working": p.working,
                })
            };
            let working_prs: Vec<Value> = visible_pulls
                .iter()
                .copied()
                .filter(|p| p.working)
                .map(pr_json)
                .collect();
            let pr_json = chosen_pr.map_or(Value::Null, pr_json);

            entries.push(OverviewEntry {
                status_rank,
                updated_at: updated_at.clone(),
                bot_id: bot_id.clone(),
                json: json!({
                    "bot_id": bot_id,
                    "name": name,
                    "status": status,
                    "pending_approvals": pending_approvals,
                    "thread_id": thread_id,
                    "repo": repo,
                    "branch": branch,
                    "computer": computer,
                    "pr": pr_json,
                    "prs": working_prs,
                    "updated_at": updated_at,
                }),
            });
        }

        entries.sort_by(|a, b| {
            a.status_rank
                .cmp(&b.status_rank)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.bot_id.cmp(&b.bot_id))
        });

        let bots: Vec<Value> = entries.into_iter().map(|e| e.json).collect();
        Ok(Json(json!({
            "bots": bots,
            "summary": {
                "running": running_count,
                "waiting_approval": waiting_count,
                "failed": failed_count,
                "idle": idle_count,
                "tracked_prs": tracked_prs_count,
            },
        })))
    })
    .await
    .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "出错了".into()))?
}

fn resolve_node(a: &App, computer: Option<&str>) -> Value {
    if let Some(id) = computer {
        let (name, online) = match a.computers.desktop(id) {
            Some((name, online)) => (if name.is_empty() { id.to_owned() } else { name }, online),
            None => (id.to_owned(), false),
        };
        json!({
            "kind": "desktop",
            "id": id,
            "name": name,
            "online": online,
        })
    } else if a.hooks.policy().in_team(a) {
        json!({
            "kind": "sandbox",
            "id": "server",
            "name": "服务器沙盒",
            "online": true,
        })
    } else {
        json!({
            "kind": "local",
            "id": "local",
            "name": "本机",
            "online": true,
        })
    }
}

fn clone_thread_from_path(home: &FsPath, path: &str) -> Option<String> {
    if let Some(rest) = path.strip_prefix("desktop:") {
        let arr: Value = serde_json::from_str(rest).ok()?;
        return arr.get(2)?.as_str().map(str::to_owned);
    }
    let rel = FsPath::new(path).strip_prefix(home).ok()?;
    let first = rel.components().next()?;
    let Component::Normal(dir) = first else {
        return None;
    };
    let tab = dir.to_str()?.strip_prefix("thread-")?;
    if let Some(bg) = tab.strip_prefix("bg-") {
        Some(format!("{}{bg}", crate::fleet::background::THREAD_PREFIX))
    } else {
        Some(tab.to_owned())
    }
}

fn clone_thread_from_homes(
    home: &FsPath,
    canon_home: Option<&FsPath>,
    path: &str,
) -> Option<String> {
    clone_thread_from_path(home, path)
        .or_else(|| canon_home.and_then(|ch| clone_thread_from_path(ch, path)))
}

#[allow(clippy::too_many_arguments)]
fn resolve_repo_and_clone_fs(
    a: &App,
    headers: &HeaderMap,
    bot: &str,
    thread: &str,
    project: &str,
    thread_work_dir: Option<&FsPath>,
    canon_home: Option<&FsPath>,
    data: &RawCloneData,
) -> (Option<String>, Option<PathBuf>, Option<String>) {
    if data.clones.is_empty() {
        return (data.fallback_repo.clone(), None, None);
    }
    let proj = (!project.is_empty()).then(|| FsPath::new(project));
    let canon_proj = proj.and_then(|p| p.canonicalize().ok());
    let canon_work = thread_work_dir.and_then(|w| w.canonicalize().ok());

    let mut clones: Vec<(&str, &str, &str)> = Vec::new();
    for (path, repo, base) in &data.clones {
        if a.hooks.policy().shared(a) {
            let under_project = !path.starts_with("desktop:")
                && (proj.is_some_and(|p| FsPath::new(path).starts_with(p))
                    || canon_proj
                        .as_deref()
                        .is_some_and(|cp| FsPath::new(path).starts_with(cp)));
            let visible_thread_clone = clone_thread_from_homes(&a.profile.home, canon_home, path)
                .is_some_and(|clone_tab| {
                    crate::bot_pulls::thread_visible_for_pulls(a, headers, bot, &clone_tab)
                });
            // Fail closed in team mode: only include clones under the bot's shared project
            // directory or belonging to a thread visible to this caller.
            if !under_project && !visible_thread_clone {
                continue;
            }
        }
        clones.push((path.as_str(), repo.as_str(), base.as_str()));
    }

    // 1. Prefer clone matching the current thread's work directory (or desktop clone thread).
    let chosen = clones
        .iter()
        .find(|(path, _, _)| {
            if let Some(rest) = path.strip_prefix("desktop:") {
                return serde_json::from_str::<Value>(rest)
                    .ok()
                    .and_then(|v| v.get(2)?.as_str().map(|t| t == thread))
                    .unwrap_or(false);
            }
            thread_work_dir.is_some_and(|work| FsPath::new(path).starts_with(work))
                || canon_work
                    .as_deref()
                    .is_some_and(|cw| FsPath::new(path).starts_with(cw))
        })
        // 2. Next prefer a clone directly under the bot's project directory.
        .or_else(|| {
            proj.and_then(|proj| {
                clones.iter().find(|(path, _, _)| {
                    !path.starts_with("desktop:")
                        && (FsPath::new(path).starts_with(proj)
                            || canon_proj
                                .as_deref()
                                .is_some_and(|cp| FsPath::new(path).starts_with(cp)))
                })
            })
        })
        // 3. Otherwise fall back to the bot's latest visible clone.
        .or_else(|| clones.first());

    if let Some(&(path, repo, base)) = chosen {
        let dir = (!path.starts_with("desktop:")).then(|| PathBuf::from(path));
        let branch = dir.as_ref().and_then(|_| filter_base_branch(base));
        return (Some(repo.to_owned()), dir, branch);
    }

    (data.fallback_repo.clone(), None, None)
}

fn normalize_lexical(path: &FsPath) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn open_dir_safe(path: &FsPath, strict: bool) -> Option<(std::fs::File, PathBuf)> {
    let resolved = if strict {
        path.to_path_buf()
    } else {
        path.canonicalize().ok()?
    };
    let fd = open_workspace_root(&resolved).ok()?;
    Some((fd, resolved))
}

/// Pure file-based `.git/HEAD` reader (handles both normal `.git` directories and
/// worktree `.git` files with `gitdir: ...`), using `O_NOFOLLOW`, strict per-candidate root
/// containment in both strict and non-strict modes, and zero subprocesses.
fn inspect_git_head(
    repo_dir: &FsPath,
    allowed_root: &FsPath,
    strict: bool,
) -> Option<(Option<String>, bool)> {
    let resolved_allowed = if strict {
        normalize_lexical(allowed_root)
    } else {
        allowed_root.canonicalize().ok()?
    };
    let (dir_fd, resolved_repo) = open_dir_safe(repo_dir, strict)?;
    let repo_check = if strict {
        normalize_lexical(&resolved_repo)
    } else {
        resolved_repo.clone()
    };
    if !repo_check.starts_with(&resolved_allowed) {
        return None;
    }

    // Case 1: Normal `.git` directory.
    if let Ok(git_dir_fd) = open_workspace_child(&dir_fd, OsStr::new(".git"), true) {
        let head_file = open_workspace_child(&git_dir_fd, OsStr::new("HEAD"), false).ok()?;
        let bytes = bounded_bytes(head_file, GIT_FILE_LIMIT, "HEAD too large").ok()?;
        let text = String::from_utf8(bytes).ok()?;
        return Some((parse_git_head(&text), false));
    }

    // Case 2: Worktree `.git` file containing `gitdir: <path>`.
    let git_file = open_workspace_child(&dir_fd, OsStr::new(".git"), false).ok()?;
    let bytes = bounded_bytes(git_file, GIT_FILE_LIMIT, ".git file too large").ok()?;
    let text = String::from_utf8(bytes).ok()?;
    let target = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("gitdir:"))?
        .trim();
    if target.is_empty() || target.chars().any(char::is_control) {
        return None;
    }

    let raw_gitdir = FsPath::new(target);
    let gitdir_path = if raw_gitdir.is_absolute() {
        normalize_lexical(raw_gitdir)
    } else {
        normalize_lexical(&resolved_repo.join(raw_gitdir))
    };

    if strict && !gitdir_path.starts_with(&resolved_allowed) {
        return None;
    }
    let resolved_gitdir = if strict {
        gitdir_path
    } else {
        let canon = gitdir_path.canonicalize().ok()?;
        if !canon.starts_with(&resolved_allowed) {
            return None;
        }
        canon
    };

    let (gitdir_fd, _) = open_dir_safe(&resolved_gitdir, strict)?;
    let head_file = open_workspace_child(&gitdir_fd, OsStr::new("HEAD"), false).ok()?;
    let head_bytes = bounded_bytes(head_file, GIT_FILE_LIMIT, "HEAD too large").ok()?;
    let head_text = String::from_utf8(head_bytes).ok()?;
    Some((parse_git_head(&head_text), true))
}

fn parse_git_head(content: &str) -> Option<String> {
    let trimmed = content.trim();
    if let Some(rest) = trimmed.strip_prefix("ref:") {
        let reference = rest.trim();
        let branch = reference.strip_prefix("refs/heads/").unwrap_or(reference);
        if branch.is_empty() || branch.chars().any(char::is_control) {
            return None;
        }
        return Some(branch.to_owned());
    }
    if (trimmed.len() == 40 || trimmed.len() == 64)
        && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Some(trimmed[..8].to_ascii_lowercase());
    }
    None
}

// ============================================================================
// GET /api/bots/{id}/turns/{task}/steps
// ============================================================================

/// Returns paired, secret-redacted, size-capped execution step details for a single turn.
pub async fn turn_steps(
    State(a): State<App>,
    Path((bot, task)): Path<(String, String)>,
    headers: HeaderMap,
) -> ApiResult {
    let raw_events = {
        let c = a.read_db();
        let exists: bool = c.query_row(
            "SELECT EXISTS(
                 SELECT 1 FROM tasks t
                 LEFT JOIN bot_metadata m ON m.bot_id = t.bot_id
                 WHERE t.id = ?1 AND t.bot_id = ?2 AND m.deleted_at IS NULL
                   AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)
             )",
            params![task, bot],
            |r| r.get(0),
        )?;
        if !exists {
            return Err(unknown("找不到这轮任务"));
        }

        if a.hooks.policy().shared(&a) {
            a.hooks.policy().central_same_bot(&c, &headers, &task)?;
            let thread = a.hooks.policy().central_task_thread(&c, &task)?;
            if !crate::bot_pulls::thread_visible_for_pulls(&a, &headers, &bot, &thread) {
                return Err(ApiError(
                    StatusCode::FORBIDDEN,
                    "无权查看这轮任务的执行步骤".into(),
                ));
            }
            if !thread.is_empty()
                && crate::bot_workbench::threads::owned_open(&c, &bot, &thread)? == Some(false)
            {
                return Err(unknown("找不到这轮任务"));
            }
        }

        let mut stmt = c.prepare(
            "SELECT id, kind, data FROM events
             WHERE task_id = ?1 AND kind IN ('running','fallback','output', 'tool_result', 'stderr')
             ORDER BY id ASC",
        )?;
        let rows: Vec<(i64, String, String)> = stmt
            .query_map([&task], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        rows
    };

    let mut trace = build_turn_steps(&raw_events, &a.usage);
    trace["task_id"] = json!(task);
    Ok(Json(trace))
}

#[derive(Default)]
struct StepRecord {
    id: String,
    kind: &'static str,
    name: String,
    status: &'static str,
    command: Option<String>,
    input: Option<String>,
    output: Option<String>,
    error: Option<String>,
    exit_code: Option<i64>,
    diff: Option<String>,
    duration_ms: Option<f64>,
    model_call_id: Option<i64>,
}

impl StepRecord {
    fn running(id: String, kind: &'static str, name: impl Into<String>) -> Self {
        Self {
            id,
            kind,
            name: name.into(),
            status: "running",
            ..Self::default()
        }
    }

    fn for_tool(id: String, name: &str, input: &Value) -> Self {
        Self {
            command: extract_command(name, input),
            input: format_input(input),
            diff: build_tool_diff(name, input),
            ..Self::running(id, step_kind(name, input), name)
        }
    }

    fn into_json(self) -> Value {
        let mut truncated = false;
        let mut cap =
            |v: Option<String>, limit| v.map(|s| redact_and_cap(&s, limit, &mut truncated));

        json!({
            "id": self.id,
            "kind": self.kind,
            "name": self.name,
            "status": self.status,
            "command": cap(self.command, CAP_COMMAND),
            "input": cap(self.input, CAP_INPUT),
            "output": cap(self.output, CAP_OUTPUT),
            "error": cap(self.error, CAP_ERROR),
            "exit_code": self.exit_code,
            "diff": cap(self.diff, CAP_DIFF),
            "duration_ms": self.duration_ms,
            "model_call_id": self.model_call_id,
            "truncated": truncated,
        })
    }
}

fn redact_and_cap(text: &str, limit: usize, truncated: &mut bool) -> String {
    let pre_clipped = text.len() > REDACT_PRE_CAP;
    let slice = if pre_clipped {
        *truncated = true;
        &text[..text.floor_char_boundary(REDACT_PRE_CAP)]
    } else {
        text
    };
    let mut clean = crate::upgrade::without_secrets(slice);
    if clean.len() > limit {
        *truncated = true;
        let end = clean.floor_char_boundary(limit);
        clean.truncate(end);
    }
    clean
}

fn envelope(value: &Value) -> Option<Value> {
    let mut current = value.clone();
    for _ in 0..16 {
        match current {
            Value::Object(_) => return Some(current),
            Value::String(ref text) => current = serde_json::from_str(text).ok()?,
            _ => return None,
        }
    }
    None
}

fn parse_json_or_clone(value: &Value) -> Value {
    match value {
        Value::String(text) => serde_json::from_str(text).unwrap_or_else(|_| value.clone()),
        other => other.clone(),
    }
}

use crate::bot_workbench::plan_tool;

fn step_kind(name: &str, input: &Value) -> &'static str {
    let short = name.rsplit("__").next().unwrap_or(name);
    match short {
        "ask_user" => "ask",
        "bot_ask" => "delegate",
        "send_file" => "file",
        "connector_request" | "connector_call" | "connector_tools" => "connector",
        _ => match short.to_ascii_lowercase().as_str() {
            "bash"
            | "powershell"
            | "command_execution"
            | "computer_run_command"
            | "run_command"
            | "run_shell_command" => "command",
            "read" | "glob" | "grep" | "ls" | "list" | "computer_read_file" | "read_file"
            | "list_files" | "grep_search" => "read",
            "edit"
            | "write"
            | "multiedit"
            | "notebookedit"
            | "file_change"
            | "computer_write_file"
            | "edit_file"
            | "write_file" => "edit",
            "websearch" | "web_search" => "search",
            "webfetch" => "web",
            "task" | "agent" => "subtask",
            _ => {
                if input
                    .get("connector")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
                {
                    "connector"
                } else {
                    "tool"
                }
            }
        },
    }
}

fn extract_command(name: &str, input: &Value) -> Option<String> {
    let short = name.rsplit("__").next().unwrap_or(name);
    let is_cmd_tool = matches!(
        short.to_ascii_lowercase().as_str(),
        "bash"
            | "powershell"
            | "command_execution"
            | "computer_run_command"
            | "run_command"
            | "run_shell_command"
    );
    let raw = match input.get("command") {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.clone()),
        Some(Value::Array(words)) => {
            let joined = words
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ");
            (!joined.trim().is_empty()).then_some(joined)
        }
        _ => input
            .get("CommandLine")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned),
    };
    if is_cmd_tool {
        raw
    } else {
        raw.filter(|_| input.get("file_path").is_none() && input.get("path").is_none())
    }
}

fn format_input(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(s) if s.is_empty() => None,
        Value::String(s) => Some(s.clone()),
        Value::Object(map) if map.is_empty() => None,
        Value::Array(arr) if arr.is_empty() => None,
        other => serde_json::to_string_pretty(other).ok(),
    }
}

fn extract_tool_result_text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(s) => (!s.is_empty()).then(|| s.clone()),
        Value::Array(parts) => {
            let joined = parts
                .iter()
                .filter_map(|part| match part {
                    Value::String(s) => Some(s.as_str()),
                    Value::Object(map) => map
                        .get("text")
                        .and_then(Value::as_str)
                        .or_else(|| map.get("message").and_then(Value::as_str)),
                    _ => None,
                })
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            (!joined.is_empty()).then_some(joined)
        }
        Value::Object(map) => {
            if let Some(content) = map.get("content") {
                if let Some(text) = extract_tool_result_text(content) {
                    return Some(text);
                }
            }
            for key in ["text", "message", "stdout", "output"] {
                if let Some(s) = map
                    .get(key)
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    return Some(s.to_owned());
                }
            }
            (!map.is_empty())
                .then(|| serde_json::to_string_pretty(value).ok())
                .flatten()
        }
        other => Some(other.to_string()),
    }
}

fn extract_error_text(value: &Value) -> Option<String> {
    match value {
        Value::Null | Value::Bool(false) => None,
        Value::String(s) if s.trim().is_empty() => None,
        Value::String(s) => Some(s.clone()),
        Value::Object(map) => map
            .get("message")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .or_else(|| {
                (!map.is_empty())
                    .then(|| serde_json::to_string_pretty(value).ok())
                    .flatten()
            }),
        other => Some(other.to_string()),
    }
}

fn clean_tool_error(text: &str) -> (String, Option<i64>) {
    let cleaned = text
        .replace("<tool_use_error>", "")
        .replace("</tool_use_error>", "");
    let trimmed = cleaned.trim();
    let exit_code = trimmed
        .lines()
        .next()
        .and_then(|first| first.trim().strip_prefix("Exit code "))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|num| num.parse::<i64>().ok());
    (trimmed.to_owned(), exit_code)
}

fn unified_diff_text(path: &str, old: &str, new: &str) -> String {
    let label = if path.is_empty() { "file" } else { path };
    similar::TextDiff::from_lines(old, new)
        .unified_diff()
        .context_radius(3)
        .header(&format!("a/{label}"), &format!("b/{label}"))
        .to_string()
}

fn build_tool_diff(name: &str, input: &Value) -> Option<String> {
    let short = name
        .rsplit("__")
        .next()
        .unwrap_or(name)
        .to_ascii_lowercase();
    if !matches!(short.as_str(), "edit" | "multiedit" | "write") {
        return None;
    }
    let path = input
        .get("file_path")
        .or_else(|| input.get("filePath"))
        .or_else(|| input.get("path"))
        .or_else(|| input.get("TargetFile"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let diff_pair = |obj: &Value| {
        let old = obj
            .get("old_string")
            .or_else(|| obj.get("old_str"))
            .and_then(Value::as_str)?;
        let new = obj
            .get("new_string")
            .or_else(|| obj.get("new_str"))
            .and_then(Value::as_str)?;
        Some(unified_diff_text(path, old, new))
    };

    if let Some(diff) = diff_pair(input) {
        return (!diff.is_empty()).then_some(diff);
    }

    if short == "multiedit" {
        if let Some(edits) = input.get("edits").and_then(Value::as_array) {
            let parts: Vec<String> = edits
                .iter()
                .filter_map(diff_pair)
                .filter(|p| !p.is_empty())
                .collect();
            return (!parts.is_empty()).then(|| parts.join("\n"));
        }
    }

    if short == "write" {
        if let Some(content) = input.get("content").and_then(Value::as_str) {
            let diff = unified_diff_text(path, "", content);
            return (!diff.is_empty()).then_some(diff);
        }
    }

    None
}

fn extract_file_change_diff(changes: &Value) -> Option<String> {
    let arr = changes.as_array()?;
    let diffs: Vec<&str> = arr
        .iter()
        .filter_map(|c| c.get("diff").and_then(Value::as_str))
        .filter(|d| !d.is_empty())
        .collect();
    (!diffs.is_empty()).then(|| diffs.join("\n"))
}

fn format_file_changes_summary(changes: &Value) -> Option<String> {
    let arr = changes.as_array()?;
    let lines: Vec<String> = arr
        .iter()
        .filter_map(|c| {
            let path = c.get("path").and_then(Value::as_str)?;
            let kind = c.get("kind").and_then(Value::as_str).unwrap_or("update");
            Some(format!("{kind} {path}"))
        })
        .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn apply_tool_result(steps: &mut [StepRecord], id: &str, block: &Value) {
    let is_error = block["is_error"] == true;
    let content = &block["content"];
    if id.is_empty() {
        return;
    }
    let Some(step) = steps.iter_mut().rev().find(|s| s.id == id) else {
        return;
    };
    step.duration_ms = block["duration_ms"]
        .as_f64()
        .filter(|t| *t >= 0.0)
        .or(step.duration_ms);
    step.status = if is_error { "failed" } else { "done" };
    if let Some(text) = extract_tool_result_text(content) {
        if is_error {
            let (cleaned, code) = clean_tool_error(&text);
            if step.exit_code.is_none() {
                step.exit_code = code;
            }
            if !cleaned.is_empty() {
                step.error = Some(cleaned);
            }
        } else {
            step.output = Some(text);
        }
    }
}

fn build_turn_steps(raw_events: &[(i64, String, String)], usage: &crate::usage::Usage) -> Value {
    let mut steps: Vec<StepRecord> = Vec::new();
    let mut model_calls = Vec::new();
    let mut launch = Value::Null;
    let mut plan = None;
    let mut estimate = usage.trace_estimator();

    for (event_id, event_kind, raw_data) in raw_events {
        let parsed: Value =
            serde_json::from_str(raw_data).unwrap_or_else(|_| Value::String(raw_data.clone()));

        match event_kind.as_str() {
            "running" | "fallback" => launch = parsed,
            "output" => {
                let Some(value) = envelope(&parsed) else {
                    continue;
                };
                if let Some(update) = crate::bot_workbench::event_plan(&value) {
                    plan = Some(update);
                }
                let runtime = &value["runtime"];
                let call_id = runtime["duration_ms"]
                    .as_f64()
                    .filter(|ms| *ms >= 0.0)
                    .map(|ms| {
                        model_calls.push(json!({
                            "id":event_id, "duration_ms":ms, "retries":runtime["retries"].as_u64(),
                            "status":if value["is_error"] == true {"failed"} else {"done"},
                            "usage":estimate(&launch,&runtime["usage"])
                        }));
                        *event_id
                    });
                match value["type"].as_str().unwrap_or("") {
                    "assistant" | "user" => {
                        let message = envelope(&value["message"]).unwrap_or_default();
                        for (at, raw_block) in message["content"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .enumerate()
                        {
                            let block = envelope(raw_block).unwrap_or_default();
                            let name = block["name"].as_str().unwrap_or("");
                            match block["type"].as_str().unwrap_or("") {
                                "tool_use" | "server_tool_use" if !plan_tool(name) => {
                                    let id = block["id"]
                                        .as_str()
                                        .filter(|s| !s.is_empty())
                                        .map_or_else(|| format!("{event_id}:{at}"), str::to_owned);
                                    if steps
                                        .iter()
                                        .rev()
                                        .any(|s| s.id == id && s.status == "running")
                                    {
                                        continue;
                                    }
                                    let input_val = parse_json_or_clone(&block["input"]);
                                    let mut step = StepRecord::for_tool(id, name, &input_val);
                                    step.model_call_id = call_id;
                                    steps.push(step);
                                }
                                "tool_result" => {
                                    let tool_use_id = block["tool_use_id"].as_str().unwrap_or("");
                                    apply_tool_result(&mut steps, tool_use_id, &block);
                                }
                                _ => {}
                            }
                        }
                    }
                    event_type @ ("item.started" | "item.completed") => {
                        let item = envelope(&value["item"]).unwrap_or_default();
                        let what = item["type"].as_str().unwrap_or("");
                        let tool = item["tool"].as_str().unwrap_or("");
                        if matches!(what, "" | "agent_message" | "reasoning" | "todo_list")
                            || plan_tool(tool)
                        {
                            continue;
                        }
                        let id = item["id"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map_or_else(|| event_id.to_string(), str::to_owned);

                        let idx = match steps.iter().position(|s| s.id == id) {
                            Some(pos) => pos,
                            None => {
                                let step = match what {
                                    "command_execution" => StepRecord {
                                        command: item["command"]
                                            .as_str()
                                            .filter(|s| !s.is_empty())
                                            .map(str::to_owned),
                                        ..StepRecord::running(
                                            id.clone(),
                                            "command",
                                            "command_execution",
                                        )
                                    },
                                    "mcp_tool_call" => {
                                        let name = if tool.is_empty() { what } else { tool };
                                        let args = parse_json_or_clone(&item["arguments"]);
                                        StepRecord::for_tool(id.clone(), name, &args)
                                    }
                                    "file_change" => StepRecord {
                                        input: format_input(&item["changes"]),
                                        diff: extract_file_change_diff(&item["changes"]),
                                        ..StepRecord::running(id.clone(), "edit", "file_change")
                                    },
                                    _ => StepRecord {
                                        input: item["query"]
                                            .as_str()
                                            .map(str::to_owned)
                                            .or_else(|| format_input(&item)),
                                        ..StepRecord::running(
                                            id.clone(),
                                            step_kind(what, &item),
                                            what,
                                        )
                                    },
                                };
                                steps.push(step);
                                steps.len() - 1
                            }
                        };

                        if event_type == "item.completed" {
                            let step = &mut steps[idx];
                            let err_field = extract_error_text(&item["error"]);
                            let mut failed =
                                matches!(item["status"].as_str(), Some("failed" | "declined"))
                                    || err_field.is_some();
                            match what {
                                "command_execution" => {
                                    if step.command.is_none() {
                                        step.command = item["command"]
                                            .as_str()
                                            .filter(|s| !s.is_empty())
                                            .map(str::to_owned);
                                    }
                                    let exit_code = item["exit_code"].as_i64();
                                    step.exit_code = exit_code;
                                    failed |= exit_code.is_some_and(|code| code != 0);
                                    let agg = item["aggregated_output"]
                                        .as_str()
                                        .filter(|s| !s.is_empty())
                                        .map(str::to_owned);
                                    if failed {
                                        step.error = err_field.or_else(|| agg.clone());
                                    }
                                    step.output = agg;
                                }
                                "mcp_tool_call" => {
                                    if step.output.is_none() {
                                        step.output = extract_tool_result_text(&item["result"]);
                                    }
                                    if failed {
                                        step.error = err_field;
                                    }
                                }
                                "file_change" => {
                                    if step.input.is_none() {
                                        step.input = format_input(&item["changes"]);
                                    }
                                    if step.diff.is_none() {
                                        step.diff = extract_file_change_diff(&item["changes"]);
                                    }
                                    step.output = format_file_changes_summary(&item["changes"]);
                                    if failed {
                                        step.error = err_field;
                                    }
                                }
                                _ => {
                                    if failed {
                                        step.error = err_field;
                                    }
                                }
                            }
                            step.status = if failed { "failed" } else { "done" };
                        }
                    }
                    _ => {}
                }
            }
            "tool_result" => {
                let Some(value) = envelope(&parsed) else {
                    continue;
                };
                if let Some(tool_use_id) = value["tool_use_id"].as_str().filter(|s| !s.is_empty()) {
                    apply_tool_result(&mut steps, tool_use_id, &value);
                } else if let Some(call_id) = value["call_id"].as_str().filter(|s| !s.is_empty()) {
                    if let Some(step) = steps.iter_mut().rev().find(|s| s.id == call_id) {
                        match value["status"].as_str() {
                            Some("succeeded") => step.status = "done",
                            Some("failed" | "denied") => step.status = "failed",
                            _ => {}
                        }
                        if step.output.is_none() {
                            step.output = value["result_pull"]
                                .as_str()
                                .map(str::to_owned)
                                .or_else(|| extract_tool_result_text(&value["content"]));
                        }
                        if step.status == "failed" && step.error.is_none() {
                            step.error = extract_error_text(&value["error"]);
                        }
                    }
                }
            }
            "stderr" => {
                let text = parsed
                    .get("text")
                    .and_then(Value::as_str)
                    .or_else(|| parsed.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(text) = text {
                    if let Some(last) = steps.last_mut() {
                        if last.status == "failed" && last.error.is_none() {
                            last.error = Some(text.to_owned());
                        }
                    }
                }
            }
            _ => {}
        }
    }

    let steps: Vec<_> = steps.into_iter().map(StepRecord::into_json).collect();
    json!({"steps":steps,"model_calls":model_calls,"plan":plan})
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn trace_links_reused_tool_ids_to_the_right_attempt_without_counting_terminal_totals() {
        let dir = tempfile::tempdir().unwrap();
        let a = test_app(dir.path());
        {
            let c = a.db();
            c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b1','read','completed','key')",[]).unwrap();
            let emit = |kind: &str, data: Value| crate::event(&c, "t", kind, data).unwrap();
            emit(
                "running",
                json!({"model":"offline-fixture","vendor":"ollama"}),
            );
            for failed in [true, false] {
                if !failed {
                    emit(
                        "fallback",
                        json!({"model":"unpriced-fixture","vendor":"cloud"}),
                    );
                }
                emit(
                    "output",
                    json!({"type":"assistant","runtime":{"duration_ms":12.5,"retries":if failed {1} else {0},
                    "usage":{"input_tokens":10,"output_tokens":2,"unrelated":"private"}},
                    "message":{"content":[{"type":"tool_use","name":"task_plan","input":{"steps":[{"text":"read","status":"in_progress"}]}},
                    {"type":"tool_use","id":"same","name":"read_file","input":{"path":"a"}}]}}),
                );
                emit(
                    "output",
                    json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"same","is_error":failed,
                    "content":if failed {"unreadable"}else{"ok"},"duration_ms":if failed {1} else {3}}]}}),
                );
            }
            emit(
                "output",
                json!({"type":"result","usage":{"input_tokens":20,"output_tokens":4}}),
            );
        }
        let trace = turn_steps(
            State(a.clone()),
            Path(("b1".into(), "t".into())),
            HeaderMap::new(),
        )
        .await
        .unwrap()
        .0;
        let calls = trace["model_calls"].as_array().unwrap();
        let steps = trace["steps"].as_array().unwrap();
        assert_eq!((calls.len(), steps.len()), (2, 2));
        for i in 0..2 {
            assert_eq!(steps[i]["model_call_id"], calls[i]["id"]);
            assert_eq!(steps[i]["kind"], "read");
            assert_eq!(calls[i]["usage"]["tokens"], 12);
            assert_eq!(steps[i]["duration_ms"].as_f64(), Some([1., 3.][i]));
        }
        assert_eq!(calls[0]["retries"], 1);
        assert_eq!(calls[0]["usage"]["cost"], 0.0);
        assert!(calls[1]["usage"]["cost"].is_null());
        assert_eq!(steps[0]["status"], "failed");
        assert_eq!(steps[1]["status"], "done");
        assert_eq!(trace["plan"]["next_index"], 0);
        assert!(!trace.to_string().contains("private"));
        a.db()
            .execute(
                "INSERT INTO forgotten_turns(task_id,bot_id) VALUES('t','b1')",
                [],
            )
            .unwrap();
        assert!(
            turn_steps(State(a), Path(("b1".into(), "t".into())), HeaderMap::new())
                .await
                .is_err()
        );
    }

    fn test_app(project: &FsPath) -> App {
        let c = Connection::open_in_memory().unwrap();
        crate::init_db(&c).unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b1','Dev Bot','claude',?1)",
            [project.to_str().unwrap()],
        )
        .unwrap();
        c.execute(
            "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES('b1',?1)",
            [project.to_str().unwrap()],
        )
        .unwrap();
        crate::app(c)
    }

    #[tokio::test]
    async fn skills_lists_markdown_parses_frontmatter_skips_symlinks_and_hides_market_bots() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let outside = tempfile::tempdir().unwrap();
        let skills_dir = dir.path().join("skills");
        std::fs::create_dir(&skills_dir).unwrap();

        std::fs::write(
            skills_dir.join("deploy.md"),
            "---\nname: deploy\ndescription: \"Deploy service to staging safely\"\n---\n# Deploy Playbook\nRun scripts/deploy.sh\n",
        )
        .unwrap();
        std::fs::write(
            skills_dir.join("lint.md"),
            "# Run Linter\nCheck formatting and clippy warnings before opening a PR.\n",
        )
        .unwrap();
        std::fs::write(
            skills_dir.join("plain.md"),
            "Just a body line without heading.\n",
        )
        .unwrap();
        std::fs::write(skills_dir.join("notes.txt"), "not markdown").unwrap();
        std::fs::write(skills_dir.join(".hidden.md"), "# Secret").unwrap();
        #[cfg(unix)]
        {
            std::fs::write(outside.path().join("leak.md"), "# Outside Leak\nsecret").unwrap();
            std::os::unix::fs::symlink(outside.path().join("leak.md"), skills_dir.join("leak.md"))
                .unwrap();
        }

        let a = test_app(dir.path());
        let res = skills(State(a.clone()), Path("b1".into()), HeaderMap::new())
            .await
            .unwrap()
            .0;
        let list = res["skills"].as_array().unwrap();
        assert_eq!(list.len(), 3, "got {list:?}");

        assert_eq!(list[0]["name"], "deploy");
        assert_eq!(list[0]["file"], "skills/deploy.md");
        assert_eq!(list[0]["title"], "Deploy Playbook");
        assert_eq!(list[0]["summary"], "Deploy service to staging safely");

        assert_eq!(list[1]["name"], "lint");
        assert_eq!(list[1]["title"], "Run Linter");
        assert_eq!(
            list[1]["summary"],
            "Check formatting and clippy warnings before opening a PR."
        );

        assert_eq!(list[2]["name"], "plain");
        assert_eq!(list[2]["title"], "plain");
        assert_eq!(list[2]["summary"], "Just a body line without heading.");

        // Bought/rented market bot returns empty skills cleanly.
        a.db.lock()
            .unwrap()
            .execute(
                "INSERT INTO market_bots(bot_id,listing_id,version,files) VALUES('b1','listing-1','1.0','[]')",
                [],
            )
            .unwrap();
        let hidden_res = skills(State(a.clone()), Path("b1".into()), HeaderMap::new())
            .await
            .unwrap()
            .0;
        assert_eq!(hidden_res["skills"], json!([]));

        // Special bot (cat) also returns empty skills cleanly.
        {
            let c = a.db.lock().unwrap();
            c.execute("DELETE FROM market_bots WHERE bot_id='b1'", [])
                .unwrap();
            crate::settings::set(&c, "cat_bot", "b1").unwrap();
        }
        let cat_res = skills(State(a), Path("b1".into()), HeaderMap::new())
            .await
            .unwrap()
            .0;
        assert_eq!(cat_res["skills"], json!([]));
    }

    #[tokio::test]
    async fn dev_context_reports_context_meter_from_usage_and_char_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let a = test_app(dir.path());
        {
            let c = a.db.lock().unwrap();
            c.execute(
                "INSERT INTO bot_metadata(bot_id, model) VALUES('b1', 'claude-sonnet-4-6')
                 ON CONFLICT(bot_id) DO UPDATE SET model = excluded.model",
                [],
            )
            .unwrap();
            c.execute(
                "INSERT INTO bot_threads(id, bot_id) VALUES('th-usage', 'b1'), ('th-est', 'b1')",
                [],
            )
            .unwrap();
            // Thread with real usage event
            c.execute(
                "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key)
                 VALUES('tu1', 'b1', 'inspect code', 'completed', 'tu1')",
                [],
            )
            .unwrap();
            c.execute(
                "INSERT INTO thread_tasks(task_id, thread_id) VALUES('tu1', 'th-usage')",
                [],
            )
            .unwrap();
            crate::event(
                &c,
                "tu1",
                "running",
                json!({ "provider": "claude", "model": "claude-sonnet-4-6" }),
            )
            .unwrap();
            crate::event(
                &c,
                "tu1",
                "output",
                json!({
                    "type": "result",
                    "result": "done",
                    "usage": {
                        "input_tokens": 2000,
                        "cache_read_input_tokens": 10000,
                        "cache_creation_input_tokens": 400,
                        "output_tokens": 500
                    }
                }),
            )
            .unwrap();

            // Thread with no usage event -> rough char / 3 fallback
            let long_prompt = "a".repeat(300);
            c.execute(
                "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key)
                 VALUES('te1', 'b1', ?1, 'completed', 'te1')",
                [&long_prompt],
            )
            .unwrap();
            c.execute(
                "INSERT INTO thread_tasks(task_id, thread_id) VALUES('te1', 'th-est')",
                [],
            )
            .unwrap();
            crate::event(
                &c,
                "te1",
                "output",
                json!({ "type": "result", "result": "b".repeat(600) }),
            )
            .unwrap();
        }

        let res_usage = dev_context(
            State(a.clone()),
            Path("b1".into()),
            Query(ThreadQuery {
                thread: "th-usage".into(),
            }),
            HeaderMap::new(),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(res_usage["context"]["used_tokens"], 12_400);
        assert_eq!(res_usage["context"]["max_tokens"], 200_000);
        assert_eq!(res_usage["context"]["pct"], 6);
        assert_eq!(res_usage["context"]["turns"], 1);
        assert_eq!(res_usage["context"]["model"], "claude-sonnet-4-6");
        assert_eq!(res_usage["context"]["continuation"], true);

        let res_est = dev_context(
            State(a),
            Path("b1".into()),
            Query(ThreadQuery {
                thread: "th-est".into(),
            }),
            HeaderMap::new(),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(res_est["context"]["used_tokens"], 300);
        assert_eq!(res_est["context"]["max_tokens"], 200_000);
        assert_eq!(res_est["context"]["turns"], 1);
        assert_eq!(res_est["context"]["continuation"], true);
    }

    #[tokio::test]
    async fn dev_overview_personal_mode_sorts_by_status_and_excludes_special_or_rooms() {
        let dir = tempfile::tempdir().unwrap();
        let a = test_app(dir.path());
        let future = crate::approvals::now() + 3600;
        {
            let c = a.db.lock().unwrap();
            c.execute_batch(&format!(
                "INSERT INTO bots(id,name,provider,project,created_at) VALUES
                    ('b-run','Runner','claude','/tmp','2026-12-07T01:00:00Z'),
                    ('b-wait','Waiter','claude','/tmp','2026-12-07T01:00:00Z'),
                    ('b-fail','Failer','claude','/tmp','2026-12-07T01:00:00Z'),
                    ('b-room','Room','{}','/tmp','2026-12-07T01:00:00Z');
                 INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key,updated_at) VALUES
                    ('t-run','b-run','build','running','t-run','2026-12-07T02:00:00Z'),
                    ('t-wait','b-wait','deploy','completed','t-wait','2026-12-07T03:00:00Z'),
                    ('t-fail','b-fail','test','failed','t-fail','2026-12-07T04:00:00Z');
                 INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
                 VALUES('act1','b-wait','t-wait','github','{{}}','h1','pending',{future});",
                crate::rooms::PROVIDER
            ))
            .unwrap();
            crate::bot_pulls::record(&c, "b-run", "acme/app", 7, "", None, Some("feat/pr7"))
                .unwrap();
            // A PR whose chat has nothing running is not one it is working on.
            crate::bot_pulls::record(&c, "b-run", "acme/app", 8, "th-idle", None, None).unwrap();
            c.execute(
                "UPDATE bot_tracked_pulls SET updated_at = '2026-12-07T00:00:00Z' WHERE number = 8",
                [],
            )
            .unwrap();
        }

        let res = dev_overview(State(a), HeaderMap::new()).await.unwrap().0;
        let bots = res["bots"].as_array().unwrap();
        let ids: Vec<&str> = bots.iter().map(|b| b["bot_id"].as_str().unwrap()).collect();
        // Order: running -> waiting_approval -> failed -> idle (b1 from test_app); room excluded
        assert_eq!(ids, vec!["b-run", "b-wait", "b-fail", "b1"]);
        assert_eq!(bots[0]["status"], "running");
        assert_eq!(bots[0]["pr"]["number"], 7);
        assert_eq!(bots[0]["pr"]["url"], "https://github.com/acme/app/pull/7");
        assert_eq!(bots[0]["branch"], "feat/pr7");
        let working: Vec<&Value> = bots[0]["prs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| &p["number"])
            .collect();
        assert_eq!(working, [7]);
        assert_eq!(bots[3]["prs"], json!([]));
        assert_eq!(bots[1]["status"], "waiting_approval");
        assert_eq!(bots[1]["pending_approvals"], 1);
        assert_eq!(bots[2]["status"], "failed");
        assert_eq!(bots[3]["status"], "idle");
        assert_eq!(res["summary"]["running"], 1);
        assert_eq!(res["summary"]["waiting_approval"], 1);
        assert_eq!(res["summary"]["failed"], 1);
        assert_eq!(res["summary"]["idle"], 1);
        assert_eq!(res["summary"]["tracked_prs"], 2);
    }

    #[tokio::test]
    async fn dev_context_resets_turns_and_drops_used_tokens_after_in_place_compaction() {
        let dir = tempfile::tempdir().unwrap();
        let a = test_app(dir.path());
        {
            let c = a.db.lock().unwrap();
            c.execute(
                "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key, created_at)
                 VALUES('t-old', 'b1', 'Huge conversation before compact', 'completed', 'k-old', '2026-12-08T10:00:00.000Z')",
                [],
            )
            .unwrap();
            c.execute(
                "INSERT INTO bot_messages(id, bot_id, request_id, task_id, payload, continuation, continuation_reason, origin)
                 VALUES('m-old', 'b1', 'r-old', 't-old', '{}', 'fresh', '', 'user')",
                [],
            )
            .unwrap();
            crate::event(
                &c,
                "t-old",
                "output",
                json!({
                    "type": "result",
                    "subtype": "success",
                    "result": "Old long reply",
                    "usage": {
                        "input_tokens": 10000,
                        "cache_read_input_tokens": 150000
                    }
                }),
            )
            .unwrap();
        }

        let before = dev_context(
            State(a.clone()),
            Path("b1".into()),
            Query(ThreadQuery {
                thread: String::new(),
            }),
            HeaderMap::new(),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(before["context"]["used_tokens"], 160000);
        assert_eq!(before["context"]["turns"], 1);
        assert_eq!(before["context"]["continuation"], true);

        // Completed in-place compact turn carrying its own huge usage from the old session,
        // plus a concise summary. dev_context MUST ignore the compact turn's usage and reset!
        {
            let c = a.db.lock().unwrap();
            c.execute(
                "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key, created_at)
                 VALUES('t-cmp', 'b1', 'compact prompt', 'completed', 'k-cmp', '2026-12-08T10:01:00.000Z')",
                [],
            )
            .unwrap();
            c.execute(
                "INSERT INTO bot_messages(id, bot_id, request_id, task_id, payload, continuation, continuation_reason, origin)
                 VALUES('m-cmp', 'b1', 'r-cmp', 't-cmp', '{}', 'resumed', '', 'compact')",
                [],
            )
            .unwrap();
            crate::event(
                &c,
                "t-cmp",
                "output",
                json!({
                    "type": "result",
                    "subtype": "success",
                    "result": "## 摘要\n- 只需要记住这一小段上下文摘要。",
                    "usage": {
                        "input_tokens": 15000,
                        "cache_read_input_tokens": 150000
                    }
                }),
            )
            .unwrap();
        }

        let after_compact = dev_context(
            State(a.clone()),
            Path("b1".into()),
            Query(ThreadQuery {
                thread: String::new(),
            }),
            HeaderMap::new(),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(after_compact["context"]["turns"], 0);
        assert_eq!(after_compact["context"]["continuation"], true);
        let compact_tokens = after_compact["context"]["used_tokens"].as_u64().unwrap();
        assert!(
            compact_tokens > 0 && compact_tokens < 1000,
            "used_tokens must drop to compact summary estimate, got {compact_tokens}"
        );

        // Next post-compact turn reports its fresh, low session usage.
        {
            let c = a.db.lock().unwrap();
            c.execute(
                "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key, created_at)
                 VALUES('t-next', 'b1', 'Continue after compact', 'completed', 'k-next', '2026-12-08T10:02:00.000Z')",
                [],
            )
            .unwrap();
            c.execute(
                "INSERT INTO bot_messages(id, bot_id, request_id, task_id, payload, continuation, continuation_reason, origin)
                 VALUES('m-next', 'b1', 'r-next', 't-next', '{}', 'fresh', '', 'user')",
                [],
            )
            .unwrap();
            crate::event(
                &c,
                "t-next",
                "output",
                json!({
                    "type": "result",
                    "subtype": "success",
                    "result": "Fresh low-context answer",
                    "usage": {
                        "input_tokens": 2400
                    }
                }),
            )
            .unwrap();
        }

        let after_next = dev_context(
            State(a),
            Path("b1".into()),
            Query(ThreadQuery {
                thread: String::new(),
            }),
            HeaderMap::new(),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(after_next["context"]["turns"], 1);
        assert_eq!(after_next["context"]["used_tokens"], 2400);
        assert_eq!(
            after_next["context"]["last_compacted_at"],
            "2026-12-08T10:01:00.000Z"
        );
    }

    #[tokio::test]
    async fn dev_context_reports_real_breakdown_items_and_reconciles_totals() {
        let dir = tempfile::tempdir().unwrap();
        let a = test_app(dir.path());
        let workspace = dir.path().join("bot-ws");
        std::fs::create_dir_all(workspace.join("skills")).unwrap();
        std::fs::write(
            workspace.join("AGENTS.md"),
            "# Persona\nYou are a focused systems engineer.\n",
        )
        .unwrap();
        std::fs::write(
            workspace.join("MEMORY.md"),
            "# Memory\nUser prefers concise Chinese replies and Rust.\n",
        )
        .unwrap();
        std::fs::write(
            workspace.join("skills/deploy.md"),
            "# Deploy Guide\nRun clippy and tests before shipping.\n",
        )
        .unwrap();
        std::fs::write(
            workspace.join("skills/disabled_one.md"),
            "# Disabled Skill\nShould not appear.\n",
        )
        .unwrap();

        {
            let c = a.db.lock().unwrap();
            c.execute(
                "UPDATE bots SET project = ?1 WHERE id = 'b1'",
                [workspace.to_string_lossy().as_ref()],
            )
            .unwrap();
            c.execute(
                "INSERT INTO bot_metadata(bot_id, model) VALUES('b1', 'claude-sonnet-4-6')
                 ON CONFLICT(bot_id) DO UPDATE SET model = excluded.model",
                [],
            )
            .unwrap();
            c.execute(
                "INSERT INTO shared_skills(name, content, enabled) VALUES('code-review', '# Review\nCheck edge cases.', 1)",
                [],
            )
            .unwrap();
            c.execute(
                "INSERT INTO bot_disabled_skills(bot_id, skill) VALUES('b1', 'disabled_one')",
                [],
            )
            .unwrap();
            crate::memory::set_shared(&c, "- 用户常驻东京", "owner").unwrap();
            c.execute(
                "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key)
                 VALUES('t-bd', 'b1', 'Review architecture', 'completed', 'k-bd')",
                [],
            )
            .unwrap();
            crate::event(
                &c,
                "t-bd",
                "output",
                json!({
                    "type": "result",
                    "result": "Looks solid",
                    "usage": {
                        "input_tokens": 20_000,
                        "cache_read_input_tokens": 100_000
                    }
                }),
            )
            .unwrap();
        }

        let res = dev_context(
            State(a),
            Path("b1".into()),
            Query(ThreadQuery {
                thread: String::new(),
            }),
            HeaderMap::new(),
        )
        .await
        .unwrap()
        .0;

        let ctx = &res["context"];
        assert_eq!(ctx["used_tokens"], 120_000);
        assert_eq!(ctx["max_tokens"], 200_000);
        assert_eq!(ctx["free_tokens"], 80_000);
        assert!(ctx.get("last_compacted_at").is_none());

        let breakdown = ctx["breakdown"].as_array().expect("breakdown array");
        let sum: u64 = breakdown.iter().filter_map(|c| c["tokens"].as_u64()).sum();
        assert_eq!(
            sum, 120_000,
            "breakdown category tokens must sum exactly to used_tokens"
        );

        let find = |key: &str| {
            breakdown
                .iter()
                .find(|c| c["key"] == key)
                .unwrap_or_else(|| panic!("missing breakdown category {key}"))
        };
        assert!(find("messages")["tokens"].as_u64().unwrap() > 100_000);
        assert!(find("system_tools")["items"].as_array().unwrap().len() >= 5);

        let prompt_names: Vec<&str> = find("system_prompt")["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|i| i["name"].as_str())
            .collect();
        assert!(prompt_names.contains(&"AGENTS.md"));
        assert!(prompt_names.contains(&"Genmubot 运行指令"));

        let memory_names: Vec<&str> = find("memory")["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|i| i["name"].as_str())
            .collect();
        assert!(memory_names.contains(&"MEMORY.md"));
        assert!(memory_names.contains(&"共享记忆"));

        let skill_names: Vec<&str> = find("skills")["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|i| i["name"].as_str())
            .collect();
        assert!(skill_names.contains(&"Deploy Guide"));
        assert!(skill_names.contains(&"code-review"));
        assert!(!skill_names.contains(&"Disabled Skill"));
    }

    struct TraceCounter {
        count: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        handle: *mut rusqlite::ffi::sqlite3,
    }

    impl TraceCounter {
        fn install(c: &Connection) -> Self {
            use std::sync::atomic::{AtomicUsize, Ordering};
            unsafe extern "C" fn on_trace(
                kind: std::ffi::c_uint,
                ctx: *mut std::ffi::c_void,
                _p: *mut std::ffi::c_void,
                _x: *mut std::ffi::c_void,
            ) -> std::ffi::c_int {
                if kind == rusqlite::ffi::SQLITE_TRACE_STMT {
                    let count = unsafe { &*(ctx as *const AtomicUsize) };
                    count.fetch_add(1, Ordering::Relaxed);
                }
                0
            }
            let count = std::sync::Arc::new(AtomicUsize::new(0));
            let handle = unsafe { c.handle() };
            unsafe {
                rusqlite::ffi::sqlite3_trace_v2(
                    handle,
                    rusqlite::ffi::SQLITE_TRACE_STMT,
                    Some(on_trace),
                    std::sync::Arc::as_ptr(&count) as *mut std::ffi::c_void,
                );
            }
            Self { count, handle }
        }

        fn get(&self) -> usize {
            self.count.load(std::sync::atomic::Ordering::Relaxed)
        }
    }

    impl Drop for TraceCounter {
        fn drop(&mut self) {
            unsafe {
                rusqlite::ffi::sqlite3_trace_v2(self.handle, 0, None, std::ptr::null_mut());
            }
        }
    }

    #[tokio::test]
    async fn dev_overview_and_thread_context_fallback_execute_batched_queries() {
        let dir = tempfile::tempdir().unwrap();
        let a = test_app(dir.path());
        {
            let mut c = a.db();
            let tx = c.transaction().unwrap();
            for b in 0..50 {
                let bot_id = format!("bot-{b:02}");
                tx.execute(
                    "INSERT INTO bots(id, name, provider, project) VALUES(?1, ?2, 'codex', ?3)",
                    params![bot_id, format!("Bot {b}"), dir.path().to_str().unwrap()],
                )
                .unwrap();
                for t in 0..100 {
                    let task_id = format!("task-{b:02}-{t:03}");
                    tx.execute(
                        "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key)
                         VALUES(?1, ?2, 'work', 'completed', ?1)",
                        params![task_id, bot_id],
                    )
                    .unwrap();
                }
            }
            // Give b1 1 completed task first, then 99 more, to prove dev_context statement count is O(1).
            tx.execute(
                "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key)
                 VALUES('b1-task-000', 'b1', 'question prompt', 'completed', 'b1-task-000')",
                [],
            )
            .unwrap();
            crate::event(
                &tx,
                "b1-task-000",
                "output",
                json!({
                    "type": "item.completed",
                    "item": {
                        "type": "agent_message",
                        "text": "batched reply text"
                    }
                }),
            )
            .unwrap();
            tx.commit().unwrap();
        }

        let trace_overview = {
            let c = a.db();
            TraceCounter::install(&c)
        };
        let Json(overview) = dev_overview(State(a.clone()), HeaderMap::new())
            .await
            .unwrap();
        let overview_stmts = trace_overview.get();
        drop(trace_overview);
        assert_eq!(overview["bots"].as_array().unwrap().len(), 51);
        assert!(
            overview_stmts <= 15,
            "dev_overview should use constant batched queries, got {overview_stmts}"
        );

        let trace_ctx_1 = {
            let c = a.db();
            TraceCounter::install(&c)
        };
        let Json(ctx_1) = dev_context(
            State(a.clone()),
            Path("b1".into()),
            Query(ThreadQuery {
                thread: String::new(),
            }),
            HeaderMap::new(),
        )
        .await
        .unwrap();
        let ctx_stmts_1 = trace_ctx_1.get();
        drop(trace_ctx_1);
        let tokens_1 = ctx_1["context"]["used_tokens"].as_u64().unwrap();
        assert!(tokens_1 > 0);

        {
            let mut c = a.db();
            let tx = c.transaction().unwrap();
            for t in 1..100 {
                let task_id = format!("b1-task-{t:03}");
                tx.execute(
                    "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key)
                     VALUES(?1, 'b1', 'question prompt', 'completed', ?1)",
                    params![task_id],
                )
                .unwrap();
                crate::event(
                    &tx,
                    &task_id,
                    "output",
                    json!({
                        "type": "item.completed",
                        "item": {
                            "type": "agent_message",
                            "text": "batched reply text"
                        }
                    }),
                )
                .unwrap();
            }
            tx.commit().unwrap();
        }

        let trace_ctx_100 = {
            let c = a.db();
            TraceCounter::install(&c)
        };
        let Json(ctx_100) = dev_context(
            State(a),
            Path("b1".into()),
            Query(ThreadQuery {
                thread: String::new(),
            }),
            HeaderMap::new(),
        )
        .await
        .unwrap();
        let ctx_stmts_100 = trace_ctx_100.get();
        drop(trace_ctx_100);
        let tokens_100 = ctx_100["context"]["used_tokens"].as_u64().unwrap();
        assert!(tokens_100 > tokens_1 * 50);
        assert_eq!(
            ctx_stmts_100, ctx_stmts_1,
            "dev_context fallback should execute O(1) batched queries regardless of task count"
        );
        assert!(
            ctx_stmts_100 <= 55,
            "dev_context fallback should stay bounded, got {ctx_stmts_100}"
        );
    }
}
