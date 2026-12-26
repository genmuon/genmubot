//! Developer workbench context: bot skills, git/PR/node context, and paired turn step details.
use crate::attachments::workspace_files::{
    bounded_bytes, open_workspace_child, open_workspace_root, shared_fs,
};
use crate::{ApiError, ApiResult, App};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Component, Path as FsPath, PathBuf};

const GIT_FILE_LIMIT: u64 = 4 * 1024;
const BREAKDOWN_ITEM_LIMIT: usize = 30;
const SHARED_SKILLS_LIMIT: usize = 16 * 1024;

mod overview;
mod turn_steps;

pub use overview::dev_overview;
use overview::{filter_base_branch, load_bot_clones_db, RawCloneData};
pub use turn_steps::turn_steps;

#[derive(Default, Deserialize)]
pub struct ThreadQuery {
    #[serde(default)]
    pub thread: String,
}

// ============================================================================
// GET /api/bots/{id}/skills
// ============================================================================

/// Lists markdown skills under `<workspace>/skills/*.md` plus enabled shared skills.
/// Hidden bots (special bots like the cat) return an empty list.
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
        (
            info["project"].as_str().unwrap_or_default().to_owned(),
            crate::skills::disabled_for_bot(&c, &bot)?,
            crate::skills::enabled_shared_skills(&c)?,
        )
    };

    let root = resolve_bot_workspace_root(&a, &project);
    let items = tokio::task::spawn_blocking(move || {
        crate::skills::bot_skills_list(root.as_deref(), &disabled, shared_skills)
    })
    .await
    .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "没能读取技能列表".into()))?;

    Ok(Json(json!({ "skills": items })))
}

fn is_skills_hidden(c: &Connection, bot: &str) -> Result<bool, ApiError> {
    if crate::special::is(c, bot)? {
        return Ok(true);
    }
    let managed: bool = c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM managed_bot_workspaces WHERE bot_id=?1)",
            [bot],
            |r| r.get(0),
        )
        .unwrap_or(false);
    Ok(managed && crate::memory::hidden(c, bot, true).is_err())
}

fn resolve_bot_workspace_root(a: &App, project: &str) -> Option<PathBuf> {
    if project.is_empty() {
        return None;
    }
    let resolved = crate::attachments::inside(a, project, "").ok()?;
    Some(if a.hooks.policy().member(a).is_some() {
        PathBuf::from(project)
    } else {
        resolved
    })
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
        let pull_json = pull.map_or(Value::Null, |p| {
            json!({
                "repo": p.repo,
                "number": p.number,
                "head_branch": p.head_branch,
                "following": p.following,
                "working": p.working,
            })
        });

        let raw_clones = load_bot_clones_db(&c, &bot)?;
        let context = compute_thread_context(
            &a,
            &c,
            &bot,
            &q.thread,
            info["name"].as_str().unwrap_or("Bot"),
            &project,
            access_tier,
            raw_connectors,
            computer.is_none(),
        )?;

        (
            project,
            access_tier.as_str().to_owned(),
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
            let git_info = if inspect_git {
                find_git_head(
                    clone_dir,
                    thread_work_dir,
                    (!project_clone.is_empty()).then(|| PathBuf::from(&project_clone)),
                    strict_no_canonicalize,
                )
            } else {
                (None, false)
            };
            (
                repo,
                git_info.0,
                git_info.1,
                finalize_thread_context(context),
            )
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

fn find_git_head(
    clone_dir: Option<PathBuf>,
    thread_work_dir: Option<PathBuf>,
    project_path: Option<PathBuf>,
    strict: bool,
) -> (Option<String>, bool) {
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

    let mut candidates = Vec::new();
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
        candidates.push((dir, allowed_root));
    }
    if let Some(work) = thread_work_dir {
        candidates.push((work.clone(), work));
    }
    if let Some(proj) = project_path {
        candidates.push((proj.clone(), proj));
    }

    for (candidate, allowed_root) in candidates {
        if let Some(info) = inspect_git_head(&candidate, &allowed_root, strict) {
            return info;
        }
    }
    (None, false)
}

/// CJK-aware token estimate (~4 ASCII chars/token, ~1.5 non-ASCII chars/token).
pub(crate) fn estimate_text_tokens(text: &str) -> u64 {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return 0;
    }
    let (mut ascii, mut non_ascii) = (0u64, 0u64);
    for ch in trimmed.chars() {
        if ch.is_ascii() {
            ascii += 1;
        } else {
            non_ascii += 1;
        }
    }
    ((ascii.saturating_mul(25) + non_ascii.saturating_mul(67) + 50) / 100).max(1)
}

