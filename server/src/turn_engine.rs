//! Task launch, output streaming/persistence, crash recovery, failover planning,
//! workspace locking, and turn execution loop.
use crate::*;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::sync::{atomic::Ordering, Arc};
use tokio::sync::watch;

// After a crash, init can point at an older session. Look up only the latest
// marker without copying or deserializing potentially large tool results.
// Claude ends a failed request with a message naming its error. A rate limit, sign-in
// or billing refusal leaves the session sound; any other error may lie in the session.
pub(crate) fn last_batch_saved(c: &Connection, id: &str) -> rusqlite::Result<Option<bool>> {
    let latest: Option<(bool, Option<bool>)> = c
        .prepare_cached(
            "SELECT kind='output' AND json_extract(data,'$.type')='assistant'
                    AND IFNULL(json_extract(data,'$.error'),'')
                        NOT IN ('rate_limit','authentication_failed','billing_error'),
                    CASE WHEN kind='output' AND json_type(data,'$.checkpoint_saved') IN ('true','false')
                         THEN json_extract(data,'$.checkpoint_saved') END
             FROM events
             WHERE task_id=?1 AND (kind='fallback' OR
                 (kind='output' AND json_extract(data,'$.type') IN ('assistant','user')))
             ORDER BY id DESC LIMIT 1",
        )?
        .query_row([id], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    Ok(match latest {
        Some((true, _)) => Some(false),
        Some((_, saved)) => saved,
        None => None,
    })
}
fn codex_session_poisoned(v: &Value) -> bool {
    let mut parts = Vec::new();
    if let Some(s) = v["error"]["message"].as_str() {
        parts.push(s);
    }
    if let Some(s) = v["error"]["code"].as_str() {
        parts.push(s);
    }
    if let Some(s) = v["error"].as_str() {
        parts.push(s);
    }
    if let Some(s) = v["message"].as_str() {
        parts.push(s);
    }
    if parts.is_empty() {
        return false;
    }
    let lower = parts.join(" ").to_ascii_lowercase();
    lower.contains("invalid_request")
        || lower.contains("rollout")
        || lower.contains("corrupt")
        || lower.contains("previous_response_id")
        || lower.contains("conversation_not_found")
        || lower.contains("thread_not_found")
        || lower.contains("session_not_found")
        || ((lower.contains("thread") || lower.contains("session"))
            && (lower.contains("not found")
                || lower.contains("does not exist")
                || lower.contains("missing")
                || lower.contains("invalid")))
}

pub(crate) fn native_session(c: &Connection, id: &str) -> rusqlite::Result<Option<(String, bool)>> {
    let (provider, _, _) = task_context::get(c, id)?;
    // Each attempt owns its checkpoint. Stop at the takeover marker even if
    // the last attempt failed before producing its first event.
    let mut query = c.prepare_cached(
        "SELECT kind, data FROM events WHERE task_id=?1 AND (kind='fallback' OR
          (kind='output' AND json_extract(data,'$.type') IN (
              'thread.started','turn.completed','turn.failed','error','system','result'
          )))
         ORDER BY id DESC",
    )?;
    let mut api_session = false;
    let mut saw_codex_turn_completed = false;
    let mut saw_codex_poisoned_failure = false;
    let mut rows = query.query([id])?;
    while let Some(row) = rows.next()? {
        if row.get_ref(0)?.as_str()? == "fallback" {
            break;
        }
        let data = row.get_ref(1)?.as_str()?;
        if let Ok(v) = serde_json::from_str::<Value>(data) {
            api_session |= v["usage"]["api_bridge"] == true || v["api_bridge"] == true;
            if provider == "codex" {
                match v["type"].as_str() {
                    Some("turn.completed") => {
                        saw_codex_turn_completed = true;
                        continue;
                    }
                    Some("turn.failed" | "error") => {
                        if codex_session_poisoned(&v) {
                            saw_codex_poisoned_failure = true;
                        }
                        continue;
                    }
                    _ => {}
                }
            }
            if v["type"] == "system" {
                // Bridges announce an ID before the first request. Stopping there does
                // not create a session. Native CLIs may already own a live session.
                let saved = last_batch_saved(c, id)?;
                if saved == Some(false)
                    || ((api_session || provider == "gemini") && saved != Some(true))
                {
                    return Ok(None);
                }
            }
            // Only an explicit missing checkpoint overrides init. A native CLI may
            // report a failed request even though it already started a live session.
            if v["type"] == "result" && v["session_id"] == "" {
                return Ok(None);
            }
            let candidate = if provider == "codex" && v["type"] == "thread.started" {
                if saw_codex_poisoned_failure && !saw_codex_turn_completed {
                    return Ok(None);
                }
                v.get("thread_id")
            } else if (v["type"] == "system" || v["type"] == "result")
                // Claude reports a session it could not find under that same ID. Taking it would
                // resume the lost session again on every later message.
                && v["is_error"] != true
            {
                v.get("session_id")
            } else {
                None
            };
            if let Some(id) = candidate
                .and_then(Value::as_str)
                .filter(|s| runner::valid_session_id(s))
            {
                return Ok(Some((id.to_owned(), api_session)));
            }
        }
    }
    Ok(None)
}
pub(crate) const CODEX_QUESTIONS: &str = "（运行环境说明，不用回复：这里没有 request_user_input 和 request_user_input_async 的界面，用了用户也看不到，不要用。要问用户时调 mcp__genmubot__ask_user，在 exec 里是 tools.mcp__genmubot__ask_user，问完结束这一轮。）\n\n";
pub fn launch(a: App, id: String) -> bool {
    let (stop_tx, stop_rx) = watch::channel(false);
    let bot = {
        // Register cancellation under the same lock used by stop: a stop
        // arriving between queue commit and worker registration must win.
        let c = a.db();
        if a.shutting_down.load(Ordering::SeqCst)
            || !a.hooks.policy().ready(&a)
            || a.hooks.execution().export_only_reason(&a).is_some()
        {
            return false;
        }
        let Ok(Some(bot)) = bot_workbench::ready_bot(&c, &id) else {
            return false;
        };
        let mut stops = a.stops.lock().unwrap();
        let std::collections::hash_map::Entry::Vacant(slot) = stops.entry(id.clone()) else {
            return false;
        };
        slot.insert(stop_tx);
        drop(stops);
        a.live_previews.register(&id);
        bot
    };
    let tracking = a.clone();
    let handle = tokio::spawn(async move {
        let _registration = WorkerRegistration {
            app: a.clone(),
            id: id.clone(),
            bot: bot.clone(),
        };
        worker(&a, &id, &bot, stop_rx).await;
    });
    let mut handles = tracking
        .worker_handles
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    handles.retain(|h| !h.is_finished());
    handles.push(handle);
    true
}
/// The Genmubot tools a turn is given, and what runs them.
pub async fn turn_tools(
    a: &App,
    bot: &str,
    id: &str,
    mut access: runner::Access,
    connectors: Option<Vec<String>>,
    mut computer_use: bool,
    on_server: bool,
) -> (Value, tool_proxy::Executor) {
    let (
        compact_mode,
        is_cat,
        coordinated,
        plan_only,
        widgets,
        thread,
        company_writable_turn,
        effective_connectors,
        has_mail_grant,
    ) = {
        let c = a.read_db();
        let compact_mode = bot_workbench::turn_compact_mode(&c, id);
        let is_cat = cat::is(&c, bot).unwrap_or(false);
        let room = rooms::room_of(&c, id);
        let coordinated = room.is_some() && rooms::is_coordinated_turn(&c, id).unwrap_or(true);
        let plan_only = bot_workbench::turn_plan_mode(&c, id);
        let widgets = bot_tools::widgets_for_task(&c, id);
        let thread = bot_workbench::thread_of(&c, id).unwrap_or_default();
        let company_writable_turn = !plan_only
            && a.hooks.policy().shared(a)
            && a.space_ext.writable_turn(&c, bot, id).unwrap_or(false);
        let effective_connectors = bot_tools::connectors_for_task(a, &c, id, connectors.clone())
            .ok()
            .unwrap_or_else(|| connectors.clone());
        let has_mail_grant = !is_cat
            && c.prepare_cached("SELECT id FROM islands")
                .and_then(|mut q| {
                    let ids = q
                        .query_map([], |r| r.get::<_, String>(0))?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    Ok(ids.into_iter().any(|island| {
                        crate::mail::mailbox_permitted(
                            a,
                            &c,
                            &a.connectors.store,
                            bot,
                            &format!("/{island}/messages"),
                        )
                        .is_ok()
                    }))
                })
                .unwrap_or(false);
        (
            compact_mode,
            is_cat,
            coordinated,
            plan_only,
            widgets,
            thread,
            company_writable_turn,
            effective_connectors,
            has_mail_grant,
        )
    };
    if is_cat {
        let mut tools = bot_tools::cat_definitions();
        if runner::asks_permission(access, false) {
            tools
                .as_array_mut()
                .unwrap()
                .push(approvals::permission::definition());
        }
        let execute = bot_tools::executor(
            a.clone(),
            bot.to_owned(),
            id.to_owned(),
            access,
            connectors,
            false,
            None,
        );
        return (tools, execute);
    }
    if plan_only {
        access = runner::Access::ReadOnly;
        computer_use = false;
    }
    let company_socket = a.space_ext.available_socket(a).await;
    let mut tools = bot_tools::definitions_with_provider(
        a.tool_provider.as_ref(),
        computer_use,
        true,
        company_socket.is_some(),
        widgets,
    );
    if let Some(socket) = company_socket.as_deref() {
        if let Ok(me) = a.space_ext.ask_at(socket, "GET", "/company/me", None).await {
            if let Some(mods) = me["modules"].as_array() {
                let enabled: Vec<String> = mods
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect();
                a.tool_provider.filter_for_modules(&mut tools, &enabled);
            }
        }
    }
    if coordinated {
        tools.as_array_mut().unwrap().retain(|tool| {
            !matches!(
                tool["name"].as_str(),
                Some("bot_list" | "bot_ask" | "ask_user")
            )
        });
    }
    let mut company_write = false;
    if a.hooks.policy().shared(a) {
        bot_tools::describe_team_bot_tools(&mut tools);
        if a.space_ext.available_for_private_turn(a, bot, id).await {
            company_write = company_writable_turn;
            bot_tools::describe_company_space_tools(&mut tools, company_write);
        }
        let tools = tools.as_array_mut().unwrap();
        tools.extend(bot_tools::deployment::setup_definition(a));
        if on_server && access != runner::Access::ReadOnly {
            tools.extend(bot_tools::deployment::import_definition(a));
            tools.extend(bot_tools::deployment::definition(a, bot));
        }
    }
    if access != runner::Access::Full && !company_write {
        tools.as_array_mut().unwrap().retain(|tool| {
            !matches!(
                tool["name"].as_str(),
                Some("space_write" | "table_edit" | "space_delete" | "space_move")
            )
        });
    }
    let has_connected_allowed_connector = match &effective_connectors {
        Some(ids) => ids.iter().any(|cid| {
            a.connectors.is_connected(a, cid)
                && bot_tools::permitted(a, effective_connectors.as_deref(), cid).is_ok()
        }),
        None => a
            .connectors
            .connected_ids(a)
            .any(|cid| bot_tools::permitted(a, None, cid).is_ok()),
    };
    let has_provider_connector = a.tool_provider.connector_id().is_some_and(|cid| {
        company_socket.is_some()
            && bot_tools::permitted(a, effective_connectors.as_deref(), cid).is_ok()
    });
    if !has_connected_allowed_connector && !has_mail_grant && !has_provider_connector {
        tools.as_array_mut().unwrap().retain(|tool| {
            !matches!(
                tool["name"].as_str(),
                Some("connector_request" | "connector_tools" | "connector_call")
            )
        });
    }
    let github_allowed_and_connected = a.connectors.is_connected(a, "github")
        && bot_tools::permitted(a, effective_connectors.as_deref(), "github").is_ok();
    if access == runner::Access::ReadOnly || !github_allowed_and_connected {
        tools
            .as_array_mut()
            .unwrap()
            .retain(|tool| !matches!(tool["name"].as_str(), Some("github_clone" | "github_push")));
    }
    if coordinated || thread.starts_with("bg:") {
        tools.as_array_mut().unwrap().retain(|tool| {
            !matches!(
                tool["name"].as_str(),
                Some("background_start" | "background_add" | "background_stop")
            )
        });
    }
    if runner::asks_permission(access, plan_only) {
        tools
            .as_array_mut()
            .unwrap()
            .push(approvals::permission::definition());
    }
    // The browser runs on this host with a per-Bot profile: personal installs only, with the same
    // permission as computer use, and not for runs on another computer.
    if access != runner::Access::ReadOnly
        && computer_use
        && on_server
        && !a.hooks.policy().in_team(a)
        && virtual_browser::browser_available()
    {
        tools
            .as_array_mut()
            .unwrap()
            .extend(virtual_browser::bridge::browser_tool_schemas());
    }
    // The picture is saved in the Bot's folder here, which a run on another computer does not see.
    if on_server && access != runner::Access::ReadOnly {
        let picture = pictures::definition(a, &a.read_db(), bot);
        tools.as_array_mut().unwrap().extend(picture);
    }
    if plan_only {
        tools.as_array_mut().unwrap().retain(|tool| {
            tool["name"].as_str().is_some_and(|name| {
                if coordinated {
                    bot_tools::allowed_in_coordinated_plan(a.tool_provider.as_ref(), name)
                } else {
                    bot_tools::allowed_in_direct_plan(a.tool_provider.as_ref(), name)
                }
            })
        });
    }
    if compact_mode {
        // The list stays: vendors cache a conversation with its tools in front, so leaving them
        // out would bill the whole history again. Nothing may be called while summarizing.
        let refuse: tool_proxy::Executor =
            Arc::new(|_, _| Box::pin(async { Err("Compaction turns do not use tools".into()) }));
        return (tools, refuse);
    }
    let execute = bot_tools::executor(
        a.clone(),
        bot.to_owned(),
        id.to_owned(),
        access,
        connectors,
        true,
        company_socket,
    );
    (tools, execute)
}
/// A team's turns still going in their sandboxes when this workbench was loaded: each taken back
/// with its tools where its CLI left them, its output from where it was saved.
#[cfg(unix)]
pub fn resume_runs(a: &App) {
    let rows: Vec<(String, String, i64, i64, Option<String>)> = {
        let c = a.db();
        let rows = c
            .prepare(
                "SELECT r.task_id,r.run,r.kept_out,r.kept_err,r.caps FROM runs r
                 JOIN tasks t ON t.id=r.task_id WHERE t.status='running' AND r.node=?1",
            )
            .and_then(|mut q| {
                q.query_map([node::SERVER], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })?
                .collect()
            });
        rows.unwrap_or_default()
    };
    for (id, run, out, err, caps) in rows {
        let (stop_tx, stop_rx) = watch::channel(false);
        let bot: String = {
            let c = a.db();
            let Ok(bot) = c.query_row("SELECT bot_id FROM tasks WHERE id=?1", [&id], |r| r.get(0))
            else {
                continue;
            };
            a.stops.lock().unwrap().insert(id.clone(), stop_tx);
            a.live_previews.register(&id);
            bot
        };
        let slot_author = a
            .hooks
            .policy()
            .shared(a)
            .then(|| a.hooks.policy().author_of(&a.db(), &id).ok().flatten())
            .flatten();
        let slot = a
            .hooks
            .execution()
            .hold_turn_slot(a, node::SERVER, slot_author.as_deref());
        let app = a.clone();
        let handle = tokio::spawn(async move {
            let _slot = slot;
            let _registration = WorkerRegistration {
                app: app.clone(),
                id: id.clone(),
                bot: bot.clone(),
            };
            let kept = (out as u64, err as u64);
            resume_run(&app, &id, &bot, &run, kept, caps, stop_rx).await;
        });
        let mut handles = a.worker_handles.lock().unwrap_or_else(|e| e.into_inner());
        handles.retain(|h| !h.is_finished());
        handles.push(handle);
    }
}
#[cfg(unix)]
async fn resume_run(
    a: &App,
    id: &str,
    bot: &str,
    run: &str,
    kept: (u64, u64),
    caps: Option<String>,
    stop_rx: watch::Receiver<bool>,
) {
    let context = {
        let c = a.db();
        (|| -> rusqlite::Result<_> {
            let (provider, project, _) = task_context::get(&c, id)?;
            let (access, connectors, computer_use) = c.query_row(
                "SELECT access,connectors,computer_use FROM task_access WHERE task_id=?1",
                [id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, bool>(2)?,
                    ))
                },
            )?;
            let vendor: Option<String> = c
                .query_row(
                    "SELECT json_extract(data,'$.vendor') FROM events WHERE task_id=?1 AND kind='running' ORDER BY id DESC LIMIT 1",
                    [id],
                    |r| r.get(0),
                )
                .unwrap_or(None);
            Ok((
                provider,
                project,
                runner::Access::parse(&access).unwrap_or(runner::Access::ReadOnly),
                connectors.and_then(|ids| serde_json::from_str(&ids).ok()),
                computer_use,
                vendor,
            ))
        })()
    };
    let (tx, writer) = spawn_writer(a, id);
    let result = async {
        let (provider, project, access, connectors, computer_use, vendor) =
            context.map_err(|_| "Cannot take back this run".to_owned())?;
        // Under other limits than it started with, it ends: its mounts and sudo were theirs.
        let policy = a.hooks.policy().resumed_policy(a, caps.as_deref()).await?;
        if !actor_file_access(a, bot, id).is_ok_and(|live| live >= access) {
            return Err(hooks::TEAM_POLICY_CHANGED.into());
        }
        let dir = a
            .hooks
            .execution()
            .run_dir(a, run)
            .ok_or("Only a team runs in sandboxes")?;
        let token = tool_proxy::ProxyConfig::from_lease(
            &dir.join(hooks::TEAM_RUN_IN).join(hooks::TEAM_RUN_LEASE),
        )?
        .token;
        let (tools, execute) = turn_tools(a, bot, id, access, connectors, computer_use, true).await;
        let lease = sandbox_lease(a, None, run, Some(token.clone()), tools, execute).await?;
        lease.revoke_on_stop(stop_rx.clone());
        let vendor_key = match vendor {
            Some(vendor) => providers::launch_vendor(a, &vendor)
                .await
                .ok()
                .map(|v| v.key),
            None => None,
        };
        let redact = upgrade::kept_values(&project)
            .into_iter()
            .chain(
                a.hooks
                    .execution()
                    .vault_redactions(&dir.join(hooks::TEAM_RUN_IN))
                    .map_err(|_| "Cannot read this run's redactions")?,
            )
            .chain([token])
            .chain(vendor_key)
            .filter(|s| !s.is_empty())
            .collect();
        let result = runner::follow(a, &provider, run, kept, redact, policy, stop_rx, tx).await;
        drop(lease);
        Ok::<_, String>((result, provider))
    }
    .await;
    let (result, provider, allow_compact_fallback) = match result {
        Ok((done, provider)) => (done, provider, true),
        Err(error) => (Err(error), String::new(), false),
    };
    end_sandbox(a, Some(id), run).await;
    settle_turn(
        a,
        id,
        bot,
        &provider,
        result,
        allow_compact_fallback,
        writer,
    )
    .await;
}
/// A team turn's run folder and its tools; with `record`, the task it is recorded for, so the
/// turn is taken back after a restart. `token`: the lease's, when taking back.
#[cfg(unix)]
pub(crate) async fn sandbox_lease(
    a: &App,
    record: Option<&str>,
    run: &str,
    token: Option<String>,
    tools: Value,
    execute: tool_proxy::Executor,
) -> Result<tool_proxy::ToolLease, String> {
    use std::os::unix::fs::DirBuilderExt;
    let dir = a
        .hooks
        .execution()
        .run_dir(a, run)
        .ok_or("Only a team runs in sandboxes")?;
    std::fs::DirBuilder::new()
        .mode(0o750)
        .recursive(true)
        .create(dir.join(hooks::TEAM_RUN_IN))
        .map_err(|_| "Cannot make the run's folder")?;
    if let Some(id) = record {
        a.db()
            .execute(
                "INSERT INTO runs(task_id,run,node,caps) VALUES(?1,?2,?3,?4)",
                params![id, run, node::SERVER, a.hooks.policy().started_policy(a)],
            )
            .map_err(|_| "Cannot record the run")?;
    }
    tool_proxy::ToolLease::start_sandboxed(
        tools,
        execute,
        tool_proxy::Sandboxed { dir: &dir, token },
    )
    .await
}
#[cfg(unix)]
pub(crate) async fn end_sandbox(a: &App, id: Option<&str>, run: &str) {
    a.hooks.execution().end_run(a, run).await;
    // A shared workbench's review or quick reply had a home for that run alone. A link left in
    // its place is removed itself, never followed.
    if a.hooks.policy().shared(a) {
        for home in [format!("review-{run}"), format!("quick-{run}")] {
            let _ = std::fs::remove_dir_all(a.profile.home.join(home));
        }
    }
    if let Some(id) = id {
        let _ = a.db().execute("DELETE FROM runs WHERE task_id=?1", [id]);
    }
}
/// Where a turn's output goes to be saved.
pub fn spawn_writer(
    a: &App,
    id: &str,
) -> (
    tokio::sync::mpsc::Sender<(String, Value)>,
    tokio::task::JoinHandle<rusqlite::Result<()>>,
) {
    let (tx, rx) = tokio::sync::mpsc::channel::<(String, Value)>(128);
    let writer_app = a.clone();
    let writer_id = id.to_owned();
    let writer = tokio::spawn(async move {
        let saved = persist_output(&writer_app, &writer_id, rx).await;
        if saved.is_err() {
            // Stop the provider as soon as its output cannot be recorded.
            if let Some(stop) = writer_app.stops.lock().unwrap().get(&writer_id) {
                let _ = stop.send(true);
            }
        }
        saved
    });
    (tx, writer)
}
/// A stale CLI config must never be able to resolve a later run's lease.
pub fn lease_file(a: &App) -> std::path::PathBuf {
    let data = a.data_dir();
    std::path::absolute(&data)
        .unwrap_or(data)
        .join("leases")
        .join(format!("{}.json", uuid::Uuid::new_v4()))
}
const STREAM_BATCH_MAX_EVENTS: usize = 128;
const STREAM_BATCH_WINDOW: std::time::Duration = std::time::Duration::from_millis(50);

