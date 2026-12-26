//! Widgets: small programs the bots write for the owner, drawn by each client with its own
//! parts. The rules a program runs under live in `widget/prelude.js`; see docs/widgets.md.
use super::*;
use genmubot_widget::{canonical_json, Manifest, Widget};
use rusqlite::OptionalExtension;
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

const NAME_LIMIT: usize = 24;
const ISLAND_SAFETY_LIMIT: usize = 64;
pub const DATA_LIMIT: usize = 256 * 1024;
const SOURCE_LIMIT: usize = 1024 * 1024;
const SECRET_LIMIT: usize = 4096;
const REMINDER_SECONDS: i64 = 60;
const REMINDERS_A_RUN: usize = 3;
const REMINDERS_HELD: usize = 20;
const SCHEDULE_ERROR_LIMIT: usize = 240;
const CAP_HASH_PREFIX: &str = "cap:";
pub const WIDGETS_DISABLED: &str = "这个 Bot 未获准使用挂件";
const RESERVED: [&str; 2] = ["交易", "Bot"];

fn not_found() -> ApiError {
    ApiError(StatusCode::NOT_FOUND, "找不到这个挂件".into())
}
fn forbidden(msg: impl Into<String>) -> ApiError {
    ApiError(StatusCode::FORBIDDEN, msg.into())
}
fn parse_json(raw: Option<String>) -> Value {
    raw.and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null)
}
fn sha16(s: &str) -> String {
    format!("{:x}", Sha256::digest(s))[..16].to_owned()
}
fn host(url: &str) -> Option<String> {
    reqwest::Url::parse(url).ok()?.host_str().map(str::to_owned)
}

#[derive(Default)]
struct ScheduleErrorStore {
    errors: Mutex<HashMap<String, String>>,
    rev: AtomicU64,
}

/// Latest scrubbed runtime error from each widget's background `schedule`, plus the cached
/// authorized in-process router for `own::read`/`own::write`.
#[derive(Default)]
pub struct ScheduleErrors {
    inner: Arc<ScheduleErrorStore>,
    own_router: std::sync::RwLock<Option<(usize, usize, Router)>>,
}
impl ScheduleErrors {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, String>> {
        self.inner.errors.lock().unwrap_or_else(|p| p.into_inner())
    }
    pub fn revision(&self) -> u64 {
        self.inner.rev.load(Ordering::SeqCst)
    }
    pub fn record(&self, id: &str, error: &str) {
        let s: String = if crate::chat_secrets::contains(error.as_bytes()) {
            "[redacted]".into()
        } else {
            error.trim().chars().take(SCHEDULE_ERROR_LIMIT).collect()
        };
        if !s.is_empty() {
            self.lock().insert(id.to_owned(), s);
            self.inner.rev.fetch_add(1, Ordering::SeqCst);
        }
    }
    pub fn clear(&self, id: &str) {
        if self.lock().remove(id).is_some() {
            self.inner.rev.fetch_add(1, Ordering::SeqCst);
        }
    }
    pub fn get(&self, id: &str) -> Option<String> {
        self.lock().get(id).cloned()
    }
    pub(crate) fn own_router(&self, a: &App) -> Router {
        let key = (
            Arc::as_ptr(&a.db) as usize,
            Arc::as_ptr(&a.hooks) as *const () as usize,
        );
        if let Some((db, h, r)) = self.own_router.read().unwrap().as_ref() {
            if (*db, *h) == key {
                return r.clone();
            }
        }
        let mut state = a.clone();
        state.schedule_errors = Arc::new(Self {
            inner: self.inner.clone(),
            own_router: Default::default(),
        });
        let router = a
            .hooks
            .lifecycle()
            .authorize_workbench_routes(&state, business_router(&state, Router::new()))
            .with_state(state);
        *self.own_router.write().unwrap() = Some((key.0, key.1, router.clone()));
        router
    }
}

#[derive(Default)]
pub struct Reminders(Mutex<(i64, std::collections::VecDeque<(i64, Value)>)>);
impl Reminders {
    fn add(&self, bot: &str, notices: &Value, now: i64) {
        let cut = |v: &Value, n| v.as_str().unwrap_or("").chars().take(n).collect::<String>();
        let mut h = self.0.lock().unwrap();
        for n in notices
            .as_array()
            .into_iter()
            .flatten()
            .take(REMINDERS_A_RUN)
        {
            h.0 = (h.0 + 1).max(now * 1000);
            let seq = h.0;
            h.1.push_back((now, json!({"seq": seq, "bot": bot, "title": cut(&n["title"], 80), "body": cut(&n["body"], 240)})));
        }
        while h.1.len() > REMINDERS_HELD {
            h.1.pop_front();
        }
    }
    pub fn is_empty(&self) -> bool {
        self.0.lock().unwrap().1.is_empty()
    }
    pub fn fresh(&self, now: i64) -> Vec<Value> {
        let mut h = self.0.lock().unwrap();
        h.1.retain(|(at, _)| now - at < REMINDER_SECONDS);
        h.1.iter().map(|(_, r)| r.clone()).collect()
    }
}

pub fn init(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS islands(id TEXT PRIMARY KEY,bot_id TEXT NOT NULL REFERENCES bots(id),name TEXT NOT NULL,code TEXT NOT NULL,version TEXT NOT NULL,created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),data TEXT,emoji TEXT,pinned INTEGER NOT NULL DEFAULT 0,kind TEXT,manifest TEXT,granted TEXT,data_version TEXT NOT NULL DEFAULT '');
         CREATE INDEX IF NOT EXISTS idx_islands_bot ON islands(bot_id);
         CREATE TABLE IF NOT EXISTS pop_mail_reads(mailbox TEXT NOT NULL,uid TEXT NOT NULL,PRIMARY KEY(mailbox,uid));",
    )?;
    let has_dv = c
        .prepare("PRAGMA table_info(islands)")?
        .query_map([], |r| r.get::<_, String>(1))?
        .any(|r| matches!(r, Ok(col) if col == "data_version"));
    if !has_dv {
        c.execute_batch("ALTER TABLE islands ADD COLUMN data_version TEXT NOT NULL DEFAULT '';")?;
    }
    Ok(())
}

