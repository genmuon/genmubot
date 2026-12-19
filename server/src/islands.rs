//! Widgets: small programs the bots write for the owner, drawn by each client with its own
//! parts. The rules a program runs under live in `widget/prelude.js`; see docs/widgets.md.
use super::*;
use genmubot_widget::Widget;
use rusqlite::OptionalExtension;
use sha2::{Digest, Sha256};

const NAME_LIMIT: usize = 24;
const ISLAND_SAFETY_LIMIT: usize = 64;
/// What a widget may keep; a bigger save never reaches `keep`.
pub const DATA_LIMIT: usize = 256 * 1024;
/// What one source may bring back.
const SOURCE_LIMIT: usize = 1024 * 1024;
/// Maximum number of sources a widget manifest may declare.
const MAX_SOURCES: usize = 8;
const SECRET_LIMIT: usize = 4096;
/// How long a reminder waits to be fetched. A desktop client reads every few seconds; one that
/// was away for longer gets no burst of stale banners when it comes back.
const REMINDER_SECONDS: i64 = 60;
/// What one schedule run may send, and how many wait at once.
const REMINDERS_A_RUN: usize = 3;
const REMINDERS_HELD: usize = 20;
const SCHEDULE_ERROR_LIMIT: usize = 240;

/// Latest scrubbed runtime error from each widget's background `schedule`, in memory only.
#[derive(Default)]
pub struct ScheduleErrors {
    errors: Mutex<HashMap<String, String>>,
    rev: std::sync::atomic::AtomicU64,
}
impl ScheduleErrors {
    pub fn revision(&self) -> u64 {
        self.rev.load(std::sync::atomic::Ordering::SeqCst)
    }
    pub fn record(&self, id: &str, error: &str) {
        let scrubbed: String = if crate::chat_secrets::contains(error.as_bytes()) {
            "[redacted]".to_owned()
        } else {
            error.trim().chars().take(SCHEDULE_ERROR_LIMIT).collect()
        };
        if scrubbed.is_empty() {
            return;
        }
        self.errors
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(id.to_owned(), scrubbed);
        self.rev.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    pub fn clear(&self, id: &str) {
        if self
            .errors
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(id)
            .is_some()
        {
            self.rev.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }
    pub fn get(&self, id: &str) -> Option<String> {
        self.errors
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(id)
            .cloned()
    }
}

/// What widget schedules asked to tell the owner, waiting for a desktop client to show each as
/// a system notification. In memory only: one nobody fetched before a restart is stale anyway.
// Known limit: no phone gets these; hand them to the phone app's push once there is one.
#[derive(Default)]
pub struct Reminders(Mutex<(i64, std::collections::VecDeque<(i64, Value)>)>);
impl Reminders {
    fn add(&self, bot: &str, notices: &Value, now: i64) {
        let text = |value: &Value, limit: usize| -> String {
            value.as_str().unwrap_or("").chars().take(limit).collect()
        };
        let mut held = self.0.lock().unwrap();
        for notice in notices
            .as_array()
            .into_iter()
            .flatten()
            .take(REMINDERS_A_RUN)
        {
            // Numbered from the clock, so a restart never reuses one a client has seen.
            held.0 = (held.0 + 1).max(now * 1000);
            let reminder = json!({"seq": held.0, "bot": bot, "title": text(&notice["title"], 80), "body": text(&notice["body"], 240)});
            held.1.push_back((now, reminder));
        }
        while held.1.len() > REMINDERS_HELD {
            held.1.pop_front();
        }
    }
    /// True when no pending reminders are queued.
    pub fn is_empty(&self) -> bool {
        self.0.lock().unwrap().1.is_empty()
    }
    /// Those still worth showing.
    pub fn fresh(&self, now: i64) -> Vec<Value> {
        let mut held = self.0.lock().unwrap();
        held.1.retain(|(at, _)| now - at < REMINDER_SECONDS);
        held.1
            .iter()
            .map(|(_, reminder)| reminder.clone())
            .collect()
    }
}

pub fn init(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS islands(id TEXT PRIMARY KEY,bot_id TEXT NOT NULL REFERENCES bots(id),name TEXT NOT NULL,code TEXT NOT NULL,version TEXT NOT NULL,created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),data TEXT,emoji TEXT,pinned INTEGER NOT NULL DEFAULT 0,kind TEXT,manifest TEXT,granted TEXT,data_version TEXT NOT NULL DEFAULT '');
         CREATE INDEX IF NOT EXISTS idx_islands_bot ON islands(bot_id);
         CREATE TABLE IF NOT EXISTS pop_mail_reads(mailbox TEXT NOT NULL,uid TEXT NOT NULL,PRIMARY KEY(mailbox,uid));",
    )?;
    let has_data_version = {
        let mut stmt = c.prepare("PRAGMA table_info(islands)")?;
        let mut rows = stmt.query([])?;
        let mut found = false;
        while let Some(row) = rows.next()? {
            if row.get::<_, String>(1)? == "data_version" {
                found = true;
                break;
            }
        }
        found
    };
    if !has_data_version {
        c.execute_batch("ALTER TABLE islands ADD COLUMN data_version TEXT NOT NULL DEFAULT '';")?;
    }
    Ok(())
}

/// What the owner is asked before a widget may run its sources, or None if nothing needs asking.
pub fn asks(manifest: &Value) -> Vec<String> {
    let sources: Vec<&Value> = manifest["sources"]
        .as_object()
        .map(|s| s.values().collect())
        .unwrap_or_default();
    let needs: Vec<&str> = manifest["needs"]
        .as_array()
        .map(|n| n.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let reads = sources.iter().any(|s| s["connector"].is_string());
    let hosts: Vec<String> = sources
        .iter()
        .filter_map(|s| s["get"].as_str().or(s["post"].as_str()))
        .filter_map(host)
        .collect();
    // Genmubot's own data always waits for the owner: no Bot setting stands in front of it.
    let mut asks = own::asks(&sources);
    if needs.is_empty() && asks.is_empty() && !(reads && !hosts.is_empty()) {
        return vec![];
    }
    for s in &sources {
        if let Some(c) = s["connector"].as_str().filter(|c| *c != own::CONNECTOR) {
            asks.push(format!("读取你的 {c}"));
        }
    }
    let mut unique = hosts.clone();
    unique.sort();
    unique.dedup();
    for h in unique {
        asks.push(format!("访问 {h}"));
    }
    for need in needs {
        if let Some(name) = need.strip_prefix("secret:") {
            let to: Vec<String> = sources
                .iter()
                .filter(|s| {
                    s["headers"]
                        .to_string()
                        .contains(&format!("{{secret:{name}}}"))
                })
                .filter_map(|s| s["get"].as_str().or(s["post"].as_str()))
                .filter_map(host)
                .collect();
            asks.push(format!("使用你填的「{name}」，只发给 {}", to.join("、")));
        } else if need == "schedule" {
            let minutes = manifest["schedule"]["every"].as_u64().unwrap_or(0) / 60;
            asks.push(format!("每 {minutes} 分钟在后台运行一次，可能给你发提醒"));
        }
    }
    asks
}
fn host(url: &str) -> Option<String> {
    reqwest::Url::parse(url).ok()?.host_str().map(str::to_owned)
}
fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            out.push('{');
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by_key(|(a, _)| *a);
            for (i, (k, v)) in entries.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(k).unwrap_or_default());
                out.push(':');
                write_canonical(v, out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        _ => out.push_str(&value.to_string()),
    }
}
const CAP_HASH_PREFIX: &str = "cap:";

