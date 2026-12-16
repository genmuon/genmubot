//! Multi-bot developer overview endpoint (`/api/dev-overview`).
use super::*;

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

pub(super) fn filter_base_branch(base: &str) -> Option<String> {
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
pub(super) struct RawCloneData {
    pub(super) clones: Vec<(String, String, String)>,
    pub(super) fallback_repo: Option<String>,
}

pub(super) fn load_bot_clones_db(c: &Connection, bot: &str) -> rusqlite::Result<RawCloneData> {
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
        let now = crate::time_util::now();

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