pub fn asks(manifest: &Value) -> Vec<String> {
    let sources: Vec<&Value> = manifest["sources"]
        .as_object()
        .map(|s| s.values().collect())
        .unwrap_or_default();
    let needs: Vec<&str> = manifest["needs"]
        .as_array()
        .map(|n| n.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let src_host = |s: &&Value| s["get"].as_str().or(s["post"].as_str()).and_then(host);
    let mut hosts: Vec<_> = sources.iter().filter_map(src_host).collect();
    let mut out = own::asks(&sources);
    if needs.is_empty()
        && out.is_empty()
        && !(sources.iter().any(|s| s["connector"].is_string()) && !hosts.is_empty())
    {
        return vec![];
    }
    out.extend(
        sources
            .iter()
            .filter_map(|s| s["connector"].as_str())
            .filter(|c| *c != own::CONNECTOR)
            .map(|c| format!("读取你的 {c}")),
    );
    hosts.sort();
    hosts.dedup();
    out.extend(hosts.into_iter().map(|h| format!("访问 {h}")));
    for need in needs {
        if let Some(name) = need.strip_prefix("secret:") {
            let needle = format!("{{secret:{name}}}");
            let to: Vec<_> = sources
                .iter()
                .filter(|s| s["headers"].to_string().contains(&needle))
                .filter_map(src_host)
                .collect();
            out.push(format!("使用你填的「{name}」，只发给 {}", to.join("、")));
        } else if need == "schedule" {
            out.push(format!(
                "每 {} 分钟在后台运行一次，可能给你发提醒",
                schedule_seconds(manifest) / 60
            ));
        }
    }
    out
}

/// How often a widget runs in the background. The interval may be computed and not whole.
fn schedule_seconds(manifest: &Value) -> u64 {
    let every = manifest["schedule"]["every"].as_f64().unwrap_or(0.0);
    every.max(300.0) as u64
}

/// By the wall clock: a computer asleep in between has not stopped the interval. A last run in
/// the future means the clock was set back.
fn schedule_due(last: Option<&SystemTime>, every: u64) -> bool {
    last.is_none_or(|t| t.elapsed().unwrap_or(Duration::MAX).as_secs() >= every)
}

pub fn capability_hash(manifest: &Value) -> String {
    let mut needs: Vec<_> = manifest["needs"]
        .as_array()
        .into_iter()
        .flatten()
        .map(canonical_json)
        .collect();
    needs.sort();
    needs.dedup();
    let sources = manifest
        .get("sources")
        .filter(|v| v.is_object())
        .map_or_else(|| "{}".into(), canonical_json);
    let schedule = manifest
        .get("schedule")
        .filter(|v| !v.is_null())
        .map_or_else(|| "null".into(), canonical_json);
    format!(
        "{CAP_HASH_PREFIX}{}",
        sha16(&format!(
            "{{\"needs\":[{}],\"schedule\":{schedule},\"sources\":{sources}}}",
            needs.join(",")
        ))
    )
}

fn is_granted(m: &Value, ver: &str, granted: Option<&str>) -> bool {
    match granted {
        Some(g) if g.starts_with(CAP_HASH_PREFIX) => g == capability_hash(m),
        Some(g) => g == ver,
        None => false,
    }
}
fn data_version(data: Option<&str>) -> String {
    data.filter(|r| !r.is_empty() && *r != "null")
        .map_or_else(String::new, sha16)
}
fn approval(m: &Value, ver: &str, granted: Option<&str>) -> Value {
    let asks = asks(m);
    json!({"needed": !asks.is_empty(), "granted": asks.is_empty() || is_granted(m, ver, granted), "asks": asks})
}
fn secret_names(m: &Value) -> Vec<String> {
    m["needs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|n| n.as_str()?.strip_prefix("secret:").map(str::to_owned))
        .collect()
}
pub fn secret_key(id: &str) -> String {
    format!("widget:{id}")
}
fn validate_manifest(m: &Value) -> Result<(), String> {
    // An address the client cannot use fails when it is saved, not at the first fetch.
    for (name, source) in Manifest::parse(m)?.sources {
        let url = source["get"].as_str().or(source["post"].as_str());
        if source["connector"].is_null() && url.and_then(host).is_none() {
            return Err(format!(
                "Source {name}: give get or post with an https:// address"
            ));
        }
    }
    Ok(())
}

fn check_name(name: &str) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > NAME_LIMIT {
        return Err(format!(
            "An island needs a name of up to {NAME_LIMIT} characters"
        ));
    }
    if RESERVED.iter().any(|r| r.eq_ignore_ascii_case(name)) {
        return Err(format!("{name} is the app's own island; pick another name"));
    }
    Ok(())
}
fn check_connectors(manifest: &Value, exists: impl Fn(&str) -> bool) -> Result<(), String> {
    let sources: Vec<&Value> = manifest["sources"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(_, v)| v)
        .collect();
    own::check(&sources)?;
    if let Some(id) = sources
        .iter()
        .filter_map(|s| s["connector"].as_str())
        .find(|id| *id != own::CONNECTOR && !exists(id))
    {
        return Err(format!(
            "There is no connector {id}; connector_list names them"
        ));
    }
    Ok(())
}
pub fn check(name: &str, code: &str) -> Result<Value, String> {
    check_name(name)?;
    let manifest = Widget::load(code)?.manifest().clone();
    validate_manifest(&manifest)?;
    check_connectors(&manifest, connectors::known)?;
    Ok(manifest)
}
fn require_widget_use(c: &Connection, bot: &str) -> Result<(), ApiError> {
    bot_config::widgets_enabled(c, bot)
        .then_some(())
        .ok_or_else(|| forbidden(WIDGETS_DISABLED))
}
fn base_ctx(a: &App, bot: &str, island: &str) -> Value {
    let c = a.read_db();
    let locale = settings::language(&c).map_or("zh", |(code, _)| code);
    json!({"data": {}, "errors": {}, "kept": null, "locale": locale, "currency": settings::currency(&c), "bot_id": bot, "island_id": island})
}
fn connector_get_request(connector: &str, path: &str) -> Result<connectors::Request, String> {
    let u = reqwest::Url::parse(&format!("http://x{path}")).map_err(|e| e.to_string())?;
    let query = u
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), json!(v)))
        .collect();
    Ok(connectors::Request {
        connector: connector.to_owned(),
        method: "GET".into(),
        path: u.path().to_owned(),
        query,
        body: None,
    })
}