#[inline]
fn is_coalescible_stream_delta((kind, data): &(String, Value)) -> bool {
    kind == "output" && data["type"] == "stream_event"
}

const MAX_COALESCED_DELTA_TEXT: usize = 24 * 1024;

fn try_merge_stream_delta(prev: &mut Value, next: &Value) -> bool {
    if prev["type"] != "stream_event" || next["type"] != "stream_event" {
        return false;
    }
    let Some(prev) = prev.get_mut("event") else {
        return false;
    };
    let next = &next["event"];
    if prev["type"] != "content_block_delta"
        || next["type"] != "content_block_delta"
        || prev.get("index") != next.get("index")
    {
        return false;
    }
    let Some(prev) = prev.get_mut("delta") else {
        return false;
    };
    let next = &next["delta"];
    let field = match (prev["type"].as_str(), next["type"].as_str()) {
        (Some("text_delta"), Some("text_delta")) => "text",
        (Some("thinking_delta"), Some("thinking_delta")) => "thinking",
        _ => return false,
    };
    let (Some(Value::String(lhs)), Some(rhs)) = (prev.get_mut(field), next[field].as_str()) else {
        return false;
    };
    if lhs.len().saturating_add(rhs.len()) > MAX_COALESCED_DELTA_TEXT {
        return false;
    }
    lhs.push_str(rhs);
    true
}

pub(crate) fn coalesce_stream_batch(batch: &mut Vec<(String, Value)>) {
    // Preserve each envelope's sequence number, even when everything inside it merges.
    for (kind, data) in batch.iter_mut() {
        if matches!(kind.as_str(), runner::LINES | runner::REMOTE_BATCH) {
            if let Some(events) = data.get_mut("events").and_then(Value::as_array_mut) {
                events.dedup_by(|next, prev| {
                    let (Some(prev), Some(next)) = (prev.as_array_mut(), next.as_array()) else {
                        return false;
                    };
                    prev.len() == 2
                        && next.len() == 2
                        && prev[0] == "output"
                        && next[0] == "output"
                        && try_merge_stream_delta(&mut prev[1], &next[1])
                });
            }
        }
    }
    batch.dedup_by(|(kind, next), (last_kind, prev)| {
        kind == "output" && last_kind == "output" && try_merge_stream_delta(prev, next)
    });
}

pub async fn persist_output(
    a: &App,
    id: &str,
    mut rx: tokio::sync::mpsc::Receiver<(String, Value)>,
) -> rusqlite::Result<()> {
    let mut batch = Vec::new();
    let mut pictures = Vec::new();
    let mut preview = bot_workbench::preview::AssistantPreview::default();
    let mut task_targets: Option<(Option<String>, Option<String>, String)> = None;
    let mut last_stream_bots_bump: Option<std::time::Instant> = None;
    let mut pending_stream_bots_bump = false;
    let mut last_stream_commit: Option<tokio::time::Instant> = None;
    while rx.recv_many(&mut batch, STREAM_BATCH_MAX_EVENTS).await > 0 {
        // Leading-edge coalescing: the first stream delta (or any delta after >=50ms quiet)
        // flushes immediately for 0ms TTFT, while rapid bursts within 50ms of the previous
        // commit batch together so SQLite isn't hammered on every token. Non-delta events
        // (tool calls, final assistant text, status, EOF) always flush immediately.
        let pure_stream = batch.iter().all(is_coalescible_stream_delta);
        if pure_stream && batch.len() < STREAM_BATCH_MAX_EVENTS {
            if let Some(prev) = last_stream_commit {
                let deadline = prev + STREAM_BATCH_WINDOW;
                while batch.len() < STREAM_BATCH_MAX_EVENTS {
                    let Some(remaining) =
                        deadline.checked_duration_since(tokio::time::Instant::now())
                    else {
                        break;
                    };
                    if remaining.is_zero() {
                        break;
                    }
                    match tokio::time::timeout(remaining, rx.recv()).await {
                        Ok(Some(item)) => {
                            let is_delta = is_coalescible_stream_delta(&item);
                            batch.push(item);
                            if !is_delta {
                                break;
                            }
                        }
                        Ok(None) | Err(_) => break,
                    }
                }
            }
        }
        let batch_was_stream = batch.iter().any(is_coalescible_stream_delta);
        coalesce_stream_batch(&mut batch);
        let ((bot, room, thread), remote, preview_changed, preview_non_delta) = {
            let c = a.db();
            let tx = c.unchecked_transaction()?;
            let mut preview_event = None;
            let mut preview_non_delta = false;
            let mut first_skipped_entry: Option<i64> = None;
            let mut last_batch_entry: Option<i64> = None;
            let mut lines = None;
            let mut remote: Option<(String, i64)> = None;
            for (kind, data) in batch.drain(..) {
                // A backup engine takes over in the same sandbox: its lines count from the start.
                if kind == runner::LINES_RESET {
                    lines = Some((Some(0), Some(0)));
                    continue;
                }
                if kind == runner::REMOTE_BATCH {
                    let Some(number) = data["n"].as_i64() else {
                        continue;
                    };
                    // A retry can arrive before the first request returns. Only advance
                    // the persisted cursor for consecutive batches of this run.
                    let cursor = match &remote {
                        Some(cursor) => Some(cursor.clone()),
                        None => tx
                            .prepare_cached("SELECT run,batch FROM runs WHERE task_id=?1")?
                            .query_row([id], |row| {
                                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
                            })
                            .optional()?,
                    };
                    let Some((run, saved)) = cursor else { continue };
                    if saved.checked_add(1) != Some(number) {
                        continue;
                    }
                    remote = Some((run, number));
                } else if kind == runner::LINES {
                    let n = data["n"].as_i64().unwrap_or_default();
                    let (out, err) = lines.get_or_insert((None, None));
                    *if data["stream"] == "output" { out } else { err } = Some(n);
                }
                for (kind, data) in event_parts(&kind, &data) {
                    if let Some(path) = picture(kind, data) {
                        pictures.push(path);
                    }
                    let is_stream_delta = kind == "output" && data["type"] == "stream_event";
                    let changed = kind == "output" && preview.observe(data);
                    let event = insert_event(&tx, id, kind, data)?;
                    // The task and its prompt cannot change within this transaction.
                    let entry = if last_batch_entry.is_none() {
                        bot_workbench::record_event(&tx, id, event, is_stream_delta)?
                    } else {
                        bot_workbench::append_event(&tx, event, is_stream_delta)?
                    };
                    if let Some(entry_id) = entry {
                        if is_stream_delta && first_skipped_entry.is_none() {
                            first_skipped_entry = Some(entry_id);
                        }
                        last_batch_entry = Some(entry_id);
                    }
                    if changed {
                        preview_event = Some(event);
                        if !is_stream_delta {
                            preview_non_delta = true;
                        }
                    }
                }
            }
            if let (Some(first), Some(last)) = (first_skipped_entry, last_batch_entry) {
                search::advance_entry_watermark(&tx, first, last)?;
            }
            if let Some((_, n)) = &remote {
                tx.execute("UPDATE runs SET batch=?2 WHERE task_id=?1", params![id, n])?;
            }
            // In the same commit as what they said: a run taken back skips exactly these.
            if let Some((out, err)) = lines {
                tx.execute(
                    "UPDATE runs SET kept_out=COALESCE(?2,kept_out),kept_err=COALESCE(?3,kept_err) WHERE task_id=?1",
                    params![id, out, err],
                )?;
            }
            tx.commit()?;
            if let Some(event) = preview_event {
                a.live_previews.publish(id, event, preview.line());
            }
            let targets = task_targets.get_or_insert_with(|| {
                let thread = crate::effective_task_thread(a, &c, id);
                (
                    c.query_row("SELECT bot_id FROM tasks WHERE id=?1", [id], |r| r.get(0))
                        .ok(),
                    rooms::room_of(&c, id),
                    thread,
                )
            });
            (
                &*targets,
                remote,
                preview_event.is_some(),
                preview_non_delta,
            )
        };
        last_stream_commit = if batch_was_stream {
            Some(tokio::time::Instant::now())
        } else {
            None
        };
        if let Some(bot_id) = bot {
            sync_hub::bump_thread(a, bot_id, thread, true);
        }
        if let Some(room_id) = room {
            a.sync.bump_shared(room_id, true);
        }
        if preview_changed {
            let now = std::time::Instant::now();
            let should_bump = preview_non_delta
                || last_stream_bots_bump.is_none_or(|last| {
                    now.duration_since(last) >= std::time::Duration::from_millis(300)
                });
            if should_bump {
                a.sync.bump_bots();
                last_stream_bots_bump = Some(now);
                pending_stream_bots_bump = false;
            } else {
                pending_stream_bots_bump = true;
            }
        }
        if let Some((run, saved)) = remote {
            a.hooks.execution().saved_batch(a, &run, saved as u64);
        }
        // Codex draws but never sends: what it drew goes in the chat as the bot's file.
        for path in pictures.drain(..) {
            if let Some(bot) = bot {
                if let Err(e) = attachments::share(a, bot, id, &path).await {
                    {
                        let c = a.db();
                        event(&c, id, "warning", json!({ "text": e }))?;
                    }
                    sync_hub::bump_chat_for_thread(a, bot, thread);
                    if let Some(room_id) = room {
                        a.sync.bump_chat(room_id);
                    }
                }
            }
        }
    }
    if pending_stream_bots_bump {
        a.sync.bump_bots();
    }
    Ok(())
}
/// Borrow the events in a line or remote batch, or the individual event itself.
pub(crate) fn event_parts<'a>(
    kind: &'a str,
    data: &'a Value,
) -> impl Iterator<Item = (&'a str, &'a Value)> {
    let (single, batch) = if matches!(kind, runner::LINES | runner::REMOTE_BATCH) {
        (None, data["events"].as_array())
    } else {
        (Some((kind, data)), None)
    };
    single.into_iter().chain(
        batch
            .into_iter()
            .flatten()
            .filter_map(|it| Some((it[0].as_str()?, &it[1]))),
    )
}
/// One event as it was said: a bundle's own events, or itself.
#[cfg(test)]
pub(crate) fn unbundled(kind: &str, data: &Value) -> Vec<(String, Value)> {
    event_parts(kind, data)
        .map(|(kind, data)| (kind.to_owned(), data.clone()))
        .collect()
}
/// A backup engine only needs warnings and non-stream output.
pub(crate) fn handed_over(kind: &str, data: &Value) -> Vec<Value> {
    event_parts(kind, data)
        .filter(|(kind, data)| {
            *kind == "warning" || (*kind == "output" && data["type"] != "stream_event")
        })
        .map(|(_, data)| data.clone())
        .collect()
}
pub(crate) fn picture(kind: &str, data: &Value) -> Option<String> {
    let item = &data["item"];
    (kind == "output" && data["type"] == "item.completed" && item["type"] == "image_generation")
        .then(|| item["saved_path"].as_str().map(String::from))
        .flatten()
}
/// Pre-flight policy/offline/expired/permission/upgrade failures must surface as real errors
/// rather than silently completing in-place compaction with a fallback summary.
fn compact_fallback_allowed_for_error(error: &str) -> bool {
    if error == runner::STOPPED
        || error == runner::UNAVAILABLE
        || error == providers::COMPANY_MODEL_REQUIRED
    {
        return false;
    }
    // The plain summary needs neither the folder nor the engine.
    if error == runner::PROJECT_MISSING || error == runner::GROK_NEEDS_FULL {
        return true;
    }
    const NON_MODEL_MARKERS: &[&str] = &[
        "离线",
        "下架",
        "权限",
        "升级",
        "执行节点",
        "个人主服务器",
        "团队服务器",
        "隔离执行环境",
        "工作目录",
        "工具连接",
        "输出未能完整保存",
        "输出保存超时",
        "Persisted output drain",
        "Stopped before launch",
        "Offline",
    ];
    !NON_MODEL_MARKERS
        .iter()
        .any(|marker| error.contains(marker))
}

pub fn finish_task(
    a: &crate::App,
    c: &Connection,
    id: &str,
    result: Result<(), String>,
) -> rusqlite::Result<Option<(&'static str, Option<String>)>> {
    finish_task_with_fallback(a, c, id, result.map_err(Into::into), true, None)
}

pub(crate) fn finish_task_with_fallback(
    a: &crate::App,
    c: &Connection,
    id: &str,
    result: Result<(), AttemptError>,
    allow_compact_fallback: bool,
    receipt: Option<memory::TurnReceipt<'_>>,
) -> rusqlite::Result<Option<(&'static str, Option<String>)>> {
    let mut tx = c.unchecked_transaction()?;
    // Keep optional bookkeeping independent of the answer, but flush it only once.
    if let Some(receipt) = receipt {
        let saved = tx.savepoint().and_then(|sp| {
            memory::persist_turn_receipt(&sp, receipt)?;
            sp.commit()
        });
        if let Err(error) = saved {
            if tx.is_autocommit() {
                return Err(error);
            }
            eprintln!("could not save the turn receipt: {error}");
        }
    }
    let (mut status, mut data) = match result {
        Ok(()) => (
            "completed",
            json!({"message":"Run and output saved successfully"}),
        ),
        Err(error) if error.message == runner::STOPPED => {
            ("stopped", json!({"message":error.message}))
        }
        Err(error) => (
            "failed",
            json!({"message":error.message, "failure_code":error.code}),
        ),
    };
    // In-place context compaction degrades gracefully to structured extraction if the model call
    // fails (e.g. context overflow or rate limit) or returns an empty summary, while respecting
    // explicit user Stop and pre-flight policy/offline/permission errors.
    let error_eligible = status == "completed"
        || compact_fallback_allowed_for_error(data["message"].as_str().unwrap_or_default());
    if allow_compact_fallback
        && status != "stopped"
        && error_eligible
        && bot_workbench::turn_compact_mode(&tx, id)
    {
        let provider: String = tx
            .query_row(
                "SELECT COALESCE(tc.provider, b.provider)
                 FROM tasks t
                 JOIN bots b ON b.id = t.bot_id
                 LEFT JOIN task_context tc ON tc.task_id = t.id
                 WHERE t.id = ?1",
                [id],
                |r| r.get(0),
            )
            .unwrap_or_default();
        let has_summary = status == "completed"
            && bot_workbench::last_reply(&tx, id, &provider)?
                .is_some_and(|reply| !reply.trim().is_empty());
        if !has_summary && bot_workbench::fallback_compact_summary(&tx, id)? {
            status = "completed";
            data.as_object_mut().unwrap().remove("failure_code");
            data["fallback"] = true.into();
            data["message"] = "Compacted with structured fallback summary".into();
        }
    }
    let changed = tx.execute("UPDATE tasks SET status=?2,updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?1 AND status IN ('queued','running')",params![id,status])?;
    if changed == 0 {
        // A concurrent stop may have won. Keep changes observed before it stopped.
        tx.commit()?;
        return Ok(None);
    }
    routines::finish(&tx, id, status, &mut data)?;
    let deliver = matches!(status, "completed" | "failed") && data["routine_alert"] != false;
    event(&tx, id, status, data)?;
    if status == "completed" {
        if let Ok((provider, _, _)) = task_context::get(&tx, id) {
            routines::settle(&tx, id, &provider)?;
        }
    }
    if deliver {
        bot_workbench::receipts::delivered(a, &tx, id)?;
    }
    let relayed = fleet::relay::finished(&tx, id, status)?;
    let reported = if fleet::delegated(&tx, id) {
        let (provider, _, _) = task_context::get(&tx, id)?;
        fleet::back(a, &tx, id, status, &provider)?
    } else {
        None
    };
    let bot = task_bot(&tx, id)?;
    let room = rooms::room_of(&tx, id);
    let thread = crate::effective_task_thread(a, &tx, id);
    if status == "completed" {
        let trimmed = tx.savepoint().and_then(|sp| {
            bot_workbench::trim_in(&sp, &[id])?;
            sp.commit()
        });
        if let Err(error) = trimmed {
            if tx.is_autocommit() {
                return Err(error);
            }
            eprintln!("could not trim the finished run: {error}");
        }
    }
    tx.commit()?;
    if let Some(bot) = bot {
        sync_hub::bump_chat_for_thread(a, &bot, &thread);
    }
    if let Some(room) = room {
        a.sync.bump_chat(&room);
    }
    if let Some(ref recipient) = reported {
        a.sync.bump_chat(recipient);
    }
    a.sync.bump_bots();
    if let Some(report) = relayed {
        fleet::relay::send_back(a, report);
    }
    Ok(Some((status, reported)))
}
const UNTRACKED_CLI_NOTE_REFRESH_TURNS: u64 = 25;

fn untracked_cli_turn_key(bot: &str, thread: &str) -> String {
    if thread.is_empty() {
        format!("cli_note_turns:{bot}")
    } else {
        format!("cli_note_turns:{bot}#{thread}")
    }
}

/// Feedback and the memory change cursor belong to the turn, not to an engine.
/// Keep the disk snapshot only while a resumed session might need a fresh start.
pub(crate) struct TurnInput {
    notes: String,
    feedback: String,
    resume_disk: Option<memory::NoteDiskData>,
    runtime: String,
}

impl TurnInput {
    pub(crate) fn capture(
        a: &App,
        c: &Connection,
        bot: &str,
        task: &str,
        disk: Option<memory::NoteDiskData>,
        resumed: bool,
    ) -> Self {
        let feedback = disk
            .as_ref()
            .and_then(|_| reactions::note(c, bot, task).ok())
            .unwrap_or_default();
        let mut input = Self {
            notes: String::new(),
            feedback,
            resume_disk: disk,
            runtime: String::new(),
        };
        // After a compaction the session holds only the engine's summary of what it was told.
        let resumed = resumed && !compacted_since_last_turn(c, task).unwrap_or(false);
        input.read_notes(a, c, bot, task, resumed);
        input
    }

    pub(crate) fn read_notes(
        &mut self,
        a: &App,
        c: &Connection,
        bot: &str,
        task: &str,
        resumed: bool,
    ) {
        let Some(disk) = &self.resume_disk else {
            return;
        };
        let thread = bot_workbench::thread_of(c, task).unwrap_or_default();
        self.notes = memory::note_with_disk(a, c, bot, &thread, resumed, disk).unwrap_or_default();
        if !resumed {
            let _ = c.execute(
                "DELETE FROM app_settings WHERE key=?1",
                [untracked_cli_turn_key(bot, &thread)],
            );
            self.resume_disk = None;
        }
    }

