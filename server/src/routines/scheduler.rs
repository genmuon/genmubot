//! Dispatch due routines and record their completed or silent outcomes.
use super::*;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
use std::net::IpAddr;
use std::time::Duration;

/// Called in the same transaction as a task's terminal state and event.
pub fn finish(c: &Connection, task: &str, status: &str, data: &mut Value) -> rusqlite::Result<()> {
    if !matches!(status, "completed" | "failed") {
        return Ok(());
    }
    let routine: Option<(String, String, i64)> = c.query_row(
        "SELECT r.id,r.name,r.failure_count FROM routines r JOIN bot_messages m ON m.bot_id=r.bot_id AND m.request_id LIKE 'routine:'||r.id||':%' WHERE m.task_id=?1 AND m.origin IN ('routine','quiet')",
        [task], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    ).optional()?;
    let Some((id, name, failures)) = routine else {
        return Ok(());
    };
    if status == "completed" {
        c.execute(
            "UPDATE routines SET failure_count=0,last_error=NULL WHERE id=?1",
            [&id],
        )?;
        return Ok(());
    }
    let count = failures + 1;
    let error = data["message"].as_str().unwrap_or("任务失败").to_owned();
    clear_preflight_state(c, &id);
    c.execute(
        "UPDATE routines SET failure_count=?2,last_error=?3,enabled=CASE WHEN ?2>=3 THEN 0 ELSE enabled END WHERE id=?1",
        params![id, count, error],
    )?;
    data["routine_alert"] = json!(count == 1 || count == 3);
    if count == 1 {
        data["message"] = json!(format!("定时任务「{name}」执行失败。原因：{error}"));
    } else if count == 3 {
        data["message"] = json!(format!(
            "定时任务「{name}」已连续失败 3 次，已自动暂停。请在 Bot 设置的定时任务中手动恢复。原因：{error}"
        ));
    }
    Ok(())
}

/// A change waits this long for the ones after it, so one run sees a burst of typing.
const SETTLE: i64 = 60;

use crate::space::live::{ChangeAuthor, Changes};

