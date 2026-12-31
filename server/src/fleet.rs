//! Bots working together: one hands another a job and gets the reply back, each keeps to a
//! daily token cap, and the owner sees what all of them are doing.
use super::*;
use axum::routing::get;
use rusqlite::OptionalExtension;

pub mod background;
mod delegation;
mod exchange;
pub mod relay;

pub use delegation::active_descendants_batch;
pub use delegation::{
    active_descendants, ask, back, continue_in, delegated, descendants, lineage, scope, source,
    stopped,
};
pub(crate) use delegation::{chat_parents, handed};

pub use exchange::{get_exchange, mark as mark_exchanges};

pub fn init(c: &Connection) -> rusqlite::Result<()> {
    // A returned report is a descendant too, but does not owe another report.
    c.execute_batch("CREATE TABLE IF NOT EXISTS delegations(task_id TEXT PRIMARY KEY REFERENCES tasks(id),parent_task TEXT NOT NULL REFERENCES tasks(id),from_bot TEXT REFERENCES bots(id),hops INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS delegations_parent ON delegations(parent_task);")?;
    background::init(c)?;
    relay::init(c)
}

/// Reports the jobs held for work that ended without a report of its own: stopped by the owner,
/// interrupted by a restart, refused for want of tokens, or an approval that ran out. The caller
/// holds no database. Every queue drain and the scheduler's sweep call this.
pub fn release(a: &App) {
    if !a.accepting_work() {
        return;
    }
    let has_held = a
        .read_db()
        .prepare_cached("SELECT 1 FROM events WHERE kind='delegation_held' LIMIT 1")
        .and_then(|mut q| q.exists([]));
    if matches!(has_held, Ok(false)) {
        return;
    }
    let (mut askers, mut relayed, mut failed) = (Vec::new(), Vec::new(), Vec::new());
    // Each in a transaction of its own: one that cannot be reported does not keep the others.
    loop {
        let mut taken = None;
        let saved = (|| -> rusqlite::Result<bool> {
            let c = a.db();
            let tx = c.unchecked_transaction()?;
            let Some((task, status)) = delegation::take_held(&tx, &failed)? else {
                tx.commit()?;
                return Ok(false);
            };
            taken = Some(task.clone());
            let relay = relay::finished(&tx, &task, &status)?;
            let (provider, _, _) = crate::task_context::get(&tx, &task)?;
            let asker = back(a, &tx, &task, &status, &provider)?;
            tx.commit()?;
            relayed.extend(relay);
            askers.extend(asker);
            Ok(true)
        })();
        match (saved, taken) {
            (Ok(true), _) => {}
            (Ok(false), _) => break,
            (Err(e), taken) => {
                eprintln!("could not report a finished job: {e}");
                let Some(task) = taken else { break };
                failed.push(task);
            }
        }
    }
    for report in relayed {
        relay::send_back(a, report);
    }
    for bot in askers {
        a.sync.bump_chat(&bot);
        bot_workbench::drain(a, &bot);
    }
}

pub fn routes() -> Router<App> {
    Router::new().route("/api/bots/overview", get(overview))
}

type OtherRow = (String, String, String, bool, Option<std::path::PathBuf>);

fn collect_other_rows(c: &Connection, bot: &str) -> rusqlite::Result<Vec<OtherRow>> {
    // The protected bot and the workspace list must come from the same snapshot.
    let mut q = c.prepare_cached(&format!(
        "SELECT b.id,b.name,b.provider,
                EXISTS(SELECT 1 FROM tasks t WHERE t.bot_id=b.id AND t.status IN ('running','queued')
                       AND (t.status='running' OR ({}))),
                CASE WHEN b.id IS NOT (SELECT value FROM app_settings WHERE key=?3) THEN w.project END
         FROM bots b
         JOIN bot_metadata m ON m.bot_id=b.id
         LEFT JOIN managed_bot_workspaces w ON w.bot_id=b.id
         WHERE m.deleted_at IS NULL AND b.id<>?1 AND b.provider<>?2
         ORDER BY b.created_at",
        bot_workbench::READY,
    ))?;
    let rows = q.query_map(params![bot, rooms::PROVIDER, cat::KEY], |r| {
        let soul_path = r
            .get::<_, Option<String>>(4)?
            .map(|project| std::path::PathBuf::from(project).join("AGENTS.md"));
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, bool>(3)?,
            soul_path,
        ))
    })?;
    rows.collect()
}