    /// Periodically refreshes `<genmubot_guide>`, `<persona>`, and `<memory>` every 25 resumed
    /// turns on external CLIs that do not report internal context compaction.
    pub(crate) fn refresh_notes_if_untracked_cli(
        &mut self,
        a: &App,
        c: &Connection,
        bot: &str,
        task: &str,
        engine: &str,
        api_session: bool,
    ) {
        if api_session
            || !matches!(engine, "cursor" | "antigravity" | "opencode")
            || self.resume_disk.is_none()
        {
            return;
        }
        let thread = bot_workbench::thread_of(c, task).unwrap_or_default();
        let key = untracked_cli_turn_key(bot, &thread);
        let next = memory::setting(c, &key)
            .ok()
            .flatten()
            .and_then(|raw| raw.parse::<u64>().ok())
            .unwrap_or(0)
            .saturating_add(1);
        if next >= UNTRACKED_CLI_NOTE_REFRESH_TURNS {
            self.read_notes(a, c, bot, task, false);
        } else {
            let _ = settings::set(c, &key, &next.to_string());
        }
    }

    /// The connector directory to hand this attempt's engine, which puts it in front of the prompt.
    /// On the Claude Code and Codex CLIs, as well as the built-in `api-bridge` and `gemini-bridge`
    /// runners (which persist full session history and carry notes across folds), it rides once per
    /// session and again whenever it changes. External CLIs that report no compaction receive it on
    /// every turn.
    pub(crate) fn connector_directory(
        &self,
        c: &Connection,
        bot: &str,
        task: &str,
        engine: &str,
        api_session: bool,
        directory: Option<&str>,
    ) -> Option<String> {
        use sha2::Digest;
        let raw = directory?.trim();
        if raw.is_empty() {
            return None;
        }
        let wrapped = if raw.starts_with("<connectors>\n") && raw.ends_with("\n</connectors>") {
            raw.to_owned()
        } else {
            format!("<connectors>\n{raw}\n</connectors>")
        };
        let thread = bot_workbench::thread_of(c, task).unwrap_or_default();
        let key = if thread.is_empty() {
            format!("connectors_seen:{bot}")
        } else {
            format!("connectors_seen:{bot}#{thread}")
        };
        let hash = format!("{:x}", sha2::Sha256::digest(wrapped.as_bytes()));
        if self.still_told(engine, api_session)
            && memory::setting(c, &key)
                .ok()
                .flatten()
                .is_some_and(|seen| seen == hash)
        {
            return None;
        }
        // Unsaved, it is simply told again next turn.
        let _ = settings::set(c, &key, &hash);
        Some(wrapped)
    }

    /// Whether this session still holds what it was told before: it is resumed, the engine reports
    /// its compactions and has made none since, and no takeover started over.
    fn still_told(&self, engine: &str, api_session: bool) -> bool {
        self.resume_disk.is_some()
            && (api_session || matches!(engine, "claude" | "codex" | "gemini"))
    }

    /// The hints about this machine and engine, told again when they change. Set for each attempt
    /// before [`Self::render`]: a takeover runs another engine.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn tell_runtime(
        &mut self,
        a: &App,
        c: &Connection,
        bot: &str,
        task: &str,
        engine: &str,
        api_session: bool,
        in_room: bool,
    ) {
        let hints = [
            if a.hooks.policy().shared(a) {
                "此任务若有 GENMUBOT_VAULT_DIR，目录中的只读文件是管理员为当前团队 Bot 配置的密钥（邮箱、数据库等结构化凭据为 JSON）。按名称把文件交给需要认证的命令使用，不要读取私密字段到对话或把它复制到工作目录。环境变量未设置时，这次任务没有可用的团队保险箱文件。"
            } else {
                ""
            },
            sandbox_runtime_hint().unwrap_or_default(),
            if engine == "antigravity" {
                "引用工作目录中的文件时请直接写相对路径（如 `skills/foo.md`），不要输出 `file://` 绝对路径链接。"
            } else {
                ""
            },
            // Codex's built-in question UI isn't visible here.
            if engine == "codex" && !in_room {
                CODEX_QUESTIONS
            } else {
                ""
            },
        ]
        .map(str::trim)
        .into_iter()
        .filter(|hint| !hint.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
        let thread = bot_workbench::thread_of(c, task).unwrap_or_default();
        let resumed = self.still_told(engine, api_session);
        self.runtime = memory::runtime_env(c, bot, &thread, &hints, resumed).unwrap_or_default();
    }

    pub(crate) fn render(&self, asked: &str, handoff: Option<&str>) -> String {
        [
            self.runtime.as_str(),
            &self.notes,
            &self.feedback,
            handoff.unwrap_or_default(),
            asked,
        ]
        .concat()
    }
}

/// Detect once whether this runtime lacks `python3` while providing `node`, so bots don't burn
/// 1–2 tool turns hitting `python3: command not found` before falling back to `node`.
fn sandbox_runtime_hint() -> Option<&'static str> {
    static HINT: std::sync::OnceLock<Option<&'static str>> = std::sync::OnceLock::new();
    *HINT.get_or_init(|| {
        let has = |bin: &str| {
            std::env::var_os("PATH").is_some_and(|paths| {
                std::env::split_paths(&paths).any(|dir| {
                    let candidate = dir.join(bin);
                    candidate.is_file()
                })
            })
        };
        (!has("python3") && has("node")).then_some(
            "当前运行环境未安装 python3，需要脚本处理 JSON 或文本时请直接使用 node。\n\n",
        )
    })
}

/// Whether the engine compacted the session in the tab's last turn that ran: Claude Code's
/// `compact_boundary`, or a `context_compaction` item Codex finished. The notes ride on a session's
/// first message, and a compaction keeps only the engine's own summary of them.
/// Known limit: Cursor, Antigravity, OpenCode and direct `codex exec` runs report no compaction.
/// Only the newest turn that ran is read, so one that ended before its engine read the prompt, say
/// stopped at once, hides a compaction in the turn before it. A compaction line past a turn's save
/// budget (`runner::stream`) is never saved.
fn compacted_since_last_turn(c: &Connection, task: &str) -> rusqlite::Result<bool> {
    c.prepare_cached(&format!(
        "SELECT EXISTS(SELECT 1 FROM events e INDEXED BY events_task_cursor
           WHERE e.task_id=(SELECT t.id FROM tasks n JOIN tasks t ON t.bot_id=n.bot_id AND t.id<>n.id
               WHERE n.id=?1 AND {}={} AND EXISTS(SELECT 1 FROM events r INDEXED BY events_task_cursor
                   WHERE r.task_id=t.id AND r.kind='running')
               ORDER BY t.created_at DESC,t.rowid DESC LIMIT 1)
           AND e.kind='output' AND CASE json_extract(e.data,'$.type')
               WHEN 'system' THEN json_extract(e.data,'$.subtype')='compact_boundary'
               WHEN 'item.completed' THEN json_extract(e.data,'$.item.type')='context_compaction'
           END)",
        bot_workbench::threads::of("t.id"),
        bot_workbench::threads::of("n.id"),
    ))?
    .query_row([task], |r| r.get(0))
}

#[cfg(test)]
/// What the engine is told: the notes, then the earlier turns when it starts over, then the message.
#[allow(clippy::too_many_arguments)]
pub(crate) fn turn_prompt(
    a: &crate::App,
    c: &Connection,
    task: &str,
    provider: &str,
    asked: &str,
    handoff: Option<&str>,
    resumed: bool,
    in_room: bool,
) -> String {
    let bot: String = c
        .query_row("SELECT bot_id FROM tasks WHERE id=?1", [task], |r| r.get(0))
        .unwrap_or_default();
    let compact = bot_workbench::turn_compact_mode(c, task);
    let disk = (!compact).then(|| {
        memory::NoteDiskPaths::from_conn(a, c, &bot)
            .map(memory::NoteDiskPaths::load)
            .unwrap_or_default()
    });
    let mut input = TurnInput::capture(a, c, &bot, task, disk, resumed);
    if !compact {
        input.tell_runtime(a, c, &bot, task, provider, false, in_room);
    }
    input.render(asked, handoff)
}

/// Only the next actual attempt owns a resolved vendor. The queue contains IDs.
pub(crate) struct BackupTarget {
    pub(crate) provider: String,
    pub(crate) choice: bot_config::ModelChoice,
    pub(crate) vendor: Option<runner::Vendor>,
}

impl BackupTarget {
    pub(crate) fn name(&self) -> Option<&str> {
        self.vendor.as_ref().map(|vendor| vendor.name.as_str())
    }
}

fn personal_backups(a: &App, remote: bool) -> bool {
    providers::ModelSource::for_device(a, remote) != providers::ModelSource::Company
}

/// Machine subscriptions and remote API vendors choose defaults on the node.
fn default_model(
    c: &Connection,
    engine: &str,
    vendor: Option<&str>,
    computer: Option<(&str, bool)>,
) -> Option<String> {
    match (computer, vendor) {
        (Some(_), Some(_)) => None,
        (Some((_, true)), None) if runner::machine_provider(engine) => None,
        (Some((host, _)), None) => providers::preferred_on(c, host, engine),
        (None, Some(id)) => providers::initial_vendor_model(c, id),
        (None, None) => providers::preferred(c, engine),
    }
}

pub(crate) fn backup_target(
    a: &App,
    c: &Connection,
    provider: &str,
    primary_vendor: Option<&str>,
    computer: Option<(&str, bool)>,
    entry: &str,
) -> Option<BackupTarget> {
    let (provider, vendor_id) = if let Some(id) = entry.strip_prefix("vendor:") {
        if computer.is_some() || primary_vendor == Some(id) {
            return None;
        }
        let engine = providers::vendor_engine(c, id).ok().flatten()?;
        if !runner::known(&engine) || !runner::enabled(&engine) {
            return None;
        }
        (engine, Some(id))
    } else {
        if (primary_vendor.is_none() && provider == entry)
            || !runner::known_cli(entry)
            || (computer.is_none() && (!runner::enabled(entry) || !runner::cli_installed(a, entry)))
        {
            return None;
        }
        (entry.to_owned(), None)
    };
    let model = default_model(c, &provider, vendor_id, computer);
    let vendor = if let Some(id) = vendor_id {
        model.as_ref()?;
        Some(providers::saved_vendor(a, c, id, model.as_deref()).ok()?)
    } else {
        None
    };
    let mut choice = bot_config::ModelChoice {
        model,
        vendor: vendor_id.map(str::to_owned),
        ..Default::default()
    };
    if computer.is_none() {
        providers::fit_choice(a, c, &provider, &mut choice);
    }
    Some(BackupTarget {
        provider,
        choice,
        vendor,
    })
}

pub(crate) fn has_http_status_indicator(lower: &str, code: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "api error: ",
        "http ",
        "status ",
        "status: ",
        "status=",
        "error ",
        "error: ",
    ];
    let bytes = lower.as_bytes();
    for prefix in PREFIXES {
        let needle = format!("{prefix}{code}");
        let mut start = 0;
        while let Some(pos) = lower[start..].find(&needle) {
            let abs = start + pos;
            let before_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric();
            let after_idx = abs + needle.len();
            let after_ok = after_idx == bytes.len() || !bytes[after_idx].is_ascii_digit();
            if before_ok && after_ok {
                return true;
            }
            start = abs + 1;
        }
    }
    false
}

use crate::turn_failure::TurnFailure;

/// Classify at the dispatch boundary, once per attempt. A handoff, a backup
/// decision and the final ledger entry must all refer to the same failure.
#[derive(Debug)]
pub(crate) struct AttemptError {
    message: String,
    code: TurnFailure,
}

impl From<String> for AttemptError {
    fn from(message: String) -> Self {
        Self {
            code: TurnFailure::classify(&message),
            message,
        }
    }
}

impl From<&str> for AttemptError {
    fn from(message: &str) -> Self {
        Self::from(message.to_owned())
    }
}

impl TurnFailure {
    /// Preserve the exact failover boundary. Raw quotas and ambiguous network messages
    /// still show a cause but do not authorize another model to start.
    pub(crate) fn classify(message: &str) -> Self {
        use TurnFailure::*;
        match message {
            runner::STOPPED => return Other,
            runner::LIMITED => return RateLimited,
            runner::UPSTREAM_ERROR => return Upstream,
            runner::KEY_REFUSED => return ApiKeyRefused,
            runner::NOT_SIGNED_IN => return CliAuthExpired,
            _ => {}
        }
        if let Some(code) = Self::from_notice(message, |text, phrases| {
            phrases
                .iter()
                .any(|pattern| crate::turn_failure::matches_notice(text, pattern))
        }) {
            return code;
        }
        let lower = message.to_ascii_lowercase();
        let any = |markers: &[&str]| markers.iter().any(|m| lower.contains(m));
        let http = |code| has_http_status_indicator(&lower, code);
        if !runner::stream::permanent_failure(message) {
            if any(&["rate_limit_error", "too many requests"]) || http("429") {
                return RateLimited;
            }
            if runner::stream::upstream_marker(&lower) {
                return Upstream;
            }
        }
        if runner::stream::model_rejection(&lower).is_some() {
            ModelUnavailable
        } else if any(&["invalid_api_key", "api key", "模型供应商拒绝了这次请求"]) {
            ApiKeyRefused
        } else if http("401")
            || any(&[
                "authentication",
                "unauthorized",
                "login",
                "not logged in",
                "token expired",
                "未登录",
                "登录已失效",
                "重新登录",
                "没登录",
                "没有登录",
                "认证",
            ])
        {
            CliAuthExpired
        } else if any(&[
            "rate_limit",
            "rate limit",
            "quota",
            "billing",
            "insufficient",
            "额度",
            "限流",
            "余额",
            "频繁",
        ]) {
            Quota
        } else if any(&[
            "cli not installed",
            "cli is not installed",
            "cli 未安装",
            "没装好",
        ]) {
            CliMissing
        } else if any(&[
            "timeout",
            "timed out",
            "network",
            "connection",
            "dns",
            "eof",
            "超时",
            "网络",
            "连接失败",
        ]) {
            Network
        } else {
            Other
        }
    }

    pub(crate) fn saved(data: &Value) -> Self {
        Self::read(data).unwrap_or_else(|| {
            let text = data["message"]
                .as_str()
                .or_else(|| data["error"].as_str())
                .unwrap_or("");
            // Older scheduled runs put the routine's name before the terminal error.
            if text.contains(runner::LIMITED) {
                Self::RateLimited
            } else if text.contains(runner::UPSTREAM_ERROR) {
                Self::Upstream
            } else {
                Self::classify(text)
            }
        })
    }

    fn failover(self) -> Option<&'static str> {
        match self {
            Self::RateLimited => Some("limited"),
            Self::Upstream => Some("upstream_error"),
            _ => None,
        }
    }

    pub(crate) fn category(self) -> &'static str {
        use TurnFailure::*;
        match self {
            CliAuthExpired => "cli_auth_expired",
            ApiKeyRefused => "api_key_refused",
            CliMissing => "cli_missing",
            RateLimited | Quota => "api_quota_or_rate",
            Network | Upstream => "network_or_proxy",
            ModelUnavailable => "model_unavailable",
            PermissionDenied => "permission_denied",
            NodeOffline => "node_offline",
            Other => "other",
        }
    }
}

pub fn failover_reason(err: &str) -> Option<&'static str> {
    TurnFailure::classify(err).failover()
}

/// Whether `err` represents a transient upstream/rate-limit failure eligible for auto-failover.
pub fn is_failover_eligible_error(err: &str) -> bool {
    failover_reason(err).is_some()
}

/// Who takes over once an engine's attempt has ended, if anyone: the owner's next backup, and only
/// when the attempt hit a rate limit or transient upstream outage and nobody stopped it.
pub fn next_backup<B>(
    result: &Result<(), String>,
    stopped: bool,
    reserve: &mut impl Iterator<Item = B>,
) -> Option<B> {
    let eligible = result
        .as_ref()
        .err()
        .is_some_and(|err| is_failover_eligible_error(err));
    (eligible && !stopped).then(|| reserve.next()).flatten()
}

/// The most lines a forked run's start is held back for: past this they all go on and the run is
/// no longer retried.
pub(crate) const HOLD_LINES: usize = 256;
/// A forked run's lines, held back until the model has answered (`runner::answered`). A fork the
/// CLI or the API refuses before then leaves none of them and the turn goes on as a handoff.
pub(crate) struct Held(Option<Vec<(String, Value)>>);
impl Held {
    pub(crate) fn new(fork: bool) -> Self {
        Self(fork.then(Vec::new))
    }
    /// What goes on now: nothing while held, else everything held so far with `line`.
    pub(crate) fn pass(&mut self, line: (String, Value)) -> Vec<(String, Value)> {
        let Some(held) = &mut self.0 else {
            return vec![line];
        };
        let answered = line.0 == "output" && runner::answered(&line.1);
        held.push(line);
        if answered || held.len() > HOLD_LINES {
            return self.0.take().unwrap_or_default();
        }
        Vec::new()
    }
    /// Whether a run that ended with `result` before the model answered goes again as a handoff:
    /// not when stopped (by the owner or a change of the company's policy), refused for its key,
    /// or spent, which a backup takes over.
    pub(crate) fn retry(&self, result: &Result<(), AttemptError>, stopped: bool) -> bool {
        self.0.is_some()
            && !stopped
            && result.as_ref().is_err_and(|err| {
                err.message != runner::STOPPED
                    && err.message != hooks::TEAM_POLICY_CHANGED
                    && matches!(err.code, TurnFailure::Other | TurnFailure::Network)
            })
    }
    /// The lines still held, when the run is not retried.
    pub(crate) fn rest(&mut self) -> Vec<(String, Value)> {
        self.0.take().unwrap_or_default()
    }
}
/// Passes a run's lines on to be saved, noting what a backup would be told of them. False once
/// the writer is gone.
async fn pass_on(
    lines: Vec<(String, Value)>,
    seen: &mut Vec<Value>,
    tx: &tokio::sync::mpsc::Sender<(String, Value)>,
) -> bool {
    for (kind, data) in lines {
        seen.extend(handed_over(&kind, &data));
        if tx.send((kind, data)).await.is_err() {
            seen.push(json!({"truncated":true}));
            return false;
        }
    }
    true
}

/// What the chat is told of a takeover, like `running` says for the first engine. Names both the
/// vendor left (`from_vendor`) and the vendor taken over by (`to_vendor`), plus the failover reason.
pub(crate) fn fallback_event(
    from: &str,
    from_vendor: Option<&str>,
    to: &str,
    to_vendor: Option<&str>,
    choice: &bot_config::ModelChoice,
    reason: &str,
) -> Value {
    json!({
        "from": from,
        "from_vendor": from_vendor,
        "to": to,
        "to_vendor": to_vendor,
        "provider": to,
        "model": choice.model,
        "vendor": choice.vendor,
        "reason": reason,
    })
}
/// Tool errors can be inside the MCP text envelope, not just on the CLI event.
pub(crate) fn tool_outcome(value: &Value) -> &'static str {
    if value["is_error"] == true
        || value["isError"] == true
        || !value["error"].is_null()
        || value["exit_code"].as_i64().is_some_and(|code| code != 0)
        || value["status"].as_u64().is_some_and(|code| code >= 400)
        || matches!(
            value["status"].as_str(),
            Some("failed" | "error" | "denied")
        )
    {
        return "失败";
    }
    if value["status"]
        .as_str()
        .is_some_and(|status| !matches!(status, "completed" | "succeeded" | "success"))
    {
        return "待确认";
    }
    let mut outcome = "成功";
    for nested in value.get("result").into_iter().chain(value.get("content")) {
        let parts = nested
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(std::slice::from_ref(nested));
        for part in parts {
            let text = part.as_str().or_else(|| part["text"].as_str());
            let parsed = text.and_then(|text| serde_json::from_str::<Value>(text).ok());
            match tool_outcome(parsed.as_ref().unwrap_or(part)) {
                "待确认" => return "待确认",
                "失败" => outcome = "失败",
                _ => {}
            }
        }
    }
    outcome
}
pub(crate) const UNSAFE_FALLBACK: &str = "没有自动换模型：前面做过的操作没法完整确认。先看看该发送、创建或付款的有没有完成，再告诉 Bot 从哪里继续。";

/// Keep every operation and its result intact before spending space on recent prose.
/// Missing results or omitted output cannot safely authorize replaying the original request.
#[cfg(test)]
pub(crate) fn done_so_far(seen: &[Value]) -> Result<Option<String>, String> {
    done_so_far_for(seen, "limited")
}