fn list_inner(
    a: &App,
    c: &Connection,
    bot: Option<&str>,
    with_secrets: bool,
) -> rusqlite::Result<Value> {
    let mut q = c.prepare(
        "SELECT id,bot_id,name,version,emoji,pinned,kind,manifest,granted,
                CASE WHEN data_version<>'' THEN data_version ELSE '' END,
                CASE WHEN data_version<>'' OR data IS NULL OR data='' OR data='null' THEN NULL ELSE data END
         FROM islands WHERE ?1 IS NULL OR bot_id=?1 ORDER BY pinned DESC,created_at,rowid",
    )?;
    let islands = q.query_map([bot], |r| {
        let (id, ver, manifest, granted, kind): (String, String, Value, Option<String>, Option<String>) =
            (r.get(0)?, r.get(3)?, parse_json(r.get(7)?), r.get(8)?, r.get(6)?);
        let dv: String = r.get(9)?;
        let dv = if !dv.is_empty() { dv } else { data_version(r.get::<_, Option<String>>(10)?.as_deref()) };
        let mut row = json!({
            "frozen": false, "approval": approval(&manifest, &ver, granted.as_deref()),
            "id": id, "bot_id": r.get::<_, String>(1)?, "name": r.get::<_, String>(2)?, "version": ver,
            "data_version": dv, "emoji": r.get::<_, Option<String>>(4)?, "pinned": r.get::<_, bool>(5)?, "kind": kind
        });
        if let Some(error) = a.schedule_errors.get(&id) { row["schedule_error"] = json!(error); }
        if with_secrets {
            if kind.as_deref() == Some("mail") { row["mail_changes"] = json!(mail::changes(&a.connectors.store, &id)); }
            let names = secret_names(&manifest);
            if !names.is_empty() {
                let filled = a.connectors.store.get(&secret_key(&id)).map(|e| e.fields).unwrap_or_default();
                row["secrets"] = names.into_iter().map(|n| { let set = filled.contains_key(&n); (n, json!(set)) }).collect::<serde_json::Map<_, _>>().into();
            }
        }
        row["manifest"] = manifest;
        Ok(row)
    })?.collect::<Result<Vec<_>, _>>()?;
    Ok(json!({"islands": islands}))
}

pub fn list(a: &crate::App, c: &Connection, bot: Option<&str>) -> rusqlite::Result<Value> {
    list_inner(a, c, bot, false)
}

fn read_island(
    a: &App,
    c: &Connection,
    bot: &str,
    id: &str,
    cross: bool,
) -> Result<Value, ApiError> {
    let (owner, name, code, data): (String, String, String, Option<String>) = c
        .query_row(
            "SELECT bot_id,name,code,data FROM islands WHERE id=?1 AND kind IS NULL",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?
        .ok_or_else(not_found)?;
    let owned = owner == bot;
    if !owned
        && !(cross
            && !a.hooks.policy().shared(a)
            && !special::is(c, bot)?
            && !special::is(c, &owner)?)
    {
        return Err(not_found());
    }
    Ok(
        json!({"id": id, "owner_bot_id": owner, "owned_by_self": owned, "name": name, "code": code, "data": data.and_then(|s| serde_json::from_str::<Value>(&s).ok())}),
    )
}
#[cfg(test)]
pub fn read(a: &App, c: &Connection, bot: &str, id: &str) -> Result<Value, ApiError> {
    read_island(a, c, bot, id, false)
}
pub fn read_for_task(
    a: &App,
    c: &Connection,
    bot: &str,
    task: &str,
    id: &str,
) -> Result<Value, ApiError> {
    read_island(
        a,
        c,
        bot,
        id,
        bot_workbench::mentions::widget_mentioned_for_task(c, task, id)?,
    )
}
pub fn save(
    a: &App,
    c: &Connection,
    bot: &str,
    id: Option<&str>,
    name: &str,
    code: &str,
) -> Result<Value, ApiError> {
    require_widget_use(c, bot)?;
    save_validated(a, c, bot, id, name, code, check(name, code).map_err(bad)?)
}
pub fn save_validated(
    a: &App,
    c: &Connection,
    bot: &str,
    id: Option<&str>,
    name: &str,
    code: &str,
    manifest_val: Value,
) -> Result<Value, ApiError> {
    require_widget_use(c, bot)?;
    let (manifest, name, version) = (manifest_val.to_string(), name.trim(), sha16(code));
    let id = if let Some(id) = id {
        let s = stored(c, id)?;
        if s.bot != bot {
            return Err(not_found());
        }
        let new_cap = capability_hash(&manifest_val);
        let kept_grant = (new_cap == capability_hash(&s.manifest)
            && is_granted(&s.manifest, &s.version, s.granted.as_deref()))
        .then_some(new_cap.as_str());
        c.execute("UPDATE islands SET name=?3,code=?4,version=?5,manifest=?6,granted=?7 WHERE id=?1 AND bot_id=?2 AND kind IS NULL", params![id, bot, name, code, version, manifest, kept_grant])?;
        a.schedule_errors.clear(id);
        id.to_owned()
    } else {
        let id = add(a, c, bot, name, None)?;
        c.execute(
            "UPDATE islands SET code=?2,version=?3,manifest=?4 WHERE id=?1",
            params![id, code, version, manifest],
        )?;
        id
    };
    a.sync.bump_islands();
    Ok(json!({"id": id, "version": version}))
}

fn update_kept(
    a: &App,
    c: &Connection,
    id: &str,
    bot: Option<&str>,
    serialized: &str,
) -> rusqlite::Result<(usize, String)> {
    let dv = data_version(Some(serialized));
    let saved = c.execute("UPDATE islands SET data=?3,data_version=?4 WHERE id=?1 AND (?2 IS NULL OR bot_id=?2) AND kind IS NULL", params![id, bot, serialized, dv])?;
    if saved == 1 {
        a.sync.bump_islands();
    }
    Ok((saved, dv))
}

pub fn patch_data(
    a: &App,
    c: &Connection,
    bot: &str,
    id: &str,
    patch: &serde_json::Map<String, Value>,
    replace: bool,
) -> Result<Value, String> {
    require_widget_use(c, bot).map_err(|e| e.1)?;
    let s = stored(c, id).map_err(|e| e.1)?;
    if s.bot != bot {
        return Err("找不到这个挂件".into());
    }
    let next = if replace {
        Value::Object(patch.clone())
    } else {
        let mut base =
            match s.kept() {
                None | Some(Value::Null) => serde_json::Map::new(),
                Some(Value::Object(map)) => map,
                Some(_) => return Err(
                    "Existing widget data is not a JSON object; pass replace: true to overwrite it"
                        .into(),
                ),
            };
        base.extend(patch.iter().map(|(k, v)| (k.clone(), v.clone())));
        Value::Object(base)
    };
    let serialized = next.to_string();
    if serialized.len() > DATA_LIMIT {
        return Err(format!(
            "Widget data exceeds the {} KB limit",
            DATA_LIMIT / 1024
        ));
    }
    let (_, dv) = update_kept(a, c, id, Some(bot), &serialized).map_err(|e| e.to_string())?;
    Ok(json!({"ok": true, "id": id, "data_version": dv}))
}

pub fn add(
    a: &App,
    c: &Connection,
    bot: &str,
    name: &str,
    kind: Option<&str>,
) -> Result<String, ApiError> {
    if kind.is_none()
        && c.query_row("SELECT COUNT(*) FROM islands WHERE kind IS NULL", [], |r| {
            r.get::<_, i64>(0)
        })? as usize
            >= ISLAND_SAFETY_LIMIT
    {
        return Err(bad("挂件数量已达安全上限，请先删除不需要的挂件。"));
    }
    let id = Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO islands(id,bot_id,name,code,version,kind) VALUES(?1,?2,?3,'',?4,?5)",
        params![id, bot, name, kind.unwrap_or("new"), kind],
    )?;
    a.sync.bump_islands();
    if a.hooks.telemetry().enabled(a) {
        let wk = match kind {
            Some("mail") => "mail",
            Some("github" | "team-github") => "github",
            _ => "custom_bot",
        };
        a.hooks.telemetry().track(
            a,
            "widget.activated",
            json!({"widget_kind": wk, "surface": "sidebar"}),
        );
        a.hooks.telemetry().update_user(
            a,
            "user_set",
            json!({"desktop_widgets_count": crate::hooks::count_saved_widgets(c)}),
        );
    }
    Ok(id)
}