/// Fingerprint of only the widget's declared capabilities (`needs`, `sources`, `schedule`),
/// canonicalized so harmless key-order diffs or UI-only edits never revoke owner approval.
pub fn capability_hash(manifest: &Value) -> String {
    let mut needs: Vec<String> = manifest["needs"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| {
            let mut encoded = String::new();
            write_canonical(item, &mut encoded);
            encoded
        })
        .collect();
    needs.sort();
    needs.dedup();
    let mut sources = String::new();
    match manifest.get("sources") {
        Some(v @ Value::Object(_)) => write_canonical(v, &mut sources),
        _ => sources.push_str("{}"),
    }
    let mut schedule = String::new();
    match manifest.get("schedule") {
        Some(v) if !v.is_null() => write_canonical(v, &mut schedule),
        _ => schedule.push_str("null"),
    }
    let payload = format!(
        "{{\"needs\":[{}],\"schedule\":{schedule},\"sources\":{sources}}}",
        needs.join(",")
    );
    let hex = format!("{:x}", Sha256::digest(payload));
    format!("{CAP_HASH_PREFIX}{}", &hex[..16])
}
fn is_granted(manifest: &Value, version: &str, granted: Option<&str>) -> bool {
    match granted {
        Some(grant) if grant.starts_with(CAP_HASH_PREFIX) => grant == capability_hash(manifest),
        // Legacy rows stored the 16-hex code `version` directly in `granted`.
        Some(grant) => grant == version,
        None => false,
    }
}
fn data_version(data: Option<&str>) -> String {
    match data {
        Some(raw) if !raw.is_empty() && raw != "null" => {
            format!("{:x}", Sha256::digest(raw))[..16].to_owned()
        }
        _ => String::new(),
    }
}
fn approval(manifest: &Value, version: &str, granted: Option<&str>) -> Value {
    let asks = asks(manifest);
    json!({
        "needed": !asks.is_empty(),
        "granted": asks.is_empty() || is_granted(manifest, version, granted),
        "asks": asks,
    })
}
fn secret_names(manifest: &Value) -> Vec<String> {
    manifest["needs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|n| n.as_str()?.strip_prefix("secret:").map(str::to_owned))
        .collect()
}
pub fn secret_key(id: &str) -> String {
    format!("widget:{id}")
}

/// Every island for the app, or just one bot's for that bot's tools.
pub fn list(a: &crate::App, c: &Connection, bot: Option<&str>) -> rusqlite::Result<Value> {
    let mut q = c.prepare(
        "SELECT id,bot_id,name,version,emoji,pinned,kind,manifest,granted,
                CASE WHEN data_version<>'' THEN data_version
                     WHEN data IS NULL OR data='' OR data='null' THEN ''
                     ELSE NULL END
         FROM islands WHERE ?1 IS NULL OR bot_id=?1 ORDER BY pinned DESC,created_at,rowid",
    )?;
    let islands = q
        .query_map([bot], |r| {
            let id: String = r.get(0)?;
            let version: String = r.get(3)?;
            let manifest: Value = r
                .get::<_, Option<String>>(7)?
                .and_then(|m| serde_json::from_str(&m).ok())
                .unwrap_or(Value::Null);
            let granted: Option<String> = r.get(8)?;
            let dv = match r.get::<_, Option<String>>(9)? {
                Some(cached) => cached,
                None => {
                    let raw: Option<String> = c
                        .prepare_cached("SELECT data FROM islands WHERE id=?1")?
                        .query_row([&id], |r| r.get(0))
                        .optional()?
                        .flatten();
                    data_version(raw.as_deref())
                }
            };
            let mut row = json!({
                "frozen": false,
                "approval": approval(&manifest, &version, granted.as_deref()),
                "manifest": manifest,
                "id": id,
                "bot_id": r.get::<_, String>(1)?,
                "name": r.get::<_, String>(2)?,
                "version": version,
                "data_version": dv,
                "emoji": r.get::<_, Option<String>>(4)?,
                "pinned": r.get::<_, bool>(5)?,
                "kind": r.get::<_, Option<String>>(6)?
            });
            if let Some(error) = a.schedule_errors.get(&id) {
                row["schedule_error"] = json!(error);
            }
            Ok(row)
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!({"islands":islands}))
}
fn read_inner(
    a: &crate::App,
    c: &Connection,
    bot: &str,
    id: &str,
    allow_cross_bot: bool,
) -> Result<Value, ApiError> {
    let row = c
        .query_row(
            "SELECT bot_id,name,code,data FROM islands WHERE id=?1 AND kind IS NULL",
            [id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((owner_bot_id, name, code, data)) = row else {
        return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个挂件".into()));
    };
    let owned_by_self = owner_bot_id == bot;
    if !owned_by_self {
        let cross_bot_allowed = allow_cross_bot
            && !a.hooks.policy().shared(a)
            && market::traded(c, bot).is_none()
            && market::traded(c, &owner_bot_id).is_none()
            && !special::is(c, bot)?
            && !special::is(c, &owner_bot_id)?;
        if !cross_bot_allowed {
            return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个挂件".into()));
        }
    }
    Ok(json!({
        "id": id,
        "owner_bot_id": owner_bot_id,
        "owned_by_self": owned_by_self,
        "name": name,
        "code": code,
        "data": data.and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
    }))
}

/// Reads a widget owned by `bot`.
#[cfg(test)]
pub fn read(a: &crate::App, c: &Connection, bot: &str, id: &str) -> Result<Value, ApiError> {
    read_inner(a, c, bot, id, false)
}

/// Reads a widget for an active bot task: own widgets always, or another personal bot's
/// widget when `@`-mentioned in this task's validated `widget_context`.
pub fn read_for_task(
    a: &crate::App,
    c: &Connection,
    bot: &str,
    task: &str,
    id: &str,
) -> Result<Value, ApiError> {
    let mentioned = bot_workbench::mentions::widget_mentioned_for_task(c, task, id)?;
    read_inner(a, c, bot, id, mentioned)
}
/// The two the app draws itself; a widget wearing their name could pass for them.
const RESERVED: [&str; 2] = ["交易", "Bot"];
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
/// Validates a portable widget without requiring its connectors on this machine.
pub fn check(name: &str, code: &str) -> Result<Value, String> {
    check_with(name, code, connectors::known)
}

fn valid_ident(name: &str, allow_upper: bool) -> bool {
    let bytes = name.as_bytes();
    (1..=32).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes[1..].iter().all(|b| {
            b.is_ascii_lowercase()
                || (allow_upper && b.is_ascii_uppercase())
                || b.is_ascii_digit()
                || *b == b'_'
        })
}

fn validate_manifest(manifest: &Value) -> Result<(), String> {
    let needs_arr = manifest
        .get("needs")
        .and_then(Value::as_array)
        .ok_or_else(|| "Manifest needs must be an array".to_owned())?;
    let mut declared_secrets = std::collections::HashSet::new();
    let mut has_schedule = false;
    for item in needs_arr {
        let need = item
            .as_str()
            .ok_or_else(|| "Manifest needs entries must be strings".to_owned())?;
        if need == "schedule" {
            has_schedule = true;
        } else if let Some(secret) = need.strip_prefix("secret:") {
            if !valid_ident(secret, false) {
                return Err(format!("Invalid secret capability name: {need}"));
            }
            declared_secrets.insert(secret);
        } else {
            return Err(format!("Unsupported capability in needs: {need}"));
        }
    }
    if let Some(schedule) = manifest.get("schedule").filter(|s| !s.is_null()) {
        if !has_schedule {
            return Err("A schedule needs \"schedule\" in needs".to_owned());
        }
        let every = schedule
            .get("every")
            .and_then(Value::as_f64)
            .ok_or_else(|| "Manifest schedule.every must be a number".to_owned())?;
        if !every.is_finite() || every < 300.0 {
            return Err("Manifest schedule.every must be at least 300 seconds".to_owned());
        }
    }
    let sources_obj = manifest
        .get("sources")
        .and_then(Value::as_object)
        .ok_or_else(|| "Manifest sources must be an object".to_owned())?;
    if sources_obj.len() > MAX_SOURCES {
        return Err(format!(
            "Manifest sources takes up to {MAX_SOURCES} named sources"
        ));
    }
    for (name, source) in sources_obj {
        if !valid_ident(name, true) {
            return Err(format!("Source name {name} must be a short identifier"));
        }
        let source_obj = source
            .as_object()
            .ok_or_else(|| format!("Source {name} must be an object"))?;
        if let Some(every_val) = source_obj.get("every").filter(|v| !v.is_null()) {
            let every = every_val
                .as_f64()
                .ok_or_else(|| format!("Source {name}: every must be a number"))?;
            if !every.is_finite() || (every != 0.0 && every < 60.0) {
                return Err(format!("Source {name}: every is 0 or at least 60 seconds"));
            }
        }
        if let Some(connector) = source_obj.get("connector").filter(|v| !v.is_null()) {
            if !connector.is_string()
                || !source_obj
                    .get("get")
                    .and_then(Value::as_str)
                    .is_some_and(|p| p.starts_with('/'))
            {
                return Err(format!(
                    "Source {name}: a connector source is {{ connector, get: \"/path\" }}"
                ));
            }
            continue;
        }
        let get = source_obj.get("get").filter(|v| !v.is_null());
        let post = source_obj.get("post").filter(|v| !v.is_null());
        let url = match (get.and_then(Value::as_str), post.and_then(Value::as_str)) {
            (Some(u), None) if get.is_some() && post.is_none() => u,
            (None, Some(u)) if post.is_some() && get.is_none() => u,
            _ => {
                return Err(format!(
                    "Source {name}: give get or post with an https:// address"
                ));
            }
        };
        let valid_url = url.starts_with("https://")
            && !url.chars().any(char::is_whitespace)
            && reqwest::Url::parse(url).ok().is_some_and(|u| {
                u.scheme() == "https" && u.host_str().is_some_and(|h| !h.is_empty())
            });
        if !valid_url {
            return Err(format!(
                "Source {name}: give get or post with an https:// address"
            ));
        }
        if url.contains("{secret:") {
            return Err(format!("Source {name}: a secret only goes in headers"));
        }
        if let Some(body) = source_obj.get("body").filter(|v| !v.is_null()) {
            let body_json = serde_json::to_string(body).unwrap_or_default();
            if body_json.contains("{secret:") {
                return Err(format!("Source {name}: a secret only goes in headers"));
            }
        }
        if let Some(headers_val) = source_obj.get("headers").filter(|v| !v.is_null()) {
            let headers = headers_val
                .as_object()
                .ok_or_else(|| format!("Source {name}: headers must be an object"))?;
            for (header_key, header_val) in headers {
                let text = header_val
                    .as_str()
                    .ok_or_else(|| format!("Source {name}: header {header_key} must be text"))?;
                let mut rest = text;
                while let Some(start) = rest.find("{secret:") {
                    let after = &rest[start + 8..];
                    let end = after
                        .find('}')
                        .ok_or_else(|| format!("Source {name}: {{secret:...}} missing }}"))?;
                    let secret = &after[..end];
                    if secret.is_empty()
                        || !secret
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
                    {
                        return Err(format!("Source {name}: invalid secret placeholder"));
                    }
                    if !declared_secrets.contains(secret) {
                        return Err(format!(
                            "Source {name} uses secret:{secret}; add it to needs"
                        ));
                    }
                    rest = &after[end + 1..];
                }
            }
        }
    }
    Ok(())
}

fn check_with(
    name: &str,
    code: &str,
    connector_exists: impl Fn(&str) -> bool,
) -> Result<Value, String> {
    check_name(name)?;
    let manifest = Widget::load(code)?.manifest().clone();
    validate_manifest(&manifest)?;
    let sources: Vec<&Value> = manifest["sources"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|s| s.1)
        .collect();
    own::check(&sources)?;
    for source in sources {
        if let Some(id) = source["connector"].as_str() {
            if id != own::CONNECTOR && !connector_exists(id) {
                return Err(format!(
                    "There is no connector {id}; connector_list names them"
                ));
            }
        }
    }
    Ok(manifest)
}
pub const WIDGETS_DISABLED: &str = "这个 Bot 未获准使用挂件";

fn require_widget_use(c: &Connection, bot: &str) -> Result<(), ApiError> {
    if bot_config::widgets_enabled(c, bot) {
        Ok(())
    } else {
        Err(ApiError(StatusCode::FORBIDDEN, WIDGETS_DISABLED.into()))
    }
}

/// Without an id this adds a new island. With one it changes an island of this bot's own.
pub fn save(
    a: &crate::App,
    c: &Connection,
    bot: &str,
    id: Option<&str>,
    name: &str,
    code: &str,
) -> Result<Value, ApiError> {
    save_with(a, c, bot, id, name, code, connectors::known)
}

pub fn save_with(
    a: &crate::App,
    c: &Connection,
    bot: &str,
    id: Option<&str>,
    name: &str,
    code: &str,
    connector_exists: impl Fn(&str) -> bool,
) -> Result<Value, ApiError> {
    require_widget_use(c, bot)?;
    let manifest_val = check_with(name, code, connector_exists).map_err(bad)?;
    save_validated(a, c, bot, id, name, code, manifest_val)
}

/// Saves a widget whose `name`, `code`, and connector references have already been validated
/// outside the DB write lock (producing `manifest_val`), so QuickJS compilation never stalls writes.
pub fn save_validated(
    a: &crate::App,
    c: &Connection,
    bot: &str,
    id: Option<&str>,
    name: &str,
    code: &str,
    manifest_val: Value,
) -> Result<Value, ApiError> {
    require_widget_use(c, bot)?;
    let manifest = manifest_val.to_string();
    let name = name.trim();
    let version = &format!("{:x}", Sha256::digest(code))[..16];
    if let Some(id) = id {
        let existing: Option<(String, Option<String>, Option<String>)> = c
            .query_row(
                "SELECT version,manifest,granted FROM islands WHERE id=?1 AND bot_id=?2 AND kind IS NULL",
                params![id, bot],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((old_version, old_manifest_raw, old_granted)) = existing else {
            return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个挂件".into()));
        };
        let old_manifest: Value = old_manifest_raw
            .and_then(|m| serde_json::from_str(&m).ok())
            .unwrap_or(Value::Null);
        let old_cap = capability_hash(&old_manifest);
        let new_cap = capability_hash(&manifest_val);
        let preserved_grant = (new_cap == old_cap
            && is_granted(&old_manifest, &old_version, old_granted.as_deref()))
        .then_some(new_cap.as_str());
        c.execute(
            "UPDATE islands SET name=?3,code=?4,version=?5,manifest=?6,granted=?7 WHERE id=?1 AND bot_id=?2 AND kind IS NULL",
            params![id, bot, name, code, version, manifest, preserved_grant],
        )?;
        a.schedule_errors.clear(id);
        a.sync.bump_islands();
        return Ok(json!({"id":id,"version":version}));
    }
    let id = add(a, c, bot, name, None)?;
    c.execute(
        "UPDATE islands SET code=?2,version=?3,manifest=?4 WHERE id=?1",
        params![id, code, version, manifest],
    )?;
    a.sync.bump_islands();
    Ok(json!({"id":id,"version":version}))
}

/// Updates only `islands.data` (`ctx.kept`) for a bot's own widget without changing code, version,
/// or owner approval.
pub fn patch_data(
    a: &crate::App,
    c: &Connection,
    bot: &str,
    id: &str,
    patch: &serde_json::Map<String, Value>,
    replace: bool,
) -> Result<Value, String> {
    require_widget_use(c, bot).map_err(|error| error.1)?;
    let existing: Option<Option<String>> = c
        .query_row(
            "SELECT data FROM islands WHERE id=?1 AND bot_id=?2 AND kind IS NULL",
            params![id, bot],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some(existing_raw) = existing else {
        return Err("找不到这个挂件".into());
    };
    let next = if replace {
        Value::Object(patch.clone())
    } else {
        let mut base = match existing_raw.and_then(|raw| serde_json::from_str::<Value>(&raw).ok()) {
            None | Some(Value::Null) => serde_json::Map::new(),
            Some(Value::Object(map)) => map,
            Some(_) => {
                return Err(
                    "Existing widget data is not a JSON object; pass replace: true to overwrite it"
                        .into(),
                );
            }
        };
        for (key, value) in patch {
            base.insert(key.clone(), value.clone());
        }
        Value::Object(base)
    };
    let serialized = next.to_string();
    if serialized.len() > DATA_LIMIT {
        return Err(format!(
            "Widget data exceeds the {} KB limit",
            DATA_LIMIT / 1024
        ));
    }
    let dv = data_version(Some(&serialized));
    c.execute(
        "UPDATE islands SET data=?3,data_version=?4 WHERE id=?1 AND bot_id=?2 AND kind IS NULL",
        params![id, bot, serialized, dv],
    )
    .map_err(|e| e.to_string())?;
    a.sync.bump_islands();
    Ok(json!({
        "ok": true,
        "id": id,
        "data_version": dv,
    }))
}

pub fn add(
    a: &crate::App,
    c: &Connection,
    bot: &str,
    name: &str,
    kind: Option<&str>,
) -> Result<String, ApiError> {
    if kind.is_none() {
        let count: i64 =
            c.query_row("SELECT COUNT(*) FROM islands WHERE kind IS NULL", [], |r| {
                r.get(0)
            })?;
        if count as usize >= ISLAND_SAFETY_LIMIT {
            return Err(bad("挂件数量已达安全上限，请先删除不需要的挂件。"));
        }
    }
    let id = Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO islands(id,bot_id,name,code,version,kind) VALUES(?1,?2,?3,'',?4,?5)",
        params![id, bot, name, kind.unwrap_or("new"), kind],
    )?;
    a.sync.bump_islands();
    if a.hooks.telemetry().enabled(a) {
        let widget_kind = match kind {
            Some("mail") => "mail",
            Some("github" | "team-github") => "github",
            Some(_) | None => "custom_bot",
        };
        let count = crate::hooks::count_saved_widgets(c);
        a.hooks.telemetry().track(
            a,
            "widget.activated",
            json!({"widget_kind": widget_kind, "surface": "sidebar"}),
        );
        a.hooks
            .telemetry()
            .update_user(a, "user_set", json!({"desktop_widgets_count": count}));
    }
    Ok(id)
}
/// The owner may remove any island, a bot only its own.
pub fn remove(c: &Connection, bot: Option<&str>, id: &str) -> rusqlite::Result<Value> {
    let deleted = c.execute(
        "DELETE FROM islands WHERE id=?1 AND (?2 IS NULL OR (bot_id=?2 AND kind IS NULL))",
        params![id, bot],
    )?;
    Ok(json!({"deleted":deleted == 1}))
}

/// What the bot learns from a save: whether its code runs, and what it drew.
#[cfg(test)]
pub async fn try_out(a: &App, bot: &str, name: &str, code: &str) -> Result<Value, String> {
    try_out_with_manifest(a, bot, name, code)
        .await
        .map(|(report, _)| report)
}

/// Validates and exercises a widget outside any DB lock, returning both the try-out report and
/// the parsed manifest so `island_save` can persist without re-running QuickJS under `db.lock()`.
#[cfg(test)]
pub async fn try_out_with_manifest(
    a: &App,
    bot: &str,
    name: &str,
    code: &str,
) -> Result<(Value, Value), String> {
    try_out_inner(a, bot, None, name, code).await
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
    require_widget_use(&a.read_db(), bot).map_err(|error| error.1)?;
    let manifest = check_with(name, code, |id| a.connectors.exists(id))?;
    let mut delegated_task = false;
    let mut blocked_preview = std::collections::HashSet::new();
    if let Some((task, starting)) = task_scope {
        let c = a.read_db();
        delegated_task = fleet::delegated(&c, task);
        let task_allowed = bot_tools::connectors_for_task(a, &c, task, starting)?;
        for (source_name, source) in manifest["sources"].as_object().into_iter().flatten() {
            if let Some(connector) = source["connector"]
                .as_str()
                .filter(|c| *c != own::CONNECTOR)
            {
                if a.hooks.policy().shared(a) && crate::connectors::added(connector) {
                    return Err("团队自定义连接器不能在挂件中使用。".into());
                }
                if bot_tools::permitted(a, task_allowed.as_deref(), connector).is_err() {
                    blocked_preview.insert(source_name.clone());
                    continue;
                }
                let path = source["get"].as_str().unwrap_or("/");
                let parsed =
                    reqwest::Url::parse(&format!("http://x{path}")).map_err(|e| e.to_string())?;
                let req = connectors::Request {
                    connector: connector.to_owned(),
                    method: "GET".into(),
                    path: parsed.path().to_owned(),
                    query: parsed
                        .query_pairs()
                        .map(|(k, v)| (k.into_owned(), json!(v)))
                        .collect(),
                    body: None,
                };
                if bot_tools::repos_open(&c, task, &req).is_err() {
                    blocked_preview.insert(source_name.clone());
                }
            }
        }
    }
    let mut data = serde_json::Map::new();
    let mut errors = serde_json::Map::new();
    let mut skipped = vec![];
    let mut shapes = serde_json::Map::new();
    // Only what needs no one's say-so; the rest is empty in the try-out.
    let public = manifest["private"] != true && asks(&manifest).is_empty();
    for (source_name, source) in manifest["sources"].as_object().into_iter().flatten() {
        let delegated_connector = delegated_task
            && source["connector"]
                .as_str()
                .is_some_and(|c| c != own::CONNECTOR);
        if !public || delegated_connector || blocked_preview.contains(source_name) {
            if source["connector"] == own::CONNECTOR {
                if let Some(shape) = source["get"].as_str().and_then(own::shape) {
                    shapes.insert(source_name.clone(), shape);
                }
            }
            skipped.push(source_name.clone());
            continue;
        }
        match fetch(a, bot, "", source, &manifest).await {
            Ok(value) => {
                data.insert(source_name.clone(), value);
            }
            Err(error) => {
                errors.insert(source_name.clone(), json!(error.1));
            }
        }
    }
    let (locale, currency) = {
        let c = a.read_db();
        (
            settings::language(&c)
                .map_or("zh", |(code, _)| code)
                .to_owned(),
            settings::currency(&c),
        )
    };
    let code = code.to_owned();
    let names: Vec<String> = manifest["sources"]
        .as_object()
        .map(|s| s.keys().cloned().collect())
        .unwrap_or_default();
    let ctx = json!({"data": data, "errors": errors, "locale": locale, "currency": currency, "bot_id": bot, "island_id": ""});
    let tree = tokio::task::spawn_blocking(move || {
        if !names.is_empty() {
            // The panel draws before any source answers, and again if one fails.
            let failed: serde_json::Map<_, _> = names
                .iter()
                .map(|name| (name.clone(), json!("Source failed")))
                .collect();
            for (state, given) in [
                ("before the sources answer (data is empty)", json!({})),
                (
                    "when a source fails (errors[name] is set, data[name] is undefined)",
                    json!(failed),
                ),
            ] {
                let widget = Widget::load(&code)?;
                widget.set(
                    &json!({"errors": given, "locale": ctx["locale"], "currency": ctx["currency"], "bot_id": ctx["bot_id"], "island_id": ctx["island_id"]}),
                )?;
                widget
                    .render()
                    .map_err(|e| format!("The view fails {state}: {e}"))?;
            }
        }
        let widget = Widget::load(&code)?;
        widget.set(&ctx)?;
        let tree = widget.render()?;
        widget.exercise()?;
        Ok::<_, String>(tree)
    })
    .await
    .map_err(|e| e.to_string())??;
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
/// The tree as indented text, so the bot can see what it made.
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

/// A widget reaches the owner's accounts only as far as the Bot that wrote it may right now.
/// Some is mail's answer made for this Bot, handed back in place of the real request.
fn permit(a: &App, bot: &str, request: &connectors::Request) -> Result<Option<Value>, ApiError> {
    let refused = |reason: String| ApiError(StatusCode::FORBIDDEN, reason);
    if a.hooks.policy().shared(a) && crate::connectors::added(&request.connector) {
        return Err(refused("团队自定义连接器不能在挂件中使用。".into()));
    }
    let c = a.read_db();
    let (_, allowed) = bot_config::run_settings(&c, bot)?;
    let allowed = bot_config::connector_selection(a, allowed);
    bot_tools::permitted(a, allowed.as_deref(), &request.connector).map_err(refused)?;
    bot_tools::bot_repos_open(&c, bot, request).map_err(refused)?;
    if request.connector != mail::CONNECTOR {
        return Ok(None);
    }
    mail::gate(a, &c, &a.connectors.store, bot, request).map_err(refused)
}
/// One source, fetched for the owner. `island` is empty in a try-out, which has no secrets.
async fn fetch(
    a: &App,
    bot: &str,
    island: &str,
    source: &Value,
    manifest: &Value,
) -> Result<Value, ApiError> {
    a.hooks.policy().require_policy(a)?;
    let refused = |reason: String| ApiError(StatusCode::FORBIDDEN, reason);
    // Read the current setting on every path, including save previews and schedules.
    {
        let c = a.read_db();
        require_widget_use(&c, bot)?;
        if source["connector"].is_null() && market::traded(&c, bot).is_some_and(|t| !t.network) {
            return Err(refused("这个 Bot 不能联网".into()));
        }
    }
    if let Some(connector) = source["connector"].as_str() {
        let path = source["get"].as_str().unwrap_or("/");
        if connector == own::CONNECTOR {
            return own::read(a, bot, path).await;
        }
        let parsed =
            reqwest::Url::parse(&format!("http://x{path}")).map_err(|e| bad(e.to_string()))?;
        let request = connectors::Request {
            connector: connector.to_owned(),
            method: "GET".into(),
            path: parsed.path().to_owned(),
            query: parsed
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), json!(v)))
                .collect(),
            body: None,
        };
        let mine = permit(a, bot, &request)?;
        if !a.connectors.is_read(a, &request).await.map_err(bad)? {
            return Err(bad(format!("{path} 不是读取请求")));
        }
        let reply = match mine {
            Some(mine) => mine,
            None if request.connector == mail::CONNECTOR => {
                mail::request_for_bot(a, bot, &request).await.map_err(bad)?
            }
            None => a.connectors.request(a, &request).await.map_err(bad)?,
        };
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
        (Some(url), _) => (reqwest::Method::GET, url),
        (_, Some(url)) => (reqwest::Method::POST, url),
        _ => return Err(bad("数据源需要 get 或 post")),
    };
    let declared_secrets = secret_names(manifest);
    let secrets = (!island.is_empty())
        .then(|| a.connectors.store.get(&secret_key(island)))
        .flatten()
        .map(|e| e.fields)
        .unwrap_or_default();
    let uses_secret = source["headers"]
        .as_object()
        .into_iter()
        .flatten()
        .any(|(_, v)| v.as_str().is_some_and(|v| v.contains("{secret:")));
    let allow_plain_http = cfg!(test) || a.hooks.test().is_some_and(|t| t.allow_loopback_http());
    let mut request = client(uses_secret, allow_plain_http).request(method, url);
    for (key, value) in source["headers"].as_object().into_iter().flatten() {
        let mut value = value.as_str().unwrap_or("").to_owned();
        while let Some(start) = value.find("{secret:") {
            let end = value[start..]
                .find('}')
                .map(|e| start + e)
                .ok_or_else(|| bad("{secret:…} 缺少结尾的 }"))?;
            let name = value[start + 8..end].to_owned();
            if !declared_secrets.iter().any(|declared| declared == &name) {
                return Err(refused("找不到这个密钥".into()));
            }
            let secret = secrets
                .get(&name)
                .ok_or_else(|| refused(format!("needs_secret:{name}")))?;
            value.replace_range(start..=end, secret);
        }
        request = request.header(key, value);
    }
    match &source["body"] {
        Value::Null => {}
        Value::String(text) => request = request.body(text.clone()),
        body => request = request.json(body),
    }
    let response = request
        .send()
        .await
        .map_err(|e| bad(e.without_url().to_string()))?;
    let status = response.status();
    let (body, cut) = connectors::capped(response, SOURCE_LIMIT)
        .await
        .map_err(bad)?;
    if cut {
        return Err(bad("回复超过 1 MB"));
    }
    if !status.is_success() {
        return Err(bad(format!("HTTP {}", status.as_u16())));
    }
    let text = String::from_utf8_lossy(&body).into_owned();
    Ok(serde_json::from_str(&text).unwrap_or(Value::String(text)))
}
fn client(uses_secret: bool, allow_plain_http: bool) -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    static SECRET_CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    static TEST_CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    static TEST_SECRET_CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let slot = match (uses_secret, allow_plain_http) {
        (false, false) => &CLIENT,
        (true, false) => &SECRET_CLIENT,
        (false, true) => &TEST_CLIENT,
        (true, true) => &TEST_SECRET_CLIENT,
    };
    slot.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            // Known limit: no private-range filter. HTTPS only, redirects too, keeps a widget off
            // this computer's own API and the plain-HTTP admin pages on the LAN.
            .https_only(!allow_plain_http)
            // Custom header names also carry secrets. Never forward them on a redirect;
            // public sources keep their limit.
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
}
fn stored(c: &Connection, id: &str) -> Result<Stored, ApiError> {
    c.query_row(
        "SELECT bot_id,code,version,data,manifest,granted FROM islands WHERE id=?1 AND kind IS NULL",
        [id],
        |r| {
            Ok(Stored {
                bot: r.get(0)?,
                code: r.get(1)?,
                version: r.get(2)?,
                kept: r.get(3)?,
                manifest: r
                    .get::<_, Option<String>>(4)?
                    .and_then(|m| serde_json::from_str(&m).ok())
                    .unwrap_or(Value::Null),
                granted: r.get(5)?,
            })
        },
    )
    .optional()?
    .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "找不到这个挂件".into()))
}
impl Stored {
    fn may_run(&self) -> bool {
        approval(&self.manifest, &self.version, self.granted.as_deref())["granted"] == true
    }
}