fn finish_others(rows: Vec<OtherRow>) -> Vec<Value> {
    rows.into_iter()
        .map(|(id, name, provider, busy, soul_path)| {
            let summary = soul_path.as_deref().map(about_file).unwrap_or_default();
            json!({"about": summary, "id": id, "name": name, "provider": provider, "busy": busy})
        })
        .collect()
}

/// Everyone a bot can hand work to: not itself, not a room. `about` is the start of each one's
/// persona, so the asking bot can tell who suits a job.
pub fn others(c: &Connection, bot: &str) -> rusqlite::Result<Vec<Value>> {
    let rows = collect_other_rows(c, bot)?;
    Ok(finish_others(rows))
}

/// Collects candidate rows on `a.read_db()`, releases the database guard, then reads `AGENTS.md`.
pub(crate) fn others_in(a: &App, bot: &str) -> rusqlite::Result<Vec<Value>> {
    let rows = {
        let c = a.read_db();
        collect_other_rows(&c, bot)?
    };
    Ok(finish_others(rows))
}

/// Pure SQL `(id, name)` lookup for target resolution without reading `AGENTS.md` files from disk.
pub fn others_names(c: &Connection, bot: &str) -> rusqlite::Result<Vec<Value>> {
    let mut q = c.prepare_cached(
        "SELECT b.id, b.name FROM bots b
         JOIN bot_metadata m ON m.bot_id=b.id
         WHERE m.deleted_at IS NULL AND b.id<>?1 AND b.provider<>?2
         ORDER BY b.created_at",
    )?;
    let rows = q.query_map(params![bot, rooms::PROVIDER], |r| {
        Ok(json!({"id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?}))
    })?;
    rows.collect()
}

/// The first lines of a bot's `AGENTS.md`, headings and its Personality left out. A persona the
/// owner may not read (a special bot's, a bought bot's) stays unread here too.
fn about_file(path: &std::path::Path) -> String {
    let text = crate::personality::strip(&memory::read(path));
    let words = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect::<Vec<_>>()
        .join(" ");
    words.chars().take(200).collect()
}

/// Resolve only against the candidates in the caller's allowed workbench.
pub fn target<'a>(bots: &'a [Value], name: &str) -> Result<&'a Value, String> {
    bots.iter()
        .find(|bot| {
            bot["name"]
                .as_str()
                .is_some_and(|candidate| candidate.eq_ignore_ascii_case(name.trim()))
        })
        .ok_or_else(|| {
            let names = bots
                .iter()
                .filter_map(|bot| bot["name"].as_str())
                .collect::<Vec<_>>();
            format!("没有叫「{name}」的 Bot。可以联系：{}", names.join("、"))
        })
}

/// Tokens a bot has spent since local midnight, from what each CLI says a run cost. Cache reads
/// are left out: they are cheap and would make any cap meaningless.
fn measured_today(c: &Connection, bot: &str) -> (i64, bool) {
    c.prepare_cached(
        "SELECT COALESCE(SUM(CASE json_extract(e.data,'$.type')
            WHEN 'turn.completed' THEN COALESCE(json_extract(e.data,'$.usage.input_tokens'),0)-COALESCE(json_extract(e.data,'$.usage.cached_input_tokens'),0)+COALESCE(json_extract(e.data,'$.usage.output_tokens'),0)
            ELSE COALESCE(json_extract(e.data,'$.usage.input_tokens'),0)+COALESCE(json_extract(e.data,'$.usage.cache_creation_input_tokens'),0)+COALESCE(json_extract(e.data,'$.usage.output_tokens'),0) END),0),
           COUNT(CASE WHEN json_type(e.data,'$.usage.reported_cache_read_tokens')='integer' THEN 1 END) > 0
         FROM events e JOIN tasks t ON t.id=e.task_id
         WHERE t.bot_id=?1 AND t.created_at>=strftime('%Y-%m-%dT%H:%M:%fZ','now','localtime','start of day','utc')
           AND e.kind='output' AND json_extract(e.data,'$.type') IN ('result','turn.completed')",
    )
    .and_then(|mut q| q.query_row([bot], |r| Ok((r.get(0)?, r.get(1)?))))
    .unwrap_or_default()
}

pub fn tokens_today(c: &Connection, bot: &str) -> i64 {
    measured_today(c, bot).0
}