struct BreakdownInputs {
    workspace_root: Option<PathBuf>,
    bot_name: String,
    disabled_skills: HashSet<String>,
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
    breakdown: Option<BreakdownInputs>,
    spend: crate::usage::Spend,
}

/// A model call's prompt: its new input plus what it read from and wrote to the cache.
fn prompt_tokens(usage: &Value) -> u64 {
    let tok = |k: &str| usage[k].as_i64().unwrap_or(0).max(0) as u64;
    let cached = tok("cache_read_input_tokens")
        .max(tok("reported_cache_read_tokens"))
        .max(tok("cache_read_tokens"));
    let write = tok("cache_creation_input_tokens")
        .max(tok("cache_write_input_tokens"))
        .max(tok("cache_write_tokens"));
    tok("input_tokens")
        .saturating_add(cached)
        .saturating_add(write)
}

/// The prompt of a task's newest main-thread model call, stopping at any fallback takeover.
fn last_call_prompt(c: &Connection, task: &str) -> rusqlite::Result<Option<u64>> {
    let mut stmt = c.prepare_cached(
        "SELECT kind,
           COALESCE(json_extract(data, '$.message.usage'), json_extract(data, '$.runtime.usage'))
         FROM events
         WHERE task_id = ?1
           AND (kind = 'fallback'
                OR (kind = 'output'
                    AND json_extract(data, '$.type') = 'assistant'
                    AND ((json_type(data, '$.message.usage') = 'object'
                          AND json_extract(data, '$.parent_tool_use_id') IS NULL)
                         OR json_type(data, '$.runtime.usage') = 'object')))
         ORDER BY id DESC",
    )?;
    let mut rows = stmt.query([task])?;
    while let Some(row) = rows.next()? {
        if row.get_ref(0)?.as_str()? == "fallback" {
            break;
        }
        let usage = serde_json::from_str(row.get_ref(1)?.as_str()?).unwrap_or(Value::Null);
        let prompt = prompt_tokens(&usage);
        if prompt > 0 {
            return Ok(Some(prompt));
        }
    }
    Ok(None)
}

/// The model that the engine which ran a task last said it started with, stopping at fallback.
fn started_model(c: &Connection, task: &str) -> rusqlite::Result<Option<String>> {
    c.prepare_cached(
        "SELECT CASE kind WHEN 'output' THEN json_extract(data, '$.model') END
         FROM events
         WHERE task_id = ?1
           AND (kind = 'fallback'
                OR (kind = 'output'
                    AND json_extract(data, '$.type') = 'system'
                    AND json_extract(data, '$.subtype') = 'init'
                    AND json_type(data, '$.model') = 'text'
                    AND json_extract(data, '$.model') <> ''))
         ORDER BY id DESC
         LIMIT 1",
    )?
    .query_row([task], |r| r.get(0))
    .optional()
    .map(Option::flatten)
}

/// The text `runner::final_reply` reads from the last 400 output events of task `t`, newest first,
/// skipping blank ones (every character `str::trim` drops). Needs `task_context tc` and `bots b`.
const REPLY_TEXT_SQL: &str = "SELECT reply FROM (
    SELECT e.id, CASE json_extract(e.data, '$.type')
        WHEN 'result' THEN
            CASE json_type(e.data, '$.result') WHEN 'text' THEN json_extract(e.data, '$.result') END
        WHEN 'item.completed' THEN
            CASE WHEN COALESCE(tc.provider, b.provider) = 'codex'
                  AND json_extract(e.data, '$.item.type') = 'agent_message'
                  AND json_type(e.data, '$.item.text') = 'text'
                 THEN json_extract(e.data, '$.item.text') END
        WHEN 'assistant' THEN
            CASE json_type(e.data, '$.message.content')
                WHEN 'text' THEN json_extract(e.data, '$.message.content')
                WHEN 'array' THEN (
                    SELECT group_concat(json_extract(block.value, '$.text'), char(10))
                    FROM json_each(e.data, '$.message.content') AS block
                    WHERE json_extract(block.value, '$.type') = 'text'
                      AND json_type(block.value, '$.text') = 'text'
                )
            END
        END AS reply
    FROM events e INDEXED BY events_task_cursor
    WHERE e.task_id = t.id AND e.kind = 'output'
    ORDER BY e.id DESC LIMIT 400
 )
 WHERE TRIM(reply, char(9, 10, 11, 12, 13, 32, 133, 160, 5760, 8192, 8193, 8194, 8195, 8196, 8197,
                        8198, 8199, 8200, 8201, 8202, 8232, 8233, 8239, 8287, 12288)) <> ''
 ORDER BY id DESC LIMIT 1";