pub fn remove(c: &Connection, bot: Option<&str>, id: &str) -> rusqlite::Result<Value> {
    let n = c.execute(
        "DELETE FROM islands WHERE id=?1 AND (?2 IS NULL OR (bot_id=?2 AND kind IS NULL))",
        params![id, bot],
    )?;
    Ok(json!({"deleted": n == 1}))
}

async fn fetch_many(
    a: &App,
    bot: &str,
    island: &str,
    sources: Vec<(String, Value)>,
    manifest: &Value,
) -> Result<
    (
        serde_json::Map<String, Value>,
        serde_json::Map<String, Value>,
    ),
    String,
> {
    let mut set = tokio::task::JoinSet::new();
    for (name, source) in sources {
        let (a, bot, island, manifest) = (
            a.clone(),
            bot.to_owned(),
            island.to_owned(),
            manifest.clone(),
        );
        set.spawn(async move { (name, fetch(&a, &bot, &island, &source, &manifest).await) });
    }
    let (mut data, mut errors) = (serde_json::Map::new(), serde_json::Map::new());
    while let Some(res) = set.join_next().await {
        match res.map_err(|e| e.to_string())? {
            (k, Ok(v)) => {
                data.insert(k, v);
            }
            (k, Err(e)) => {
                errors.insert(k, json!(e.1));
            }
        }
    }
    Ok((data, errors))
}

#[cfg(test)]
pub async fn try_out(a: &App, bot: &str, name: &str, code: &str) -> Result<Value, String> {
    try_out_inner(a, bot, None, name, code)
        .await
        .map(|(r, _)| r)
}
pub async fn try_out_for_task(
    a: &App,
    bot: &str,
    task: &str,
    starting: Option<Vec<String>>,
    name: &str,
    code: &str,
) -> Result<(Value, Value), String> {
    try_out_inner(a, bot, Some((task, starting)), name, code).await
}

async fn try_out_inner(
    a: &App,
    bot: &str,
    task_scope: Option<(&str, Option<Vec<String>>)>,
    name: &str,
    code: &str,
) -> Result<(Value, Value), String> {
    require_widget_use(&a.read_db(), bot).map_err(|e| e.1)?;
    check_name(name)?;
    let mut ctx = base_ctx(a, bot, "");
    let (connectors, shared_task) = (
        a.connectors.clone(),
        task_scope.is_some() && a.hooks.policy().shared(a),
    );
    let (code_init, empty_ctx) = (code.to_owned(), ctx.clone());
    let (manifest, fast_tree) = tokio::task::spawn_blocking(move || {
        let w = Widget::load(&code_init)?;
        let manifest = w.manifest().clone();
        validate_manifest(&manifest)?;
        check_connectors(&manifest, |id| connectors.exists(id))?;
        let sources = manifest["sources"].as_object();
        if shared_task
            && sources.into_iter().flatten().any(|(_, s)| {
                s["connector"]
                    .as_str()
                    .is_some_and(|c| c != own::CONNECTOR && crate::connectors::added(c))
            })
        {
            return Err("团队自定义连接器不能在挂件中使用。".into());
        }
        w.set(&empty_ctx)?;
        if sources.is_none_or(|s| s.is_empty()) {
            let tree = w.render()?;
            w.exercise()?;
            return Ok::<_, String>((manifest, Some(tree)));
        }
        w.render().map_err(|e| {
            format!("The view fails before the sources answer (data is empty): {e}")
        })?;
        Ok((manifest, None))
    })
    .await
    .map_err(|e| e.to_string())??;

    let (mut errors, mut skipped, mut shapes) =
        (serde_json::Map::new(), vec![], serde_json::Map::new());
    let tree = match fast_tree {
        Some(tree) => tree,
        None => {
            let sources = manifest["sources"].as_object();
            let public = manifest["private"] != true && asks(&manifest).is_empty();
            let scope = match task_scope {
                Some((task, starting)) => {
                    let c = a.read_db();
                    Some((
                        task,
                        fleet::delegated(&c, task),
                        bot_tools::connectors_for_task(a, &c, task, starting)?,
                    ))
                }
                None => None,
            };
            let mut to_fetch = Vec::new();
            for (sname, src) in sources.into_iter().flatten() {
                let conn = src["connector"].as_str().filter(|c| *c != own::CONNECTOR);
                let blocked = match (&scope, conn) {
                    (Some((task, del, allowed)), Some(c)) => {
                        *del || bot_tools::permitted(a, allowed.as_deref(), c).is_err()
                            || bot_tools::repos_open(
                                &a.read_db(),
                                task,
                                &connector_get_request(c, src["get"].as_str().unwrap_or("/"))?,
                            )
                            .is_err()
                    }
                    _ => false,
                };
                if !public || blocked {
                    if src["connector"] == own::CONNECTOR {
                        if let Some(sh) = src["get"].as_str().and_then(own::shape) {
                            shapes.insert(sname.clone(), sh);
                        }
                    }
                    skipped.push(sname.clone());
                } else {
                    to_fetch.push((sname.clone(), src.clone()));
                }
            }
            let data;
            (data, errors) = fetch_many(a, bot, "", to_fetch, &manifest).await?;
            let mut err_ctx = ctx.clone();
            err_ctx["errors"] = Value::Object(
                sources
                    .into_iter()
                    .flatten()
                    .map(|(n, _)| (n.clone(), json!("Source failed")))
                    .collect(),
            );
            (ctx["data"], ctx["errors"]) = (Value::Object(data), Value::Object(errors.clone()));
            let code = code.to_owned();
            tokio::task::spawn_blocking(move || {
                let w = Widget::load(&code)?;
                w.set(&err_ctx)?;
                w.render().map_err(|e| format!("The view fails when a source fails (errors[name] is set, data[name] is undefined): {e}"))?;
                drop(w);
                let w = Widget::load(&code)?;
                w.set(&ctx)?;
                let tree = w.render()?;
                w.exercise()?;
                Ok::<_, String>(tree)
            }).await.map_err(|e| e.to_string())??
        }
    };

    let mut lines = vec![];
    outline(&tree, 0, &mut lines);
    let mut report = json!({"preview": lines.join("\n")});
    let asks = asks(&manifest);
    if !asks.is_empty() {
        report["owner_will_be_asked"] = json!(asks);
    }
    if !errors.is_empty() {
        report["source_errors"] = Value::Object(errors);
    }
    if !skipped.is_empty() {
        report["empty_in_try_out"] = json!(skipped);
    }
    if !shapes.is_empty() {
        report["data_shape"] = Value::Object(shapes);
    }
    Ok((report, manifest))
}