pub(crate) fn done_so_far_for(seen: &[Value], reason: &str) -> Result<Option<String>, String> {
    let mut hop: usize = 0;
    let mut calls: BTreeMap<(usize, &str), (usize, &Value, Option<&Value>)> = BTreeMap::new();
    let mut texts = Vec::new();
    for (order, v) in seen.iter().enumerate() {
        if v["truncated"] == true || v["type"].as_str().is_none() {
            return Err(UNSAFE_FALLBACK.into());
        }
        if matches!(
            v["type"].as_str(),
            Some("running" | "fallback" | "thread.started")
        ) || (v["type"] == "system" && v["subtype"] == "init")
        {
            hop += 1;
            continue;
        }
        // Claude's rate-limit notice and Codex's plan report state, not an operation.
        if v["type"] == "rate_limit_event"
            || (v["type"] == "item.updated" && v["item"]["type"] == "todo_list")
        {
            continue;
        }
        if v["type"] == "assistant" {
            for block in v["message"]["content"].as_array().into_iter().flatten() {
                match block["type"].as_str() {
                    Some("tool_use") => {
                        let id = block["id"].as_str().ok_or(UNSAFE_FALLBACK)?;
                        calls.entry((hop, id)).or_insert((order, block, None));
                    }
                    Some("text") if v["error"].is_null() => {
                        texts.push(block["text"].as_str().unwrap_or(""));
                    }
                    // Claude's notice that a request failed is not progress.
                    Some("text") => {}
                    Some(
                        "thinking"
                        | "redacted_thinking"
                        | "server_tool_use"
                        | "web_search_tool_result",
                    ) => {}
                    _ => return Err(UNSAFE_FALLBACK.into()),
                }
            }
        } else if v["type"] == "user" {
            for block in v["message"]["content"].as_array().into_iter().flatten() {
                if block["type"] == "tool_result" {
                    let id = block["tool_use_id"].as_str().ok_or(UNSAFE_FALLBACK)?;
                    let call = calls.get_mut(&(hop, id)).ok_or(UNSAFE_FALLBACK)?;
                    call.2 = Some(block);
                }
            }
        } else if v["type"] == "item.started" || v["type"] == "item.completed" {
            let item = &v["item"];
            let completed = v["type"] == "item.completed";
            match item["type"].as_str().unwrap_or("") {
                "agent_message" if completed => texts.push(item["text"].as_str().unwrap_or("")),
                "agent_message" => {}
                "reasoning" | "context_compaction" | "todo_list" => {}
                "" => return Err(UNSAFE_FALLBACK.into()),
                _ => {
                    let id = item["id"].as_str().ok_or(UNSAFE_FALLBACK)?;
                    let call = calls.entry((hop, id)).or_insert((order, item, None));
                    call.2 = completed.then_some(item);
                }
            }
        } else if !matches!(
            v["type"].as_str(),
            Some("system" | "result" | "turn.started" | "turn.completed" | "turn.failed" | "error")
        ) {
            return Err(UNSAFE_FALLBACK.into());
        }
    }
    let mut done = String::new();
    let mut calls: Vec<_> = calls.into_values().collect();
    calls.sort_by_key(|(order, _, _)| *order);
    for (_, call, result) in calls {
        let result = result.ok_or(UNSAFE_FALLBACK)?;
        // Masking can hide status/error keys, including JSON inside MCP text. Neither
        // incomplete arguments nor results can safely tell a backup what already ran.
        if [call, result]
            .iter()
            .any(|value| value.to_string().contains("[REDACTED_CAPABILITY]"))
        {
            return Err(UNSAFE_FALLBACK.into());
        }
        let outcome = tool_outcome(result);
        if outcome == "待确认"
            || (call["type"] == "tool_use" && result.get("content").is_none())
            || (call["type"] == "mcp_tool_call" && outcome == "成功" && result["result"].is_null())
            || (call["type"] == "command_execution"
                && outcome == "成功"
                && result["exit_code"].as_i64().is_none())
            || (call["type"] == "file_change" && result["status"].is_null())
        {
            return Err(UNSAFE_FALLBACK.into());
        }
        let line = if call["type"] == "tool_use" {
            format!(
                "{outcome} 调用 {}（{}）：输入 {}；结果 {result}\n",
                call["name"].as_str().unwrap_or("?"),
                call["id"],
                call["input"]
            )
        } else {
            // Completion may omit the arguments that appeared in item.started.
            let mut operation = call.clone();
            if let (Some(operation), Some(result)) = (operation.as_object_mut(), result.as_object())
            {
                operation.extend(result.clone());
            }
            format!("{outcome}：{operation}\n")
        };
        if done.len() + line.len() > 8000 {
            return Err(UNSAFE_FALLBACK.into());
        }
        done.push_str(&line);
    }
    for text in texts.into_iter().rev() {
        let remaining = 8000 - done.len();
        if remaining < 16 {
            break;
        }
        let line = bot_workbench::clip(&format!("说：{text}"), remaining.min(600) - 4);
        done.push_str(&line);
        done.push('\n');
    }
    let lead = if reason == "upstream_error" {
        "另一个引擎做到一半遇到上游临时故障。"
    } else {
        "另一个引擎做到一半额度用完了。"
    };
    Ok((!done.is_empty()).then(|| {
        format!("{lead}下面先列工具操作及实际结果，再列最近的文字进展（从新到旧）。成功的操作不要再做一遍，尤其是发送、创建、付款。失败不代表没有副作用，重试前先核实外部状态；被拒绝的操作不要再做，也不要绕过；只从未完成且已核实的部分接着做：\n<done_so_far>\n{done}</done_so_far>")
    }))
}
/// The scheduler and the workspace lock must agree on which conversations can run together.
/// An exclusive task has no row. A parallel chat on the main tab has an empty tab ID.
pub(crate) fn parallel_chat_sql(task: &str, team: bool) -> String {
    let allowed = if team {
        "m.origin IN ('user','compact') AND m.author IS NOT NULL
         AND json_extract(m.payload,'$.team_admin') IS NOT 1"
    } else {
        "m.origin IN ('user','room','compact')
         AND NOT EXISTS(SELECT 1 FROM delegations d WHERE d.task_id=m.task_id)"
    };
    format!(
        "SELECT {} FROM bot_messages m WHERE m.task_id={task} AND {allowed}",
        bot_workbench::thread_sql("m.task_id"),
    )
}

/// An ordinary member chat can read the shared Bot workspace in parallel. Its writable
/// directory belongs to its own conversation, including a private subfolder on the main tab.
pub(crate) fn parallel_team_chat(c: &Connection, task: &str) -> rusqlite::Result<Option<String>> {
    c.prepare_cached(&parallel_chat_sql("?1", true))?
        .query_row([task], |row| row.get(0))
        .optional()
}