pub fn cap(c: &Connection, bot: &str) -> Option<i64> {
    c.prepare_cached("SELECT daily_tokens FROM bot_metadata WHERE bot_id=?1")
        .and_then(|mut q| q.query_row([bot], |r| r.get(0)))
        .ok()
        .flatten()
}

/// Said in place of running, once the bot has spent today's allowance. In the team Bots'
/// workbench (`team`) an admin raises the cap in Company -> Usage, not in the Bot's settings.
pub fn over_cap(c: &Connection, bot: &str, team: bool) -> Option<String> {
    let cap = cap(c, bot)?;
    (tokens_today(c, bot) >= cap).then(|| {
        let line = if team {
            "今天的用量到上限了，明天自动恢复，也可以请管理员在 公司 → 用量 里调高上限"
        } else {
            "今天的用量到上限了，明天自动恢复，也可以在 Bot 设置里调高上限"
        };
        line.to_owned()
    })
}

fn measured_today_all(c: &Connection) -> rusqlite::Result<HashMap<String, (i64, bool)>> {
    let mut q = c.prepare_cached(
        "SELECT t.bot_id,
                COALESCE(SUM(CASE json_extract(e.data,'$.type')
                    WHEN 'turn.completed' THEN COALESCE(json_extract(e.data,'$.usage.input_tokens'),0)-COALESCE(json_extract(e.data,'$.usage.cached_input_tokens'),0)+COALESCE(json_extract(e.data,'$.usage.output_tokens'),0)
                    ELSE COALESCE(json_extract(e.data,'$.usage.input_tokens'),0)+COALESCE(json_extract(e.data,'$.usage.cache_creation_input_tokens'),0)+COALESCE(json_extract(e.data,'$.usage.output_tokens'),0) END),0),
                COUNT(CASE WHEN json_type(e.data,'$.usage.reported_cache_read_tokens')='integer' THEN 1 END) > 0
         FROM events e JOIN tasks t ON t.id=e.task_id
         WHERE t.created_at>=strftime('%Y-%m-%dT%H:%M:%fZ','now','localtime','start of day','utc')
           AND e.kind='output' AND json_extract(e.data,'$.type') IN ('result','turn.completed')
         GROUP BY t.bot_id",
    )?;
    let mut out = HashMap::new();
    let mut rows = q.query([])?;
    while let Some(r) = rows.next()? {
        out.insert(r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?));
    }
    Ok(out)
}

async fn overview(State(a): State<App>) -> ApiResult {
    let c = a.read_db();
    let mut q = c.prepare_cached(
        "SELECT b.id,b.name,
                (SELECT prompt FROM tasks WHERE bot_id=b.id AND status='running' ORDER BY created_at DESC LIMIT 1),
                (SELECT count(*) FROM tasks WHERE bot_id=b.id AND status='queued'),
                (SELECT count(*) FROM tasks WHERE bot_id=b.id AND status IN ('completed','failed') AND created_at>=strftime('%Y-%m-%dT%H:%M:%fZ','now','localtime','start of day','utc')),
                b.provider,
                m.daily_tokens
         FROM bots b JOIN bot_metadata m ON m.bot_id=b.id
         WHERE m.deleted_at IS NULL AND b.provider<>?1
         ORDER BY b.created_at",
    )?;
    let rows = q
        .query_map([rooms::PROVIDER], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, Option<i64>>(6)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let pending = approvals::pending_counts(&c)?;
    let today_usage = measured_today_all(&c).unwrap_or_default();
    let mut bots = Vec::with_capacity(rows.len());
    for (id, name, doing, queued, runs, provider, cap) in rows {
        let (tokens, measured) = today_usage.get(&id).copied().unwrap_or_default();
        let tokens_known = provider != "antigravity" || tokens > 0 || measured;
        bots.push(json!({
            "id": id,
            "name": name,
            "doing": doing.map(|text| text.replace(['\r', '\n'], " ").chars().take(80).collect::<String>()),
            "queued": queued,
            "waiting": pending.get(&id).copied().unwrap_or_default(),
            "runs": runs,
            "tokens": tokens,
            "tokens_known": tokens_known,
            "provider": provider,
            "cap": cap,
        }));
    }
    Ok(Json(json!({ "bots": bots })))
}

#[cfg(test)]
mod tests;