pub fn outline(node: &Value, depth: usize, lines: &mut Vec<String>) {
    if lines.len() >= 120 {
        return;
    }
    let p = &node["p"];
    let mut words = vec![node["t"].as_str().unwrap_or("?").to_owned()];
    for key in ["source", "title", "hero", "label", "value", "meta"] {
        match &p[key] {
            Value::String(s) => words.push(s.chars().take(60).collect()),
            Value::Number(n) => words.push(n.to_string()),
            _ => {}
        }
    }
    if let Some(items) = p["items"].as_array() {
        words.push(format!("{} items", items.len()));
    }
    if let Some(shapes) = p["shapes"].as_array() {
        words.push(format!("{} shapes", shapes.len()));
    }
    lines.push(format!("{}{}", "  ".repeat(depth), words.join(" · ")));
    for child in node["c"].as_array().into_iter().flatten() {
        outline(child, depth + 1, lines);
    }
}

fn permit(a: &App, bot: &str, request: &connectors::Request) -> Result<Option<Value>, ApiError> {
    if a.hooks.policy().shared(a) && crate::connectors::added(&request.connector) {
        return Err(forbidden("团队自定义连接器不能在挂件中使用。"));
    }
    let c = a.read_db();
    let allowed = bot_config::connector_selection(a, bot_config::run_settings(&c, bot)?.1);
    bot_tools::permitted(a, allowed.as_deref(), &request.connector).map_err(forbidden)?;
    if request.connector == crate::bot_resources::ADS
        && crate::bot_resources::limited(&c, bot, &request.connector)?
    {
        return Err(forbidden(crate::bot_resources::PRIVATE));
    }
    bot_tools::bot_repos_open(&c, bot, request).map_err(forbidden)?;
    if request.connector != mail::CONNECTOR {
        return Ok(None);
    }
    mail::gate(a, &c, &a.connectors.store, bot, request).map_err(forbidden)
}

async fn send_capped(
    req: reqwest::RequestBuilder,
    limit: usize,
    too_big: &str,
) -> Result<Vec<u8>, ApiError> {
    let resp = req
        .send()
        .await
        .map_err(|e| bad(e.without_url().to_string()))?;
    let status = resp.status();
    let (body, cut) = connectors::capped(resp, limit).await.map_err(bad)?;
    if cut {
        return Err(bad(too_big));
    }
    if !status.is_success() {
        return Err(bad(format!("HTTP {}", status.as_u16())));
    }
    Ok(body)
}

async fn fetch(
    a: &App,
    bot: &str,
    island: &str,
    source: &Value,
    manifest: &Value,
) -> Result<Value, ApiError> {
    require_widget_use(&a.read_db(), bot)?;
    fetch_checked(a, bot, island, source, manifest).await
}