/// What a watching routine has yet to be told, kept in `routine_watch.pending` across restarts.
fn pending(c: &Connection, id: &str) -> rusqlite::Result<Option<Changes>> {
    let text: Option<String> = c
        .query_row(
            "SELECT pending FROM routine_watch WHERE routine_id=?1",
            [id],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    Ok(text.and_then(|text| serde_json::from_str(&text).ok()))
}

/// The space's changes since the last tick (`space::live::Sessions::changed`), each due to wake
/// the routines watching it, unless the only one who changed it is that routine's own Bot.
pub(super) fn notice(c: &Connection, changed: Changes, at: i64) -> rusqlite::Result<()> {
    if changed.is_empty() {
        return Ok(());
    }
    let mut q = c.prepare(
        "SELECT r.id,w.path,r.bot_id FROM routines r
         JOIN routine_watch w ON w.routine_id=r.id
         JOIN bots b ON b.id=r.bot_id
         LEFT JOIN bot_metadata m ON m.bot_id=b.id
         WHERE r.enabled=1 AND m.deleted_at IS NULL AND b.provider<>?1",
    )?;
    let watching = q
        .query_map([rooms::PROVIDER], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for (id, path, bot) in watching {
        let mine: Changes = changed
            .iter()
            .filter(|(key, _)| *key == &path || key.starts_with(&format!("{path}/")))
            .filter_map(|(key, who)| {
                let others: BTreeSet<ChangeAuthor> = who
                    .iter()
                    .filter(|a| !matches!(a, ChangeAuthor::Bot { id, .. } if id == &bot))
                    .cloned()
                    .collect();
                (!others.is_empty() || who.is_empty()).then(|| (key.clone(), others))
            })
            .collect();
        if mine.is_empty() {
            continue;
        }
        let mut seen = pending(c, &id)?.unwrap_or_default();
        for (key, who) in mine {
            seen.entry(key).or_default().extend(who);
        }
        c.execute(
            "UPDATE routine_watch SET pending=?2 WHERE routine_id=?1",
            params![id, serde_json::to_string(&seen).unwrap_or_default()],
        )?;
        c.execute(
            "UPDATE routines SET next_run_at=MIN(next_run_at,?2) WHERE id=?1",
            params![id, at + SETTLE],
        )?;
    }
    Ok(())
}

/// A slot this many seconds old was missed: the backend was off or the computer asleep.
const LATE: i64 = 600;
const UNATTENDED: &str = "（这一轮没人在旁边看，等它结束才有人能回答问题。中途不用说要做什么，也不用报进度。不要停下来问：不清楚的地方按最合理的理解做。某部分做不了，先把其余的做完。结束前看一眼你的最后一段：答应了还没做的事，现在做掉。）";
const REPORT: &str = "（这一轮没人在旁边看，等它结束才有人能回答问题。中途不用说要做什么，也不用报进度。不要停下来问：不清楚的地方按最合理的理解做。某部分做不了，先把其余的做完。结束前看一眼你的最后一段：答应了还没做的事，现在做掉。\n用户只看最后的回复，它要单独看得懂，按这个顺序写：先给这项任务要的结果，做了假设就先说假设；再写「没能确认的」，每条说原因；再写现在还需要用户回答的问题；最后列出你在各处改了什么，每项带链接。哪部分没有内容就不写。）";

/// Enqueues a run and consumes a one-off in the same transaction. A failed enqueue keeps the
/// routine and any pending watch changes for the retry.
pub(super) fn fire_in(
    a: &crate::App,
    c: &Connection,
    routine: &Value,
    at: i64,
    late: i64,
) -> Result<(), ApiError> {
    let id = routine["id"].as_str().unwrap();
    fire_with_request_id(a, c, routine, at, late, &format!("routine:{id}:{at}"))
}

pub(super) fn fire_retry_in(
    a: &crate::App,
    c: &Connection,
    routine: &Value,
    at: i64,
    late: i64,
) -> Result<(), ApiError> {
    let id = routine["id"].as_str().unwrap();
    let nonce = &Uuid::new_v4().simple().to_string()[..8];
    fire_with_request_id(
        a,
        c,
        routine,
        at,
        late,
        &format!("routine:{id}:retry-{nonce}:{at}"),
    )
}

fn fire_with_request_id(
    a: &crate::App,
    c: &Connection,
    routine: &Value,
    at: i64,
    late: i64,
    request_id: &str,
) -> Result<(), ApiError> {
    let id = routine["id"].as_str().unwrap();
    let bot = routine["bot_id"].as_str().unwrap();
    let name = routine["name"].as_str().unwrap();
    if once_ran(routine) {
        return Err(conflict(ONCE_RAN));
    }
    if routine["enabled"] == false && routine["failure_count"].as_i64().unwrap_or(0) >= 3 {
        return Err(conflict("定时任务已因连续失败暂停，请先恢复运行。"));
    }
    let active: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM bot_messages m JOIN tasks t ON t.id=m.task_id WHERE m.bot_id=?1 AND m.request_id LIKE ?2 AND t.status IN ('queued','running'))",
        params![bot, format!("routine:{id}:%")], |r| r.get(0),
    )?;
    if active {
        return Err(conflict("这项定时任务正在运行或排队，请等待它结束。"));
    }
    let quiet = routine["quiet"] == true;
    let prompt = routine["prompt"].as_str().unwrap();
    let mut content = match routine["watch"].as_str() {
        // Taken off only once the run is queued: one that cannot start yet keeps what changed.
        Some(path) => watched(name, path, prompt, pending(c, id)?),
        None => format!("定时任务「{name}」到点了：\n{prompt}"),
    };
    // A missed run still happens, once. The bot is told, so a morning brief at night says so.
    if late >= LATE && routine["watch"].is_null() {
        let waited = if late >= 3600 {
            format!("{} 小时", late / 3600)
        } else {
            format!("{} 分钟", late / 60)
        };
        content.push_str(&format!(
            "\n\n（原定 {} 运行，当时 Genmubot 没开着，晚了约 {waited}才补上。和时间有关的内容按现在的时间来。）",
            cron::clock(at - late)
        ));
    }
    if quiet {
        content.push_str(&format!(
            "\n\n这是一次检查。有值得告诉用户的事就直接说，不用提这是检查；没有的话只回复 {SILENT}，别的什么也不写。"
        ));
    }
    // What the bot is told and the owner does not see: nobody watches this run.
    let told = format!("{content}\n\n{}", if quiet { UNATTENDED } else { REPORT });
    let message = bot_workbench::enqueue_in(
        a,
        c,
        bot,
        request_id,
        &content,
        &told,
        if quiet { "quiet" } else { "routine" },
        None,
    )?;
    // A personal Bot's repeating check talks in a tab of its own, named after it, so it neither
    // resumes nor grows the main conversation's session. Closing that tab does not stop the
    // routine: its next run opens another.
    let own = quiet && routine["schedule"] != ONCE && !a.hooks.policy().shared(a);
    let closed: Option<bool> = c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM closed_bot_threads th WHERE th.thread_id=r.thread_id)
             FROM routine_threads r WHERE r.routine_id=?1",
            [id],
            |r| r.get(0),
        )
        .optional()?;
    if closed.unwrap_or(own) {
        let tab = format!("a-{}", Uuid::new_v4());
        c.execute(
            "INSERT INTO bot_threads(id,bot_id) VALUES(?1,?2)",
            params![tab, bot],
        )?;
        c.execute(
            "INSERT INTO thread_meta(thread_id,title) VALUES(?1,?2)",
            params![tab, crate::bot_workbench::threads::title_from(name)],
        )?;
        c.execute(
            "INSERT INTO routine_threads(routine_id,thread_id) VALUES(?1,?2)
             ON CONFLICT(routine_id) DO UPDATE SET thread_id=excluded.thread_id",
            params![id, tab],
        )?;
    }
    c.execute(
        "INSERT OR IGNORE INTO thread_tasks(task_id,thread_id)
         SELECT m.task_id,r.thread_id FROM bot_messages m JOIN routine_threads r ON r.routine_id=?2 WHERE m.id=?1",
        params![message, id],
    )?;
    let main = a.hooks.policy().central_main_thread(a, bot)?;
    if !main.is_empty() {
        let task: String = c.query_row(
            "SELECT task_id FROM bot_messages WHERE id=?1",
            [&message],
            |row| row.get(0),
        )?;
        if crate::bot_workbench::thread_of(c, &task)?.is_empty() {
            crate::bot_workbench::threads::place(c, bot, &main, &task)?;
        }
    }
    c.execute(
        "UPDATE routine_watch SET pending=NULL WHERE routine_id=?1",
        [id],
    )?;
    c.execute(
        "UPDATE routines SET last_run_at=?2,enabled=CASE WHEN schedule=?3 THEN 0 ELSE enabled END WHERE id=?1",
        params![id, at, ONCE],
    )?;
    Ok(())
}

