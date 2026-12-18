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
use std::ffi::OsStr;
use std::path::{Component, Path as FsPath, PathBuf};

const SKILL_LIMIT_COUNT: usize = 100;
const SKILL_FILE_LIMIT: u64 = 64 * 1024;
const SKILL_SUMMARY_CHARS: usize = 120;
const GIT_FILE_LIMIT: u64 = 4 * 1024;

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
        let (title, summary) = skill_meta_display(meta, &name, true);
        items.push(json!({
            "name": name,
            "file": format!("shared-skills/{name}.md"),
            "title": title,
            "summary": summary,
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

fn skill_meta_display(
    meta: crate::skills::SkillMetadata,
    fallback: &str,
    allow_fm_name: bool,
) -> (String, String) {
    let title = meta
        .heading
        .or(meta.fm_title)
        .or_else(|| allow_fm_name.then_some(meta.fm_name).flatten())
        .unwrap_or_else(|| fallback.to_owned());
    let raw_summary = meta.fm_description.or(meta.first_prose).unwrap_or_default();
    (
        title,
        crate::skills::clip_chars(&raw_summary, SKILL_SUMMARY_CHARS),
    )
}

fn enumerate_workspace_skills(
    root: &FsPath,
    disabled: &std::collections::HashSet<String>,
) -> impl Iterator<Item = (crate::skills::ScannedSkill, bool, String, String)> {
    let disabled = disabled.clone();
    crate::skills::read_workspace_skills(root, SKILL_LIMIT_COUNT, SKILL_FILE_LIMIT)
        .into_iter()
        .map(move |mut skill| {
            let enabled = !disabled.contains(&skill.stem.to_ascii_lowercase());
            let meta = std::mem::take(&mut skill.meta);
            let (title, summary) = skill_meta_display(meta, &skill.stem, false);
            (skill, enabled, title, summary)
        })
}

fn read_skills_dir(root: &FsPath, disabled: &std::collections::HashSet<String>) -> Vec<Value> {
    enumerate_workspace_skills(root, disabled)
        .map(|(skill, enabled, title, summary)| {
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
    spend: crate::usage::Spend,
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

/// A model call's prompt: its new input plus what it read from and wrote to the cache.
fn prompt_tokens(usage: &Value) -> u64 {
    let tok = |k: &str| usage[k].as_i64().unwrap_or(0).max(0) as u64;
    let input = tok("input_tokens");
    let cached = tok("cache_read_input_tokens")
        .max(tok("reported_cache_read_tokens"))
        .max(tok("cache_read_tokens"));
    let write = tok("cache_creation_input_tokens")
        .max(tok("cache_write_input_tokens"))
        .max(tok("cache_write_tokens"));
    input.saturating_add(cached).saturating_add(write)
}

/// The prompt of a task's newest main-thread model call: Claude's per-message usage outside its
/// sub-agents, or a built-in runner's per-call usage. Engines without per-call usage have none,
/// and the search stops where a backup engine took the turn over.
/// Known limit: a Claude run past its transcript allowance, or a call whose line was cut at
/// 64 KiB, saves no usage for that call, so the newest saved call can be an earlier, smaller one.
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
        // An empty synthetic message is not a call.
        let usage = serde_json::from_str(row.get_ref(1)?.as_str()?).unwrap_or(Value::Null);
        let prompt = prompt_tokens(&usage);
        if prompt > 0 {
            return Ok(Some(prompt));
        }
    }
    Ok(None)
}

/// The model that the engine which ran a task last said it started with. Codex, OpenCode and
/// Antigravity name none, and a backup engine that took the task over never inherits the model of
/// the engine it replaced.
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
    let mut model = latest_event_model.or(configured_model);

    // The newest turn with usage: its task, protocol name, usage and Claude's usage per model.
    let latest_usage: Option<(String, String, String, Option<String>)> =
        if let Some((_, ref compact_at, compact_rowid, _)) = latest_compact {
            c.query_row(
                &format!(
                    "SELECT e.task_id, json_extract(e.data, '$.type'),
                            json_extract(e.data, '$.usage'), json_extract(e.data, '$.modelUsage')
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
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3).ok().flatten())),
            )
            .optional()?
        } else {
            c.query_row(
                &format!(
                    "SELECT e.task_id, json_extract(e.data, '$.type'),
                            json_extract(e.data, '$.usage'), json_extract(e.data, '$.modelUsage')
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
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3).ok().flatten())),
            )
            .optional()?
        };

    // A Bot on its CLI's default model names none, but the engine that ran the newest turn with
    // usage says which one it started.
    if let (None, Some((task, ..))) = (&model, &latest_usage) {
        model = started_model(c, task)?;
    }

    let mut used_tokens: u64 = 0;
    let mut reported_window = None;
    if let Some((task, kind, usage_str, model_usage)) = latest_usage {
        if let Ok(usage) = serde_json::from_str::<Value>(&usage_str) {
            let tok = |k: &str| usage[k].as_i64().unwrap_or(0).max(0) as u64;
            // Engines sum the turn's calls; the context is what its last main-thread call read.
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
        // Claude reports the window of each model it used: take the main model's.
        // Known limit: a model named by an alias such as `sonnet` has no entry, so the largest
        // counts, and a sub-agent's larger window can make the ring read too empty.
        reported_window = reported_window.or_else(|| {
            let model_usage = serde_json::from_str::<Value>(model_usage.as_deref()?).ok()?;
            let windows = model_usage.as_object()?;
            let window = |m: &Value| m["contextWindow"].as_u64().filter(|&w| w > 0);
            let main = model.as_deref().and_then(|m| windows.get(m));
            main.and_then(window)
                .or_else(|| windows.values().filter_map(window).max())
        });
    }

    // Fallback: rough token estimate across active context (compact summary + post-compact turns,
    // or thread messages when no usage event exists yet).
    if used_tokens == 0 && (turns > 0 || latest_compact.is_some()) {
        let extra = if latest_compact.is_some() {
            "AND (t.created_at > ?4 OR (t.created_at = ?4 AND t.rowid > ?5))
             AND (bm.task_id IS NULL OR (bm.origin NOT IN ('notice', 'compact') AND json_extract(bm.payload, '$.hidden') IS NULL))"
        } else {
            "AND (bm.task_id IS NULL OR (bm.origin <> 'notice' AND json_extract(bm.payload, '$.hidden') IS NULL))"
        };
        let mut stmt = c.prepare(&format!(
            "SELECT t.id, t.prompt, COALESCE(tc.provider, ?3)
             FROM tasks t
             LEFT JOIN task_context tc ON tc.task_id = t.id
             LEFT JOIN bot_messages bm ON bm.task_id = t.id
             WHERE t.bot_id = ?1 AND t.status <> 'usage' AND {thread_sql} = ?2 {extra}
               AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)
             ORDER BY t.created_at DESC, t.rowid DESC LIMIT 200"
        ))?;
        let map_row = |r: &rusqlite::Row<'_>| Ok((r.get(0)?, r.get(1)?, r.get(2)?));
        let rows: Vec<(String, String, String)> = match latest_compact {
            Some((_, ref at, rowid, _)) => stmt
                .query_map(params![bot, thread, bot_provider, at, rowid], map_row)?
                .collect::<rusqlite::Result<_>>()?,
            None => stmt
                .query_map(params![bot, thread, bot_provider], map_row)?
                .collect::<rusqlite::Result<_>>()?,
        };
        let mut batch_input: Vec<(&str, &str)> = Vec::with_capacity(rows.len() + 1);
        if let Some((ref compact_id, _, _, ref compact_provider)) = latest_compact {
            batch_input.push((compact_id.as_str(), compact_provider.as_str()));
        }
        batch_input.extend(rows.iter().map(|(id, _, p)| (id.as_str(), p.as_str())));
        let replies = batch_last_replies(c, &batch_input)?;
        used_tokens = latest_compact
            .as_ref()
            .and_then(|(id, _, _, _)| replies.get(id))
            .map_or(0, |s| estimate_text_tokens(s));
        for (task_id, prompt, _) in &rows {
            used_tokens = used_tokens.saturating_add(estimate_text_tokens(prompt));
            if let Some(reply) = replies.get(task_id) {
                used_tokens = used_tokens.saturating_add(estimate_text_tokens(reply));
            }
        }
        if latest_compact.is_some() {
            used_tokens = used_tokens.max(1);
        }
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

    // Everything the conversation spent, read and priced as a usage report reads runs. Compactions
    // and deleted or resent turns count: their tokens were spent. So do the background runs it
    // started, which run in hidden tabs of their own (`fleet::background`). One level covers them:
    // a background run cannot start another, and its continuations keep the turn that asked.
    // Known limit: Claude's result leaves out its subagents' tokens.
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
        last_compacted_at,
        breakdown_inputs,
        spend,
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
        "spend": {
            "tokens": core.spend.tokens,
            "api_usd": core.spend.api_usd,
            "api_unpriced": core.spend.api_unpriced,
        },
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
            for (skill, enabled, title, _) in enumerate_workspace_skills(root, &inp.disabled_skills)
            {
                if enabled && skill.estimated_tokens > 0 {
                    skill_entries.push((title, skill.estimated_tokens, false));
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

#[cfg(test)]
mod tests;