/// Direct indexed SQL estimate when no provider usage event exists yet (at most 200 tasks).
fn estimate_thread_text_tokens(
    c: &Connection,
    bot: &str,
    thread: &str,
    thread_sql: &str,
    compact: Option<(&str, &str, i64)>,
) -> rusqlite::Result<u64> {
    let mut total = 0u64;
    if let Some((compact_id, _, _)) = compact {
        let summary: Option<String> = c
            .prepare_cached(&format!(
                "SELECT ({REPLY_TEXT_SQL})
                 FROM tasks t
                 JOIN bots b ON b.id = t.bot_id
                 LEFT JOIN task_context tc ON tc.task_id = t.id
                 WHERE t.id = ?1"
            ))?
            .query_row([compact_id], |r| r.get(0))
            .optional()?
            .flatten();
        if let Some(text) = summary {
            total = estimate_text_tokens(&text);
        }
    }

    let (compact_at, compact_rowid) = compact
        .map(|(_, at, rowid)| (Some(at), Some(rowid)))
        .unwrap_or((None, None));
    let mut stmt = c.prepare(&format!(
        "SELECT t.prompt, ({REPLY_TEXT_SQL})
         FROM tasks t
         JOIN bots b ON b.id = t.bot_id
         LEFT JOIN task_context tc ON tc.task_id = t.id
         LEFT JOIN bot_messages bm ON bm.task_id = t.id
         WHERE t.bot_id = ?1 AND t.status <> 'usage' AND {thread_sql} = ?2
           AND (?3 IS NULL OR t.created_at > ?3 OR (t.created_at = ?3 AND t.rowid > ?4))
           AND (bm.task_id IS NULL OR (bm.origin <> 'notice' AND (?3 IS NULL OR bm.origin <> 'compact') AND json_extract(bm.payload, '$.hidden') IS NULL))
           AND NOT (t.status = 'queued' AND COALESCE(json_extract(bm.payload, '$.queue'), 0) = 1)
           AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)
         ORDER BY t.created_at DESC, t.rowid DESC LIMIT 200"
    ))?;
    let mut rows = stmt.query(params![bot, thread, compact_at, compact_rowid])?;
    while let Some(row) = rows.next()? {
        for col in 0..2 {
            if let Ok(text) = row.get_ref(col)?.as_str() {
                total = total.saturating_add(estimate_text_tokens(text));
            }
        }
    }
    Ok(if compact.is_some() {
        total.max(1)
    } else {
        total
    })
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

    let latest_compact: Option<(String, String, i64)> = c
        .query_row(
            &format!(
                "SELECT t.id, t.created_at, t.rowid
                 FROM tasks t
                 JOIN bot_messages bm ON bm.task_id = t.id
                 WHERE t.bot_id = ?1 AND {thread_sql} = ?2
                   AND bm.origin = 'compact' AND t.status = 'completed'
                   AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)
                 ORDER BY t.created_at DESC, t.rowid DESC
                 LIMIT 1"
            ),
            params![bot, thread],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let compact_at = latest_compact.as_ref().map(|(_, at, _)| at.as_str());
    let compact_rowid = latest_compact.as_ref().map(|(_, _, rowid)| *rowid);

    let turns: u64 = c.query_row(
        &format!(
            "SELECT COUNT(*)
             FROM tasks t
             LEFT JOIN bot_messages bm ON bm.task_id = t.id
             WHERE t.bot_id = ?1 AND t.status <> 'usage' AND {thread_sql} = ?2
               AND (?3 IS NULL OR t.created_at > ?3 OR (t.created_at = ?3 AND t.rowid > ?4))
               AND (bm.task_id IS NULL OR (bm.origin NOT IN ('notice', 'compact') AND json_extract(bm.payload, '$.hidden') IS NULL))
               AND NOT (t.status = 'queued' AND COALESCE(json_extract(bm.payload, '$.queue'), 0) = 1)
               AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)"
        ),
        params![bot, thread, compact_at, compact_rowid],
        |r| r.get::<_, i64>(0),
    )? as u64;

    // From this conversation's turns to their events: by kind, SQLite would read every Bot's output.
    let latest_event_model: Option<String> = c
        .query_row(
            &format!(
                "SELECT json_extract(e.data, '$.model')
                 FROM tasks t
                 CROSS JOIN events e INDEXED BY events_task_cursor ON e.task_id = t.id
                 WHERE t.bot_id = ?1 AND {thread_sql} = ?2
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
    let mut model = latest_event_model.or(configured_model);

    let latest_usage: Option<(String, String, String, Option<String>)> = c
        .query_row(
            &format!(
                "SELECT e.task_id, json_extract(e.data, '$.type'),
                        json_extract(e.data, '$.usage'), json_extract(e.data, '$.modelUsage')
                 FROM tasks t
                 CROSS JOIN events e INDEXED BY events_task_cursor ON e.task_id = t.id
                 LEFT JOIN bot_messages bm ON bm.task_id = t.id
                 WHERE t.bot_id = ?1 AND {thread_sql} = ?2
                   AND (?3 IS NULL OR t.created_at > ?3 OR (t.created_at = ?3 AND t.rowid > ?4))
                   AND (bm.task_id IS NULL OR bm.origin <> 'compact')
                   AND e.kind = 'output'
                   AND json_extract(e.data, '$.type') IN ('result', 'turn.completed')
                   AND json_type(e.data, '$.usage') = 'object'
                   AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)
                 ORDER BY e.id DESC
                 LIMIT 1"
            ),
            params![bot, thread, compact_at, compact_rowid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3).ok().flatten())),
        )
        .optional()?;

    if let (None, Some((task, ..))) = (&model, &latest_usage) {
        model = started_model(c, task)?;
    }

    let mut used_tokens: u64 = 0;
    let mut reported_window = None;
    if let Some((task, kind, usage_str, model_usage)) = latest_usage {
        if let Ok(usage) = serde_json::from_str::<Value>(&usage_str) {
            let tok = |k: &str| usage[k].as_i64().unwrap_or(0).max(0) as u64;
            used_tokens = if tok("context_tokens") > 0 {
                tok("context_tokens")
            } else if let Some(prompt) = last_call_prompt(c, &task)? {
                prompt
            } else if kind == "turn.completed" {
                let input = tok("input_tokens");
                if input > 0 {
                    input
                } else {
                    tok("cached_input_tokens").saturating_add(tok("cache_write_input_tokens"))
                }
            } else {
                prompt_tokens(&usage)
            };
            reported_window = Some(tok("context_window")).filter(|&w| w > 0);
        }
        reported_window = reported_window.or_else(|| {
            let model_usage = serde_json::from_str::<Value>(model_usage.as_deref()?).ok()?;
            let windows = model_usage.as_object()?;
            let window = |m: &Value| m["contextWindow"].as_u64().filter(|&w| w > 0);
            model
                .as_deref()
                .and_then(|m| windows.get(m))
                .and_then(window)
                .or_else(|| windows.values().filter_map(window).max())
        });
    }

    if used_tokens == 0 && (turns > 0 || latest_compact.is_some()) {
        let compact_ref = latest_compact
            .as_ref()
            .map(|(id, at, rowid)| (id.as_str(), at.as_str(), *rowid));
        used_tokens = estimate_thread_text_tokens(c, bot, thread, &thread_sql, compact_ref)?;
    }

    let max_tokens =
        reported_window.or_else(|| model.as_deref().and_then(|m| a.usage.context_window_for(m)));
    let pct = max_tokens
        .filter(|&m| m > 0)
        .map(|m| (used_tokens.saturating_mul(100) / m).min(100));

    let has_session: bool = if turns > 0 || latest_compact.is_some() {
        true
    } else {
        c.query_row(
            &format!(
                "SELECT EXISTS(
                     SELECT 1 FROM tasks t
                     CROSS JOIN events e INDEXED BY events_task_cursor ON e.task_id = t.id
                     WHERE t.bot_id = ?1 AND {thread_sql} = ?2
                       AND e.kind = 'output'
                       AND json_extract(e.data, '$.type') IN ('thread.started', 'system', 'result')
                       AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)
                 )"
            ),
            params![bot, thread],
            |r| r.get(0),
        )?
    };

    let breakdown = (used_tokens > 0).then(|| {
        let is_cat = crate::cat::is(c, bot).unwrap_or(false);
        let (workspace_root, disabled_skills, shared_skills) =
            if is_skills_hidden(c, bot).unwrap_or(true) {
                Default::default()
            } else {
                (
                    resolve_bot_workspace_root(a, project),
                    crate::skills::disabled_for_bot(c, bot).unwrap_or_default(),
                    crate::skills::enabled_shared_skills(c).unwrap_or_default(),
                )
            };
        let team_context = c
            .query_row(
                "SELECT value FROM app_settings WHERE key=?1",
                [crate::hooks::TEAM_CONTEXT],
                |r| r.get(0),
            )
            .unwrap_or_default();
        let managed_projects_dir = c
            .query_row(
                "SELECT project FROM managed_bot_workspaces WHERE bot_id=?1",
                [bot],
                |r| r.get::<_, String>(0),
            )
            .ok()
            .filter(|_| !a.hooks.policy().shared(a))
            .and_then(|p| crate::space::root::projects(FsPath::new(&p).parent()?));
        let connectors = if is_cat {
            Vec::new()
        } else {
            let allowed = crate::bot_config::connector_selection(a, raw_connectors);
            a.connectors
                .for_bot(a, allowed.as_deref())
                .iter()
                .map(|entry| {
                    let name = entry["name"].as_str().or(entry["id"].as_str());
                    named_tokens(name.unwrap_or("MCP"), entry)
                })
                .collect()
        };
        let tools = if is_cat {
            crate::bot_tools::cat_definitions()
        } else {
            let computer_use = crate::bot_config::computer_use(c, bot);
            let mut tools = crate::bot_tools::definitions_with_provider(
                a.tool_provider.as_ref(),
                computer_use,
                true,
                false,
                crate::bot_config::widgets_enabled(c, bot),
            );
            if let Some(list) = tools.as_array_mut() {
                if crate::runner::asks_permission(access_tier, false) {
                    list.push(crate::approvals::permission::definition());
                }
                if on_server && access_tier != crate::runner::Access::ReadOnly {
                    list.extend(crate::pictures::definition(a, c, bot));
                }
                if access_tier != crate::runner::Access::ReadOnly
                    && computer_use
                    && on_server
                    && !a.hooks.policy().in_team(a)
                    && crate::virtual_browser::browser_available()
                {
                    list.extend(crate::virtual_browser::bridge::browser_tool_schemas());
                }
            }
            tools
        };
        BreakdownInputs {
            workspace_root,
            bot_name: bot_name.to_owned(),
            disabled_skills,
            shared_skills,
            shared_memory: crate::memory::shared_text(c).unwrap_or_default(),
            team_context,
            managed_projects_dir,
            cat_manual: is_cat.then(|| crate::cat::manual_for(a, c)),
            connectors,
            system_tools: tools
                .as_array()
                .into_iter()
                .flatten()
                .map(|tool| named_tokens(tool["name"].as_str().unwrap_or("tool"), tool))
                .collect(),
        }
    });

    let spend = {
        let owner = crate::bot_workbench::thread_sql(
            "COALESCE((SELECT b.parent_task FROM background_runs b WHERE b.task_id = t.id), t.id)",
        );
        let mut price = a.usage.run_spend(&bot_provider);
        let mut spend = crate::usage::Spend::default();
        let mut runs = c.prepare_cached(&format!(
            "SELECT json_extract(r.data, '$.type'), json_extract(r.data, '$.usage'), (
                 SELECT start.data FROM events start
                 WHERE start.task_id = r.task_id AND start.id < r.id
                   AND start.kind IN ('running', 'fallback')
                 ORDER BY start.id DESC LIMIT 1)
             FROM tasks t CROSS JOIN events r INDEXED BY events_task_cursor ON r.task_id = t.id
             WHERE t.bot_id = ?1 AND {owner} = ?2 AND r.kind = 'output'
               AND json_extract(r.data, '$.type') IN ('result', 'turn.completed')
               AND json_type(r.data, '$.usage') = 'object'"
        ))?;
        let mut rows = runs.query(params![bot, thread])?;
        while let Some(r) = rows.next()? {
            let usage: Value = serde_json::from_str(&r.get::<_, String>(1)?).unwrap_or_default();
            let launch: Value = r
                .get::<_, Option<String>>(2)?
                .and_then(|data| serde_json::from_str(&data).ok())
                .unwrap_or_default();
            if let Some(run) = price(&r.get::<_, String>(0)?, &usage, &launch) {
                spend.tokens = spend.tokens.saturating_add(run.tokens);
                spend.api_usd += run.api_usd;
                spend.api_unpriced = spend.api_unpriced.saturating_add(run.api_unpriced);
            }
        }
        spend
    };

    Ok(ThreadContextCore {
        used_tokens,
        max_tokens,
        pct,
        turns,
        model,
        continuation: has_session,
        last_compacted_at: latest_compact.map(|(_, at, _)| at),
        breakdown,
        spend,
    })
}

