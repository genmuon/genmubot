//! What two Bots said to each other: the jobs one handed the other, and what came back.
use super::delegation::{busy, outcome, root, JOB};
use super::*;
use crate::upgrade::without_secrets;
use axum::extract::{Path, Query};
use axum::http::HeaderMap;

/// Jobs a first read gives, and the most any read gives.
const PAGE: i64 = 50;
const MOST: i64 = 500;

/// Marks the turns of a chat page that belong between Bots, so that the chat can keep them out of
/// what is said to the owner. `exchange`: part of a job another Bot handed this one. `reported`:
/// brings back what another Bot did. `asked`: the Bots a turn handed jobs to.
/// Jobs across workbenches (`relay`) and background runs carry none of them.
pub fn mark(c: &Connection, tasks: &mut [Value]) -> rusqlite::Result<()> {
    let ids = json!(tasks.iter().map(|t| &t["id"]).collect::<Vec<_>>()).to_string();
    let peer = |r: &rusqlite::Row| {
        Ok((
            r.get::<_, String>(0)?,
            json!({"bot": r.get::<_, String>(1)?, "name": r.get::<_, String>(2)?}),
            r.get::<_, String>(3)?,
        ))
    };
    let read = |sql: &str| -> rusqlite::Result<Vec<(String, Value, String)>> {
        let mut query = c.prepare_cached(sql)?;
        let rows = query.query_map([&ids], peer)?.collect();
        rows
    };
    let handed = read(
        "SELECT d.task_id,b.id,b.name,d.task_id FROM json_each(?1) i
         JOIN delegations d ON d.task_id=i.value JOIN tasks t ON t.id=d.task_id
         JOIN bots b ON b.id=d.from_bot WHERE b.id<>t.bot_id",
    )?;
    let reported = read(
        "SELECT m.task_id,b.id,b.name,done.id FROM json_each(?1) i
         JOIN bot_messages m ON m.task_id=i.value AND m.origin='report'
         JOIN tasks done ON done.id=json_extract(m.payload,'$.task_id')
         JOIN bots b ON b.id=done.bot_id WHERE b.id<>m.bot_id",
    )?;
    let asked = read(
        "SELECT d.parent_task,b.id,b.name,d.task_id FROM json_each(?1) i
         JOIN delegations d ON d.parent_task=i.value
         JOIN bot_messages m ON m.task_id=d.task_id AND m.origin='delegate'
         JOIN bots b ON b.id=m.bot_id ORDER BY d.rowid",
    )?;
    for task in tasks {
        let id = task["id"].as_str().unwrap_or_default().to_owned();
        for (field, found) in [("exchange", &handed), ("reported", &reported)] {
            if let Some((_, peer, job)) = found.iter().find(|(turn, ..)| *turn == id) {
                let mut peer = peer.clone();
                peer["job"] = root(c, job)?.into();
                task[field] = peer;
            }
        }
        let mut bots: Vec<Value> = Vec::new();
        for (_, peer, job) in asked.iter().filter(|(turn, ..)| *turn == id) {
            if !bots.iter().any(|b| b["bot"] == peer["bot"]) {
                let mut peer = peer.clone();
                peer["job"] = json!(job);
                bots.push(peer);
            }
        }
        if !bots.is_empty() {
            task["asked"] = bots.into();
        }
    }
    Ok(())
}

#[derive(serde::Deserialize)]
pub struct Page {
    /// How many of the newest jobs to give.
    limit: Option<i64>,
    /// A job that has to be among them, however old.
    job: Option<String>,
}

/// `GET /api/bots/{id}/exchanges/{peer}`: oldest first. The other Bot may be deleted by now.
pub async fn get_exchange(
    State(a): State<App>,
    Path((bot, peer)): Path<(String, String)>,
    Query(page): Query<Page>,
    headers: HeaderMap,
) -> ApiResult {
    let policy = a.hooks.policy();
    // Either side may have worked in a member's private tab, so on a team only an admin reads it.
    if policy.shared(&a) && !policy.admin(&headers) {
        return Err(unknown("找不到这段对话"));
    }
    if a.hooks.execution().purging(&a, &bot) || a.hooks.execution().purging(&a, &peer) {
        return Err(ApiError(
            StatusCode::CONFLICT,
            crate::bot_workbench::WORK_PURGING.into(),
        ));
    }
    let connection = a.read_db();
    let c = connection.unchecked_transaction()?;
    let alive: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM bots b LEFT JOIN bot_metadata m ON m.bot_id=b.id
         WHERE b.id=?1 AND m.deleted_at IS NULL)",
        [&bot],
        |r| r.get(0),
    )?;
    if !alive {
        return Err(unknown("找不到这个 Bot"));
    }
    // Later turns of a job copy `from_bot`; only the one that was handed it is a message.
    const JOBS: &str = "FROM delegations d
         JOIN bot_messages m ON m.task_id=d.task_id AND m.origin='delegate'
         JOIN tasks t ON t.id=d.task_id
         JOIN bot_chat_entries ce ON ce.task_id=t.id AND ce.kind='user_message'
         WHERE ((t.bot_id=?1 AND d.from_bot=?2) OR (t.bot_id=?2 AND d.from_bot=?1))";
    let since: i64 = c.query_row(
        &format!(
            "SELECT count(*) {JOBS} AND ce.id>=(SELECT id FROM bot_chat_entries
             WHERE task_id=?3 AND kind='user_message')"
        ),
        params![bot, peer, page.job],
        |r| r.get(0),
    )?;
    let limit = page.limit.unwrap_or(PAGE).max(since).clamp(1, MOST);
    let mut jobs = c
        .prepare(&format!(
            "SELECT t.id,t.bot_id,d.from_bot,t.prompt,ce.created_at {JOBS}
             ORDER BY ce.id DESC LIMIT ?3"
        ))?
        .query_map(params![bot, peer, limit + 1], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let older = jobs.len() as i64 > limit;
    jobs.truncate(limit as usize);
    let mut messages = Vec::with_capacity(jobs.len() * 2);
    for (job, worker, from, text, at) in jobs.into_iter().rev() {
        messages.push(json!({
            "id": job, "job": job, "bot": from, "text": without_secrets(&text), "created_at": at,
        }));
        messages.push(answer(&c, &job, &worker)?);
    }
    let bots = [&bot, &peer]
        .into_iter()
        .map(|id| face(&c, id))
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Json(json!({
        "bots": bots, "messages": messages, "older": older && limit < MOST, "limit": limit,
    })))
}