async fn fetch_checked(
    a: &App,
    bot: &str,
    island: &str,
    source: &Value,
    manifest: &Value,
) -> Result<Value, ApiError> {
    a.hooks.policy().require_policy(a)?;
    if let Some(connector) = source["connector"].as_str() {
        let path = source["get"].as_str().unwrap_or("/");
        if connector == own::CONNECTOR {
            return own::read(a, bot, path).await;
        }
        let req = connector_get_request(connector, path).map_err(bad)?;
        let mine = permit(a, bot, &req)?;
        if !a.connectors.is_read(a, &req).await.map_err(bad)? {
            return Err(bad(format!("{path} 不是读取请求")));
        }
        let reply = match mine {
            Some(m) => m,
            None if req.connector == mail::CONNECTOR => {
                mail::request_for_bot(a, bot, &req).await.map_err(bad)?
            }
            None => a.connectors.request(a, &req).await.map_err(bad)?,
        };
        if req.connector == crate::bot_resources::ADS {
            permit(a, bot, &req)?;
        }
        let status = reply["status"].as_u64().unwrap_or(0);
        if !(200..300).contains(&status) {
            return Err(bad(format!("HTTP {status}")));
        }
        if reply["truncated"] == true {
            return Err(bad("连接器的回复被截断了"));
        }
        return Ok(reply["data"].clone());
    }
    let (method, url) = match (source["get"].as_str(), source["post"].as_str()) {
        (Some(u), _) => (reqwest::Method::GET, u),
        (_, Some(u)) => (reqwest::Method::POST, u),
        _ => return Err(bad("数据源需要 get 或 post")),
    };
    let declared = secret_names(manifest);
    let secrets = (!island.is_empty())
        .then(|| a.connectors.store.get(&secret_key(island)))
        .flatten()
        .map(|e| e.fields)
        .unwrap_or_default();
    let hdrs = source["headers"].as_object();
    let uses_secret = hdrs
        .into_iter()
        .flatten()
        .any(|(_, v)| v.as_str().is_some_and(|v| v.contains("{secret:")));
    let allow_http = cfg!(test) || a.hooks.test().is_some_and(|t| t.allow_loopback_http());
    let mut req = client(uses_secret, allow_http).request(method, url);
    for (key, value) in hdrs.into_iter().flatten() {
        let mut val = value.as_str().unwrap_or("").to_owned();
        // Never inside what was filled in: a secret may itself read like a placeholder.
        let mut from = 0;
        while let Some(start) = val[from..].find("{secret:").map(|at| from + at) {
            let end = val[start..]
                .find('}')
                .map(|e| start + e)
                .ok_or_else(|| bad("{secret:…} 缺少结尾的 }"))?;
            let name = &val[start + 8..end];
            if !declared.iter().any(|d| d == name) {
                return Err(forbidden("找不到这个密钥"));
            }
            let secret = secrets
                .get(name)
                .ok_or_else(|| forbidden(format!("needs_secret:{name}")))?;
            val.replace_range(start..=end, secret);
            from = start + secret.len();
        }
        req = req.header(key, val);
    }
    match &source["body"] {
        Value::Null => {}
        Value::String(text) => req = req.body(text.clone()),
        body => req = req.json(body),
    }
    let text = String::from_utf8_lossy(&send_capped(req, SOURCE_LIMIT, "回复超过 1 MB").await?)
        .into_owned();
    Ok(serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

fn client(uses_secret: bool, allow_plain_http: bool) -> &'static reqwest::Client {
    static CLIENTS: [std::sync::OnceLock<reqwest::Client>; 4] =
        [const { std::sync::OnceLock::new() }; 4];
    CLIENTS[(uses_secret as usize) | ((allow_plain_http as usize) << 1)].get_or_init(|| {
        reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .https_only(!allow_plain_http)
            .redirect(if uses_secret {
                reqwest::redirect::Policy::none()
            } else {
                reqwest::redirect::Policy::limited(3)
            })
            .user_agent("Genmubot")
            .build()
            .unwrap()
    })
}

struct Stored {
    bot: String,
    code: String,
    version: String,
    kept: Option<String>,
    manifest: Value,
    granted: Option<String>,
    data_version: String,
}
impl Stored {
    fn from_row(r: &rusqlite::Row<'_>, off: usize) -> rusqlite::Result<Self> {
        Ok(Self {
            bot: r.get(off)?,
            code: r.get(off + 1)?,
            version: r.get(off + 2)?,
            kept: r.get(off + 3)?,
            manifest: parse_json(r.get(off + 4)?),
            granted: r.get(off + 5)?,
            data_version: r.get(off + 6)?,
        })
    }
    fn may_run(&self) -> bool {
        approval(&self.manifest, &self.version, self.granted.as_deref())["granted"] == true
    }
    fn dv(&self) -> String {
        if !self.data_version.is_empty() {
            self.data_version.clone()
        } else {
            data_version(self.kept.as_deref())
        }
    }
    fn kept(&self) -> Option<Value> {
        self.kept
            .as_deref()
            .and_then(|k| serde_json::from_str::<Value>(k).ok())
    }
}

fn stored(c: &Connection, id: &str) -> Result<Stored, ApiError> {
    c.query_row("SELECT bot_id,code,version,data,manifest,granted,data_version FROM islands WHERE id=?1 AND kind IS NULL", [id], |r| Stored::from_row(r, 0))
        .optional()?.ok_or_else(not_found)
}
fn ensure_bot_allowed(a: &App, headers: &HeaderMap, bot: &str) -> Result<(), ApiError> {
    (!a.hooks.policy().shared(a) || a.hooks.policy().central_bot_allowed(headers, bot))
        .then_some(())
        .ok_or_else(not_found)
}
fn load_island(
    a: &App,
    c: &Connection,
    id: &str,
    headers: Option<&HeaderMap>,
    version: Option<&str>,
) -> Result<Stored, ApiError> {
    let s = stored(c, id)?;
    if let Some(h) = headers {
        ensure_bot_allowed(a, h, &s.bot)?;
    }
    if version.is_some_and(|v| v != s.version) {
        return Err(ApiError(StatusCode::CONFLICT, "挂件版本变了".into()));
    }
    Ok(s)
}
fn check_island_id_allowed(
    a: &App,
    c: &Connection,
    headers: &HeaderMap,
    id: &str,
) -> Result<(), ApiError> {
    if !a.hooks.policy().shared(a) {
        return Ok(());
    }
    let bot: String = c
        .query_row("SELECT bot_id FROM islands WHERE id=?1", [id], |r| r.get(0))
        .optional()?
        .ok_or_else(not_found)?;
    ensure_bot_allowed(a, headers, &bot)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    name: Option<String>,
    emoji: Option<String>,
    pinned: Option<bool>,
}
#[derive(Deserialize)]
pub struct SourceRequest {
    version: String,
}
#[derive(Deserialize)]
pub struct Image {
    url: String,
    version: String,
}
#[derive(Deserialize)]
pub struct Approve {
    version: String,
}
#[derive(Deserialize)]
pub struct Secret {
    value: String,
}

fn listed_for_headers(a: &App, c: &Connection, headers: &HeaderMap) -> ApiResult {
    let bot = a
        .hooks
        .policy()
        .shared(a)
        .then(|| a.hooks.policy().central_bot_header(headers))
        .flatten();
    Ok(Json(list_inner(a, c, bot, true)?))
}

pub async fn list_route(State(a): State<App>, headers: HeaderMap) -> ApiResult {
    listed_for_headers(&a, &a.read_db(), &headers)
}

pub async fn change(
    State(a): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(ch): Json<Change>,
) -> ApiResult {
    if let Some(name) = &ch.name {
        check_name(name).map_err(bad)?;
    }
    if ch
        .emoji
        .as_deref()
        .is_some_and(|e| !bot_config::valid_emoji(e))
    {
        return Err(bad("请选一个表情"));
    }
    let c = a.db.lock().unwrap();
    check_island_id_allowed(&a, &c, &headers, &id)?;
    c.execute("UPDATE islands SET name=COALESCE(?2,name),emoji=COALESCE(?3,emoji),pinned=COALESCE(?4,pinned) WHERE id=?1", params![id, ch.name.as_deref().map(str::trim), ch.emoji, ch.pinned])?;
    a.sync.bump_islands();
    listed_for_headers(&a, &c, &headers)
}

pub async fn delete_route(
    State(a): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    let c = a.db.lock().unwrap();
    check_island_id_allowed(&a, &c, &headers, &id)?;
    if let Some(e) = a
        .connectors
        .store
        .get(&mail::key(&id))
        .filter(|e| e.fields.contains_key("password"))
    {
        return Err(bad(format!(
            "先在设置里退出 {}，再删除这个挂件",
            e.account.unwrap_or_default()
        )));
    }
    a.connectors
        .store
        .remove(&[mail::key(&id).as_str(), secret_key(&id).as_str()])
        .map_err(bad)?;
    let removed = remove(&c, None, &id)?;
    a.schedule_errors.clear(&id);
    a.sync.bump_islands();
    Ok(Json(removed))
}

pub async fn keep(
    State(a): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(data): Json<Value>,
) -> ApiResult {
    let c = a.db.lock().unwrap();
    check_island_id_allowed(&a, &c, &headers, &id)?;
    let (saved, dv) = update_kept(&a, &c, &id, None, &data.to_string())?;
    Ok(Json(
        json!({"saved": saved == 1, "data_version": if saved == 1 { dv } else { String::new() }}),
    ))
}

pub async fn data_route(
    State(a): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    let s = load_island(&a, &a.read_db(), &id, Some(&headers), None)?;
    Ok(Json(json!({"kept": s.kept(), "data_version": s.dv()})))
}

pub async fn code(State(a): State<App>, Path(id): Path<String>, headers: HeaderMap) -> ApiResult {
    let s = load_island(&a, &a.read_db(), &id, Some(&headers), None)?;
    Ok(Json(
        json!({"code": s.code, "version": s.version, "kept": s.kept(), "data_version": s.dv()}),
    ))
}

async fn run_source(
    a: App,
    headers: Option<&HeaderMap>,
    id: String,
    name: String,
    given: SourceRequest,
) -> ApiResult {
    let (s, source) = {
        let c = a.read_db();
        let s = load_island(&a, &c, &id, headers, Some(&given.version))?;
        let source = s.manifest["sources"][&name].clone();
        if source.is_null() {
            return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个数据源".into()));
        }
        if !s.may_run() {
            return Err(forbidden("needs_approval"));
        }
        require_widget_use(&c, &s.bot)?;
        (s, source)
    };
    let data = fetch_checked(&a, &s.bot, &id, &source, &s.manifest).await?;
    require_widget_use(&a.read_db(), &s.bot)?;
    Ok(Json(json!({"data": data})))
}
pub async fn source_route(
    State(a): State<App>,
    Path((id, name)): Path<(String, String)>,
    headers: HeaderMap,
    Json(g): Json<SourceRequest>,
) -> ApiResult {
    run_source(a, Some(&headers), id, name, g).await
}
pub async fn source(
    State(a): State<App>,
    Path((id, name)): Path<(String, String)>,
    Json(g): Json<SourceRequest>,
) -> ApiResult {
    run_source(a, None, id, name, g).await
}

pub async fn image(
    State(a): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(given): Json<Image>,
) -> ApiResult {
    let s = {
        let c = a.read_db();
        let s = load_island(&a, &c, &id, Some(&headers), Some(&given.version))?;
        if !given.url.starts_with("https://") {
            return Err(bad("图片地址必须是 HTTPS"));
        }
        require_widget_use(&c, &s.bot)?;
        s
    };
    let fetched = image_bytes(&a, &given.url).await?;
    require_widget_use(&a.read_db(), &s.bot)?;
    Ok(Json(fetched))
}
async fn image_bytes(a: &App, url: &str) -> Result<Value, ApiError> {
    let allow_http = cfg!(test) || a.hooks.test().is_some_and(|t| t.allow_loopback_http());
    let bytes = send_capped(client(false, allow_http).get(url), 4 << 20, "图片超过 4 MB").await?;
    use base64::Engine;
    Ok(Value::String(
        base64::engine::general_purpose::STANDARD.encode(bytes),
    ))
}

pub async fn approve(
    State(a): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(given): Json<Approve>,
) -> ApiResult {
    let c = a.db.lock().unwrap();
    let s = load_island(&a, &c, &id, Some(&headers), None)?;
    if s.version != given.version {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "这个挂件刚被改过，重新看一下再允许".into(),
        ));
    }
    c.execute(
        "UPDATE islands SET granted=?3 WHERE id=?1 AND version=?2 AND kind IS NULL",
        params![id, given.version, capability_hash(&s.manifest)],
    )?;
    a.sync.bump_islands();
    listed_for_headers(&a, &c, &headers)
}