/// `late` is how long after its slot the scheduler got to it, or 0 when the owner started it.
pub(super) fn fire(
    a: &crate::App,
    c: &mut Connection,
    routine: &Value,
    at: i64,
    late: i64,
) -> Result<(), ApiError> {
    let tx = c.transaction()?;
    fire_in(a, &tx, routine, at, late)?;
    tx.commit()?;
    Ok(())
}
/// What a watching routine is sent: what changed and who changed it, in the Bot's tool paths.
fn watched(name: &str, path: &str, prompt: &str, changes: Option<Changes>) -> String {
    let named = |key: &str| key.strip_prefix("mine/").unwrap_or("").to_owned();
    let mut out = format!("定时任务「{name}」盯着资料空间里的「{}」", named(path));
    match changes {
        Some(changes) => {
            out.push_str("，这些有了改动：");
            for (key, who) in changes {
                let mut names: Vec<&str> = Vec::new();
                for author in &who {
                    if let Some(name) = author.display_name() {
                        if !names.contains(&name) {
                            names.push(name);
                        }
                    }
                }
                out.push_str(&format!("\n- {}", named(&key)));
                if !names.is_empty() {
                    out.push_str(&format!("（{}）", names.join("、")));
                }
            }
        }
        None => out.push_str("，现在运行一次。"),
    }
    out.push_str(&format!("\n\n{prompt}"));
    out
}