fn named_tokens(name: &str, definition: &Value) -> (String, u64) {
    (
        name.to_owned(),
        estimate_text_tokens(&definition.to_string()),
    )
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

/// A category's largest entries as JSON, largest first, and what they add up to.
fn ranked_items(mut entries: Vec<(String, u64)>) -> (u64, Vec<Value>) {
    entries.retain(|(_, tokens)| *tokens > 0);
    entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    entries.truncate(BREAKDOWN_ITEM_LIMIT);
    (
        entries.iter().map(|(_, tokens)| tokens).sum(),
        entries
            .into_iter()
            .map(|(name, tokens)| json!({ "name": name, "tokens": tokens }))
            .collect(),
    )
}

fn build_context_breakdown(used_tokens: u64, turns: u64, inp: BreakdownInputs) -> Vec<Value> {
    let guide = crate::memory::guide(&inp.bot_name, inp.managed_projects_dir.as_deref());
    let mut prompt = vec![
        (
            "Genmubot 运行指令".to_owned(),
            estimate_text_tokens(&guide) + estimate_text_tokens(crate::mcp::INSTRUCTIONS),
        ),
        ("公司说明".into(), estimate_text_tokens(&inp.team_context)),
        (
            "操作手册".into(),
            inp.cat_manual.as_deref().map_or(0, estimate_text_tokens),
        ),
    ];
    let mut memory = vec![("共享记忆".into(), estimate_text_tokens(&inp.shared_memory))];
    let mut skill_entries: Vec<(String, u64, bool)> = Vec::new();
    if let Some(root) = inp.workspace_root.as_deref() {
        let read = |name| read_workspace_text_file(root, name, crate::memory::BOT_LIMIT as u64);
        prompt.push(("AGENTS.md".into(), estimate_text_tokens(&read("AGENTS.md"))));
        // A new conversation is given only this much of it.
        let notes = read("MEMORY.md");
        let notes = notes.trim();
        let shown = &notes[..notes.floor_char_boundary(crate::memory::PROMPT_LIMIT)];
        memory.push(("MEMORY.md".into(), estimate_text_tokens(shown)));
        skill_entries.extend(
            crate::skills::enabled_skill_tokens(root, &inp.disabled_skills)
                .into_iter()
                .filter(|(_, tokens)| *tokens > 0)
                .map(|(title, tokens)| (title, tokens, false)),
        );
    }

    let local_names: HashSet<String> = skill_entries
        .iter()
        .map(|(name, _, _)| name.to_ascii_lowercase())
        .collect();
    let mut room = SHARED_SKILLS_LIMIT;
    for (name, content) in inp.shared_skills {
        let low = name.to_ascii_lowercase();
        if inp.disabled_skills.contains(&low) || local_names.contains(&low) {
            continue;
        }
        let content = content.trim();
        let shown = &content[..content.floor_char_boundary(room)];
        room -= shown.len();
        let tokens = estimate_text_tokens(shown);
        if tokens > 0 {
            skill_entries.push((name, tokens, true));
        }
    }
    skill_entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    skill_entries.truncate(BREAKDOWN_ITEM_LIMIT);
    let raw_skills: u64 = skill_entries.iter().map(|(_, t, _)| *t).sum();
    let skill_items: Vec<Value> = skill_entries
        .into_iter()
        .map(|(name, tokens, shared)| json!({ "name": name, "tokens": tokens, "shared": shared }))
        .collect();

    let (raw_mcp, mcp_items) = ranked_items(inp.connectors);
    let (raw_tools, tool_items) = ranked_items(inp.system_tools);
    let (raw_prompt, prompt_items) = ranked_items(prompt);
    let (raw_memory, memory_items) = ranked_items(memory);

    let raw_static = raw_mcp + raw_tools + raw_prompt + raw_skills + raw_memory;
    let totals = if used_tokens >= raw_static {
        vec![
            used_tokens - raw_static,
            raw_mcp,
            raw_tools,
            raw_prompt,
            raw_skills,
            raw_memory,
        ]
    } else {
        let msg_w = if turns > 0 {
            used_tokens.max(1)
        } else {
            used_tokens / 4
        };
        scale_breakdown_tokens(
            &[
                msg_w, raw_mcp, raw_tools, raw_prompt, raw_skills, raw_memory,
            ],
            used_tokens,
        )
    };

    let defs: [(&str, u64, Option<Vec<Value>>, bool); 6] = [
        ("messages", totals[0], None, turns > 0),
        ("mcp_tools", totals[1], Some(mcp_items), false),
        ("system_tools", totals[2], Some(tool_items), false),
        ("system_prompt", totals[3], Some(prompt_items), false),
        ("skills", totals[4], Some(skill_items), false),
        ("memory", totals[5], Some(memory_items), false),
    ];
    defs.into_iter()
        .filter_map(|(key, tokens, items, force)| match items {
            Some(items) if tokens > 0 || !items.is_empty() => {
                Some(json!({ "key": key, "tokens": tokens, "items": items }))
            }
            None if tokens > 0 || force => Some(json!({ "key": key, "tokens": tokens })),
            _ => None,
        })
        .collect()
}

fn finalize_thread_context(core: ThreadContextCore) -> Value {
    let mut out = json!({
        "used_tokens": core.used_tokens,
        "max_tokens": core.max_tokens,
        "pct": core.pct,
        "turns": core.turns,
        "model": core.model,
        "continuation": core.continuation,
        "spend": {
            "tokens": core.spend.tokens,
            "api_usd": core.spend.api_usd,
            "api_unpriced": core.spend.api_unpriced,
        },
    });
    if let Some(at) = core.last_compacted_at {
        out["last_compacted_at"] = json!(at);
    }
    if let Some(max) = core.max_tokens {
        out["free_tokens"] = json!(max.saturating_sub(core.used_tokens));
    }
    if let Some(inputs) = core.breakdown {
        out["breakdown"] = json!(build_context_breakdown(
            core.used_tokens,
            core.turns,
            inputs
        ));
    }
    out
}

fn resolve_node(a: &App, computer: Option<&str>) -> Value {
    if let Some(id) = computer {
        let (name, online) = match a.computers.desktop(id) {
            Some((name, online)) => (if name.is_empty() { id.to_owned() } else { name }, online),
            None => (id.to_owned(), false),
        };
        json!({ "kind": "desktop", "id": id, "name": name, "online": online })
    } else if a.hooks.policy().in_team(a) {
        json!({ "kind": "sandbox", "id": "server", "name": "服务器沙盒", "online": true })
    } else {
        json!({ "kind": "local", "id": "local", "name": "本机", "online": true })
    }
}

fn clone_thread_from_path(home: &FsPath, path: &str) -> Option<String> {
    if let Some(rest) = path.strip_prefix("desktop:") {
        return serde_json::from_str::<Value>(rest)
            .ok()?
            .get(2)?
            .as_str()
            .map(str::to_owned);
    }
    let Component::Normal(dir) = FsPath::new(path)
        .strip_prefix(home)
        .ok()?
        .components()
        .next()?
    else {
        return None;
    };
    let tab = dir.to_str()?.strip_prefix("thread-")?;
    Some(match tab.strip_prefix("bg-") {
        Some(bg) => format!("{}{bg}", crate::fleet::background::THREAD_PREFIX),
        None => tab.to_owned(),
    })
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
    let under_proj = |path: &str| {
        !path.starts_with("desktop:")
            && (proj.is_some_and(|p| FsPath::new(path).starts_with(p))
                || canon_proj
                    .as_deref()
                    .is_some_and(|cp| FsPath::new(path).starts_with(cp)))
    };

    let clones: Vec<(&str, &str, &str)> = data
        .clones
        .iter()
        .filter(|(path, _, _)| {
            if !a.hooks.policy().shared(a) {
                return true;
            }
            let visible_thread = clone_thread_from_path(&a.profile.home, path)
                .or_else(|| canon_home.and_then(|ch| clone_thread_from_path(ch, path)))
                .is_some_and(|tab| {
                    crate::bot_pulls::thread_visible_for_pulls(a, headers, bot, &tab)
                });
            under_proj(path) || visible_thread
        })
        .map(|(p, r, b)| (p.as_str(), r.as_str(), b.as_str()))
        .collect();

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
        .or_else(|| clones.iter().find(|(path, _, _)| under_proj(path)))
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
    Some((open_workspace_root(&resolved).ok()?, resolved))
}

fn read_head_in_dir(dir_fd: &std::fs::File) -> Option<Option<String>> {
    let head = open_workspace_child(dir_fd, OsStr::new("HEAD"), false).ok()?;
    let bytes = bounded_bytes(head, GIT_FILE_LIMIT, "HEAD too large").ok()?;
    Some(parse_git_head(&String::from_utf8(bytes).ok()?))
}

/// Pure file-based `.git/HEAD` reader (handles both normal `.git` directories and
/// worktree `.git` files with `gitdir: ...`), using `O_NOFOLLOW` and strict root containment.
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

    if let Ok(git_dir_fd) = open_workspace_child(&dir_fd, OsStr::new(".git"), true) {
        return Some((read_head_in_dir(&git_dir_fd)?, false));
    }

    let git_file = open_workspace_child(&dir_fd, OsStr::new(".git"), false).ok()?;
    let bytes = bounded_bytes(git_file, GIT_FILE_LIMIT, ".git file too large").ok()?;
    let target = String::from_utf8(bytes)
        .ok()?
        .lines()
        .find_map(|line| line.trim().strip_prefix("gitdir:"))?
        .trim()
        .to_owned();
    if target.is_empty() || target.chars().any(char::is_control) {
        return None;
    }

    let raw_gitdir = FsPath::new(&target);
    let gitdir_path = if raw_gitdir.is_absolute() {
        normalize_lexical(raw_gitdir)
    } else {
        normalize_lexical(&resolved_repo.join(raw_gitdir))
    };
    let resolved_gitdir = if strict {
        gitdir_path
    } else {
        gitdir_path.canonicalize().ok()?
    };
    if !resolved_gitdir.starts_with(&resolved_allowed) {
        return None;
    }

    let (gitdir_fd, _) = open_dir_safe(&resolved_gitdir, strict)?;
    Some((read_head_in_dir(&gitdir_fd)?, true))
}

fn parse_git_head(content: &str) -> Option<String> {
    let trimmed = content.trim();
    if let Some(rest) = trimmed.strip_prefix("ref:") {
        let reference = rest.trim();
        let branch = reference.strip_prefix("refs/heads/").unwrap_or(reference);
        return (!branch.is_empty() && !branch.chars().any(char::is_control))
            .then(|| branch.to_owned());
    }
    ((trimmed.len() == 40 || trimmed.len() == 64) && trimmed.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| trimmed[..8].to_ascii_lowercase())
}

#[cfg(test)]
mod tests;