pub async fn put_secret(
    State(a): State<App>,
    Path((id, name)): Path<(String, String)>,
    headers: HeaderMap,
    Json(given): Json<Secret>,
) -> ApiResult {
    let s = load_island(&a, &a.read_db(), &id, Some(&headers), None)?;
    if !secret_names(&s.manifest).contains(&name) {
        return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个密钥".into()));
    }
    let v = given.value.trim();
    if v.is_empty() || v.len() > SECRET_LIMIT || v.contains(['\r', '\n']) {
        return Err(bad("填一行，最长 4 KB"));
    }
    a.connectors
        .store
        .update(&secret_key(&id), |e| {
            e.fields.insert(name, v.to_owned());
        })
        .map_err(bad)?;
    a.sync.bump_islands();
    list_route(State(a), headers).await
}

pub async fn delete_secret(
    State(a): State<App>,
    Path((id, name)): Path<(String, String)>,
    headers: HeaderMap,
) -> ApiResult {
    check_island_id_allowed(&a, &a.read_db(), &headers, &id)?;
    let key = secret_key(&id);
    if a.connectors.store.get(&key).is_some() {
        a.connectors
            .store
            .update(&key, |e| {
                e.fields.remove(&name);
            })
            .map_err(bad)?;
        a.sync.bump_islands();
    }
    list_route(State(a), headers).await
}