const PREFLIGHT_KEY_PREFIX: &str = "routine_url_hash:";
const PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(4);
const PREFLIGHT_MAX_BYTES: usize = 64 * 1024;
const PREFLIGHT_HEARTBEAT_SECS: i64 = 12 * 3600;
const PREFLIGHT_MAX_URLS: usize = 3;

#[derive(Default, Serialize, Deserialize)]
struct UrlPreflightState {
    prompt_hash: String,
    #[serde(default)]
    silent_hash: Option<String>,
    #[serde(default)]
    last_llm_at: i64,
    #[serde(default)]
    pending_task: Option<String>,
    #[serde(default)]
    pending_hash: Option<String>,
}

fn preflight_key(routine_id: &str) -> String {
    format!("{PREFLIGHT_KEY_PREFIX}{routine_id}")
}

pub(super) fn clear_preflight_state(c: &Connection, routine_id: &str) {
    let _ = c.execute(
        "DELETE FROM app_settings WHERE key=?1",
        [preflight_key(routine_id)],
    );
}

fn load_preflight_state(c: &Connection, routine_id: &str) -> Option<UrlPreflightState> {
    let raw: String = c
        .query_row(
            "SELECT value FROM app_settings WHERE key=?1",
            [preflight_key(routine_id)],
            |r| r.get(0),
        )
        .optional()
        .ok()??;
    serde_json::from_str(&raw).ok()
}

fn save_preflight_state(c: &Connection, routine_id: &str, state: &UrlPreflightState) {
    if let Ok(encoded) = serde_json::to_string(state) {
        let _ = c.execute(
            "INSERT INTO app_settings(key,value) VALUES(?1,?2)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![preflight_key(routine_id), encoded],
        );
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn has_ascii_word(lower: &str, word: &str) -> bool {
    let bytes = lower.as_bytes();
    let needle = word.as_bytes();
    if needle.is_empty() || bytes.len() < needle.len() {
        return false;
    }
    let mut start = 0;
    while let Some(offset) = lower[start..].find(word) {
        let pos = start + offset;
        let end = pos + needle.len();
        let before_ok = pos == 0 || !bytes[pos - 1].is_ascii_alphanumeric();
        let after_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        start = pos + 1;
    }
    false
}

fn is_blocked_preflight_host(host: &str) -> bool {
    let bare = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host)
        .trim_end_matches('.');
    if bare.is_empty() {
        return true;
    }
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return !crate::virtual_browser::cdp::public_ip(ip);
    }
    let lower = bare.to_ascii_lowercase();
    lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
        || lower.ends_with(".home.arpa")
}

