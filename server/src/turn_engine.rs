//! Task launch, output streaming/persistence, crash recovery, failover planning,
//! workspace locking, and turn execution loop.
use crate::*;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::sync::{atomic::Ordering, Arc};
use tokio::sync::watch;

// After a crash, init can point at an older session. Look up only the latest
// marker without copying or deserializing potentially large tool results.
pub(crate) fn last_batch_saved(c: &Connection, id: &str) -> rusqlite::Result<Option<bool>> {
    let latest: Option<(String, Option<bool>)> = c
        .prepare_cached(
            "SELECT json_extract(data,'$.type'),
                    CASE WHEN json_type(data,'$.checkpoint_saved') IN ('true','false')
                         THEN json_extract(data,'$.checkpoint_saved') END
             FROM events
             WHERE task_id=?1 AND kind='output'
               AND json_extract(data,'$.type') IN ('assistant','user')
             ORDER BY id DESC LIMIT 1",
        )?
        .query_row([id], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    Ok(match latest {
        Some((kind, _)) if kind == "assistant" => Some(false),
        Some((_, saved)) => saved,
        None => None,
    })
}
pub(crate) fn native_session(c: &Connection, id: &str) -> rusqlite::Result<Option<String>> {
    let (provider, _, _) = task_context::get(c, id)?;
    let mut query = c.prepare_cached("SELECT data FROM events WHERE task_id=?1 AND kind='output' AND json_extract(data,'$.type') IN ('thread.started','system','result') ORDER BY id DESC")?;
    for data in query.query_map([id], |r| r.get::<_, String>(0))? {
        if let Ok(v) = serde_json::from_str::<Value>(&data?) {
            if v["type"] == "system" && last_batch_saved(c, id)? == Some(false) {
                return Ok(None);
            }
            // Only an explicit missing checkpoint overrides init. A native CLI may
            // report a failed request even though it already started a live session.
            if v["type"] == "result" && v["session_id"] == "" {
                return Ok(None);
            }
            let candidate = if provider == "codex" && v["type"] == "thread.started" {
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
                return Ok(Some(id.to_owned()));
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
        let c = a.db.lock().unwrap();
        if a.shutting_down.load(Ordering::SeqCst) {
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
#[allow(clippy::too_many_arguments)]
pub async fn turn_tools(
    a: &App,
    bot: &str,
    id: &str,
    traded: bool,
    access: runner::Access,
    connectors: Option<Vec<String>>,
    computer_use: bool,
    on_server: bool,
) -> (Value, tool_proxy::Executor) {
    if cat::is(&a.read_db(), bot).unwrap_or(false) {
        let mut tools = bot_tools::cat_definitions();
        if runner::asks_permission(access, false, traded) {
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
    let team = !traded;
    let company_socket = if team {
        a.space_ext.available_socket(a).await
    } else {
        None
    };
    let mut tools = bot_tools::definitions_with_provider(
        a.tool_provider.as_ref(),
        computer_use,
        team,
        company_socket.is_some(),
        bot_tools::widgets_for_task(&a.read_db(), id),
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
    if a.hooks.policy().shared(a) || rooms::room_of(&a.read_db(), id).is_none() {
        tools
            .as_array_mut()
            .unwrap()
            .retain(|tool| tool["name"] != rooms::INVITATION);
    }
    if team && a.hooks.policy().shared(a) {
        bot_tools::describe_team_bot_tools(&mut tools);
        if a.space_ext.available_for_private_turn(a, bot, id).await {
            let write = a
                .space_ext
                .writable_turn(&a.read_db(), bot, id)
                .unwrap_or(false);
            bot_tools::describe_company_space_tools(&mut tools, write);
        }
        let tools = tools.as_array_mut().unwrap();
        tools.extend(bot_tools::deployment::setup_definition(a));
        if on_server && access != runner::Access::ReadOnly {
            tools.extend(bot_tools::deployment::import_definition(a));
            tools.extend(bot_tools::deployment::definition(a, bot));
        }
    }
    if runner::asks_permission(access, false, traded) {
        tools
            .as_array_mut()
            .unwrap()
            .push(approvals::permission::definition());
    }
    // The browser runs on this host with a per-Bot profile: personal installs only, with the same
    // permission as computer use, and not for runs on another computer.
    if access != runner::Access::ReadOnly
        && !traded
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
    let execute = bot_tools::executor(
        a.clone(),
        bot.to_owned(),
        id.to_owned(),
        access,
        connectors,
        team,
        company_socket,
    );
    (tools, execute)
}
/// A team's turns still going in their sandboxes when this workbench was loaded: each taken back
/// with its tools where its CLI left them, its output from where it was saved.
#[cfg(unix)]
pub fn resume_runs(a: &App) {
    let rows: Vec<(String, String, i64, i64, Option<String>)> = {
        let c = a.db.lock().unwrap();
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
            let c = a.db.lock().unwrap();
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
        let c = a.db.lock().unwrap();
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
                market::traded(&c, bot).is_some(),
                runner::Access::parse(&access).unwrap_or(runner::Access::ReadOnly),
                connectors.and_then(|ids| serde_json::from_str(&ids).ok()),
                computer_use,
                vendor,
            ))
        })()
    };
    let (tx, writer) = spawn_writer(a, id);
    let result = async {
        let (provider, project, traded, access, connectors, computer_use, vendor) =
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
        let (tools, execute) =
            turn_tools(a, bot, id, traded, access, connectors, computer_use, true).await;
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
        a.db.lock()
            .unwrap()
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
        let _ =
            a.db.lock()
                .unwrap()
                .execute("DELETE FROM runs WHERE task_id=?1", [id]);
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
        let (bot, room, thread, remote, preview_changed, preview_non_delta) = {
            let c = a.db.lock().unwrap();
            let tx = c.unchecked_transaction()?;
            let mut preview_event = None;
            let mut preview_non_delta = false;
            let mut first_skipped_entry: Option<i64> = None;
            let mut last_batch_entry: Option<i64> = None;
            let mut lines = None;
            let mut remote: Option<(String, i64)> = None;
            let mut reset = false;
            for (kind, data) in batch.drain(..) {
                // A backup engine takes over in the same sandbox: its lines count from the start.
                if kind == runner::LINES_RESET {
                    lines = None;
                    reset = true;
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
            if lines.is_none() && reset {
                lines = Some((Some(0), Some(0)));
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
            let (bot, room, thread) = task_targets.get_or_insert_with(|| {
                let thread = if a.hooks.policy().shared(a) {
                    a.hooks
                        .policy()
                        .central_task_thread(&c, id)
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                (
                    c.query_row("SELECT bot_id FROM tasks WHERE id=?1", [id], |r| r.get(0))
                        .ok(),
                    rooms::room_of(&c, id),
                    thread,
                )
            });
            (
                bot.clone(),
                room.clone(),
                thread.clone(),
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
        if let Some(bot_id) = &bot {
            sync_hub::bump_chat_for_thread(a, bot_id, &thread);
        }
        if let Some(room_id) = &room {
            a.sync.bump_chat(room_id);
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
            if let Some(bot) = &bot {
                if let Err(e) = attachments::share(a, bot, id, &path).await {
                    {
                        let c = a.db.lock().unwrap();
                        event(&c, id, "warning", json!({ "text": e }))?;
                    }
                    sync_hub::bump_chat_for_thread(a, bot, &thread);
                    if let Some(room_id) = &room {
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
pub fn unbundled(kind: &str, data: &Value) -> Vec<(String, Value)> {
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
    finish_task_with_fallback(a, c, id, result, true)
}

pub(crate) fn finish_task_with_fallback(
    a: &crate::App,
    c: &Connection,
    id: &str,
    result: Result<(), String>,
    allow_compact_fallback: bool,
) -> rusqlite::Result<Option<(&'static str, Option<String>)>> {
    let tx = c.unchecked_transaction()?;
    let (mut status, mut data) = match result {
        Ok(()) => (
            "completed",
            json!({"message":"Run and output saved successfully"}),
        ),
        Err(error) if error == runner::STOPPED => ("stopped", json!({"message":error})),
        Err(error) => ("failed", json!({"message":error})),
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
            data["fallback"] = true.into();
            data["message"] = "Compacted with structured fallback summary".into();
        }
    }
    let changed = tx.execute("UPDATE tasks SET status=?2,updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?1 AND status IN ('queued','running')",params![id,status])?;
    if changed == 0 {
        return Ok(None);
    }
    routines::finish(&tx, id, status, &mut data)?;
    let deliver = matches!(status, "completed" | "failed") && data["routine_alert"] != false;
    event(&tx, id, status, data)?;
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
    let thread = if a.hooks.policy().shared(a) {
        a.hooks
            .policy()
            .central_task_thread(&tx, id)
            .unwrap_or_default()
    } else {
        String::new()
    };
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
    let disk = if bot_workbench::turn_compact_mode(c, task) {
        memory::NoteDiskData::default()
    } else {
        memory::NoteDiskPaths::from_conn(a, c, &bot)
            .map(memory::NoteDiskPaths::load)
            .unwrap_or_default()
    };
    turn_prompt_with_disk(
        a, c, task, provider, asked, handoff, resumed, in_room, &disk,
    )
}

#[allow(clippy::too_many_arguments)]
fn turn_prompt_with_disk(
    a: &crate::App,
    c: &Connection,
    task: &str,
    provider: &str,
    asked: &str,
    handoff: Option<&str>,
    resumed: bool,
    in_room: bool,
    disk: &memory::NoteDiskData,
) -> String {
    let bot: String = c
        .query_row("SELECT bot_id FROM tasks WHERE id=?1", [task], |r| r.get(0))
        .unwrap_or_default();
    let bot = bot.as_str();
    let mut prompt = format!("{}{asked}", handoff.unwrap_or(""));
    if bot_workbench::turn_compact_mode(c, task) {
        return prompt;
    }
    if let Ok(note) = reactions::note(c, bot, task) {
        prompt = format!("{note}{prompt}");
    }
    let thread = bot_workbench::thread_of(c, task);
    if let Ok(note) = memory::note_with_disk(
        a,
        c,
        bot,
        thread.as_deref().unwrap_or_default(),
        resumed,
        disk,
    ) {
        prompt = format!("{note}{prompt}");
    }
    // Codex offers its own question tools, which nothing here can show. They can't be switched
    // off, and `developer_instructions` never reaches a resumed thread, so this rides on the turn.
    if provider == "codex" && !in_room {
        prompt = format!("{CODEX_QUESTIONS}{prompt}");
    }
    if a.hooks.policy().shared(a) {
        prompt = format!(
            "此任务若有 GENMUBOT_VAULT_DIR，目录中的只读文件是管理员为当前团队 Bot 配置的密钥。按名称把文件交给需要认证的命令使用，不要读取内容到对话或把它复制到工作目录。环境变量未设置时，这次任务没有可用的团队保险箱文件。\n\n{prompt}"
        );
    }
    prompt
}
/// One resolved backup target for upstream auto-failover: either a CLI engine or an API vendor.
pub struct BackupTarget {
    pub provider: String,
    pub prompt: String,
    pub choice: bot_config::ModelChoice,
    pub vendor: Option<runner::Vendor>,
    pub vendor_name: Option<String>,
}

pub(crate) enum PlannedBackup {
    Cli(String),
    Vendor {
        id: String,
        runnable: providers::RunnableVendor,
    },
}

/// The engines/vendors, prompts and models to try in the owner's order when the bot's own engine
/// hits a rate limit or transient upstream outage. Each is a new session, so it gets the recent
/// turns like any handoff.
/// A remote target pairs its computer ID with whether it is also a personal primary.
#[allow(clippy::too_many_arguments)]
pub(crate) fn backup_run(
    a: &crate::App,
    c: &Connection,
    bot: &str,
    task: &str,
    provider: &str,
    primary_vendor: Option<&str>,
    asked: &str,
    plan: &bot_workbench::RunPlan,
    in_room: bool,
    computer: Option<(&str, bool)>,
    order: Vec<String>,
) -> Vec<BackupTarget> {
    // Saved backups are personal CLIs or personal API vendors; company policy owns its own models
    // (on the server and on non-shared member work computers, matching `claim_and_plan_turn`).
    if a.hooks.policy().company_models(a) && (computer.is_none() || !a.hooks.policy().shared(a)) {
        return Vec::new();
    }
    if market::traded(c, bot).is_some() {
        return Vec::new();
    }
    let planned: Vec<PlannedBackup> = order
        .into_iter()
        .filter_map(|entry| {
            if let Some(vid) = entry.strip_prefix("vendor:") {
                if computer.is_some() || primary_vendor == Some(vid) {
                    return None;
                }
                let runnable = providers::vendor_for_run(a, c, vid)?;
                Some(PlannedBackup::Vendor {
                    id: vid.to_owned(),
                    runnable,
                })
            } else {
                if primary_vendor.is_none() && entry == provider {
                    return None;
                }
                if !runner::known(&entry)
                    || (computer.is_none()
                        && (!runner::enabled(&entry) || !runner::cli_installed(a, &entry)))
                {
                    return None;
                }
                Some(PlannedBackup::Cli(entry))
            }
        })
        .collect();
    if planned.is_empty() {
        return Vec::new();
    }
    let handoff = match &plan.handoff {
        Some(handoff) => Some(handoff.clone()),
        None => bot_workbench::handoff(c, bot, task).ok().flatten(),
    };
    planned
        .into_iter()
        .map(|entry| match entry {
            PlannedBackup::Cli(to) => {
                let prompt =
                    turn_prompt(a, c, task, &to, asked, handoff.as_deref(), false, in_room);
                let mut choice = bot_config::ModelChoice {
                    // The first choice of the computer it runs on.
                    model: match computer {
                        Some((_, true)) if runner::machine_provider(&to) => None,
                        Some((computer, _)) => providers::preferred_on(c, computer, &to),
                        None => providers::preferred(c, &to),
                    },
                    ..Default::default()
                };
                if computer.is_none() {
                    providers::fit_choice(a, c, &to, &mut choice);
                }
                BackupTarget {
                    provider: to,
                    prompt,
                    choice,
                    vendor: None,
                    vendor_name: None,
                }
            }
            PlannedBackup::Vendor { id, runnable } => {
                let prompt = turn_prompt(
                    a,
                    c,
                    task,
                    &runnable.engine,
                    asked,
                    handoff.as_deref(),
                    false,
                    in_room,
                );
                let mut choice = bot_config::ModelChoice {
                    model: Some(runnable.model),
                    vendor: Some(id),
                    ..Default::default()
                };
                providers::fit_choice(a, c, &runnable.engine, &mut choice);
                let vendor_name = Some(runnable.vendor.name.clone());
                BackupTarget {
                    provider: runnable.engine,
                    prompt,
                    choice,
                    vendor: Some(runnable.vendor),
                    vendor_name,
                }
            }
        })
        .collect()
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

/// Returns the failover reason (`"limited"` or `"upstream_error"`) when an error is eligible
/// for automatic failover to the next backup target, or `None` for permanent/client/auth errors.
pub fn failover_reason(err: &str) -> Option<&'static str> {
    if err == runner::LIMITED {
        return Some("limited");
    }
    if err == runner::UPSTREAM_ERROR {
        return Some("upstream_error");
    }
    if err == runner::STOPPED || err == runner::KEY_REFUSED {
        return None;
    }
    let lower = err.to_ascii_lowercase();
    const PERMANENT_MARKERS: &[&str] = &[
        "invalid_api_key",
        "authentication",
        "unauthorized",
        "permission",
        "context_length",
        "maximum context",
        "content_filter",
        "response refused",
        "safety",
    ];
    if PERMANENT_MARKERS.iter().any(|m| lower.contains(m))
        || runner::stream::key_refused(err)
        || runner::stream::rejection(err).is_some()
        || ["400", "401", "403", "404"]
            .iter()
            .any(|code| has_http_status_indicator(&lower, code))
    {
        return None;
    }
    if lower.contains("rate_limit_error")
        || lower.contains("too many requests")
        || has_http_status_indicator(&lower, "429")
    {
        return Some("limited");
    }
    const UPSTREAM_MARKERS: &[&str] = &[
        "server_error",
        "overloaded_error",
        "bad gateway",
        "service unavailable",
        "gateway timeout",
        "stream timed out",
        "api error: network ",
    ];
    if UPSTREAM_MARKERS.iter().any(|m| lower.contains(m))
        || ["500", "502", "503", "504", "529"]
            .iter()
            .any(|code| has_http_status_indicator(&lower, code))
    {
        return Some("upstream_error");
    }
    None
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
pub(crate) const UNSAFE_FALLBACK: &str = "已停止自动切换：本轮有待确认的操作，或操作记录无法完整交接。请先检查执行记录和外部系统中的发送、创建或付款结果，再说明从哪一步继续；不要直接重试原请求。";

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
        if v["type"] == "assistant" {
            for block in v["message"]["content"].as_array().into_iter().flatten() {
                match block["type"].as_str() {
                    Some("tool_use") => {
                        let id = block["id"].as_str().ok_or(UNSAFE_FALLBACK)?;
                        calls.entry((hop, id)).or_insert((order, block, None));
                    }
                    Some("text") => {
                        texts.push(block["text"].as_str().unwrap_or(""));
                    }
                    Some("thinking" | "redacted_thinking") => {}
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
                "reasoning" => {}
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
        format!("{lead}下面先列工具操作及实际结果，再列最近的文字进展（从新到旧）。成功的操作不要再做一遍，尤其是发送、创建、付款。失败不代表没有副作用，重试前先核实外部状态；只从未完成且已核实的部分接着做：\n<done_so_far>\n{done}</done_so_far>")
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

pub(crate) fn load_worker_task_meta(a: &App, id: &str, bot: &str) -> WorkerTaskMeta {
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
    .unwrap()
}

pub(crate) async fn acquire_project_lock(
    a: &App,
    meta: &WorkerTaskMeta,
    stop_rx: &mut watch::Receiver<bool>,
) -> Option<ProjectLockGuard> {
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
    pub(crate) mention_check: Result<bool, String>,
    pub(crate) resolved: Option<Result<(), String>>,
    pub(crate) plan_mode: bool,
    pub(crate) compact_mode: bool,
    pub(crate) keep_awake: bool,
    pub(crate) traded: Option<market::Traded>,
    pub(crate) over_cap: Option<String>,
    pub(crate) backup: Vec<BackupTarget>,
    pub(crate) computer: Option<String>,
    pub(crate) desktop_owner: Option<String>,
    pub(crate) team_author: Option<String>,
    pub(crate) desktop_error: Option<String>,
    pub(crate) fallback_to_server: bool,
    pub(crate) language: &'static str,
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
    let c = a.db.lock().unwrap();
    if a.shutting_down.load(Ordering::SeqCst) || *stop_rx.borrow() || !a.hooks.policy().ready(a) {
        return None;
    }
    // A removed room member can be stopped by brief while its turn is still queued.
    let room = rooms::brief(a, &c, id).ok().flatten();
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
            drop(c);
            pause_for_storage_failure(a, &error);
            return None;
        }
    };
    // The tools the run is given follow the same cap as the engine.
    access = a.hooks.policy().capped(a, access).min(actor_access);
    let selected = a
        .hooks
        .execution()
        .chosen(a, &c, bot)
        .filter(|_| market::traded(&c, bot).is_none());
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
    let company = company_models && (computer.is_none() || !shared);
    if !company && computer.is_none() && cat::refresh_vendor_fallback(a, &c, bot).is_ok() {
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
        drop(c);
        pause_for_storage_failure(a, &error);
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
    let mut choice = bot_workbench::thread_choice(
        a,
        &c,
        bot,
        &bot_workbench::thread_of(&c, id).unwrap_or_default(),
    );
    if company && computer.is_some() {
        access = access.min(runner::Access::Workspace);
    }
    // An old company choice can have the same ID as a vendor installed on a desktop.
    // Only a choice made for this desktop can start its API vendor.
    if let (true, Some(computer), Some(vendor)) = (
        company_models && shared,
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
                drop(c);
                pause_for_storage_failure(a, &error);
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
    let host_subscription = isolated_desktop
        && !company
        && choice.vendor.is_none()
        && runner::machine_provider(&meta.provider);
    // The company catalogue still governs members' personal Bots on their execution nodes.
    let resolved = if company {
        let thread = bot_workbench::thread_of(&c, id).unwrap_or_default();
        Some(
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
                }),
        )
    } else {
        if choice.model.is_none() {
            choice.model = match (&computer, &choice.vendor) {
                (Some(computer), None) if !host_subscription => {
                    providers::preferred_on(&c, computer, &meta.provider)
                }
                // Machine subscriptions and remote API vendors choose defaults on the node.
                (Some(_), _) => None,
                (None, vendor) => {
                    providers::preferred(&c, vendor.as_deref().unwrap_or(&meta.provider))
                }
            };
        }
        // Only this computer's CLIs say here what they list.
        if computer.is_none() {
            providers::fit_choice(a, &c, &meta.provider, &mut choice);
        }
        None
    };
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
    let saved = (|| -> rusqlite::Result<_> {
        let tx = c.unchecked_transaction()?;
        let plan = match &resolved {
            Some(Ok(())) => {
                let plan = bot_workbench::plan_start(
                    &tx,
                    bot,
                    id,
                    Some(&meta.provider),
                    choice.vendor.as_deref(),
                    execution,
                )?;
                task_context::select_queued_engine(&tx, id, &meta.provider)?;
                plan
            }
            Some(Err(_)) => bot_workbench::RunPlan::default(),
            None if host_subscription || team_author.is_some() => {
                bot_workbench::plan_without_cli_session(&tx, bot, id)?
            }
            None => {
                bot_workbench::plan_start(&tx, bot, id, None, choice.vendor.as_deref(), execution)?
            }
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
        if host_subscription || team_author.is_some() {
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
            drop(c);
            pause_for_storage_failure(a, &error);
            return None;
        }
    };
    let thread = if a.hooks.policy().shared(a) {
        a.hooks
            .policy()
            .central_task_thread(&c, id)
            .unwrap_or_default()
    } else {
        String::new()
    };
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
        prompt = format!("{}{prompt}", bot_workbench::PLAN_MODE_PROMPT);
    }
    let asked = if compact_mode {
        prompt
    } else {
        match cat::is(&c, bot) {
            Ok(true) => {
                if let Some(account) = a.hooks.policy().account(a) {
                    let _ = cat::paint(&c, &account);
                }
                format!("{}{prompt}", cat::status(a, &c))
            }
            _ => prompt,
        }
    };
    let backup = backup_run(
        a,
        &c,
        bot,
        id,
        &meta.provider,
        choice.vendor.as_deref(),
        &asked,
        &plan,
        in_room,
        computer
            .as_deref()
            .map(|computer| (computer, isolated_desktop)),
        std::mem::take(&mut meta.backup_order),
    );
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
        mention_check,
        resolved,
        plan_mode,
        compact_mode,
        keep_awake: settings::keep_awake(&c),
        traded: market::traded(&c, bot),
        over_cap: fleet::over_cap(&c, bot, a.hooks.policy().shared(a)),
        backup,
        computer,
        desktop_owner,
        team_author,
        desktop_error,
        fallback_to_server,
        language: settings::language(&c).map_or("zh", |(code, _)| code),
    })
}

pub(crate) struct PreparedTurn {
    plan: bot_workbench::RunPlan,
    #[cfg_attr(not(unix), allow(dead_code))]
    asked: String,
    pub(crate) prompt: String,
    in_room: bool,
    access: runner::Access,
    bot_access: runner::Access,
    connectors: Option<Vec<String>>,
    computer_use: bool,
    managed: Option<std::path::PathBuf>,
    choice: bot_config::ModelChoice,
    plan_mode: bool,
    compact_mode: bool,
    keep_awake: bool,
    traded: Option<market::Traded>,
    backup: Vec<BackupTarget>,
    computer: Option<String>,
    desktop_owner: Option<String>,
    team_author: Option<String>,
    language: &'static str,
    vendor: Result<Option<runner::Vendor>, String>,
}

pub(crate) async fn prepare_turn_launch(
    a: &App,
    id: &str,
    bot: &str,
    provider: &str,
    mut claimed: ClaimedTurn,
) -> PreparedTurn {
    let (is_cat, disk_paths) = {
        let c = a.read_db();
        let is_cat = cat::is(&c, bot).unwrap_or(false);
        let disk_paths = if bot_workbench::turn_compact_mode(&c, id) {
            None
        } else {
            memory::NoteDiskPaths::from_conn(a, &c, bot).ok()
        };
        (is_cat, disk_paths)
    };
    let scrub_path = if runner::ENABLED && claimed.traded.is_some() {
        Some(claimed.managed.clone())
    } else {
        None
    };
    let app_io = a.clone();
    let bot_io = bot.to_owned();
    let (disk, workspace_check) = tokio::task::spawn_blocking(move || {
        if is_cat {
            let _ = cat::keep(&app_io.db(), &bot_io);
        }
        let disk = disk_paths
            .map(memory::NoteDiskPaths::load)
            .unwrap_or_default();
        let workspace_check = match scrub_path {
            Some(Some(path)) => market::scrub(&path)
                .map_err(|e| format!("Could not prepare the traded bot's workspace: {e}")),
            Some(None) => Err("The traded bot's workspace is unavailable".into()),
            None => Ok(()),
        };
        (disk, workspace_check)
    })
    .await
    .unwrap_or_else(|_| {
        (
            memory::NoteDiskData::default(),
            Err("The turn launch task failed".into()),
        )
    });
    let prompt = {
        let c = a.db.lock().unwrap();
        turn_prompt_with_disk(
            a,
            &c,
            id,
            provider,
            &claimed.asked,
            claimed.plan.handoff.as_deref(),
            claimed.plan.resume_id.is_some(),
            claimed.in_room,
            &disk,
        )
    };
    let launch_check = if let Some(error) = claimed.desktop_error {
        Err(error)
    } else if claimed.fallback_to_server && !cfg!(unix) {
        Err("这个团队服务没有隔离执行环境。".into())
    } else if claimed.computer.is_some() {
        // What that computer's platform allows, it says itself when it starts the run.
        if runner::known(provider) {
            Ok(())
        } else {
            Err(runner::UNAVAILABLE.into())
        }
    } else if a.cli.upgrading(provider) {
        Err("CLI 正在升级，请稍后重新发送消息。".into())
    } else {
        runner::check_launch_mode(
            provider,
            claimed.bot_access,
            claimed.choice.vendor.is_some(),
            claimed.traded.is_some(),
            false,
            claimed.plan_mode || claimed.compact_mode,
        )
        .map_err(str::to_owned)
    };
    let choice_check = if let Err(error) = launch_check {
        Err(error)
    } else if let Some(resolved) = claimed.resolved {
        resolved
    } else if claimed.computer.is_some() {
        // The desktop's own CLI says whether it has the model.
        Ok(())
    } else {
        let checked = providers::validate_choice(a, provider, &claimed.choice).await;
        if checked.is_ok() {
            providers::fit_choice(a, &a.read_db(), provider, &mut claimed.choice);
        }
        checked
    };
    let backup = if matches!(&claimed.mention_check, Ok(false)) {
        claimed.backup
    } else {
        Vec::new()
    };
    let choice_check = claimed.mention_check.map(|_| ()).and(choice_check);
    let vendor = match &claimed.choice.vendor {
        _ if workspace_check.is_err() => Err(workspace_check.unwrap_err()),
        _ if choice_check.is_err() => Err(choice_check.unwrap_err()),
        _ if claimed.over_cap.is_some() => Err(claimed.over_cap.unwrap()),
        _ if claimed.computer.is_some() && claimed.managed.is_none() => {
            Err("这个 Bot 用的是主服务器上已有的文件夹，只能在主服务器上运行。".into())
        }
        _ if claimed.traded.is_some_and(|t| t.paused) => {
            Err("平台下架了这个 Bot。要继续用，到 Bot 详情里点继续运行。".into())
        }
        Some(vendor_id) if claimed.computer.is_none() => {
            providers::launch_vendor(a, vendor_id).await.map(Some)
        }
        Some(_) => Ok(None),
        None => Ok(None),
    };
    PreparedTurn {
        plan: claimed.plan,
        asked: claimed.asked,
        prompt,
        in_room: claimed.in_room,
        access: claimed.access,
        bot_access: claimed.bot_access,
        connectors: claimed.connectors,
        computer_use: claimed.computer_use,
        managed: claimed.managed,
        choice: claimed.choice,
        plan_mode: claimed.plan_mode,
        compact_mode: claimed.compact_mode,
        keep_awake: claimed.keep_awake,
        traded: claimed.traded,
        backup,
        computer: claimed.computer,
        desktop_owner: claimed.desktop_owner,
        team_author: claimed.team_author,
        language: claimed.language,
        vendor,
    }
}

struct TurnCheckpoints {
    private_work: Option<(std::path::PathBuf, std::path::PathBuf)>,
    checkpoint: Option<(std::path::PathBuf, std::path::PathBuf)>,
    since: i64,
    before: Option<checkpoints::Snapshot>,
    watching: Option<checkpoints::Watch>,
    private_before: Option<checkpoints::Snapshot>,
}

#[allow(clippy::too_many_arguments)]
#[cfg_attr(not(unix), allow(unused_variables))]
async fn start_turn_checkpoints(
    a: &App,
    id: &str,
    bot: &str,
    data: &std::path::Path,
    meta: &WorkerTaskMeta,
    prepared: &PreparedTurn,
    team_workspace: bool,
    sandbox: Option<&str>,
) -> TurnCheckpoints {
    // A team member's editable files belong to this private conversation,
    // outside the shared Bot folder the engine starts from.
    #[cfg(unix)]
    let private_work = (team_workspace
        && sandbox.is_some()
        && prepared.access != runner::Access::ReadOnly
        && !meta.background)
        .then(|| {
            let db = a.read_db();
            let thread = bot_workbench::thread_of(&db, id).ok()?;
            if !a.hooks.policy().central_private_development_thread(&thread) {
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
        && prepared.traded.is_none()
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
        // The same keys the run's output hides, the provider's own included.
        let mut redact: Vec<String> = again
            .redact
            .iter()
            .cloned()
            .chain(again.vendor.map(|vendor| vendor.key.clone()))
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

#[allow(clippy::too_many_arguments)]
#[cfg_attr(not(unix), allow(unused_variables))]
async fn run_turn_engine_loop(
    a: &App,
    id: &str,
    bot: &str,
    provider: &str,
    project: &str,
    prepared: &PreparedTurn,
    vendor: Option<&runner::Vendor>,
    node: &node::Node,
    sandbox: Option<&str>,
    team_workspace: bool,
    remote_tools: Option<&Value>,
    execute: &tool_proxy::Executor,
    launch: runner::Launch<'_>,
    again: &runner::Launch<'_>,
    backup: Vec<BackupTarget>,
    stop_rx: &watch::Receiver<bool>,
    tx: &tokio::sync::mpsc::Sender<(String, Value)>,
) -> (Result<(), String>, Option<String>, bool) {
    // With a backup in reserve, the output passes through here on its way to be
    // saved, so a takeover knows what was done and its marker lands after all of it.
    // Backups take over in the owner's order for as long as each one fails over too.
    let mut reserve = backup.into_iter();
    let mut seen = Vec::new();
    // The backup target that took over last.
    let mut took: Option<BackupTarget> = None;
    // Display name of the vendor the current attempt ran on, updated across failover hops.
    let mut from_vendor = prepared
        .choice
        .vendor
        .as_deref()
        .and_then(|id| providers::vendor_name(&a.read_db(), id));
    let mut result;
    let mut engine_ran = false;
    loop {
        let (engine, selected) = took
            .as_ref()
            .map_or((provider, &prepared.choice), |target| {
                (target.provider.as_str(), &target.choice)
            });
        let checked = match prepared.computer {
            Some(_) => Ok(()),
            None => providers::check_company_launch(a, engine, selected),
        };
        if let Err(reason) = checked {
            result = Err(reason);
            break;
        }
        #[cfg(unix)]
        let private_prompt = match async {
            if prepared.compact_mode {
                return Ok::<_, String>(None);
            }
            let Some(run) = sandbox else {
                return Ok(None);
            };
            if !a
                .hooks
                .execution()
                .stage_vault(
                    a,
                    std::path::Path::new(project),
                    run,
                    false,
                    &launch.vault_keys,
                )
                .map_err(|e| format!("Cannot prepare this workload: {e}"))?
            {
                return Ok(None);
            }
            if took.is_some() {
                let c = a.db.lock().unwrap();
                let _ = bot_workbench::ephemeral_cli(&c, bot, id)
                    .map_err(|e| format!("Cannot record this workload: {e}"))?;
                return Ok(None);
            }
            let disk_paths = {
                let c = a.read_db();
                if bot_workbench::turn_compact_mode(&c, id) {
                    None
                } else {
                    memory::NoteDiskPaths::from_conn(a, &c, bot).ok()
                }
            };
            let disk = tokio::task::spawn_blocking(move || {
                disk_paths
                    .map(memory::NoteDiskPaths::load)
                    .unwrap_or_default()
            })
            .await
            .unwrap_or_default();
            let c = a.db.lock().unwrap();
            let plan = bot_workbench::ephemeral_cli(&c, bot, id)
                .map_err(|e| format!("Cannot record this workload: {e}"))?;
            Ok(Some(turn_prompt_with_disk(
                a,
                &c,
                id,
                engine,
                &prepared.asked,
                plan.handoff.as_deref(),
                false,
                prepared.in_room,
                &disk,
            )))
        }
        .await
        {
            Ok(prompt) => prompt,
            Err(error) => {
                result = Err(error);
                break;
            }
        };
        let last = reserve.len() == 0;
        let (sink, relay) = if last {
            (tx.clone(), None)
        } else {
            let (tap, mut taken) = tokio::sync::mpsc::channel::<(String, Value)>(128);
            let out = tx.clone();
            let relay = tokio::spawn(async move {
                let mut seen = Vec::new();
                while let Some((kind, data)) = taken.recv().await {
                    seen.extend(handed_over(&kind, &data));
                    if out.send((kind, data)).await.is_err() {
                        seen.push(json!({"truncated":true}));
                        break;
                    }
                }
                seen
            });
            (tap, Some(relay))
        };
        let mut now = match &took {
            None => launch.clone(),
            Some(target) => runner::Launch {
                provider: &target.provider,
                prompt: &target.prompt,
                resume_id: None,
                choice: &target.choice,
                vendor: target.vendor.as_ref(),
                ..again.clone()
            },
        };
        #[cfg(unix)]
        if let Some(private_prompt) = &private_prompt {
            now.prompt = private_prompt;
            now.resume_id = None;
        }
        let (prompt, mut directory);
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
        }
        engine_ran = true;
        let ran = node.run(
            a,
            id,
            bot,
            now,
            prepared.managed.as_deref(),
            remote_tools.cloned().unwrap_or_default(),
            prepared.language,
            execute.clone(),
            stop_rx.clone(),
            sink,
        );
        result = ran.await;
        // What the engine found of the owner's key shows in settings.
        // Company keys are the entry's to check; local key-optional vendors never mark KEY_REJECTED.
        let active_vendor = took
            .as_ref()
            .map_or(vendor, |target| target.vendor.as_ref());
        if let Some(active) = active_vendor
            .filter(|vendor| !vendor.company && !providers::is_local_vendor(&vendor.id))
        {
            providers::key_outcome(a, &active.id, active.version, &result);
        }
        if let Some(relay) = relay {
            if took.is_some() {
                seen.push(json!({"type": "fallback"}));
            }
            // A lost relay must not look like an empty, safe transcript.
            seen.extend(
                relay
                    .await
                    .unwrap_or_else(|_| vec![json!({"truncated":true})]),
            );
        }
        let stopped = *stop_rx.borrow();
        let Some(mut target) = next_backup(&result, stopped, &mut reserve) else {
            break;
        };
        let reason = result
            .as_ref()
            .err()
            .and_then(|err| failover_reason(err))
            .unwrap_or("limited");
        if let Some(vendor) = target
            .vendor
            .as_mut()
            .filter(|vendor| vendor.key.starts_with("op://"))
        {
            match a.connectors.store.resolve(a, &vendor.key).await {
                Ok(resolved) => vendor.key = resolved,
                Err(error) => {
                    result = Err(error);
                    break;
                }
            }
        }
        target.prompt = match done_so_far_for(&seen, reason) {
            Ok(done) => done.map_or(target.prompt.clone(), |done| {
                format!("{}\n\n{done}", target.prompt)
            }),
            Err(error) => {
                result = Err(error);
                break;
            }
        };
        let from = took
            .as_ref()
            .map_or_else(|| provider.to_owned(), |was| was.provider.clone());
        let uses_cli = target.vendor.as_ref().is_none_or(|v| {
            target.provider != "gemini"
                && !runner::should_use_native_api_bridge_for_vendor(
                    &target.provider,
                    Some(&v.id),
                    runner::cli_installed(a, &target.provider),
                )
        });
        // If company models policy flipped on mid-turn, abort failover rather than reusing stale
        // personal target credentials or personal CLIs.
        let company_enforced = a.hooks.policy().company_models(a)
            && (prepared.computer.is_none() || !a.hooks.policy().shared(a));
        let moved = if company_enforced {
            false
        } else {
            let c = a.db.lock().unwrap();
            (!uses_cli || !a.cli.upgrading(&target.provider))
                && task_context::hand_to(&c, id, &target.provider).is_ok()
        };
        if !moved
            || tx
                .send((
                    "fallback".into(),
                    fallback_event(
                        &from,
                        from_vendor.as_deref(),
                        &target.provider,
                        target.vendor_name.as_deref(),
                        &target.choice,
                        reason,
                    ),
                ))
                .await
                .is_err()
        {
            break;
        }
        from_vendor = target.vendor_name.clone();
        if sandbox.is_some() {
            let _ = tx.send((runner::LINES_RESET.into(), Value::Null)).await;
        }
        took = Some(target);
    }
    (
        result,
        took.map(|target| target.provider),
        engine_ran && !*stop_rx.borrow(),
    )
}

#[allow(clippy::too_many_arguments)]
async fn execute_prepared_turn(
    a: &App,
    id: &str,
    bot: &str,
    meta: &mut WorkerTaskMeta,
    mut prepared: PreparedTurn,
    stop_rx: &watch::Receiver<bool>,
    tx: tokio::sync::mpsc::Sender<(String, Value)>,
) -> (Result<(), String>, Option<Option<hooks::Slot>>, bool) {
    let vendor = match std::mem::replace(&mut prepared.vendor, Ok(None)) {
        Ok(vendor) => vendor,
        Err(reason) => {
            drop(tx);
            return (Err(reason), None, false);
        }
    };
    let (mut tools, execute) = turn_tools(
        a,
        bot,
        id,
        prepared.traded.is_some(),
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
    // A run on another desktop (or a local warm Codex turn) needs the turn's tool schema list.
    let remote_tools = (prepared.computer.is_some()
        || (prepared.traded.is_none() && !a.hooks.policy().in_team(a)))
    .then(|| tools.clone());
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
        return (Err(reason), slot, false);
    }
    let lease = match (sandbox, slot.is_some()) {
        (_, false) => Err(runner::STOPPED.to_owned()),
        // An individual's edited rule does not push a new ceiling to this workbench.
        (_, true) if !actor_file_access(a, bot, id).is_ok_and(|live| live >= prepared.access) => {
            Err("排队期间成员的文件权限已变化，请重新发送消息。".to_owned())
        }
        #[cfg(unix)]
        (Some(run), _) => sandbox_lease(a, Some(id), run, None, tools, execute.clone()).await,
        _ => tool_proxy::ToolLease::start(tools, execute.clone(), Some(lease_file(a))).await,
    };
    let lease = match lease {
        Ok(lease) => lease,
        Err(e) => {
            drop(tx);
            return (
                Err(format!("Could not create the bot's tool connection: {e}")),
                slot,
                false,
            );
        }
    };
    lease.revoke_on_stop(stop_rx.clone());
    let vault_keys = if prepared.in_room || prepared.traded.is_some() || prepared.compact_mode {
        Default::default()
    } else {
        let app_keys = a.clone();
        let bot_keys_id = bot.to_owned();
        let task_keys_id = id.to_owned();
        match tokio::task::spawn_blocking(move || {
            vault::bot_keys(&app_keys, &bot_keys_id, &task_keys_id)
        })
        .await
        .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "保险箱暂不可用".into()))
        {
            Ok(Ok(keys)) => keys,
            Ok(Err(error)) | Err(error) => {
                drop(tx);
                return (Err(error.1), slot, false);
            }
        }
    };
    let kept_project = meta.project.clone();
    let kept = tokio::task::spawn_blocking(move || upgrade::kept_values(&kept_project))
        .await
        .unwrap_or_default();
    let data = a.data_dir();
    let origins = a.origins();
    let launch = runner::Launch {
        app: a,
        bot_id: Some(bot),
        provider: &meta.provider,
        project: &meta.project,
        prompt: &prepared.prompt,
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
        lease: lease.file(),
        permission_prompt: lease.has_permission_prompt(),
        redact: kept
            .into_iter()
            .chain(a.hooks.execution().vault_tokens(&vault_keys))
            .chain([lease.config().token.clone()])
            .collect(),
        vault_keys,
        managed_project: prepared.managed.as_deref(),
        review: false,
        plan_mode: prepared.plan_mode,
        compact_mode: prepared.compact_mode,
        traded: prepared.traded.map(|t| t.network),
        keep_awake: prepared.keep_awake,
        workspaces: &a.workspace_root,
        data: &data,
        origins: &origins,
        profile: &a.profile,
        run: sandbox,
        scoped_desktop_profile: None,
        team_desktop: false,
    };
    let again = launch.clone();
    let checkpoints =
        start_turn_checkpoints(a, id, bot, &data, meta, &prepared, team_workspace, sandbox).await;
    let _ = memory::capture_turn_baseline_async(a, bot, id).await;
    let backup = std::mem::take(&mut prepared.backup);
    let (result, took_provider, allow_compact_fallback) = run_turn_engine_loop(
        a,
        id,
        bot,
        &meta.provider,
        &meta.project,
        &prepared,
        vendor.as_ref(),
        &node,
        sandbox,
        team_workspace,
        remote_tools.as_ref(),
        &execute,
        launch,
        &again,
        backup,
        stop_rx,
        &tx,
    )
    .await;
    finish_turn_checkpoints(a, id, bot, &meta.project, sandbox, &again, checkpoints, &tx).await;
    drop(tx);
    if let Some(to) = took_provider {
        meta.provider = to;
    }
    drop(lease);
    #[cfg(unix)]
    if let Some(run) = sandbox {
        end_sandbox(a, Some(id), run).await;
    }
    (result, slot, allow_compact_fallback)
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
    let mut meta = load_worker_task_meta(a, id, bot);
    let Some(_project) = acquire_project_lock(a, &meta, &mut stop_rx).await else {
        return;
    };
    if *stop_rx.borrow() || !a.hooks.policy().ready(a) {
        return;
    }
    let Some(claimed) = claim_and_plan_turn(a, id, bot, &mut meta, &stop_rx) else {
        return;
    };
    let prepared = prepare_turn_launch(a, id, bot, &meta.provider, claimed).await;
    let (tx, writer) = spawn_writer(a, id);
    let (result, slot, allow_compact_fallback) =
        execute_prepared_turn(a, id, bot, &mut meta, prepared, &stop_rx, tx).await;
    // Release the slot only after the output writer has saved the final usage for the next turn.
    settle_turn(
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
    mut result: Result<(), String>,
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
            result = Err("Persisted output drain did not finish; inspect task events".into());
            allow_compact_fallback = false;
        }
    }
    let thread = bot_workbench::thread_of(&a.read_db(), id).unwrap_or_default();
    let _ = memory::record_turn_receipt_async(a, bot, &thread, id).await;
    let mut c = a.db.lock().unwrap();
    let _ = memory::settle(&c, bot, &thread);
    let status = match finish_task_with_fallback(a, &c, id, result, allow_compact_fallback) {
        Ok(status) => status,
        Err(error) => {
            drop(c);
            pause_for_storage_failure(a, &error);
            return;
        }
    };
    let mut reported = None;
    if let Some((_, recipient)) = status {
        reported = recipient;
        if !routines::settle(&c, id, provider) {
            rooms::react(&c, id, provider);
        }
        if let Err(e) = bot_workbench::drop_deltas(&c, Some(id)) {
            eprintln!("could not trim the finished run: {e}");
        }
    }
    let next = rooms::pass(a, &mut c, id);
    drop(c);
    if let Some(member) = next {
        bot_workbench::drain(a, &member);
    }
    if let Some(bot) = reported {
        bot_workbench::drain(a, &bot);
    }
}