/// What the owner changes from a bookmark's menu; the code stays the bot's.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    name: Option<String>,
    emoji: Option<String>,
    pinned: Option<bool>,
}
fn check_island_bot_allowed(a: &App, headers: &HeaderMap, bot: &str) -> Result<(), ApiError> {
    if a.hooks.policy().shared(a) && !a.hooks.policy().central_bot_allowed(headers, bot) {
        return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个挂件".into()));
    }
    Ok(())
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
    let bot: Option<String> = c
        .query_row("SELECT bot_id FROM islands WHERE id=?1", [id], |r| r.get(0))
        .optional()?;
    let Some(bot) = bot else {
        return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个挂件".into()));
    };
    check_island_bot_allowed(a, headers, &bot)
}

pub async fn change(
    State(a): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(change): Json<Change>,
) -> ApiResult {
    let refused = |reason: String| ApiError(StatusCode::BAD_REQUEST, reason);
    if let Some(name) = &change.name {
        check_name(name).map_err(refused)?;
    }
    if change
        .emoji
        .as_deref()
        .is_some_and(|e| !bot_config::valid_emoji(e))
    {
        return Err(refused("请选一个表情".into()));
    }
    let c = a.db.lock().unwrap();
    check_island_id_allowed(&a, &c, &headers, &id)?;
    c.execute(
        "UPDATE islands SET name=COALESCE(?2,name),emoji=COALESCE(?3,emoji),pinned=COALESCE(?4,pinned) WHERE id=?1",
        params![id, change.name.as_deref().map(str::trim), change.emoji, change.pinned],
    )?;
    a.sync.bump_islands();
    listed_for_headers(&a, &c, &headers)
}
/// Which secrets the owner has filled in, never their values; and for a mailbox, how often it
/// has been changed, which tells its widget on another device to read the list again.
fn with_secrets(a: &App, mut listed: Value) -> Value {
    for island in listed["islands"].as_array_mut().into_iter().flatten() {
        let id = island["id"].as_str().unwrap_or("").to_owned();
        if island["kind"] == "mail" {
            island["mail_changes"] = json!(mail::changes(&a.connectors.store, &id));
        }
        let names = secret_names(&island["manifest"]);
        if names.is_empty() {
            continue;
        }
        let filled = a
            .connectors
            .store
            .get(&secret_key(&id))
            .map(|e| e.fields)
            .unwrap_or_default();
        island["secrets"] = names
            .into_iter()
            .map(|n| {
                let set = filled.contains_key(&n);
                (n, json!(set))
            })
            .collect::<serde_json::Map<_, _>>()
            .into();
    }
    listed
}
fn listed_for_headers(a: &App, c: &Connection, headers: &HeaderMap) -> ApiResult {
    let bot_filter = a
        .hooks
        .policy()
        .shared(a)
        .then(|| a.hooks.policy().central_bot_header(headers))
        .flatten();
    Ok(Json(with_secrets(a, list(a, c, bot_filter)?)))
}