fn paths_overlap(a: &std::path::Path, b: &std::path::Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

/// Another run of the Bot or in an overlapping workspace folder was going at some point after
/// event `since`: what changed in the folder meanwhile may be its work too, which a Withdraw of
/// this run must not put back.
pub(crate) fn overlapped(
    c: &Connection,
    workspace_root: &std::path::Path,
    bot: &str,
    project: &str,
    task: &str,
    since: i64,
) -> rusqlite::Result<bool> {
    let mut mine = None;
    // Start with live tasks and the event tail. Check for a run only once per changed
    // task, including runs that started before the checkpoint and have since finished.
    let mut q = c.prepare_cached(
        "WITH changed AS (
             SELECT DISTINCT task_id FROM events NOT INDEXED WHERE id>?2 AND task_id<>?1
         ), candidates AS (
             SELECT id FROM tasks WHERE status='running'
             UNION ALL
             SELECT task_id FROM changed c WHERE EXISTS(
                 SELECT 1 FROM events r INDEXED BY events_task_cursor
                 WHERE r.task_id=c.task_id AND r.kind='running')
         )
         SELECT DISTINCT o.bot_id, COALESCE(x.project,'') FROM candidates i
         CROSS JOIN tasks o ON o.id=i.id LEFT JOIN task_context x ON x.task_id=o.id
         WHERE o.id<>?1",
    )?;
    let rows = q.query_map(params![task, since], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (other_bot, other_project) = row?;
        if other_bot == bot {
            return Ok(true);
        }
        if !other_project.is_empty() {
            let other_key = project_lock_key(std::path::Path::new(&other_project), workspace_root);
            let key = mine.get_or_insert_with(|| {
                project_lock_key(std::path::Path::new(project), workspace_root)
            });
            if paths_overlap(key, &other_key) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub fn project_lock_key(
    project: &std::path::Path,
    workspace_root: &std::path::Path,
) -> std::path::PathBuf {
    let project = project
        .canonicalize()
        .unwrap_or_else(|_| project.to_owned());
    // Antigravity can discover a managed workspace's config from a child directory.
    if let Ok(root) = workspace_root.canonicalize() {
        if let Ok(relative) = project.strip_prefix(&root) {
            if let Some(workspace) = relative.components().next() {
                return root.join(workspace);
            }
        }
    }
    project
}

pub fn actor_file_access(a: &App, bot: &str, task: &str) -> Result<runner::Access, ApiError> {
    a.hooks
        .execution()
        .turn_file_access(a, bot, task)
        .unwrap_or(Ok(runner::Access::Full))
}

pub(crate) struct WorkerTaskMeta {
    pub(crate) provider: String,
    pub(crate) project: String,
    pub(crate) parallel_chat: bool,
    pub(crate) personal_parallel: bool,
    pub(crate) background: bool,
    pub(crate) backup_order: Vec<String>,
}

pub(crate) enum ProjectLockGuard {
    None,
    #[allow(dead_code)]
    Read(tokio::sync::OwnedRwLockReadGuard<()>),
    #[allow(dead_code)]
    Write(tokio::sync::OwnedRwLockWriteGuard<()>),
}

pub(crate) fn load_worker_task_meta(
    a: &App,
    id: &str,
    bot: &str,
) -> rusqlite::Result<WorkerTaskMeta> {
    let c = a.read_db();
    let parallel_chat = a.hooks.policy().shared(a)
        && parallel_team_chat(&c, id).is_ok_and(|thread| thread.is_some());
    // Personal Bot chat tabs run side by side under a shared folder read lock so exclusive
    // tasks and Withdraw (write lock) still serialize cleanly against every active tab.
    let personal_parallel = !a.hooks.policy().shared(a)
        && bot_workbench::personal_chat(&c, id).is_ok_and(|tab| tab.is_some());
    let background = fleet::background::title(&c, id).is_ok_and(|title| title.is_some());
    let backup_order = bot_config::backups(&c, bot);
    c.query_row(
        "SELECT provider,project FROM task_context WHERE task_id=?1",
        [id],
        |r| {
            Ok(WorkerTaskMeta {
                provider: r.get::<_, String>(0)?,
                project: r.get::<_, String>(1)?,
                parallel_chat,
                personal_parallel,
                background,
                backup_order,
            })
        },
    )
}

pub(crate) async fn acquire_project_lock(
    a: &App,
    meta: &WorkerTaskMeta,
    stop_rx: &mut watch::Receiver<bool>,
) -> Option<ProjectLockGuard> {
    if *stop_rx.borrow() {
        return None;
    }
    let lock_key = project_lock_key(std::path::Path::new(&meta.project), &a.workspace_root);
    let lock = {
        a.projects
            .lock()
            .unwrap()
            .entry(lock_key)
            .or_insert_with(|| Arc::new(tokio::sync::RwLock::new(())))
            .clone()
    };
    // Antigravity reads temporary tool configuration from the workspace and its ancestors.
    // Hold the write side through cleanup, even if Antigravity is only a backup engine.
    let antigravity =
        meta.provider == "antigravity" || meta.backup_order.iter().any(|to| to == "antigravity");
    // Other background runs work beside the conversation that asked for them, without a lock.
    // Known limit: it can write the same files as a turn running at the same time, as two sessions
    // of one CLI in one folder would; a Withdraw meanwhile does not wait for it either.
    tokio::select! {
        guard = async {
            if antigravity {
                ProjectLockGuard::Write(lock.write_owned().await)
            } else if meta.background {
                ProjectLockGuard::None
            } else if meta.parallel_chat || meta.personal_parallel {
                ProjectLockGuard::Read(lock.read_owned().await)
            } else {
                ProjectLockGuard::Write(lock.write_owned().await)
            }
        } => Some(guard),
        _ = stop_rx.changed() => None,
    }
}

async fn upgrade_antigravity_lock(
    a: &App,
    meta: &WorkerTaskMeta,
    guard: &mut Option<ProjectLockGuard>,
    stop_rx: &mut watch::Receiver<bool>,
) -> bool {
    if meta.provider != "antigravity" || matches!(guard, Some(ProjectLockGuard::Write(_))) {
        return true;
    }
    // Drop any Read/None guard first so acquiring Write cannot self-deadlock.
    *guard = None;
    match acquire_project_lock(a, meta, stop_rx).await {
        Some(upgraded) => {
            *guard = Some(upgraded);
            true
        }
        None => false,
    }
}

pub(crate) struct ClaimedTurn {
    pub(crate) plan: bot_workbench::RunPlan,
    pub(crate) asked: String,
    pub(crate) in_room: bool,
    pub(crate) access: runner::Access,
    pub(crate) bot_access: runner::Access,
    pub(crate) connectors: Option<Vec<String>>,
    pub(crate) computer_use: bool,
    pub(crate) managed: Option<std::path::PathBuf>,
    pub(crate) choice: bot_config::ModelChoice,
    pub(crate) blocked: Option<String>,
    pub(crate) company: bool,
    pub(crate) plan_mode: bool,
    pub(crate) compact_mode: bool,
    pub(crate) keep_awake: bool,
    pub(crate) backup: Vec<String>,
    pub(crate) isolated_desktop: bool,
    pub(crate) computer: Option<String>,
    pub(crate) desktop_owner: Option<String>,
    pub(crate) team_author: Option<String>,
    pub(crate) language: &'static str,
}

const UNREADABLE_TURN: &str = "没能准备好这次运行，请重试。";

/// Fails a turn that could not be prepared: one unreadable row must not stop every Bot, again at
/// each start. Work pauses only when the failure itself cannot be saved.
fn refuse_turn(
    a: &App,
    c: std::sync::MutexGuard<'_, Connection>,
    id: &str,
    why: &str,
    error: &rusqlite::Error,
) {
    eprintln!("Could not start turn {id}: {error}");
    let saved = finish_task_with_fallback(a, &c, id, Err(why.into()), false, None);
    drop(c);
    match saved {
        // The Bot that handed out this work gets the failure as its report.
        Ok(Some((_, Some(bot)))) => bot_workbench::drain(a, &bot),
        Ok(_) => {}
        Err(error) => pause_for_storage_failure(a, &error),
    }
}

pub(crate) fn claim_and_plan_turn(
    a: &App,
    id: &str,
    bot: &str,
    meta: &mut WorkerTaskMeta,
    stop_rx: &watch::Receiver<bool>,
) -> Option<ClaimedTurn> {
    let actor_access = actor_file_access(a, bot, id).unwrap_or(runner::Access::ReadOnly);
    let team_desktop = if a.hooks.policy().shared(a) {
        let selected = {
            let c = a.read_db();
            a.hooks
                .execution()
                .chosen(a, &c, bot)
                .map(|computer| (computer, a.hooks.policy().author_of(&c, id).ok().flatten()))
        };
        selected.map(|(computer, author)| {
            let owner = a
                .hooks
                .execution()
                .team_node(a, &computer, bot, author.as_deref());
            (computer, author, owner)
        })
    } else {
        None
    };
    let c = a.db();
    if a.shutting_down.load(Ordering::SeqCst) || *stop_rx.borrow() || !a.hooks.policy().ready(a) {
        return None;
    }
    // A removed room member can be stopped by brief while its turn is still queued.
    let room = match rooms::brief(a, &c, id) {
        Ok(room) => room,
        Err(error) => {
            // Never run the generic prompt if its room context is unavailable.
            refuse_turn(a, c, id, UNREADABLE_TURN, &error);
            return None;
        }
    };
    if bot_workbench::ready_bot(&c, id).ok().flatten().as_deref() != Some(bot) {
        return None;
    }
    // Take the starting ceiling. Connector revocations can narrow it during the run.
    let (access, connectors) =
        bot_config::run_settings(&c, bot).unwrap_or((runner::Access::ReadOnly, Some(Vec::new())));
    let (mut access, mut connectors, mut computer_use) = match fleet::scope(
        &c,
        id,
        access,
        bot_config::connector_selection(a, connectors),
        bot_config::computer_use(&c, bot),
    ) {
        Ok(scope) => scope,
        Err(error) => {
            refuse_turn(a, c, id, UNREADABLE_TURN, &error);
            return None;
        }
    };
    // The tools the run is given follow the same cap as the engine.
    access = a.hooks.policy().capped(a, access).min(actor_access);
    let selected = a.hooks.execution().chosen(a, &c, bot);
    let shared = a.hooks.policy().shared(a);
    let (desktop_owner, team_author, desktop_error) =
        match team_desktop.filter(|(computer, _, _)| selected.as_ref() == Some(computer)) {
            Some((_, author, Ok(Some(owner)))) => (Some(owner), author, None),
            Some((_, _, Err(error))) => (None, None, Some(error)),
            _ => (
                selected
                    .as_deref()
                    .filter(|_| shared)
                    .and_then(|computer| a.hooks.execution().turn_owner(a, &c, computer, id)),
                None,
                None,
            ),
        };
    let computer = selected
        .as_ref()
        .filter(|_| !shared || desktop_owner.is_some() || desktop_error.is_some())
        .cloned();
    let isolated_desktop = team_author.is_some()
        || computer.as_deref().is_some_and(|computer| {
            a.hooks
                .execution()
                .desktop_owner_if(a, computer, |_, isolated| isolated)
                .is_some()
        });
    if team_author.is_some() {
        computer_use = false;
    }
    let fallback_to_server = selected.is_some() && computer.is_none();
    let company_models = a.hooks.policy().company_models(a);
    let source = providers::ModelSource::resolve(company_models, shared, computer.is_some());
    let company = source == providers::ModelSource::Company;
    if source == providers::ModelSource::Local && cat::refresh_vendor_fallback(a, &c, bot).is_ok() {
        if let Ok(updated_provider) =
            c.query_row("SELECT provider FROM bots WHERE id=?1", [bot], |r| {
                r.get::<_, String>(0)
            })
        {
            if updated_provider != meta.provider {
                meta.provider = updated_provider;
                let _ = task_context::select_queued_engine(&c, id, &meta.provider);
            }
        }
    }
    let generation = task_context::generation(&c, bot)
        .and_then(|generation| task_context::select_queued_generation(&c, id, generation));
    if let Err(error) = generation {
        refuse_turn(a, c, id, UNREADABLE_TURN, &error);
        return None;
    }
    let execution = shared.then(|| {
        (
            computer.as_deref().unwrap_or(node::SERVER),
            desktop_owner.as_deref(),
        )
    });
    if fallback_to_server
        && a.hooks
            .policy()
            .central_limited_turn(a, &c, id)
            .unwrap_or(true)
    {
        computer_use = false;
        // An employee still has their configured file tier in the server's sandbox.
        if a.hooks
            .policy()
            .central_external_turn(&c, id)
            .unwrap_or(true)
        {
            access = runner::Access::ReadOnly;
        }
    }
    let thread = bot_workbench::thread_of(&c, id).unwrap_or_default();
    let mut choice = bot_workbench::thread_choice(a, &c, bot, &thread);
    if company && computer.is_some() {
        access = access.min(runner::Access::Workspace);
    }
    // An old company choice can have the same ID as a vendor installed on a desktop.
    // Only a choice made for this desktop can start its API vendor.
    if let (true, Some(computer), Some(vendor)) = (
        company_models && source == providers::ModelSource::Computer,
        computer.as_deref(),
        choice.vendor.as_deref(),
    ) {
        match bot_config::vendor_selected_on(&c, bot, computer, vendor) {
            Ok(true) => {}
            Ok(false) => {
                choice.vendor = None;
                choice.model = None;
            }
            Err(error) => {
                refuse_turn(a, c, id, UNREADABLE_TURN, &error);
                return None;
            }
        }
    }
    let mentions = bot_workbench::mentions::for_run(a, &c, id);
    let mention_check = mentions
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|mentions| {
            let Some(mentions) = mentions else {
                return Ok(false);
            };
            mentions.validate_plugins(a, connectors.as_deref())?;
            if company {
                Ok(mentions.picks_model())
            } else {
                mentions.apply_model(&meta.provider, &mut choice)
            }
        });
    // The company catalogue still governs members' personal Bots on their execution nodes.
    let resolved = if company {
        a.hooks
            .policy()
            .resolve_company_model(
                a,
                &c,
                bot,
                Some(&thread),
                mentions
                    .as_ref()
                    .ok()
                    .and_then(|mentions| mentions.as_ref()),
            )
            .map(|(engine, model)| {
                meta.provider = engine;
                choice = model;
            })
    } else {
        if choice.model.is_none() {
            choice.model = default_model(
                &c,
                &meta.provider,
                choice.vendor.as_deref(),
                computer.as_deref().map(|host| (host, isolated_desktop)),
            );
        }
        if computer.is_none() {
            providers::fit_choice(a, &c, &meta.provider, &mut choice);
        }
        Ok(())
    };
    let host_subscription = isolated_desktop
        && !company
        && choice.vendor.is_none()
        && runner::machine_provider(&meta.provider);
    if isolated_desktop && !host_subscription {
        access = access.min(runner::Access::Workspace);
    }
    let bot_access = access;
    let plan_mode = bot_workbench::turn_plan_mode(&c, id);
    let compact_mode = bot_workbench::turn_compact_mode(&c, id);
    if plan_mode || compact_mode {
        access = runner::Access::ReadOnly;
        computer_use = false;
    }
    if compact_mode {
        connectors = Some(Vec::new());
    }
    // Worker registration keeps the Bot busy. Only a worker holding the project
    // lock may consume the editable prompt and start the turn.
    // `claude` and `codex` machine-scoped launches pass `--no-session-persistence` / `--ephemeral`,
    // whereas `antigravity` natively persists its conversation brain under Seatbelt and supports
    // `--conversation` resume for the owner's personal Bots (`team_author.is_none()`).
    let ephemeral_host_cli = host_subscription && meta.provider != "antigravity";
    let saved = (|| -> rusqlite::Result<_> {
        let tx = c.unchecked_transaction()?;
        let plan = if resolved.is_err() {
            bot_workbench::RunPlan::default()
        } else if ephemeral_host_cli || team_author.is_some() {
            bot_workbench::plan_without_cli_session(&tx, bot, id)?
        } else {
            let plan = bot_workbench::plan_start(
                &tx,
                bot,
                id,
                company.then_some(meta.provider.as_str()),
                choice.vendor.as_deref(),
                execution,
            )?;
            if company {
                task_context::select_queued_engine(&tx, id, &meta.provider)?;
            }
            plan
        };
        bot_workbench::freeze_queued_prompt(&tx, id)?;
        let prompt = tx.query_row(
            "SELECT prompt FROM task_execution_prompts WHERE task_id=?1",
            [id],
            |r| r.get::<_, String>(0),
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO task_access(task_id,access,connectors,computer_use) VALUES(?1,?2,?3,?4)",
            params![
                id,
                access.as_str(),
                connectors.as_ref().map(|ids| json!(ids).to_string()),
                computer_use
            ],
        )?;
        tx.execute(
            "UPDATE tasks SET status='running',updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?1 AND status='queued'",
            [id],
        )?;
        let mut running = json!({"provider":meta.provider,"access":access.as_str(),"model":choice.model,"effort":choice.effort,"speed":choice.speed,"vendor":choice.vendor});
        if plan_mode {
            running["mode"] = "plan".into();
        }
        if ephemeral_host_cli || team_author.is_some() {
            running["ephemeral_cli"] = true.into();
        }
        // Record the primary too: a personal Bot may move before its owner opens a failed turn.
        running["execution_node"] = computer.as_deref().unwrap_or(node::SERVER).into();
        if let Some(owner) = desktop_owner.as_deref() {
            running["execution_owner"] = owner.into();
        }
        event(&tx, id, "running", running)?;
        tx.commit()?;
        Ok((plan, prompt))
    })();
    let (plan, mut prompt) = match saved {
        Ok(started) => started,
        Err(error) => {
            refuse_turn(a, c, id, UNREADABLE_TURN, &error);
            return None;
        }
    };
    let thread = crate::effective_task_thread(a, &c, id);
    sync_hub::bump_chat_for_thread(a, bot, &thread);
    if let Some(room_id) = rooms::room_of(&c, id) {
        a.sync.bump_chat(&room_id);
    }
    a.sync.bump_bots();
    let in_room = room.is_some();
    if let Some(room) = room {
        prompt = format!("{room}\n\n{prompt}");
    }
    if plan_mode {
        prompt = format!("{}{prompt}", bot_workbench::plan_instruction(&c, id));
    }
    if !compact_mode && cat::is(&c, bot).unwrap_or(false) {
        if let Some(account) = a.hooks.policy().account(a) {
            let _ = cat::paint(&c, &account);
        }
    }
    let asked = prompt;
    let backup = if matches!(mention_check, Ok(false)) && personal_backups(a, computer.is_some()) {
        std::mem::take(&mut meta.backup_order)
    } else {
        Vec::new()
    };
    let managed = bot_config::managed_project(a, &c, bot, &meta.project);
    Some(ClaimedTurn {
        plan,
        asked,
        in_room,
        access,
        bot_access,
        connectors,
        computer_use,
        managed,
        choice,
        blocked: mention_check
            .err()
            .or(desktop_error)
            .or_else(|| fleet::over_cap(&c, bot, shared))
            .or_else(|| {
                (fallback_to_server && !cfg!(unix)).then(|| "这个团队服务没有隔离执行环境。".into())
            })
            .or_else(|| resolved.err()),
        company,
        plan_mode,
        compact_mode,
        keep_awake: settings::keep_awake(&c),
        backup,
        isolated_desktop,
        computer,
        desktop_owner,
        team_author,
        language: settings::language(&c).map_or("zh", |(code, _)| code),
    })
}

pub(crate) struct PreparedTurn {
    pub(crate) claimed: ClaimedTurn,
    pub(crate) disk: Option<memory::NoteDiskData>,
    pub(crate) vendor: Option<runner::Vendor>,
}

pub(crate) async fn prepare_turn_launch(
    a: &App,
    bot: &str,
    provider: &str,
    mut claimed: ClaimedTurn,
) -> Result<PreparedTurn, String> {
    if let Some(error) = claimed.blocked.take() {
        return Err(error);
    }
    if claimed.computer.is_some() {
        // The execution device checks its own platform and CLI, never the coordinator's.
        if !runner::known(provider) {
            return Err(runner::UNAVAILABLE.into());
        }
        if claimed.managed.is_none() {
            return Err("这个 Bot 用的是主服务器上已有的文件夹，只能在主服务器上运行。".into());
        }
    } else {
        runner::check_launch_mode(
            provider,
            claimed.bot_access,
            claimed.choice.vendor.is_some(),
            false,
            claimed.plan_mode || claimed.compact_mode,
        )?;
    }
    if !claimed.company && claimed.computer.is_none() {
        if provider == "gemini" && claimed.choice.model.is_none() {
            return Err(providers::GEMINI_SOURCE_REQUIRED.into());
        }
        providers::validate_choice(a, provider, &claimed.choice).await?;
        // Only live CLI discovery can change the model controls since claim.
        if claimed.choice.vendor.is_none() {
            providers::fit_choice(a, &a.read_db(), provider, &mut claimed.choice);
        }
    }
    let vendor = match (&claimed.computer, &claimed.choice.vendor) {
        (None, Some(id)) => {
            Some(providers::launch_model_vendor(a, id, claimed.choice.model.as_deref()).await?)
        }
        _ => None,
    };
    let (is_cat, disk_paths) = {
        let c = a.read_db();
        let is_cat = cat::is(&c, bot).unwrap_or(false);
        let disk_paths = if claimed.compact_mode {
            None
        } else {
            memory::NoteDiskPaths::from_conn(a, &c, bot).ok()
        };
        (is_cat, disk_paths)
    };
    let app_io = a.clone();
    let bot_io = bot.to_owned();
    let disk = tokio::task::spawn_blocking(move || {
        if is_cat {
            let c = app_io.db();
            let _ = cat::keep(&c, &bot_io);
        }
        Ok::<_, String>(
            disk_paths
                .map(memory::NoteDiskPaths::load)
                .unwrap_or_default(),
        )
    })
    .await
    .map_err(|_| "The turn launch task failed")??;
    Ok(PreparedTurn {
        disk: (!claimed.compact_mode).then_some(disk),
        claimed,
        vendor,
    })
}

#[derive(Default)]
struct TurnCheckpoints {
    private_work: Option<(std::path::PathBuf, std::path::PathBuf)>,
    checkpoint: Option<(std::path::PathBuf, std::path::PathBuf)>,
    since: i64,
    before: Option<checkpoints::Snapshot>,
    watching: Option<checkpoints::Watch>,
    private_before: Option<checkpoints::Snapshot>,
}

/// Whether the engine may change files this turn. `compact_writes`: `runner::compact_can_write`.
fn may_change_files(access: runner::Access, turn: &ClaimedTurn, compact_writes: bool) -> bool {
    runner::effective_access(access, turn.plan_mode) != runner::Access::ReadOnly
        && (!turn.compact_mode || compact_writes)
}

#[allow(clippy::too_many_arguments)]
#[cfg_attr(not(unix), allow(unused_variables))]
async fn start_turn_checkpoints(
    a: &App,
    id: &str,
    bot: &str,
    data: &std::path::Path,
    meta: &WorkerTaskMeta,
    prepared: &ClaimedTurn,
    launch_access: runner::Access,
    compact_writes: bool,
    team_workspace: bool,
    sandbox: Option<&str>,
) -> TurnCheckpoints {
    if !may_change_files(launch_access, prepared, compact_writes) {
        return TurnCheckpoints::default();
    }
    // A team member's editable files belong to this private conversation,
    // outside the shared Bot folder the engine starts from.
    #[cfg(unix)]
    let private_work = (team_workspace
        && sandbox.is_some()
        && (prepared.access != runner::Access::ReadOnly || compact_writes)
        && !meta.background)
        .then(|| {
            let db = a.read_db();
            let thread = bot_workbench::thread_of(&db, id).ok()?;
            if !a.hooks.policy().central_thread_matches(
                &thread,
                crate::hooks::CentralThreadQuery::PrivateDevelopment,
            ) {
                return None;
            }
            let home = a.hooks.execution().task_home_name(&db, bot, id).ok()?;
            let root = a.profile.home.join(home).join(attachments::WORK);
            Some((checkpoints::store(data, &root), root))
        })
        .flatten();
    #[cfg(not(unix))]
    let private_work: Option<(std::path::PathBuf, std::path::PathBuf)> = None;
    // Only a normal local turn can roll back changes in the Bot's folder.
    // Tests can use a system temp directory there instead of a project.
    let checkpoint = (private_work.is_none()
        && !meta.parallel_chat
        && !meta.background
        && prepared.computer.is_none()
        && !cfg!(test)
        && !a.hooks.test().is_some_and(|t| t.skip_checkpoints()))
    .then(|| {
        let root = std::path::PathBuf::from(&meta.project);
        (checkpoints::store(data, &root), root)
    });
    let (since, before, watching) = match &checkpoint {
        Some((store, root)) => {
            let since = a
                .read_db()
                .query_row("SELECT COALESCE(MAX(id),0) FROM events", [], |r| r.get(0))
                .unwrap_or_default();
            let every = std::time::Duration::from_secs(3);
            match checkpoints::watch_after_baseline(id, store.clone(), root.clone(), every).await {
                Some((before, watching)) => (since, Some(before), Some(watching)),
                None => (since, None, None),
            }
        }
        None => (0, None, None),
    };
    let private_before = match &private_work {
        Some((store, root)) => checkpoints::team_baseline(store.clone(), root.clone()).await,
        None => None,
    };
    TurnCheckpoints {
        private_work,
        checkpoint,
        since,
        before,
        watching,
        private_before,
    }
}

#[allow(clippy::too_many_arguments)]
async fn finish_turn_checkpoints(
    a: &App,
    id: &str,
    bot: &str,
    project: &str,
    sandbox: Option<&str>,
    again: &runner::Launch<'_>,
    extra_redact: &[String],
    mut cp: TurnCheckpoints,
    tx: &tokio::sync::mpsc::Sender<(String, Value)>,
) {
    if let Some(watching) = &mut cp.watching {
        watching.stop().await;
    }
    let (target, before, view_only) = match cp.private_work {
        Some(root) => (Some(root), cp.private_before.take(), true),
        None => (cp.checkpoint, cp.before.take(), false),
    };
    if let (Some((store, root)), Some(before)) = (target, before) {
        // The same keys the run's output hides, including primary and backup vendor keys.
        let mut redact: Vec<String> = again
            .redact
            .iter()
            .cloned()
            .chain(again.vendor.map(|vendor| vendor.key.clone()))
            .chain(extra_redact.iter().cloned())
            .collect();
        if let Some(input) = sandbox
            .and_then(|run| a.hooks.execution().run_dir(a, run))
            .map(|dir| dir.join(hooks::TEAM_RUN_IN))
        {
            if let Ok(tokens) = a.hooks.execution().vault_redactions(&input) {
                redact.extend(tokens);
            }
        }
        let changed = if view_only {
            checkpoints::team_report(store, root, before, redact).await
        } else {
            let sweep_store = store.clone();
            let result = tokio::task::spawn_blocking(move || {
                let after = checkpoints::take_without_sweep(&store, &root)?;
                let diff = checkpoints::changes(&store, &root, &before, &after, &redact);
                Some((diff, after))
            })
            .await
            .ok()
            .flatten();
            if let Some((diff, after)) = result {
                checkpoints::sweep_async(sweep_store, after);
                diff
            } else {
                None
            }
        };
        if let Some(mut changed) = changed {
            // Another tab's turn or another Bot in the same folder worked meanwhile.
            if !view_only
                && overlapped(&a.read_db(), &a.workspace_root, bot, project, id, cp.since)
                    .unwrap_or(true)
            {
                changed["view_only"] = true.into();
            }
            let _ = tx.send(("file_changes".into(), changed)).await;
        }
    }
}

impl ClaimedTurn {
    fn backup(&self, a: &App, bot: &str, primary: &str, entry: &str) -> Option<BackupTarget> {
        if !personal_backups(a, self.computer.is_some()) {
            return None;
        }
        let c = a.read_db();
        // A queued ID is a ceiling. Check the current list before reading a vendor.
        let allowed: bool = c
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM bot_backups WHERE bot_id=?1 AND provider=?2)",
            )
            .ok()?
            .query_row(params![bot, entry], |r| r.get(0))
            .ok()?;
        if !allowed {
            return None;
        }
        let target = backup_target(
            a,
            &c,
            primary,
            self.choice.vendor.as_deref(),
            self.computer
                .as_deref()
                .map(|host| (host, self.isolated_desktop)),
            entry,
        )?;
        if self.computer.is_none() {
            runner::check_launch_mode(
                &target.provider,
                self.bot_access,
                target.choice.vendor.is_some(),
                false,
                self.plan_mode || self.compact_mode,
            )
            .ok()?;
            providers::check_company_launch(a, &target.provider, &target.choice).ok()?;
        }
        Some(target)
    }

    pub(crate) fn dispatch<'n>(
        &self,
        id: &str,
        bot: &str,
        node: &'n node::Node,
        launch: &runner::Launch<'_>,
        takeover: bool,
        fresh: &mut Option<bot_workbench::RunPlan>,
    ) -> Result<node::Dispatch<'n>, String> {
        let a = launch.app;
        if self.computer.is_none() {
            providers::check_company_launch(a, launch.provider, launch.choice)?;
        }
        let dispatch = node.dispatch(launch)?;
        #[cfg(unix)]
        if let Some(run) = node.sandbox().filter(|_| !self.compact_mode) {
            if a.hooks
                .execution()
                .stage_vault(
                    a,
                    std::path::Path::new(launch.project),
                    run,
                    false,
                    &launch.vault_keys,
                )
                .map_err(|e| format!("Cannot prepare this workload: {e}"))?
            {
                *fresh = Some(
                    bot_workbench::ephemeral_cli(&a.db(), bot, id)
                        .map_err(|e| format!("Cannot record this workload: {e}"))?,
                );
            }
        }
        // CLI and HTTP checkpoints are separate even with identical provider and vendor IDs. A
        // cut session goes nowhere its cut cannot go with it.
        if fresh.is_none()
            && self.plan.resume_id.is_some()
            && (takeover
                || !dispatch.can_resume(launch, self.plan.api_session)
                || self.plan.fork.is_some() && !cut_runs_here(&dispatch, node))
        {
            *fresh = Some(
                bot_workbench::plan_without_cli_session(&a.db(), bot, id)
                    .map_err(|e| format!("Cannot prepare a handoff: {e}"))?,
            );
        }
        Ok(dispatch)
    }
}

/// Whether a fork of a Claude Code session can run where `dispatch` sends it: only this
/// computer's own CLI, outside a sandbox, is handed the cut (`runner::run_local`).
pub(crate) fn cut_runs_here(dispatch: &node::Dispatch<'_>, node: &node::Node) -> bool {
    matches!(dispatch, node::Dispatch::Local(runner::Route::Cli)) && node.sandbox().is_none()
}

struct TurnLoopOutcome {
    result: Result<(), AttemptError>,
    took_provider: Option<String>,
    allow_compact_fallback: bool,
    engine_ran: bool,
    backup_keys: Vec<String>,
}

/// Picks the next compatible, resolvable backup from `reserve`, skipping any entry whose
/// vendor secret fails to resolve or whose launch-mode/route boundary rejects this turn.
#[allow(clippy::too_many_arguments)]
async fn select_next_backup<'a>(
    a: &App,
    bot: &str,
    primary: &str,
    prepared: &ClaimedTurn,
    node: &node::Node,
    launch: &runner::Launch<'_>,
    result: &Result<(), AttemptError>,
    stop_rx: &watch::Receiver<bool>,
    reserve: &mut std::slice::Iter<'a, String>,
) -> Option<(BackupTarget, &'static str)> {
    let reason = result.as_ref().err()?.code.failover()?;
    while !*stop_rx.borrow() {
        let mut target = reserve.find_map(|entry| prepared.backup(a, bot, primary, entry))?;
        if let Some(vendor) = target.vendor.as_mut() {
            if providers::resolve_vendor(a, vendor).await.is_err() {
                continue;
            }
        }
        if *stop_rx.borrow() || !personal_backups(a, prepared.computer.is_some()) {
            return None;
        }
        let probe = runner::Launch {
            provider: &target.provider,
            choice: &target.choice,
            vendor: target.vendor.as_ref(),
            ..launch.clone()
        };
        if node.dispatch(&probe).is_err() {
            continue;
        }
        return Some((target, reason));
    }
    None
}