/// Extracts 1..=3 explicit public HTTPS URLs from a routine prompt when the prompt contains no
/// plain HTTP URLs and no connector, mailbox, or local file/workspace instructions.
pub(super) fn preflight_urls(prompt: &str) -> Option<Vec<String>> {
    let lower = prompt.to_lowercase();
    if lower.contains("http://") {
        return None;
    }
    for sub in [
        "mine/",
        "files/",
        "space_",
        "memory_",
        "connector",
        "inbox",
        "mailbox",
        "gmail",
        "outlook",
        "imap",
        "smtp",
        "slack",
        "discord",
        "telegram",
        "notion",
        "linear",
        "jira",
        "calendar",
        "sqlite",
        ".db",
        "/tmp/",
        "/var/",
        "/etc/",
        "/users/",
        "/home/",
        "~/",
    ] {
        if lower.contains(sub) {
            return None;
        }
    }
    for cjk in [
        "邮件",
        "邮箱",
        "收件",
        "发件",
        "日历",
        "资料空间",
        "本地",
        "文件夹",
        "目录",
        "仓库",
        "连接器",
        "草稿",
    ] {
        if prompt.contains(cjk) {
            return None;
        }
    }
    for word in [
        "mail", "email", "git", "github", "file", "files", "folder", "repo", "log", "logs", "post",
        "put", "patch", "delete",
    ] {
        if has_ascii_word(&lower, word) {
            return None;
        }
    }

    let mut urls = Vec::new();
    let mut rest = prompt;
    while let Some(idx) = rest.find("https://") {
        let after = &rest[idx..];
        let end = after
            .find(|c: char| {
                c.is_whitespace()
                    || matches!(
                        c,
                        '<' | '>'
                            | '"'
                            | '\''
                            | '`'
                            | '（'
                            | '）'
                            | '【'
                            | '】'
                            | '「'
                            | '」'
                            | '『'
                            | '』'
                            | '《'
                            | '》'
                            | '，'
                            | '。'
                            | '；'
                            | '！'
                            | '？'
                            | '、'
                    )
            })
            .unwrap_or(after.len());
        let mut raw = &after[..end];
        loop {
            if let Some(stripped) = raw.strip_suffix(['.', ',', ';', ':', '!', '?', ']', '}']) {
                raw = stripped;
                continue;
            }
            if raw.ends_with(')') {
                let opens = raw.bytes().filter(|&b| b == b'(').count();
                let closes = raw.bytes().filter(|&b| b == b')').count();
                if closes > opens {
                    raw = &raw[..raw.len() - 1];
                    continue;
                }
            }
            break;
        }
        let parsed = reqwest::Url::parse(raw).ok()?;
        if parsed.scheme() != "https"
            || !parsed.username().is_empty()
            || parsed.password().is_some()
        {
            return None;
        }
        let host = parsed.host_str().filter(|h| !h.is_empty())?;
        let port = parsed.port_or_known_default().filter(|&p| p != 0)?;
        let _ = port;
        if is_blocked_preflight_host(host) {
            return None;
        }
        let canonical = parsed.to_string();
        if !urls.contains(&canonical) {
            urls.push(canonical);
            if urls.len() > PREFLIGHT_MAX_URLS {
                return None;
            }
        }
        rest = &after[end..];
    }
    (!urls.is_empty()).then_some(urls)
}

fn routine_preflight_spec(routine: &Value) -> Option<(Vec<String>, String)> {
    if routine["enabled"] != true
        || routine["quiet"] != true
        || !routine["watch"].is_null()
        || routine["schedule"].as_str().unwrap_or("").is_empty()
        || routine["schedule"] == ONCE
        || routine["failure_count"].as_i64().unwrap_or(0) > 0
        || !routine["last_error"].is_null()
    {
        return None;
    }
    let prompt = routine["prompt"].as_str()?;
    let urls = preflight_urls(prompt)?;
    Some((urls, sha256_hex(prompt.as_bytes())))
}