/// What `worker` says back on `job`: its own turn that goes on or ended last (one stopped in the
/// queue can be newer than the one that finished the job), with the files of all of them.
fn answer(c: &Connection, job: &str, worker: &str) -> rusqlite::Result<Value> {
    let (task, status): (String, String) = c.query_row(
        &format!(
            "{JOB} SELECT t.id,t.status FROM job JOIN tasks t ON t.id=job.id WHERE job.own
             AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id=t.id)
             ORDER BY t.status IN ('queued','running') DESC,
                      (SELECT max(e.id) FROM events e WHERE e.task_id=t.id
                       AND e.kind IN ('completed','failed','interrupted','stopped')) DESC,
                      t.rowid DESC LIMIT 1"
        ),
        [job],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    // A card on any turn of the job holds up the ones queued after it.
    let waiting: bool = c.query_row(
        &format!(
            "{JOB} SELECT EXISTS(SELECT 1 FROM job JOIN connector_actions a ON a.task_id=job.id
                                 WHERE job.own AND a.status IN ('pending','approved'))
             AND NOT EXISTS(SELECT 1 FROM job JOIN tasks t ON t.id=job.id
                            WHERE job.own AND t.status='running')"
        ),
        [job],
        |r| r.get(0),
    )?;
    let mut answer = json!({"id": format!("{job}:answer"), "job": job, "bot": worker});
    if waiting || matches!(status.as_str(), "queued" | "running") {
        answer["status"] = if waiting { "waiting" } else { "running" }.into();
        return Ok(answer);
    }
    let (provider, _, _) = crate::task_context::get(c, &task)?;
    let (outcome, said, _) = outcome(c, &task, &status, &provider, "", "")?;
    // A turn that failed can still have handed work out, and its answer starts another turn.
    answer["status"] = if outcome != "stopped" && busy(c, &task)? {
        "running".into()
    } else {
        outcome.into()
    };
    if answer["status"] == "completed" {
        // As the Bot wrote it, with its cards.
        let reply = crate::bot_workbench::last_reply(c, &task, &provider)?.unwrap_or(said);
        answer["text"] = without_secrets(&reply).into();
    } else if outcome != "stopped" && answer["status"] != "running" {
        let why = said.strip_prefix("未完成：").unwrap_or(&said);
        answer["reason"] = without_secrets(why).into();
    }
    answer["created_at"] = c
        .query_row(
            "SELECT created_at FROM events WHERE task_id=?1 ORDER BY id DESC LIMIT 1",
            [&task],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .into();
    let mut files: Vec<Value> = Vec::new();
    let mut sent = c.prepare_cached(&format!(
        "{JOB} SELECT e.data FROM events e JOIN job ON job.id=e.task_id AND job.own
         WHERE e.kind='bot_file' ORDER BY e.id"
    ))?;
    for data in sent.query_map([job], |r| r.get::<_, String>(0))? {
        let mut file = serde_json::from_str::<Value>(&data?).unwrap_or_default()["file"].take();
        if file.is_object() && !files.iter().any(|f| f["id"] == file["id"]) {
            file["bot_id"] = worker.into();
            files.push(file);
        }
    }
    if !files.is_empty() {
        answer["files"] = files.into();
    }
    Ok(answer)
}

/// The name and avatar of a Bot, deleted or not.
fn face(c: &Connection, bot: &str) -> rusqlite::Result<Value> {
    Ok(c.query_row(
        "SELECT b.name,m.avatar_shape,m.avatar_emoji,m.avatar_angle,m.avatar_body,m.avatar_face,
                m.avatar_material,m.is_main,b.provider
         FROM bots b LEFT JOIN bot_metadata m ON m.bot_id=b.id WHERE b.id=?1",
        [bot],
        |r| {
            Ok(json!({
                "id": bot, "name": r.get::<_, String>(0)?,
                "avatar_shape": r.get::<_, Option<String>>(1)?.unwrap_or_else(crate::bot_config::shape),
                "avatar_emoji": r.get::<_, Option<String>>(2)?.unwrap_or_else(crate::bot_config::emoji),
                "avatar_angle": r.get::<_, Option<i64>>(3)?.unwrap_or(crate::bot_config::ANGLE),
                "avatar_body": r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                "avatar_face": r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                "avatar_material": r.get::<_, Option<String>>(6)?.unwrap_or_default(),
                "main": r.get::<_, Option<i64>>(7)? == Some(1),
                "provider": r.get::<_, String>(8)?,
            }))
        },
    )
    .optional()?
    .unwrap_or_else(|| json!({"id": bot})))
}