#[allow(clippy::too_many_arguments)]
async fn run_turn_engine_loop(
    id: &str,
    bot: &str,
    prepared: &ClaimedTurn,
    mut disk: Option<memory::NoteDiskData>,
    node: &node::Node,
    team_workspace: bool,
    remote_tools: Option<&Value>,
    execute: &tool_proxy::Executor,
    launch: &runner::Launch<'_>,
    stop_rx: &watch::Receiver<bool>,
    tx: &tokio::sync::mpsc::Sender<(String, Value)>,
) -> TurnLoopOutcome {
    let a = launch.app;
    let provider = launch.provider;
    let sandbox = node.sandbox();
    let mut input = None;
    let mut fresh = None;
    let mut progress = None;
    // With a backup in reserve, the output passes through here on its way to be
    // saved, so a takeover knows what was done and its marker lands after all of it.
    // Backups take over in the owner's order for as long as each one fails over too.
    let mut reserve = prepared.backup.iter();
    let mut seen = Vec::new();
    // The backup target that took over last.
    let mut took: Option<BackupTarget> = None;
    let mut backup_keys: Vec<String> = Vec::new();
    let mut result;
    let mut engine_ran = false;
    loop {
        let (engine, selected) = took
            .as_ref()
            .map_or((provider, &prepared.choice), |target| {
                (target.provider.as_str(), &target.choice)
            });
        let active_vendor = took
            .as_ref()
            .map_or(launch.vendor, |target| target.vendor.as_ref());
        let mut now = runner::Launch {
            provider: engine,
            choice: selected,
            vendor: active_vendor,
            ..launch.clone()
        };
        if took.is_some() {
            // The backup's output hides every key used so far, the first vendor's included.
            now.redact.extend(
                launch
                    .vendor
                    .map(|vendor| vendor.key.clone())
                    .into_iter()
                    .chain(backup_keys.iter().cloned())
                    .filter(|key| !key.is_empty()),
            );
        }
        let dispatch = match prepared.dispatch(id, bot, node, &now, took.is_some(), &mut fresh) {
            Ok(dispatch) => dispatch,
            Err(error) => {
                result = Err(error.into());
                break;
            }
        };
        // No speculative prompt, including for an attempt denied at preflight. A takeover
        // always starts fresh and reuses this turn's feedback even if the first CLI resumed.
        let plan = fresh.as_ref().unwrap_or(&prepared.plan);
        // A fork may hold less than the session it came from: tell it the notes again.
        let input = input.get_or_insert_with(|| {
            TurnInput::capture(
                a,
                &a.db(),
                bot,
                id,
                disk.take(),
                plan.resume_id.is_some() && plan.fork.is_none(),
            )
        });
        if plan.resume_id.is_none() && input.resume_disk.is_some() {
            input.read_notes(a, &a.db(), bot, id, false);
        } else if plan.resume_id.is_some() {
            input.refresh_notes_if_untracked_cli(a, &a.db(), bot, id, engine, plan.api_session);
        }
        let earlier = rooms::earlier(a, &a.read_db(), id, plan);
        if !prepared.compact_mode {
            input.tell_runtime(
                a,
                &a.db(),
                bot,
                id,
                engine,
                plan.api_session,
                prepared.in_room,
            );
        }
        let mut body = input.render(&prepared.asked, earlier.as_deref());
        if let Some(done) = progress.as_deref() {
            body.push_str("\n\n");
            body.push_str(done);
        }
        if !prepared.compact_mode && !a.hooks.policy().shared(a) && !now.vault_keys.is_empty() {
            let names = now
                .vault_keys
                .keys()
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            body = format!(
                "此任务在 GENMUBOT_VAULT_DIR 目录下挂载了当前 Bot 的只读保险箱凭据文件：{names}（单值密钥为原值，邮箱、数据库等结构化凭据为 JSON）。按名称把文件交给需要认证的命令使用，不要把密码或密钥打印到对话或复制到工作目录。\n\n{body}"
            );
        }
        now.prompt = &body;
        now.resume_id = plan.resume_id.as_deref();
        let (prompt, mut directory, told_directory);
        if !prepared.compact_mode {
            if runner::project_tools_unavailable(now.provider, now.managed_project.is_some()) {
                prompt = format!(
                    "（本次会话在用户已有的目录中运行，无法使用 Genmubot 工具。如果接入第三方 API 或 MCP 需要密钥，告诉用户本次不会弹出 Genmubot 安全输入框。不要让用户把密钥发在聊天里或去终端填写，也不要替用户改项目或全局凭据配置。普通 API 密钥可以在由 Genmubot 创建工作目录的 Bot 中用安全输入框填写；如果服务有 HTTPS MCP 地址，可以到「连接器」→「添加 MCP」配置，并用支持 Genmubot 工具的 Bot 调用。）\n\n{}",
                    now.prompt
                );
                now.prompt = &prompt;
            } else if !cat::is(&a.read_db(), bot).unwrap_or(false) {
                directory = bot_tools::connector_prompt(a, bot, id, prepared.connectors.clone());
                if team_workspace {
                    directory = format!("{}\n\n{directory}", hooks::SERVER_WORKSPACE_REQUIRED);
                }
                now.connector_directory = Some(&directory);
            }
            // Known limit: a run that then loses its tools (`runner_notice`) still counts it as told.
            told_directory = input.connector_directory(
                &a.db(),
                bot,
                id,
                engine,
                plan.api_session,
                now.connector_directory,
            );
            now.connector_directory = told_directory.as_deref();
        }
        if *stop_rx.borrow() {
            result = Err(runner::STOPPED.into());
            break;
        }
        engine_ran = true;
        let fork = plan
            .fork
            .as_ref()
            .map(|(at, new)| (at.as_str(), new.as_str()));
        let run = |sink| {
            dispatch.run(
                id,
                bot,
                now,
                remote_tools,
                plan.api_session,
                fork,
                prepared.language,
                execute,
                stop_rx.clone(),
                sink,
            )
        };
        let mut held = Held::new(fork.is_some());
        let raw = if reserve.len() == 0 && fork.is_none() {
            run(tx.clone()).await
        } else {
            if took.is_some() {
                seen.push(json!({"type": "fallback"}));
            }
            // Keep output and takeover in one cancellation scope. Drain the bounded tap
            // before recording a switch, even when the provider has already returned.
            let (tap, mut stream) = tokio::sync::mpsc::channel::<(String, Value)>(128);
            let forward = async {
                while let Some(line) = stream.recv().await {
                    if !pass_on(held.pass(line), &mut seen, tx).await {
                        break;
                    }
                }
            };
            tokio::join!(run(tap), forward).0
        };
        // What the engine found of the owner's key shows in settings.
        // Company keys are the entry's to check; local key-optional vendors never mark KEY_REJECTED.
        if let Some(active) = active_vendor
            .filter(|vendor| !vendor.company && !providers::is_local_vendor(&vendor.id))
        {
            providers::key_outcome(a, &active.id, active.version, &raw);
        }
        result = raw.map_err(AttemptError::from);
        if held.retry(&result, *stop_rx.borrow()) {
            // Refused before the model answered: the same turn goes on as a handoff.
            match bot_workbench::plan_without_cli_session(&a.db(), bot, id) {
                Ok(plan) => fresh = Some(plan),
                Err(error) => {
                    result = Err(format!("Cannot prepare a handoff: {error}").into());
                    break;
                }
            }
            continue;
        }
        pass_on(held.rest(), &mut seen, tx).await;
        let Some((target, reason)) = select_next_backup(
            a,
            bot,
            provider,
            prepared,
            node,
            launch,
            &result,
            stop_rx,
            &mut reserve,
        )
        .await
        else {
            break;
        };
        progress = match done_so_far_for(&seen, reason) {
            Ok(done) => done,
            Err(error) => {
                result = Err(error.into());
                break;
            }
        };
        if *stop_rx.borrow() || !personal_backups(a, prepared.computer.is_some()) {
            break;
        }
        let moved = task_context::hand_to(&a.db(), id, &target.provider).is_ok();
        let remote_name = if took.is_none() && active_vendor.is_none() {
            selected
                .vendor
                .as_deref()
                .and_then(|id| providers::vendor_name(&a.read_db(), id))
        } else {
            None
        };
        if !moved
            || tx
                .send((
                    "fallback".into(),
                    fallback_event(
                        engine,
                        active_vendor
                            .map(|v| v.name.as_str())
                            .or(remote_name.as_deref()),
                        &target.provider,
                        target.name(),
                        &target.choice,
                        reason,
                    ),
                ))
                .await
                .is_err()
        {
            break;
        }
        if sandbox.is_some() {
            let _ = tx.send((runner::LINES_RESET.into(), Value::Null)).await;
        }
        if let Some(key) = target
            .vendor
            .as_ref()
            .map(|vendor| &vendor.key)
            .filter(|key| !key.is_empty())
        {
            if !backup_keys.iter().any(|existing| existing == key) {
                backup_keys.push(key.clone());
            }
        }
        took = Some(target);
    }
    TurnLoopOutcome {
        result,
        took_provider: took.map(|target| target.provider),
        allow_compact_fallback: engine_ran && !*stop_rx.borrow(),
        engine_ran,
        backup_keys,
    }
}

/// The server's own lines are Chinese and name the cause; anything else says what it stopped.
fn lease_error(error: String) -> String {
    if error
        .chars()
        .any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
    {
        return error;
    }
    format!("Could not create the bot's tool connection: {error}")
}

#[allow(clippy::too_many_arguments)]
async fn execute_prepared_turn(
    a: &App,
    id: &str,
    bot: &str,
    meta: &mut WorkerTaskMeta,
    prepared: Result<PreparedTurn, String>,
    stop_rx: &watch::Receiver<bool>,
    tx: tokio::sync::mpsc::Sender<(String, Value)>,
) -> (Result<(), AttemptError>, Option<Option<hooks::Slot>>, bool) {
    if *stop_rx.borrow() {
        drop(tx);
        return (Err(runner::STOPPED.into()), None, false);
    }
    let PreparedTurn {
        claimed: mut prepared,
        disk,
        vendor,
    } = match prepared {
        Ok(ready) => ready,
        Err(reason) => {
            drop(tx);
            return (Err(reason.into()), None, false);
        }
    };
    let (mut tools, execute) = turn_tools(
        a,
        bot,
        id,
        prepared.access,
        prepared.connectors.clone(),
        prepared.computer_use,
        prepared.computer.is_none(),
    )
    .await;
    let team_workspace = prepared.team_author.is_some();
    if team_workspace
        && prepared.access != runner::Access::ReadOnly
        && !cat::is(&a.read_db(), bot).unwrap_or(false)
    {
        tools
            .as_array_mut()
            .unwrap()
            .extend(bot_tools::deployment::definition(a, bot));
    }
    // In a team the turn runs in its own sandbox, its tools beside it.
    let node = node::Node::of(
        a,
        prepared.computer.as_deref(),
        prepared.desktop_owner.take(),
        prepared.team_author.take(),
    );
    let sandbox = node.sandbox();
    let slot_author = a
        .hooks
        .policy()
        .shared(a)
        .then(|| a.hooks.policy().author_of(&a.read_db(), id).ok().flatten())
        .flatten();
    // Waits its turn for a slot on that node, as long as it is not stopped meanwhile.
    let slot = node
        .slot_for(a, tx.clone(), stop_rx.clone(), slot_author.as_deref())
        .await;
    let live_cap = slot
        .as_ref()
        .and_then(|_| fleet::over_cap(&a.read_db(), bot, a.hooks.policy().shared(a)));
    if let Some(reason) = live_cap {
        drop(tx);
        return (Err(reason.into()), slot, false);
    }
    let mut remote_tools = None;
    let lease = match (sandbox, slot.is_some()) {
        (_, false) => Err(runner::STOPPED.to_owned()),
        // An individual's edited rule does not push a new ceiling to this workbench.
        (_, true) if !actor_file_access(a, bot, id).is_ok_and(|live| live >= prepared.access) => {
            Err("等待期间文件权限变了，请重新发送。".to_owned())
        }
        // Only the machine starting the CLI needs a listener and a lease file.
        // The desktop forwards its tool calls to this turn's executor.
        _ if prepared.computer.is_some() => {
            remote_tools = Some(tools);
            Ok(None)
        }
        #[cfg(unix)]
        (Some(run), _) => sandbox_lease(a, Some(id), run, None, tools, execute.clone())
            .await
            .map(Some),
        _ => {
            // A local warm Codex turn still needs the tool schema.
            remote_tools = (!a.hooks.policy().in_team(a)).then(|| tools.clone());
            tool_proxy::ToolLease::start(tools, execute.clone(), Some(lease_file(a)))
                .await
                .map(Some)
        }
    };
    let lease = match lease {
        Ok(lease) => lease,
        Err(e) => {
            drop(tx);
            #[cfg(unix)]
            if let Some(run) = sandbox {
                end_sandbox(a, Some(id), run).await;
            }
            return (Err(lease_error(e).into()), slot, false);
        }
    };
    if let Some(lease) = &lease {
        lease.revoke_on_stop(stop_rx.clone());
    }
    // Both file reads belong to this launch. Hand off once and keep the redactions local.
    let source = (!prepared.in_room && !prepared.compact_mode)
        .then(|| (a.clone(), bot.to_owned(), id.to_owned()));
    let project = meta.project.clone();
    let (vault_keys, kept) = match tokio::task::spawn_blocking(move || {
        let keys = source
            .map(|(app, bot, task)| vault::bot_keys(&app, &bot, &task))
            .transpose()?
            .unwrap_or_default();
        Ok((keys, upgrade::kept_values(&project)))
    })
    .await
    .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "保险箱暂不可用".into()))
    {
        Ok(Ok(inputs)) => inputs,
        Ok(Err(error)) | Err(error) => {
            drop(tx);
            drop(lease);
            #[cfg(unix)]
            if let Some(run) = sandbox {
                end_sandbox(a, Some(id), run).await;
            }
            return (Err(error.1.into()), slot, false);
        }
    };
    let data = a.data_dir();
    let origins = a.origins();
    let launch = runner::Launch {
        app: a,
        bot_id: Some(bot),
        provider: &meta.provider,
        project: &meta.project,
        prompt: &prepared.asked,
        connector_directory: (!prepared.compact_mode && team_workspace)
            .then_some(hooks::SERVER_WORKSPACE_REQUIRED),
        resume_id: prepared.plan.resume_id.as_deref(),
        access: if prepared.computer.is_none() {
            prepared.bot_access
        } else {
            prepared.access
        },
        choice: &prepared.choice,
        vendor: vendor.as_ref(),
        lease: lease.as_ref().and_then(|l| l.file()),
        permission_prompt: lease.as_ref().is_some_and(|l| l.has_permission_prompt()),
        redact: kept
            .into_iter()
            .chain(a.hooks.execution().vault_tokens(&vault_keys))
            .chain(lease.as_ref().map(|l| l.config().token.clone()))
            .collect(),
        vault_keys,
        managed_project: prepared.managed.as_deref(),
        review: false,
        plan_mode: prepared.plan_mode,
        compact_mode: prepared.compact_mode,
        keep_awake: prepared.keep_awake,
        workspaces: &a.workspace_root,
        data: &data,
        origins: &origins,
        profile: &a.profile,
        run: sandbox,
        scoped_desktop_profile: None,
        team_desktop: false,
    };
    if *stop_rx.borrow() {
        drop(tx);
        drop(lease);
        #[cfg(unix)]
        if let Some(run) = sandbox {
            end_sandbox(a, Some(id), run).await;
        }
        return (Err(runner::STOPPED.into()), slot, false);
    }
    let checkpoints = start_turn_checkpoints(
        a,
        id,
        bot,
        &data,
        meta,
        &prepared,
        launch.access,
        runner::compact_can_write(&launch, &prepared.backup),
        team_workspace,
        sandbox,
    )
    .await;
    if !prepared.compact_mode {
        if let Some(d) = disk.as_ref() {
            let c = a.db();
            let _ = memory::store_turn_baseline_for_turn(a, &c, bot, id, d);
        } else {
            let _ = memory::capture_turn_baseline_async(a, bot, id).await;
        }
    }
    let outcome = run_turn_engine_loop(
        id,
        bot,
        &prepared,
        disk,
        &node,
        team_workspace,
        remote_tools.as_ref(),
        &execute,
        &launch,
        stop_rx,
        &tx,
    )
    .await;
    if outcome.engine_ran {
        finish_turn_checkpoints(
            a,
            id,
            bot,
            &meta.project,
            sandbox,
            &launch,
            &outcome.backup_keys,
            checkpoints,
            &tx,
        )
        .await;
    } else {
        drop(checkpoints);
    }
    drop(tx);
    if let Some(to) = outcome.took_provider {
        meta.provider = to;
    }
    drop(lease);
    #[cfg(unix)]
    if let Some(run) = sandbox {
        end_sandbox(a, Some(id), run).await;
    }
    (outcome.result, slot, outcome.allow_compact_fallback)
}

pub async fn worker(a: &App, id: &str, bot: &str, mut stop_rx: watch::Receiver<bool>) {
    tokio::select! {
        () = service::wait_terminal_path() => {},
        _ = stop_rx.changed() => return,
    }
    tokio::select! {
        () = a.hooks.execution().wait_for_move(a, bot) => {},
        _ = stop_rx.changed() => return,
    }
    let mut meta = match load_worker_task_meta(a, id, bot) {
        Ok(meta) => meta,
        Err(error) => {
            refuse_turn(a, a.db(), id, UNREADABLE_TURN, &error);
            return;
        }
    };
    let Some(project_guard) = acquire_project_lock(a, &meta, &mut stop_rx).await else {
        return;
    };
    let mut _project = Some(project_guard);
    if *stop_rx.borrow() || !a.hooks.policy().ready(a) {
        return;
    }
    if meta.provider == "gemini" {
        tokio::select! {
            result = providers::prepare_gemini(a, bot, id) => if let Err(error) = result {
                refuse_turn(a, a.db(), id, UNREADABLE_TURN, &error);
                return;
            },
            _ = stop_rx.changed() => return,
        }
    }
    let Some(claimed) = claim_and_plan_turn(a, id, bot, &mut meta, &stop_rx) else {
        return;
    };
    let prepared = if !upgrade_antigravity_lock(a, &meta, &mut _project, &mut stop_rx).await
        || *stop_rx.borrow()
    {
        Err(runner::STOPPED.to_owned())
    } else {
        tokio::select! {
            prepared = prepare_turn_launch(a, bot, &meta.provider, claimed) => prepared,
            _ = stop_rx.changed() => Err(runner::STOPPED.to_owned()),
        }
    };
    let (tx, writer) = spawn_writer(a, id);
    let (result, slot, allow_compact_fallback) =
        execute_prepared_turn(a, id, bot, &mut meta, prepared, &stop_rx, tx).await;
    // Release the slot only after the output writer has saved the final usage for the next turn.
    settle_attempt(
        a,
        id,
        bot,
        &meta.provider,
        result,
        allow_compact_fallback,
        writer,
    )
    .await;
    drop(slot);
}
/// What a turn's end settles: its output saved, its memory, its status.
pub async fn settle_turn(
    a: &App,
    id: &str,
    bot: &str,
    provider: &str,
    result: Result<(), String>,
    allow_compact_fallback: bool,
    writer: tokio::task::JoinHandle<rusqlite::Result<()>>,
) {
    settle_attempt(
        a,
        id,
        bot,
        provider,
        result.map_err(Into::into),
        allow_compact_fallback,
        writer,
    )
    .await
}

async fn settle_attempt(
    a: &App,
    id: &str,
    bot: &str,
    provider: &str,
    mut result: Result<(), AttemptError>,
    mut allow_compact_fallback: bool,
    mut writer: tokio::task::JoinHandle<rusqlite::Result<()>>,
) {
    match tokio::time::timeout(std::time::Duration::from_secs(5), &mut writer).await {
        Ok(Ok(Ok(()))) => {}
        Ok(Ok(Err(error))) => {
            eprintln!("Task output persistence failed: {error}");
            a.warm_pool.evict_bot(bot);
            result = Err("任务输出未能完整保存，本次任务失败。请检查磁盘空间和权限。".into());
            allow_compact_fallback = false;
        }
        _ => {
            writer.abort();
            a.warm_pool.evict_bot(bot);
            result = Err("任务输出保存超时，请重试。".into());
            allow_compact_fallback = false;
        }
    }
    let thread = bot_workbench::thread_of(&a.read_db(), id).unwrap_or_default();
    let receipt = memory::scan_turn_receipt(a, bot, &thread, id)
        .await
        .unwrap_or_default();
    let mut c = a.db();
    let reported =
        match finish_task_with_fallback(a, &c, id, result, allow_compact_fallback, receipt) {
            Ok(Some((_, recipient))) => recipient,
            // Only the call that completed the task can advance the room's queue.
            Ok(None) => return,
            Err(error) => {
                drop(c);
                pause_for_storage_failure(a, &error);
                return;
            }
        };
    if a.hooks.telemetry().enabled(a) {
        record_turn_telemetry(a, &c, id, provider);
    }
    let next = rooms::pass(a, &mut c, id);
    a.read_db.checkpoint_after_turn(&c);
    drop(c);
    for member in next {
        bot_workbench::drain(a, &member);
    }
    if let Some(bot) = reported {
        bot_workbench::drain(a, &bot);
    }
    tokio::spawn(bot_workbench::titles::after_turn(
        a.clone(),
        bot.to_owned(),
        id.to_owned(),
    ));
}