/// Fetches 1..=3 public HTTPS URLs with DNS-pinned SSRF checks, a 4-second total deadline, no
/// redirects, and a strict 64 KiB response cap, returning a combined SHA-256 fingerprint of URL,
/// ETag, Last-Modified, and HTTP 200 body bytes.
pub(super) async fn fetch_preflight_fingerprint(urls: &[String]) -> Option<String> {
    if urls.is_empty() || urls.len() > PREFLIGHT_MAX_URLS {
        return None;
    }
    let deadline = tokio::time::Instant::now() + PREFLIGHT_TIMEOUT;
    let mut combined = Sha256::new();
    for url in urls {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return None;
        }
        let parsed = reqwest::Url::parse(url).ok()?;
        if parsed.scheme() != "https"
            || !parsed.username().is_empty()
            || parsed.password().is_some()
        {
            return None;
        }
        let host = parsed.host_str().filter(|h| !h.is_empty())?;
        if is_blocked_preflight_host(host) {
            return None;
        }
        let port = parsed.port_or_known_default().filter(|&p| p != 0)?;
        let addrs = tokio::time::timeout(
            remaining,
            crate::virtual_browser::cdp::resolve_public_addrs(host, port),
        )
        .await
        .ok()?
        .ok()?;
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return None;
        }
        let bare = host
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(host);
        let mut builder = reqwest::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(remaining)
            .connect_timeout(remaining)
            .user_agent("Genmubot/1.0")
            .no_proxy();
        if bare.parse::<IpAddr>().is_err() {
            builder = builder.resolve_to_addrs(bare, &addrs);
        }
        let client = builder.build().ok()?;
        let mut resp = client.get(parsed).send().await.ok()?;
        if resp.status() != reqwest::StatusCode::OK {
            return None;
        }
        if resp
            .content_length()
            .is_some_and(|len| len > PREFLIGHT_MAX_BYTES as u64)
        {
            return None;
        }
        let etag = resp
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        let last_modified = resp
            .headers()
            .get(reqwest::header::LAST_MODIFIED)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        let mut body_hasher = Sha256::new();
        let mut total = 0usize;
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                return None;
            }
            let Some(chunk) = tokio::time::timeout(left, resp.chunk()).await.ok()?.ok()? else {
                break;
            };
            total = total.saturating_add(chunk.len());
            if total > PREFLIGHT_MAX_BYTES {
                return None;
            }
            body_hasher.update(&chunk);
        }
        let body_hex = format!("{:x}", body_hasher.finalize());
        for field in [
            url.as_str(),
            etag.as_str(),
            last_modified.as_str(),
            body_hex.as_str(),
        ] {
            combined.update((field.len() as u64).to_le_bytes());
            combined.update(field.as_bytes());
        }
    }
    Some(format!("{:x}", combined.finalize()))
}