pub async fn request(
    State(a): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<connectors::Request>,
) -> ApiResult {
    let s = {
        let c = a.read_db();
        let s = load_island(&a, &c, &id, Some(&headers), None)?;
        require_widget_use(&c, &s.bot)?;
        if !s.may_run() {
            return Err(forbidden("needs_approval"));
        }
        s
    };
    if req.connector == own::CONNECTOR {
        return Ok(Json(
            json!({"reply": own::write(&a, &s.bot, &headers, &req).await?}),
        ));
    }
    let reply = match permit(&a, &s.bot, &req)? {
        Some(mine) => mine,
        None if a.hooks.policy().read_only(&a)
            && !a.connectors.is_read(&a, &req).await.map_err(bad)? =>
        {
            return Err(forbidden("公司已将你的 Bot 设为只读"))
        }
        None if req.connector == mail::CONNECTOR => {
            mail::request_for_bot(&a, &s.bot, &req).await.map_err(bad)?
        }
        None => a.connectors.request(&a, &req).await.map_err(bad)?,
    };
    if req.connector == crate::bot_resources::ADS {
        permit(&a, &s.bot, &req)?;
    }
    Ok(Json(json!({"reply": reply})))
}

pub fn spawn_scheduler(a: App) {
    tokio::spawn(async move {
        let mut last: HashMap<String, SystemTime> = HashMap::new();
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            if a.shutting_down.load(Ordering::SeqCst) {
                return;
            }
            if !a.starting_work() {
                continue;
            }
            let due: Vec<(String, Stored)> = {
                let c = a.read_db();
                c.prepare("SELECT i.id,i.bot_id,i.code,i.version,i.data,i.manifest,i.granted,i.data_version FROM islands i LEFT JOIN bot_metadata m ON m.bot_id=i.bot_id WHERE i.kind IS NULL AND i.manifest LIKE '%\"schedule\":{%' AND COALESCE(m.widgets_enabled,1)<>0")
                    .and_then(|mut q| Ok(q.query_map([], |r| Ok((r.get::<_, String>(0)?, Stored::from_row(r, 1)?)))?.filter_map(Result::ok).collect::<Vec<_>>()))
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|(id, s)| s.may_run() && schedule_due(last.get(id), schedule_seconds(&s.manifest)))
                    .collect()
            };
            for (id, _) in due {
                if !a.accepting_work() {
                    break;
                }
                // The ones before it took their time: run it on what it holds now.
                let Ok(s) = stored(&a.read_db(), &id) else {
                    continue;
                };
                if s.may_run() {
                    run_due(&a, &mut last, id, s).await;
                }
            }
        }
    });
}

enum ScheduleOutcome {
    Finished,
    Deferred,
}

async fn run_due(a: &App, last: &mut HashMap<String, SystemTime>, id: String, s: Stored) {
    let started = SystemTime::now();
    match run_schedule(a, &id, s).await {
        Ok(ScheduleOutcome::Deferred) => return,
        Ok(ScheduleOutcome::Finished) => a.schedule_errors.clear(&id),
        Err(error) => {
            eprintln!("widget {id} schedule: {error}");
            a.schedule_errors.record(&id, &error);
            a.sync.bump_islands();
        }
    }
    last.insert(id, started);
}

async fn run_schedule(a: &App, id: &str, s: Stored) -> Result<ScheduleOutcome, String> {
    if !bot_config::widgets_enabled(&a.read_db(), &s.bot) {
        return Ok(ScheduleOutcome::Deferred);
    }
    let (Ok(_active), Ok(policy)) = (a.admit_unqueued(), a.hooks.policy().launch_policy(a)) else {
        return Ok(ScheduleOutcome::Deferred);
    };
    let effects = tokio::select! {
        biased;
        _ = a.hooks.policy().policy_changed(a, policy.clone()) => return Ok(ScheduleOutcome::Deferred),
        effects = schedule_effects(a, id, &s, policy.as_ref()) => effects,
    };
    let c = a.db();
    a.hooks
        .policy()
        .with_policy(a, policy.as_ref(), || {
            if !bot_config::widgets_enabled(&c, &s.bot) {
                return Ok(ScheduleOutcome::Deferred);
            }
            // The owner or the Bot changed the widget meanwhile: that stays, and it runs again.
            let Ok(now) = stored(&c, id) else {
                return Ok(ScheduleOutcome::Deferred);
            };
            if now.version != s.version {
                return Ok(ScheduleOutcome::Deferred);
            }
            let effects = effects?;
            if let Some(kept) = effects.get("keep") {
                if now.dv() != s.dv() {
                    return Ok(ScheduleOutcome::Deferred);
                }
                update_kept(a, &c, id, None, &kept.to_string()).map_err(|e| e.to_string())?;
            }
            a.reminders
                .add(&s.bot, &effects["notify"], crate::time_util::now());
            a.schedule_errors.clear(id);
            a.sync.bump_islands();
            if effects["notify"].as_array().is_some_and(|n| !n.is_empty()) {
                a.sync.bump_bots();
            }
            Ok(ScheduleOutcome::Finished)
        })
        .unwrap_or(Ok(ScheduleOutcome::Deferred))
}

async fn schedule_effects(
    a: &App,
    id: &str,
    s: &Stored,
    policy: Option<&Arc<crate::hooks::Caps>>,
) -> Result<Value, String> {
    let check_policy = || {
        a.hooks
            .policy()
            .with_policy(a, policy, || ())
            .ok_or_else(|| crate::hooks::TEAM_POLICY_MISSING.to_owned())
    };
    check_policy()?;
    let sources: Vec<_> = s.manifest["sources"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let (data, errors) = fetch_many(a, &s.bot, id, sources, &s.manifest).await?;
    check_policy()?;
    let mut ctx = base_ctx(a, &s.bot, id);
    (ctx["data"], ctx["errors"], ctx["kept"]) = (
        Value::Object(data),
        Value::Object(errors),
        s.kept().unwrap_or(Value::Null),
    );
    let code = s.code.clone();
    tokio::task::spawn_blocking(move || {
        let w = Widget::load(&code)?;
        w.set(&ctx)?;
        w.schedule()
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
pub async fn document_fixture(name: &str, desktop: Response, route: &str) -> Value {
    async fn capture(response: Response) -> Value {
        let status = response.status().as_u16();
        let headers: Vec<_> = response
            .headers()
            .iter()
            .map(|(n, v)| (n.as_str().to_owned(), v.to_str().unwrap().to_owned()))
            .collect();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        json!({"status": status, "headers": headers, "body": String::from_utf8(body.to_vec()).unwrap()})
    }
    let fixture = json!({"revision": env!("GENMUBOT_REVISION"), "dirty": env!("GENMUBOT_DIRTY") == "true", "source": "workbench router and guard", "route": route, "desktop": capture(desktop).await});
    if let Some(dir) = std::env::var_os("RUNE_DOCUMENT_FIXTURES") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(name), serde_json::to_vec(&fixture).unwrap()).unwrap();
    }
    fixture
}

pub mod own;
#[cfg(test)]
mod tests;