pub async fn list_route(State(a): State<App>, headers: HeaderMap) -> ApiResult {
    listed_for_headers(&a, &a.read_db(), &headers)
}
pub async fn delete_route(
    State(a): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    let c = a.db.lock().unwrap();
    check_island_id_allowed(&a, &c, &headers, &id)?;
    if let Some(e) = a.connectors.store.get(&mail::key(&id)) {
        if e.fields.contains_key("password") {
            return Err(bad(format!(
                "先在设置里退出 {}，再删除这个挂件",
                e.account.unwrap_or_default()
            )));
        }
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
/// What the widget wants to find next time. Known limit: last save wins across devices.
pub async fn keep(
    State(a): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(data): Json<Value>,
) -> ApiResult {
    let c = a.db.lock().unwrap();
    check_island_id_allowed(&a, &c, &headers, &id)?;
    let serialized = data.to_string();
    let dv = data_version(Some(&serialized));
    let saved = c.execute(
        "UPDATE islands SET data=?2,data_version=?3 WHERE id=?1 AND kind IS NULL",
        params![id, serialized, dv],
    )?;
    if saved == 1 {
        a.sync.bump_islands();
    }
    Ok(Json(json!({
        "saved": saved == 1,
        "data_version": if saved == 1 { dv } else { String::new() }
    })))
}
pub async fn data_route(
    State(a): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    let s = stored(&a.read_db(), &id)?;
    check_island_bot_allowed(&a, &headers, &s.bot)?;
    let dv = data_version(s.kept.as_deref());
    Ok(Json(json!({
        "kept": s.kept.and_then(|k| serde_json::from_str::<Value>(&k).ok()),
        "data_version": dv,
    })))
}
pub async fn code(State(a): State<App>, Path(id): Path<String>, headers: HeaderMap) -> ApiResult {
    let s = stored(&a.read_db(), &id)?;
    check_island_bot_allowed(&a, &headers, &s.bot)?;
    let dv = data_version(s.kept.as_deref());
    Ok(Json(json!({
        "code": s.code,
        "version": s.version,
        "kept": s.kept.and_then(|k| serde_json::from_str::<Value>(&k).ok()),
        "data_version": dv,
    })))
}
#[derive(Deserialize)]
pub struct SourceRequest {
    version: String,
}
pub async fn source_route(
    State(a): State<App>,
    Path((id, name)): Path<(String, String)>,
    headers: HeaderMap,
    Json(given): Json<SourceRequest>,
) -> ApiResult {
    check_island_id_allowed(&a, &a.read_db(), &headers, &id)?;
    source(State(a), Path((id, name)), Json(given)).await
}
pub async fn source(
    State(a): State<App>,
    Path((id, name)): Path<(String, String)>,
    Json(given): Json<SourceRequest>,
) -> ApiResult {
    let s = stored(&a.read_db(), &id)?;
    // A client's list can lag behind the server. Never give the current version's
    // private source to code loaded from another version, even with the same name.
    if given.version != s.version {
        return Err(ApiError(StatusCode::CONFLICT, "挂件版本变了".into()));
    }
    let source = s.manifest["sources"][&name].clone();
    if source.is_null() {
        return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个数据源".into()));
    }
    if !s.may_run() {
        return Err(ApiError(StatusCode::FORBIDDEN, "needs_approval".into()));
    }
    let data = fetch(&a, &s.bot, &id, &source, &s.manifest).await?;
    require_widget_use(&a.read_db(), &s.bot)?;
    Ok(Json(json!({"data": data})))
}
#[derive(Deserialize)]
pub struct Image {
    url: String,
    version: String,
}
/// Native images use the same current Bot network setting as sources. The client must
/// never fetch these addresses directly: a market Bot can have network disabled at any time.
pub async fn image(
    State(a): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(given): Json<Image>,
) -> ApiResult {
    let s = {
        let c = a.read_db();
        let s = stored(&c, &id)?;
        check_island_bot_allowed(&a, &headers, &s.bot)?;
        if given.version != s.version {
            return Err(ApiError(StatusCode::CONFLICT, "挂件版本变了".into()));
        }
        if !given.url.starts_with("https://") {
            return Err(bad("图片地址必须是 HTTPS"));
        }
        require_widget_use(&c, &s.bot)?;
        s
    };
    let fetched = image_bytes(&a, &s.bot, &given.url).await?;
    require_widget_use(&a.read_db(), &s.bot)?;
    Ok(Json(fetched))
}

async fn image_bytes(a: &App, bot: &str, url: &str) -> Result<Value, ApiError> {
    if market::traded(&a.read_db(), bot).is_some_and(|t| !t.network) {
        return Err(ApiError(StatusCode::FORBIDDEN, "这个 Bot 不能联网".into()));
    }
    let allow_plain_http = cfg!(test) || a.hooks.test().is_some_and(|t| t.allow_loopback_http());
    let response = client(false, allow_plain_http)
        .get(url)
        .send()
        .await
        .map_err(|e| bad(e.without_url().to_string()))?;
    let status = response.status();
    let (bytes, cut) = connectors::capped(response, 4 << 20).await.map_err(bad)?;
    if cut {
        return Err(bad("图片超过 4 MB"));
    }
    if !status.is_success() {
        return Err(bad(format!("HTTP {}", status.as_u16())));
    }
    use base64::Engine;
    Ok(Value::String(
        base64::engine::general_purpose::STANDARD.encode(bytes),
    ))
}

#[derive(Deserialize)]
pub struct Approve {
    version: String,
}
pub async fn approve(
    State(a): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(given): Json<Approve>,
) -> ApiResult {
    let c = a.db.lock().unwrap();
    check_island_id_allowed(&a, &c, &headers, &id)?;
    let manifest: Option<Option<String>> = c
        .query_row(
            "SELECT manifest FROM islands WHERE id=?1 AND version=?2 AND kind IS NULL",
            params![id, given.version],
            |r| r.get(0),
        )
        .optional()?;
    let Some(manifest_raw) = manifest else {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "这个挂件刚被改过，重新看一下再允许".into(),
        ));
    };
    let manifest_val: Value = manifest_raw
        .and_then(|m| serde_json::from_str(&m).ok())
        .unwrap_or(Value::Null);
    let cap_hash = capability_hash(&manifest_val);
    c.execute(
        "UPDATE islands SET granted=?3 WHERE id=?1 AND version=?2 AND kind IS NULL",
        params![id, given.version, cap_hash],
    )?;
    a.sync.bump_islands();
    listed_for_headers(&a, &c, &headers)
}
#[derive(Deserialize)]
pub struct Secret {
    value: String,
}
pub async fn put_secret(
    State(a): State<App>,
    Path((id, name)): Path<(String, String)>,
    headers: HeaderMap,
    Json(given): Json<Secret>,
) -> ApiResult {
    let s = stored(&a.read_db(), &id)?;
    check_island_bot_allowed(&a, &headers, &s.bot)?;
    if !secret_names(&s.manifest).contains(&name) {
        return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个密钥".into()));
    }
    let value = given.value.trim();
    if value.is_empty() || value.len() > SECRET_LIMIT || value.contains(['\r', '\n']) {
        return Err(bad("填一行，最长 4 KB"));
    }
    a.connectors
        .store
        .update(&secret_key(&id), |e| {
            e.fields.insert(name, value.to_owned());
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
/// A write the owner confirmed in the widget's panel.
pub async fn request(
    State(a): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(request): Json<connectors::Request>,
) -> ApiResult {
    let s = {
        let c = a.read_db();
        let s = stored(&c, &id)?;
        check_island_bot_allowed(&a, &headers, &s.bot)?;
        require_widget_use(&c, &s.bot)?;
        s
    };
    if !s.may_run() {
        return Err(ApiError(StatusCode::FORBIDDEN, "needs_approval".into()));
    }
    if request.connector == own::CONNECTOR {
        let reply = own::write(&a, &s.bot, &headers, &request).await?;
        return Ok(Json(json!({"reply": reply})));
    }
    let reply = match permit(&a, &s.bot, &request)? {
        Some(mine) => mine,
        // A confirmed write still stays under a read-only department, as approvals do.
        None if a.hooks.policy().read_only(&a)
            && !a.connectors.is_read(&a, &request).await.map_err(bad)? =>
        {
            return Err(ApiError(
                StatusCode::FORBIDDEN,
                "公司已将你的 Bot 设为只读".into(),
            ));
        }
        None if request.connector == mail::CONNECTOR => mail::request_for_bot(&a, &s.bot, &request)
            .await
            .map_err(bad)?,
        None => a.connectors.request(&a, &request).await.map_err(bad)?,
    };
    Ok(Json(json!({"reply": reply})))
}

/// Runs each approved widget's `schedule` on the server, so a reminder comes while it's closed.
pub fn spawn_scheduler(a: App) {
    tokio::spawn(async move {
        let mut last: HashMap<String, std::time::Instant> = HashMap::new();
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            if a.shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            if !a.accepting_work() {
                continue;
            }
            let due: Vec<(String, Stored)> = {
                let c = a.read_db();
                let ids: Vec<String> = c
                    .prepare("SELECT id FROM islands WHERE kind IS NULL AND manifest LIKE '%\"schedule\":{%'")
                    .and_then(|mut q| q.query_map([], |r| r.get(0))?.collect())
                    .unwrap_or_default();
                ids.into_iter()
                    .filter_map(|id| stored(&c, &id).ok().map(|s| (id, s)))
                    .filter(|(id, s)| {
                        let every = s.manifest["schedule"]["every"]
                            .as_u64()
                            .unwrap_or(0)
                            .max(300);
                        s.may_run()
                            && bot_config::widgets_enabled(&c, &s.bot)
                            && last.get(id).is_none_or(|t| t.elapsed().as_secs() >= every)
                    })
                    .collect()
            };
            for (id, s) in due {
                if !a.accepting_work() {
                    break;
                }
                run_due(&a, &mut last, id, s).await;
            }
        }
    });
}

enum ScheduleOutcome {
    Finished,
    Deferred,
}

async fn run_due(a: &App, last: &mut HashMap<String, std::time::Instant>, id: String, s: Stored) {
    let started = std::time::Instant::now();
    match run_schedule(a, &id, s).await {
        Ok(ScheduleOutcome::Deferred) => return,
        Ok(ScheduleOutcome::Finished) => {
            a.schedule_errors.clear(&id);
        }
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
    let Ok(_active) = a.admit_unqueued() else {
        return Ok(ScheduleOutcome::Deferred);
    };
    let Ok(policy) = a.hooks.policy().launch_policy(a) else {
        return Ok(ScheduleOutcome::Deferred);
    };
    let effects = tokio::select! {
        biased;
        _ = a.hooks.policy().policy_changed(a, policy.clone()) => return Ok(ScheduleOutcome::Deferred),
        effects = schedule_effects(a, id, &s, policy.as_ref()) => effects,
    };
    let c = a.db.lock().unwrap();
    a.hooks
        .policy()
        .with_policy(a, policy.as_ref(), || {
            if !bot_config::widgets_enabled(&c, &s.bot) {
                return Ok(ScheduleOutcome::Deferred);
            }
            let effects = effects?;
            if let Some(kept) = effects.get("keep") {
                let serialized = kept.to_string();
                let dv = data_version(Some(&serialized));
                c.execute(
                    "UPDATE islands SET data=?2,data_version=?3 WHERE id=?1",
                    params![id, serialized, dv],
                )
                .map_err(|e| e.to_string())?;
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
    let mut data = serde_json::Map::new();
    let mut errors = serde_json::Map::new();
    for (name, source) in s.manifest["sources"].as_object().into_iter().flatten() {
        if a.hooks.policy().with_policy(a, policy, || ()).is_none() {
            return Err(crate::hooks::TEAM_POLICY_MISSING.into());
        }
        match fetch(a, &s.bot, id, source, &s.manifest).await {
            Ok(value) => data.insert(name.clone(), value),
            Err(error) => errors.insert(name.clone(), json!(error.1)),
        };
    }
    let (locale, currency) = {
        let c = a.read_db();
        (
            settings::language(&c)
                .map_or("zh", |(code, _)| code)
                .to_owned(),
            settings::currency(&c),
        )
    };
    let kept = s
        .kept
        .as_deref()
        .and_then(|k| serde_json::from_str::<Value>(k).ok())
        .unwrap_or(Value::Null);
    let ctx = json!({"data": data, "errors": errors, "kept": kept, "locale": locale, "currency": currency, "bot_id": s.bot, "island_id": id});
    if a.hooks.policy().with_policy(a, policy, || ()).is_none() {
        return Err(crate::hooks::TEAM_POLICY_MISSING.into());
    }
    let code = s.code.clone();
    tokio::task::spawn_blocking(move || {
        let widget = Widget::load(&code)?;
        widget.set(&ctx)?;
        widget.schedule()
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Emitted from real routed responses for the native policy contract test. Full
/// acceptance sets this directory before server tests, then runs the native tests.
#[cfg(test)]
pub async fn document_fixture(name: &str, desktop: Response, route: &str) -> Value {
    async fn capture(response: Response) -> Value {
        let status = response.status().as_u16();
        let headers: Vec<_> = response
            .headers()
            .iter()
            .map(|(name, value)| (name.as_str().to_owned(), value.to_str().unwrap().to_owned()))
            .collect();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        json!({"status":status,"headers":headers,"body":String::from_utf8(body.to_vec()).unwrap()})
    }
    let fixture = json!({
        "revision": env!("GENMUBOT_REVISION"),
        "dirty": env!("GENMUBOT_DIRTY") == "true",
        "source": "workbench router and guard",
        "route": route,
        "desktop": capture(desktop).await,
    });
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