fn settle_preflight_state(c: &Connection, task: &str, silent: bool) {
    let routine_id: Option<String> = c
        .query_row(
            "SELECT r.id FROM routines r JOIN bot_messages m
             ON m.bot_id=r.bot_id AND m.request_id LIKE 'routine:'||r.id||':%'
             WHERE m.task_id=?1 AND m.origin='quiet'",
            [task],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten();
    let Some(id) = routine_id else {
        return;
    };
    let Some(mut state) = load_preflight_state(c, &id) else {
        return;
    };
    if silent {
        if state.pending_task.as_deref() == Some(task) {
            state.silent_hash = state.pending_hash.take();
            state.pending_task = None;
            save_preflight_state(c, &id, &state);
        }
    } else {
        state.silent_hash = None;
        if state.pending_task.as_deref() == Some(task) {
            state.pending_task = None;
            state.pending_hash = None;
        }
        save_preflight_state(c, &id, &state);
    }
}

/// A check, or a group member, with nothing to say leaves the chat as it was. Its run stays in the history.
pub fn settle(c: &Connection, task: &str, provider: &str) -> bool {
    let origin: Option<String> = c
        .query_row(
            "SELECT m.origin FROM bot_messages m JOIN tasks t ON t.id=m.task_id WHERE m.task_id=?1 AND m.origin IN ('quiet','room') AND t.status='completed'",
            [task],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten();
    let Some(origin) = origin else {
        return false;
    };
    let silent = bot_workbench::last_reply(c, task, provider)
        .ok()
        .flatten()
        .is_some_and(|reply| reply.trim() == SILENT);
    if silent {
        let _ = crate::search::delete_task(c, task);
        let _ = c.execute("DELETE FROM bot_chat_entries WHERE task_id=?1", [task]);
        if origin == "quiet" {
            let _ = c.execute(
                "INSERT OR IGNORE INTO forgotten_turns(task_id,bot_id) SELECT id,bot_id FROM tasks WHERE id=?1",
                [task],
            );
        }
    }
    if origin == "quiet" {
        settle_preflight_state(c, task, silent);
    }
    silent
}

/// Missed slots fire once, not once per slot, and a routine never stacks behind itself.
pub fn tick(a: &App, at: i64) -> rusqlite::Result<()> {
    tick_core(a, at, &HashMap::new())
}

/// Asynchronous scheduler tick that performs SSRF-safe HTTPS pre-flight fingerprinting outside the
/// database lock for eligible URL-monitoring quiet cron routines.
pub async fn tick_with_preflight(a: &App, at: i64) -> rusqlite::Result<()> {
    tick_with_preflight_using(a, at, |urls| async move {
        fetch_preflight_fingerprint(&urls).await
    })
    .await
}

pub(super) async fn tick_with_preflight_using<F, Fut>(
    a: &App,
    at: i64,
    fetcher: F,
) -> rusqlite::Result<()>
where
    F: Fn(Vec<String>) -> Fut,
    Fut: std::future::Future<Output = Option<String>>,
{
    let candidates: Vec<(String, Vec<String>)> = {
        let c = a.db();
        if !a.accepting_work() {
            return Ok(());
        }
        let mut q = c.prepare(&format!(
            "SELECT {COLUMNS} FROM routines r
             JOIN bots b ON b.id=r.bot_id
             LEFT JOIN bot_metadata m ON m.bot_id=b.id
             WHERE r.enabled=1 AND r.next_run_at<=?1 AND m.deleted_at IS NULL AND b.provider<>?2"
        ))?;
        let due = q
            .query_map(params![at, rooms::PROVIDER], row)?
            .collect::<Result<Vec<_>, _>>()?;
        let mut list = Vec::new();
        for routine in due {
            let Some((urls, _)) = routine_preflight_spec(&routine) else {
                continue;
            };
            let id = routine["id"].as_str().unwrap().to_owned();
            let bot = routine["bot_id"].as_str().unwrap();
            let active: bool = c.query_row(
                "SELECT EXISTS(SELECT 1 FROM bot_messages m JOIN tasks t ON t.id=m.task_id
                 WHERE m.bot_id=?1 AND m.request_id LIKE ?2 AND t.status IN ('queued','running'))",
                params![bot, format!("routine:{id}:%")],
                |r| r.get(0),
            )?;
            if !active {
                list.push((id, urls));
            }
        }
        list
    };

    let mut sampled = HashMap::new();
    for (id, urls) in candidates {
        if !a.accepting_work() {
            return Ok(());
        }
        let fp = fetcher(urls).await;
        sampled.insert(id, fp);
    }

    tick_core(a, at, &sampled)
}

fn tick_core(
    a: &App,
    at: i64,
    sampled_hashes: &HashMap<String, Option<String>>,
) -> rusqlite::Result<()> {
    let mut touched = Vec::new();
    {
        let mut c = a.db();
        // Retirement also takes the DB lock. Leave due slots for the next backend.
        if !a.accepting_work() {
            return Ok(());
        }
        notice(&c, a.space.live.changed(), at)?;
        let due = {
            let mut q = c.prepare(&format!(
                "SELECT {COLUMNS} FROM routines r
                 JOIN bots b ON b.id=r.bot_id
                 LEFT JOIN bot_metadata m ON m.bot_id=b.id
                 WHERE r.enabled=1 AND r.next_run_at<=?1 AND m.deleted_at IS NULL AND b.provider<>?2"
            ))?;
            let rows = q
                .query_map(params![at, rooms::PROVIDER], row)?
                .collect::<Result<Vec<_>, _>>()?;
            rows
        };
        for routine in due {
            let id = routine["id"].as_str().unwrap();
            if once_ran(&routine) {
                c.execute("UPDATE routines SET enabled=0 WHERE id=?1", [id])?;
                continue;
            }
            let preflight_spec = routine_preflight_spec(&routine);
            if let (Some((_, ref prompt_hash)), Some(Some(ref current_hash))) =
                (&preflight_spec, sampled_hashes.get(id))
            {
                let bot = routine["bot_id"].as_str().unwrap();
                let active: bool = c.query_row(
                    "SELECT EXISTS(SELECT 1 FROM bot_messages m JOIN tasks t ON t.id=m.task_id
                     WHERE m.bot_id=?1 AND m.request_id LIKE ?2 AND t.status IN ('queued','running'))",
                    params![bot, format!("routine:{id}:%")],
                    |r| r.get(0),
                )?;
                let unchanged_within_heartbeat = !active
                    && load_preflight_state(&c, id).is_some_and(|state| {
                        state.prompt_hash == *prompt_hash
                            && state.silent_hash.as_deref() == Some(current_hash.as_str())
                            && (0..PREFLIGHT_HEARTBEAT_SECS).contains(&(at - state.last_llm_at))
                    });
                if unchanged_within_heartbeat {
                    match next_of(&routine, at) {
                        Ok(next) => c.execute(
                            "UPDATE routines SET last_run_at=?2,next_run_at=?3 WHERE id=?1",
                            params![id, at, next],
                        )?,
                        Err(_) => c.execute("UPDATE routines SET enabled=0 WHERE id=?1", [id])?,
                    };
                    continue;
                }
            }
            let one_off = routine["schedule"] == ONCE;
            let late = at - routine["next_run_at"].as_i64().unwrap_or(at);
            let fired = fire(a, &mut c, &routine, at, late).is_ok();
            if fired {
                if let Some((_, prompt_hash)) = preflight_spec {
                    let task_id: Option<String> = c
                        .query_row(
                            "SELECT task_id FROM bot_messages WHERE bot_id=?1 AND request_id=?2",
                            params![
                                routine["bot_id"].as_str().unwrap(),
                                format!("routine:{id}:{at}")
                            ],
                            |r| r.get(0),
                        )
                        .optional()?;
                    let state = UrlPreflightState {
                        prompt_hash,
                        silent_hash: None,
                        last_llm_at: at,
                        pending_task: task_id,
                        pending_hash: sampled_hashes.get(id).and_then(Clone::clone),
                    };
                    save_preflight_state(&c, id, &state);
                } else {
                    clear_preflight_state(&c, id);
                }
                touched.push(routine["bot_id"].as_str().unwrap().to_owned());
                if one_off {
                    continue;
                }
            }
            // An unqueued one-off or a busy watcher should retry shortly.
            let next = if one_off || (!fired && routine["watch"].is_string()) {
                Ok(at + SETTLE)
            } else {
                next_of(&routine, at)
            };
            match next {
                Ok(next) => c.execute(
                    "UPDATE routines SET next_run_at=?2 WHERE id=?1",
                    params![id, next],
                )?,
                Err(_) => c.execute("UPDATE routines SET enabled=0 WHERE id=?1", [id])?,
            };
        }
    }
    for bot in touched {
        bot_workbench::drain(a, &bot);
    }
    Ok(())
}
pub fn spawn_scheduler(a: App) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(20)).await;
            if a.shutting_down.load(Ordering::SeqCst) {
                return;
            }
            if let Err(e) = tick_with_preflight(&a, crate::time_util::now()).await {
                eprintln!("routine scheduler failed: {e}");
            }
            if let Err(e) = approvals::sweep_app(&a) {
                eprintln!("could not expire old approvals: {e}");
            }
        }
    });
}