fn record_turn_telemetry(a: &App, c: &Connection, id: &str, provider: &str) {
    let row: Option<(String, f64, f64, String, Option<String>, String)> = c
        .query_row(
            "SELECT t.status,
                    COALESCE(julianday(t.created_at) * 86400000.0, 0.0),
                    COALESCE(julianday(t.updated_at) * 86400000.0, 0.0),
                    COALESCE((SELECT m.origin FROM bot_messages m WHERE m.task_id=t.id LIMIT 1), ''),
                    bm.vendor,
                    COALESCE(bm.model, '')
             FROM tasks t
             JOIN bots b ON b.id = t.bot_id
             LEFT JOIN bot_metadata bm ON bm.bot_id = b.id
             WHERE t.id = ?1",
            [id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
        .optional()
        .ok()
        .flatten();
    let Some((task_status, started_ms, finished_ms, origin, vendor, raw_model)) = row else {
        return;
    };
    if origin == "routine" || origin == "quiet" {
        let silent = task_status == "completed"
            && bot_workbench::last_reply(c, id, provider)
                .ok()
                .flatten()
                .is_some_and(|reply| reply.trim() == routines::SILENT);
        a.hooks.telemetry().track(
            a,
            "routine.executed",
            json!({
                "mode": if origin == "quiet" { "silent_check" } else { "always_report" },
                "has_new_activity": task_status == "completed" && !silent,
                "status": if task_status == "completed" { "ok" } else { "error" },
            }),
        );
        return;
    }
    if !matches!(origin.as_str(), "" | "user" | "room") {
        return;
    }

    let duration_ms = (finished_ms - started_ms).max(0.0).round() as i64;
    let mut first_output_ms: Option<f64> = None;
    let mut input_tokens: i64 = 0;
    let mut output_tokens: i64 = 0;
    let mut tool_calls: i64 = 0;
    let mut has_card = false;
    let mut api_bridge = vendor.as_deref().is_some_and(|v| !v.is_empty());
    let mut failure = TurnFailure::Other;
    let mut seen_tool_ids = std::collections::HashSet::new();

    if let Ok(mut stmt) = c.prepare(
        "SELECT kind, data, COALESCE(julianday(created_at) * 86400000.0, 0.0)
         FROM events WHERE task_id = ?1 ORDER BY id",
    ) {
        if let Ok(mut rows) = stmt.query([id]) {
            while let Ok(Some(row)) = rows.next() {
                let kind: String = row.get(0).unwrap_or_default();
                let raw: String = row.get(1).unwrap_or_default();
                let at_ms: f64 = row.get(2).unwrap_or(0.0);
                if kind == "failed" {
                    if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                        failure = TurnFailure::saved(&v);
                    }
                    continue;
                }
                if kind != "output" {
                    continue;
                }
                let Ok(v) = serde_json::from_str::<Value>(&raw) else {
                    continue;
                };
                api_bridge |= v["api_bridge"] == true || v["usage"]["api_bridge"] == true;
                if first_output_ms.is_none()
                    && matches!(
                        v["type"].as_str(),
                        Some("stream_event" | "assistant" | "item.completed" | "message")
                    )
                {
                    first_output_ms = Some(at_ms);
                }
                if v["type"] == "tool_use" {
                    match v["id"].as_str().filter(|s| !s.is_empty()) {
                        Some(tid) => {
                            if seen_tool_ids.insert(tid.to_owned()) {
                                tool_calls += 1;
                            }
                        }
                        None => tool_calls += 1,
                    }
                } else if matches!(v["type"].as_str(), Some("item.started" | "item.completed"))
                    && matches!(
                        v["item"]["type"].as_str(),
                        Some("command_execution" | "mcp_tool_call" | "file_change" | "web_search")
                    )
                {
                    match v["item"]["id"].as_str().filter(|s| !s.is_empty()) {
                        Some(iid) => {
                            if seen_tool_ids.insert(iid.to_owned()) {
                                tool_calls += 1;
                            }
                        }
                        None if v["type"] == "item.started" => tool_calls += 1,
                        None => {}
                    }
                }
                if let Some(content) = v["message"]["content"].as_array() {
                    for block in content {
                        if block["type"] == "tool_use" {
                            match block["id"].as_str().filter(|s| !s.is_empty()) {
                                Some(bid) => {
                                    if seen_tool_ids.insert(bid.to_owned()) {
                                        tool_calls += 1;
                                    }
                                }
                                None => tool_calls += 1,
                            }
                            if let Some(name) = block["name"].as_str() {
                                if name.contains("reply_card")
                                    || name.contains("island")
                                    || name.contains("widget")
                                {
                                    has_card = true;
                                }
                            }
                        }
                    }
                }
                if raw.contains("```genmubot-card") || raw.contains("reply_card") {
                    has_card = true;
                }
                let usage = if v["usage"].is_object() {
                    &v["usage"]
                } else if v["message"]["usage"].is_object() {
                    &v["message"]["usage"]
                } else {
                    &Value::Null
                };
                if usage.is_object() {
                    let inp = usage["input_tokens"]
                        .as_i64()
                        .or_else(|| usage["prompt_tokens"].as_i64())
                        .unwrap_or(0)
                        + usage["cached_input_tokens"].as_i64().unwrap_or(0)
                        + usage["cache_read_input_tokens"].as_i64().unwrap_or(0)
                        + usage["cache_creation_input_tokens"].as_i64().unwrap_or(0);
                    let out = usage["output_tokens"]
                        .as_i64()
                        .or_else(|| usage["completion_tokens"].as_i64())
                        .unwrap_or(0);
                    if inp > 0 {
                        input_tokens = input_tokens.max(inp);
                    }
                    if out > 0 {
                        output_tokens = output_tokens.max(out);
                    }
                }
            }
        }
    }

    let ttft_ms = first_output_ms
        .map(|first| (first - started_ms).max(0.0).round() as i64)
        .unwrap_or(duration_ms);
    let status_label = match task_status.as_str() {
        "completed" => "ok",
        "stopped" => "stopped",
        _ => "error",
    };
    let (api_vendor, safe_model) =
        crate::hooks::telemetry_model_labels(vendor.as_deref(), &raw_model);
    let (provider_kind, provider_id) = if api_bridge {
        ("api", api_vendor)
    } else if provider == "opencode" {
        ("free", "opencode")
    } else if provider == "claude" {
        ("cli", "claude_code")
    } else {
        ("cli", provider)
    };
    let completed_turns: i64 = if status_label == "ok" {
        c.query_row(
            "SELECT COUNT(*) FROM (
                 SELECT 1 FROM tasks t
                 LEFT JOIN bot_messages m ON m.task_id = t.id
                 WHERE t.status = 'completed'
                   AND COALESCE(m.origin, '') IN ('', 'user', 'room')
                 LIMIT 2
             )",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0)
    } else {
        0
    };
    let is_first_turn = status_label == "ok" && completed_turns == 1;

    a.hooks.telemetry().track(
        a,
        "chat.turn_completed",
        json!({
            "status": status_label,
            "provider_kind": provider_kind,
            "provider_id": provider_id,
            "model": safe_model,
            "ttft_ms": ttft_ms,
            "duration_ms": duration_ms,
            "input_tokens": input_tokens,
            "output_tokens": output_tokens,
            "tool_calls": tool_calls,
            "has_card": has_card,
            "is_first_turn": is_first_turn,
        }),
    );

    if status_label == "ok" {
        a.hooks
            .telemetry()
            .update_user(a, "user_add", json!({"total_chat_turns": 1}));
        a.hooks.telemetry().update_user(
            a,
            "user_uniq_append",
            json!({"connected_providers": [provider_id]}),
        );
        if is_first_turn {
            let first_kind = if provider_kind == "free" {
                "free_opencode"
            } else {
                provider_kind
            };
            a.hooks.telemetry().update_user(
                a,
                "user_set_once",
                json!({"first_provider_kind": first_kind}),
            );
        }
    } else if status_label == "error" {
        a.hooks.telemetry().track(
            a,
            "error.user_blocked",
            json!({
                "category": failure.category(),
                "provider_id": provider_id,
                "recoverable_shown": true,
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_refusal_is_not_an_expired_cli_session() {
        assert_eq!(
            TurnFailure::classify(runner::KEY_REFUSED).category(),
            "api_key_refused"
        );
        assert_eq!(
            TurnFailure::classify(runner::NOT_SIGNED_IN).category(),
            "cli_auth_expired"
        );
        assert_eq!(failover_reason(runner::KEY_REFUSED), None);
        assert_eq!(
            TurnFailure::classify("「Studio」不在线，这段运行没有开始。"),
            TurnFailure::NodeOffline
        );
        assert_ne!(
            TurnFailure::classify("API Error: 404 no endpoint"),
            TurnFailure::ModelUnavailable
        );
        assert_eq!(
            TurnFailure::classify("HTTP 403: this API key has no permission to use that model"),
            TurnFailure::ModelUnavailable
        );
        assert_eq!(
            TurnFailure::classify("HTTP 403 Not logged in"),
            TurnFailure::ModelUnavailable
        );
        assert_ne!(
            TurnFailure::classify("workspace file: ENOENT"),
            TurnFailure::CliMissing
        );
        for err in [runner::NOT_SIGNED_IN, runner::KEY_REFUSED] {
            assert!(!Held::new(true).retry(&Err(err.into()), false));
        }
    }

    #[test]
    fn terminal_events_keep_codes_and_never_mark_success_or_a_stop_as_failure() {
        let (app, _dir) = crate::tests::with_bot();
        let c = app.db();
        for (id, result, code) in [
            (
                "1",
                Err(runner::KEY_REFUSED.to_owned()),
                json!("api_key_refused"),
            ),
            (
                "2",
                Err(runner::NOT_SIGNED_IN.to_owned()),
                json!("cli_auth_expired"),
            ),
            ("3", Err(runner::STOPPED.to_owned()), Value::Null),
            ("4", Ok(()), Value::Null),
        ] {
            c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES(?1,'b','test','running',?1)", [id]).unwrap();
            finish_task(&app, &c, id, result).unwrap();
            let raw: String = c
                .query_row(
                    "SELECT data FROM events WHERE task_id=?1 ORDER BY id DESC LIMIT 1",
                    [id],
                    |r| r.get(0),
                )
                .unwrap();
            let data: Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(data["failure_code"], code, "{data}");
            assert!(data["message"].is_string());
        }
    }

    fn fixture_bot_with_notes() -> (App, tempfile::TempDir) {
        let (a, dir) = crate::tests::with_bot();
        a.db()
            .execute(
                "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES('b',?1)",
                [dir.path().to_str().unwrap()],
            )
            .unwrap();
        std::fs::write(dir.path().join("MEMORY.md"), "Remembered baseline fact.").unwrap();
        (a, dir)
    }

    #[tokio::test]
    async fn start_turn_checkpoints_skips_read_only_plan_mode_and_compact_mode() {
        let (a, dir) = fixture_bot_with_notes();
        let meta = WorkerTaskMeta {
            provider: "codex".into(),
            project: dir.path().to_str().unwrap().into(),
            parallel_chat: false,
            personal_parallel: false,
            background: false,
            backup_order: Vec::new(),
        };
        let make_claimed =
            |access: runner::Access, plan_mode: bool, compact_mode: bool| ClaimedTurn {
                plan: bot_workbench::RunPlan::default(),
                asked: "check".into(),
                in_room: false,
                access,
                bot_access: access,
                connectors: None,
                computer_use: false,
                managed: Some(dir.path().to_path_buf()),
                choice: bot_config::ModelChoice::default(),
                blocked: None,
                company: false,
                plan_mode,
                compact_mode,
                keep_awake: false,
                backup: Vec::new(),
                isolated_desktop: false,
                computer: None,
                desktop_owner: None,
                team_author: None,
                language: "en",
            };

        for (launch_access, plan_mode, compact_mode) in [
            (runner::Access::ReadOnly, false, false),
            (runner::Access::Workspace, true, false),
            (runner::Access::Full, true, false),
            (runner::Access::Full, false, true),
        ] {
            let claimed = make_claimed(launch_access, plan_mode, compact_mode);
            // Only a compaction its CLI cannot keep to reading is scanned like a turn that writes.
            assert_eq!(
                may_change_files(launch_access, &claimed, true),
                compact_mode
            );
            let cp = start_turn_checkpoints(
                &a,
                "t-skip",
                "b",
                &a.data_dir(),
                &meta,
                &claimed,
                launch_access,
                false,
                false,
                None,
            )
            .await;
            assert!(cp.checkpoint.is_none());
            assert!(cp.private_work.is_none());
            assert!(cp.before.is_none());
            assert!(cp.watching.is_none());
            assert!(cp.private_before.is_none());
        }
    }

    #[test]
    fn connector_directory_deduplicates_on_tracked_sessions_and_rides_every_turn_on_untracked_clis()
    {
        let (a, _dir) = fixture_bot_with_notes();
        for (engine, api_session, untracked_cli) in [
            ("claude", false, false),
            ("codex", false, false),
            ("claude", true, false),
            ("codex", true, false),
            ("opencode", true, false),
            ("gemini", false, false),
            ("cursor", false, true),
            ("antigravity", false, true),
            ("opencode", false, true),
        ] {
            let thread = format!("tab-{engine}-{api_session}");
            let c = a.db();
            c.execute(
                "INSERT INTO bot_threads(id,bot_id) VALUES(?1,'b')",
                [&thread],
            )
            .unwrap();
            let run_turn = |turn_idx: usize, resumed: bool, dir_text: &str| {
                let tid = format!("{thread}-t{turn_idx}");
                c.execute(
                    "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
                     VALUES(?1,'b','hi','completed',?1)",
                    [&tid],
                )
                .unwrap();
                c.execute(
                    "INSERT INTO thread_tasks(task_id,thread_id) VALUES(?1,?2)",
                    params![tid, thread],
                )
                .unwrap();
                let disk = memory::NoteDiskPaths::from_conn(&a, &c, "b")
                    .unwrap()
                    .load();
                let mut input = TurnInput::capture(&a, &c, "b", &tid, Some(disk), resumed);
                if resumed {
                    input.refresh_notes_if_untracked_cli(&a, &c, "b", &tid, engine, api_session);
                }
                input
                    .connector_directory(&c, "b", &tid, engine, api_session, Some(dir_text))
                    .is_some()
            };

            // Session start always sends the connector directory.
            assert!(
                run_turn(1, false, "connectors: [github]"),
                "{engine} {api_session}"
            );
            // Tracked engines deduplicate unchanged connectors; untracked CLIs receive them each turn.
            assert_eq!(
                run_turn(2, true, "connectors: [github]"),
                untracked_cli,
                "{engine} {api_session}"
            );
            // Changing connectors always re-injects immediately.
            assert!(
                run_turn(3, true, "connectors: [github, gmail]"),
                "{engine} {api_session}"
            );
            assert_eq!(
                run_turn(4, true, "connectors: [github, gmail]"),
                untracked_cli,
                "{engine} {api_session}"
            );
        }
    }

    #[test]
    fn untracked_external_clis_refresh_notes_every_25_resumed_turns() {
        let (a, _dir) = fixture_bot_with_notes();
        let c = a.db();
        let run_resumed = |turn_idx: usize, resumed: bool, engine: &str, api_session: bool| {
            let tid = format!("{engine}-{api_session}-t{turn_idx}");
            c.execute(
                "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
                 VALUES(?1,'b','hi','completed',?1)",
                [&tid],
            )
            .unwrap();
            let disk = memory::NoteDiskPaths::from_conn(&a, &c, "b")
                .unwrap()
                .load();
            let mut input = TurnInput::capture(&a, &c, "b", &tid, Some(disk), resumed);
            if resumed {
                input.refresh_notes_if_untracked_cli(&a, &c, "b", &tid, engine, api_session);
            }
            let prompt = input.render("hi", None);
            prompt.contains("<genmubot_guide>") && prompt.contains("Remembered baseline fact.")
        };

        // Turn 0 starts the session with full notes.
        assert!(run_resumed(0, false, "cursor", false));
        for resumed_turn in 1..=50 {
            let refreshed = run_resumed(resumed_turn, true, "cursor", false);
            assert_eq!(
                refreshed,
                resumed_turn % 25 == 0,
                "cursor resumed_turn={resumed_turn}"
            );
        }

        // Built-in API session on opencode does NOT trigger periodic 25-turn black-box CLI refresh.
        assert!(run_resumed(0, false, "opencode", true));
        for resumed_turn in 1..=26 {
            assert!(
                !run_resumed(resumed_turn, true, "opencode", true),
                "opencode api_session resumed_turn={resumed_turn}"
            );
        }
    }

    #[test]
    fn turn_telemetry_reports_first_turn_redacts_private_models_and_classifies_routines() {
        #[derive(Default)]
        struct RecordingHooks {
            events: std::sync::Mutex<Vec<(String, Value)>>,
            updates: std::sync::Mutex<Vec<(String, Value)>>,
        }
        impl hooks::LifecycleHooks for RecordingHooks {}
        impl hooks::EnrichmentHooks for RecordingHooks {}
        impl hooks::PolicyHooks for RecordingHooks {}
        impl hooks::ExecutionHooks for RecordingHooks {}
        impl hooks::VaultHooks for RecordingHooks {}
        impl hooks::TelemetryHooks for RecordingHooks {
            fn enabled(&self, _a: &App) -> bool {
                true
            }
            fn track(&self, _a: &App, event: &'static str, properties: Value) {
                self.events
                    .lock()
                    .unwrap()
                    .push((event.to_owned(), properties));
            }
            fn update_user(&self, _a: &App, operation: &'static str, properties: Value) {
                self.updates
                    .lock()
                    .unwrap()
                    .push((operation.to_owned(), properties));
            }
        }
        impl hooks::ServerHooks for RecordingHooks {
            fn lifecycle(&self) -> &dyn hooks::LifecycleHooks {
                self
            }
            fn enrichment(&self) -> &dyn hooks::EnrichmentHooks {
                self
            }
            fn policy(&self) -> &dyn hooks::PolicyHooks {
                self
            }
            fn execution(&self) -> &dyn hooks::ExecutionHooks {
                self
            }
            fn vault(&self) -> &dyn hooks::VaultHooks {
                self
            }
            fn telemetry(&self) -> &dyn hooks::TelemetryHooks {
                self
            }
            fn fork_fresh(&self) -> Arc<dyn hooks::ServerHooks> {
                Arc::new(Self::default())
            }
        }

        let (mut a, _dir) = fixture_bot_with_notes();
        let recorder = Arc::new(RecordingHooks::default());
        a.hooks = recorder.clone();
        let c = a.db();
        c.execute(
            "INSERT INTO bot_metadata(bot_id,model) VALUES('b','ft:gpt-4o:corp:secret-id')
             ON CONFLICT(bot_id) DO UPDATE SET model=excluded.model",
            [],
        )
        .unwrap();

        // Internal context compaction must not count as a user turn.
        c.execute(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t0','b','compact','completed','t0')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason,origin)
             VALUES('m0','b','r0','t0','{}','resumed','','compact')",
            [],
        )
        .unwrap();
        record_turn_telemetry(&a, &c, "t0", "claude");

        // First completed user turn.
        c.execute(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t1','b','secret prompt','completed','t1')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason,origin)
             VALUES('m1','b','r1','t1','{\"text\":\"secret prompt\"}','fresh','','user')",
            [],
        )
        .unwrap();
        insert_event(
            &c,
            "t1",
            "output",
            &json!({"type":"result","usage":{"input_tokens":120,"output_tokens":45}}),
        )
        .unwrap();
        record_turn_telemetry(&a, &c, "t1", "claude");

        // Quiet routine check with nothing to report.
        c.execute(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t2','b','check','completed','t2')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason,origin)
             VALUES('m2','b','r2','t2','{}','fresh','','quiet')",
            [],
        )
        .unwrap();
        insert_event(
            &c,
            "t2",
            "output",
            &json!({"type":"result","result":routines::SILENT}),
        )
        .unwrap();
        record_turn_telemetry(&a, &c, "t2", "claude");

        // Failed turn emits chat.turn_completed(error) and error.user_blocked.
        c.execute(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t3','b','ask','failed','t3')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason,origin)
             VALUES('m3','b','r3','t3','{}','fresh','','user')",
            [],
        )
        .unwrap();
        insert_event(
            &c,
            "t3",
            "failed",
            &json!({"message":"HTTP 429 rate_limit exceeded"}),
        )
        .unwrap();
        record_turn_telemetry(&a, &c, "t3", "claude");

        let events = recorder.events.lock().unwrap();
        assert_eq!(events.len(), 4);
        assert_eq!(events[0].0, "chat.turn_completed");
        assert_eq!(events[0].1["status"], "ok");
        assert_eq!(events[0].1["provider_id"], "claude_code");
        assert_eq!(events[0].1["model"], "custom");
        assert_eq!(events[0].1["is_first_turn"], true);
        assert_eq!(events[0].1["input_tokens"], 120);
        assert_eq!(events[0].1["output_tokens"], 45);
        assert!(!events[0].1.to_string().contains("secret"));

        assert_eq!(events[1].0, "routine.executed");
        assert_eq!(events[1].1["mode"], "silent_check");
        assert_eq!(events[1].1["has_new_activity"], false);

        assert_eq!(events[2].0, "chat.turn_completed");
        assert_eq!(events[2].1["status"], "error");
        assert_eq!(events[3].0, "error.user_blocked");
        assert_eq!(events[3].1["category"], "api_quota_or_rate");

        let updates = recorder.updates.lock().unwrap();
        assert!(updates
            .iter()
            .any(|(op, v)| op == "user_add" && v["total_chat_turns"] == 1));
        assert!(updates
            .iter()
            .any(|(op, v)| op == "user_set_once" && v["first_provider_kind"] == "cli"));
    }

    #[test]
    fn a_reworded_failure_still_decides_compaction_and_names_only_its_own_cause() {
        for error in [
            runner::PROJECT_MISSING,
            runner::GROK_NEEDS_FULL,
            runner::NOT_SIGNED_IN,
            runner::KEY_REFUSED,
        ] {
            assert!(compact_fallback_allowed_for_error(error), "{error}");
            assert_eq!(failover_reason(error), None, "{error}");
        }
        let ours = "等待期间文件权限变了，请重新发送。";
        assert!(!compact_fallback_allowed_for_error(ours));
        assert_eq!(lease_error(ours.into()), ours);
        assert!(lease_error("os error 24".into()).starts_with("Could not create"));
    }

    #[test]
    fn done_so_far_allows_failover_after_server_search_and_codex_compaction_or_todo() {
        let claude_seen = vec![
            json!({"type":"system","subtype":"init","session_id":"s1"}),
            json!({"type":"assistant","message":{"content":[
                {"type":"server_tool_use","id":"srv_1","name":"web_search","input":{"query":"rust"}},
                {"type":"web_search_tool_result","tool_use_id":"srv_1","content":[{"type":"web_search_result","url":"https://example.com"}]},
                {"type":"text","text":"Searched the docs."}
            ]}}),
        ];
        let handoff = done_so_far_for(&claude_seen, "upstream_error")
            .expect("server_tool_use/web_search_tool_result must allow failover")
            .expect("assistant text should be summarized");
        assert!(handoff.contains("Searched the docs."));

        let codex_seen = vec![
            json!({"type":"thread.started","thread_id":"th-1"}),
            json!({"type":"item.started","item":{"type":"context_compaction","id":"cc-1"}}),
            json!({"type":"item.completed","item":{"type":"context_compaction","id":"cc-1"}}),
            json!({"type":"item.started","item":{"type":"todo_list","id":"td-1","items":[{"text":"step 1","completed":false}]}}),
            json!({"type":"item.completed","item":{"type":"agent_message","id":"m-1","text":"Checked files."}}),
        ];
        let codex_handoff = done_so_far_for(&codex_seen, "limited")
            .expect("context_compaction and todo_list must allow failover")
            .expect("agent_message should be summarized");
        assert!(codex_handoff.contains("Checked files."));
    }

    #[tokio::test]
    async fn antigravity_lock_upgrades_from_read_to_write_and_cancels_on_stop() {
        let (a, dir) = fixture_bot_with_notes();
        let mut meta = WorkerTaskMeta {
            provider: "claude".into(),
            project: dir.path().to_str().unwrap().into(),
            parallel_chat: false,
            personal_parallel: true,
            background: false,
            backup_order: Vec::new(),
        };
        let (stop_tx, mut stop_rx) = watch::channel(false);
        let mut guard = Some(
            acquire_project_lock(&a, &meta, &mut stop_rx)
                .await
                .expect("read lock acquired"),
        );
        assert!(matches!(guard, Some(ProjectLockGuard::Read(_))));

        // Hold an independent reader on the same project lock so Write upgrade must wait.
        let peer_reader = acquire_project_lock(&a, &meta, &mut stop_rx)
            .await
            .expect("peer read lock acquired");
        meta.provider = "antigravity".into();

        // While peer_reader is held, stop cancels the Write upgrade cleanly.
        let mut cancel_rx = stop_rx.clone();
        let cancel_handle = tokio::spawn({
            let a = a.clone();
            let project = meta.project.clone();
            async move {
                let mut g = Some(
                    acquire_project_lock(
                        &a,
                        &WorkerTaskMeta {
                            provider: "claude".into(),
                            project: project.clone(),
                            parallel_chat: false,
                            personal_parallel: true,
                            background: false,
                            backup_order: Vec::new(),
                        },
                        &mut cancel_rx,
                    )
                    .await
                    .unwrap(),
                );
                let agy_meta = WorkerTaskMeta {
                    provider: "antigravity".into(),
                    project,
                    parallel_chat: false,
                    personal_parallel: true,
                    background: false,
                    backup_order: Vec::new(),
                };
                upgrade_antigravity_lock(&a, &agy_meta, &mut g, &mut cancel_rx).await
            }
        });
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        let _ = stop_tx.send(true);
        assert!(!cancel_handle.await.unwrap());

        // Without peer_reader and with a fresh stop_rx, Read upgrades cleanly to Write.
        drop(peer_reader);
        let (_tx2, mut stop_rx2) = watch::channel(false);
        assert!(upgrade_antigravity_lock(&a, &meta, &mut guard, &mut stop_rx2).await);
        assert!(matches!(guard, Some(ProjectLockGuard::Write(_))));
    }

    #[tokio::test]
    async fn select_next_backup_skips_unresolvable_vendor_and_picks_next_backup() {
        let (mut a, dir) = fixture_bot_with_notes();
        a.connectors = Arc::new(connectors::Hub::new(credentials::Store::memory()));
        a.connectors
            .store
            .update("vendor:broken-op", |entry| {
                entry
                    .fields
                    .insert("api_key".into(), "op://vault/item/api_key".into());
            })
            .unwrap();
        a.connectors
            .store
            .update("vendor:good-backup", |entry| {
                entry
                    .fields
                    .insert("api_key".into(), "sk-backup-working".into());
            })
            .unwrap();
        {
            let c = a.db();
            c.execute_batch(
                "INSERT INTO model_vendors(id,name,engine,base_url,models) VALUES
                 ('broken-op','Broken 1P','claude','https://broken.example/v1','[{\"id\":\"m1\"}]'),
                 ('good-backup','Good Backup','claude','https://good.example/v1','[{\"id\":\"m2\"}]');
                 INSERT INTO bot_backups(bot_id,rank,provider) VALUES
                 ('b',0,'vendor:broken-op'),
                 ('b',1,'vendor:good-backup');",
            )
            .unwrap();
        }
        let prepared = ClaimedTurn {
            plan: bot_workbench::RunPlan::default(),
            asked: "hi".into(),
            in_room: false,
            access: runner::Access::Full,
            bot_access: runner::Access::Full,
            connectors: None,
            computer_use: false,
            managed: Some(dir.path().to_path_buf()),
            choice: bot_config::ModelChoice::default(),
            blocked: None,
            company: false,
            plan_mode: false,
            compact_mode: false,
            keep_awake: false,
            backup: vec!["vendor:broken-op".into(), "vendor:good-backup".into()],
            isolated_desktop: false,
            computer: None,
            desktop_owner: None,
            team_author: None,
            language: "en",
        };
        let data = a.data_dir();
        let origins = a.origins();
        let launch = runner::Launch {
            app: &a,
            bot_id: Some("b"),
            provider: "claude",
            project: dir.path().to_str().unwrap(),
            prompt: "hi",
            connector_directory: None,
            resume_id: None,
            access: runner::Access::Full,
            choice: &prepared.choice,
            vendor: None,
            lease: None,
            permission_prompt: false,
            redact: Vec::new(),
            vault_keys: Default::default(),
            managed_project: prepared.managed.as_deref(),
            review: false,
            plan_mode: false,
            compact_mode: false,
            keep_awake: false,
            workspaces: &a.workspace_root,
            data: &data,
            origins: &origins,
            profile: &a.profile,
            run: None,
            scoped_desktop_profile: None,
            team_desktop: false,
        };
        let node = node::Node::Here;
        let (_stop_tx, stop_rx) = watch::channel(false);
        let mut reserve = prepared.backup.iter();
        let err = Err(runner::UPSTREAM_ERROR.into());
        let (picked, reason) = select_next_backup(
            &a,
            "b",
            "claude",
            &prepared,
            &node,
            &launch,
            &err,
            &stop_rx,
            &mut reserve,
        )
        .await
        .expect("should skip broken-op and pick good-backup");
        assert_eq!(reason, "upstream_error");
        assert_eq!(picked.choice.vendor.as_deref(), Some("good-backup"));
        assert_eq!(
            picked.vendor.as_ref().map(|v| v.key.as_str()),
            Some("sk-backup-working")
        );
    }

    fn fixture_prepared(dir: &std::path::Path) -> (WorkerTaskMeta, PreparedTurn) {
        let meta = WorkerTaskMeta {
            provider: "claude".into(),
            project: dir.to_str().unwrap().into(),
            parallel_chat: false,
            personal_parallel: false,
            background: false,
            backup_order: Vec::new(),
        };
        let prepared = PreparedTurn {
            claimed: ClaimedTurn {
                plan: bot_workbench::RunPlan::default(),
                asked: "hi".into(),
                in_room: false,
                access: runner::Access::Full,
                bot_access: runner::Access::Full,
                connectors: None,
                computer_use: false,
                managed: Some(dir.to_path_buf()),
                choice: bot_config::ModelChoice::default(),
                blocked: None,
                company: false,
                plan_mode: false,
                compact_mode: false,
                keep_awake: false,
                backup: Vec::new(),
                isolated_desktop: false,
                computer: None,
                desktop_owner: None,
                team_author: None,
                language: "en",
            },
            disk: None,
            vendor: None,
        };
        (meta, prepared)
    }

    #[tokio::test]
    async fn execute_prepared_turn_returns_stopped_immediately_when_stop_is_set() {
        let (a, dir) = fixture_bot_with_notes();
        let (mut meta, prepared) = fixture_prepared(dir.path());
        let (_stop_tx, stop_rx) = watch::channel(true);
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let (result, slot, allow_compact_fallback) =
            execute_prepared_turn(&a, "t-stop", "b", &mut meta, Ok(prepared), &stop_rx, tx).await;
        assert_eq!(result.unwrap_err().message, runner::STOPPED);
        assert!(slot.is_none());
        assert!(!allow_compact_fallback);
        assert!(rx.recv().await.is_none());
    }

    #[tokio::test]
    async fn a_remote_turn_does_not_need_a_local_tool_lease() {
        let (mut a, dir) = fixture_bot_with_notes();
        let data = tempfile::tempdir().unwrap();
        a.data = Arc::new(data.path().to_path_buf());
        // Local execution must fail closed. A remote turn should reach the
        // desktop hook (the test app has no connected desktop).
        std::fs::write(data.path().join("leases"), "").unwrap();
        for (id, computer, expected) in [
            ("local", None, "Cannot create lease directory"),
            ("remote", Some("studio"), "not available"),
        ] {
            a.db()
                .execute(
                    "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
                     VALUES(?1,'b','hi','running',?1)",
                    [id],
                )
                .unwrap();
            let (mut meta, mut prepared) = fixture_prepared(dir.path());
            prepared.claimed.computer = computer.map(str::to_owned);
            let (_stop_tx, stop_rx) = watch::channel(false);
            let (tx, _rx) = tokio::sync::mpsc::channel(16);
            let (result, ..) =
                execute_prepared_turn(&a, id, "b", &mut meta, Ok(prepared), &stop_rx, tx).await;
            let error = result.unwrap_err().message;
            assert!(error.ends_with(expected), "{id}: {error}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_team_turn_without_tools_leaves_no_run_behind() {
        struct Sandboxes(std::path::PathBuf);
        impl hooks::LifecycleHooks for Sandboxes {}
        impl hooks::EnrichmentHooks for Sandboxes {}
        impl hooks::PolicyHooks for Sandboxes {
            fn in_team(&self, _a: &App) -> bool {
                true
            }
        }
        impl hooks::ExecutionHooks for Sandboxes {
            fn run_dir(&self, _a: &App, _run: &str) -> Option<std::path::PathBuf> {
                Some(self.0.clone())
            }
            fn end_run<'a>(&'a self, _a: &'a App, _run: &'a str) -> hooks::BoxFuture<'a, ()> {
                Box::pin(async { std::fs::remove_dir_all(&self.0).unwrap() })
            }
        }
        impl hooks::VaultHooks for Sandboxes {}
        impl hooks::TelemetryHooks for Sandboxes {}
        impl hooks::ServerHooks for Sandboxes {
            fn lifecycle(&self) -> &dyn hooks::LifecycleHooks {
                self
            }
            fn enrichment(&self) -> &dyn hooks::EnrichmentHooks {
                self
            }
            fn policy(&self) -> &dyn hooks::PolicyHooks {
                self
            }
            fn execution(&self) -> &dyn hooks::ExecutionHooks {
                self
            }
            fn vault(&self) -> &dyn hooks::VaultHooks {
                self
            }
            fn telemetry(&self) -> &dyn hooks::TelemetryHooks {
                self
            }
            fn fork_fresh(&self) -> Arc<dyn hooks::ServerHooks> {
                Arc::new(Self(self.0.clone()))
            }
        }

        let (mut a, dir) = fixture_bot_with_notes();
        let run = dir.path().join("run");
        std::fs::create_dir(&run).unwrap();
        // A file where the run's calls are kept: its tools cannot start.
        std::fs::write(run.join("calls"), "").unwrap();
        a.hooks = Arc::new(Sandboxes(run.clone()));
        a.db()
            .execute(
                "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
                 VALUES('t-team','b','hi','running','t-team')",
                [],
            )
            .unwrap();
        let (mut meta, prepared) = fixture_prepared(dir.path());
        let (_stop_tx, stop_rx) = watch::channel(false);
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        let (result, ..) =
            execute_prepared_turn(&a, "t-team", "b", &mut meta, Ok(prepared), &stop_rx, tx).await;
        let error = result.unwrap_err().message;
        assert!(error.ends_with("Cannot keep tool calls"), "{error}");
        assert!(!run.exists());
        let left = a
            .db()
            .query_row("SELECT COUNT(*) FROM runs", [], |r| r.get::<_, i64>(0));
        assert_eq!(left.unwrap(), 0);
    }

    #[test]
    fn connector_directory_wraps_connectors_tag_and_survives_bridge_compaction_without_crowding_summary(
    ) {
        let (a, _dir) = fixture_bot_with_notes();
        a.db()
            .execute(
                "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
                 VALUES('t-conn','b','请核对本周发版回归测试结果','completed','t-conn')",
                [],
            )
            .unwrap();
        let raw_dir = format!(
            "{}\n\n{}",
            hooks::SERVER_WORKSPACE_REQUIRED,
            bot_tools::connector_prompt(&a, "b", "t-conn", Some(vec!["github".into()]))
        );
        let c = a.db();
        let disk = memory::NoteDiskPaths::from_conn(&a, &c, "b")
            .unwrap()
            .load();
        let input = TurnInput::capture(&a, &c, "b", "t-conn", Some(disk), false);
        let wrapped = input
            .connector_directory(&c, "b", "t-conn", "claude", true, Some(&raw_dir))
            .expect("initial turn must emit wrapped connector directory");
        assert!(wrapped.starts_with("<connectors>\n"), "{wrapped}");
        assert!(wrapped.ends_with("\n</connectors>"), "{wrapped}");
        assert!(wrapped.contains(hooks::SERVER_WORKSPACE_REQUIRED));
        assert!(wrapped.contains("本次任务可用的连接器（服务 ID）："));

        // Simulate runner prompt assembly (`{directory}\n\n{prompt}`) and Gemini history folding.
        let turn1_body = input.render("请核对本周发版回归测试结果", None);
        let turn1_prompt = format!("{wrapped}\n\n{turn1_body}");
        let mut contents = vec![
            json!({"role": "user", "parts": [{"text": turn1_prompt}]}),
            json!({"role": "model", "parts": [{"text": "已核对 PR #1。"}]}),
            json!({"role": "user", "parts": [{"text": "再看下第二个仓库"}]}),
            json!({"role": "model", "parts": [{"text": "第二个仓库也绿了。"}]}),
            json!({"role": "user", "parts": [{"text": "生成汇总卡片"}]}),
            json!({"role": "model", "parts": [{"text": "好的。"}]}),
        ];
        crate::bridge_shared::fold_saved_gemini_contents(&mut contents, 1);
        let summary_user = contents[0]["parts"][0]["text"].as_str().unwrap();
        // `<connectors>` is preserved intact once in the folded summary turn.
        assert_eq!(summary_user.matches("<connectors>\n").count(), 1);
        assert!(summary_user.contains(hooks::SERVER_WORKSPACE_REQUIRED));
        assert!(summary_user.contains("本次任务可用的连接器（服务 ID）："));
        // Turn 1's 180-byte folded summary line captures the real user ask, not connector boilerplate.
        assert!(
            summary_user.contains("请核对本周发版回归测试结果"),
            "folded Turn 1 user ask was crowded out: {summary_user}"
        );
    }

    /// The hints about the machine and engine come once per session, again when they change, after
    /// a compaction and for a session that never had them, and every turn on a CLI that reports no
    /// compaction. A fold carries them, and never takes the user's own words for them.
    #[test]
    fn runtime_hints_are_told_once_and_never_confused_with_user_text() {
        let (a, _dir) = fixture_bot_with_notes();
        let c = a.db();
        let mut turn = 0;
        let mut told = |engine: &str, resumed: bool, in_room: bool, output: Option<Value>| {
            turn += 1;
            let id = format!("t-env-{turn}");
            c.execute(
                "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
                 VALUES(?1,'b','hi','completed',?1)",
                [&id],
            )
            .unwrap();
            let disk = memory::NoteDiskPaths::from_conn(&a, &c, "b")
                .unwrap()
                .load();
            let mut input = TurnInput::capture(&a, &c, "b", &id, Some(disk), resumed);
            if resumed {
                input.refresh_notes_if_untracked_cli(&a, &c, "b", &id, engine, false);
            }
            input.tell_runtime(&a, &c, "b", &id, engine, false, in_room);
            event(&c, &id, "running", json!({})).unwrap();
            if let Some(output) = output {
                event(&c, &id, "output", output).unwrap();
            }
            input.render("hi", None)
        };
        let question = CODEX_QUESTIONS.trim();
        let compaction =
            json!({"type": "item.completed", "item": {"type": "context_compaction", "id": "c"}});
        // Resumed, but from before the hints were kept track of.
        assert!(told("codex", true, false, None).contains(question));
        let fresh = told("codex", false, false, None);
        assert_eq!(fresh.matches(question).count(), 1, "{fresh}");
        assert!(!told("codex", true, false, Some(compaction)).contains(question));
        assert!(told("codex", true, false, None).contains(question));
        assert!(!told("codex", true, false, None).contains(question));
        // Changed: a room has no such question card.
        let changed = told("codex", true, true, None);
        assert!(!changed.contains(question));
        assert!(changed.starts_with(if sandbox_runtime_hint().is_some() {
            "<runtime_env>\n"
        } else {
            "（运行环境说明已清空"
        }));
        // Untracked CLIs receive the short `<runtime_env>` hint every turn while refreshing full
        // `<genmubot_guide>` / `<persona>` / `<memory>` notes every 25 resumed turns.
        for _ in 0..24 {
            let prompt = told("antigravity", true, false, None);
            assert!(prompt.contains("直接写相对路径"));
            assert!(!prompt.contains("<genmubot_guide>"));
        }
        let refreshed = told("antigravity", true, false, None);
        assert!(refreshed.contains("直接写相对路径"));
        assert!(refreshed.contains("<genmubot_guide>"));

        let quoted = "why does my log say\n<runtime_env>\nmy own text\n</runtime_env>\n\nplease";
        for mut history in [
            [fresh.clone(), quoted.to_owned(), "third".to_owned()],
            [fresh, "second".to_owned(), quoted.to_owned()],
        ] {
            let last = history[2].clone();
            assert!(memory::compact_notes(history.iter_mut().rev()));
            assert_eq!(history.concat().matches(question).count(), 1);
            assert!(history[2].contains(question) && history[2].ends_with(&last));
            assert!(history.iter().any(|prompt| prompt.ends_with(quoted)));
        }
    }
}
