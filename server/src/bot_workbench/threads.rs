//! Tabs in one bot's chat: separate conversations with the same bot, its memory and its workspace.
//! A run belongs to the tab it was asked in; one in no tab is the bot's first conversation (""),
//! which routines, Telegram and other bots keep talking to.
use super::*;

pub fn init(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch("CREATE TABLE IF NOT EXISTS bot_threads(id TEXT PRIMARY KEY,bot_id TEXT NOT NULL REFERENCES bots(id),created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')));
CREATE INDEX IF NOT EXISTS idx_bot_threads_bot_created ON bot_threads(bot_id, created_at);
CREATE TABLE IF NOT EXISTS closed_bot_threads(thread_id TEXT PRIMARY KEY REFERENCES bot_threads(id));
CREATE TABLE IF NOT EXISTS thread_tasks(task_id TEXT PRIMARY KEY REFERENCES tasks(id),thread_id TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS thread_tasks_thread ON thread_tasks(thread_id);
CREATE TABLE IF NOT EXISTS thread_models(thread_id TEXT PRIMARY KEY REFERENCES bot_threads(id),provider TEXT NOT NULL,vendor TEXT,model TEXT,effort TEXT,speed TEXT);
CREATE TABLE IF NOT EXISTS thread_meta(thread_id TEXT PRIMARY KEY REFERENCES bot_threads(id) ON DELETE CASCADE,title TEXT,pinned INTEGER NOT NULL DEFAULT 0);")
}
/// SQL for the tab of the run in `column`. A closed tab's runs keep its id, so they never fall
/// back into the first conversation.
/// `column` names its table: a bare `task_id` would be thread_tasks' own.
pub fn of(column: &str) -> String {
    format!("COALESCE((SELECT tt.thread_id FROM thread_tasks tt WHERE tt.task_id={column}),'')")
}
/// The tab a chat entry shows in: a member's group turn runs in its own tab for the room
/// (`rooms::thread`), but the room shows it in its one conversation.
pub fn entry_shown(task: &str, chat: &str) -> String {
    let tab = of(task);
    format!("(CASE WHEN {tab}='room:'||{chat} THEN '' ELSE {tab} END)")
}
pub fn thread_of(c: &Connection, task: &str) -> rusqlite::Result<String> {
    c.query_row(&format!("SELECT {}", of("?1")), [task], |r| r.get(0))
}

pub fn threads_of_batch(
    c: &Connection,
    task_ids: &[&str],
) -> rusqlite::Result<HashMap<String, String>> {
    if task_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut stmt = c.prepare_cached(
        "SELECT task_id, thread_id FROM thread_tasks WHERE task_id IN (SELECT value FROM json_each(?1))",
    )?;
    let mut out = HashMap::new();
    let mut rows = stmt.query([json!(task_ids).to_string()])?;
    while let Some(r) = rows.next()? {
        out.insert(r.get::<_, String>(0)?, r.get::<_, String>(1)?);
    }
    Ok(out)
}
/// The tab of `bot`'s chat a run shows in: for work another bot does for it, or its own
/// background run (whose tab nobody opens), the tab that asked. As SQL, with the bot in `?1`.
pub fn shown_sql(task: &str) -> String {
    format!("COALESCE((WITH RECURSIVE up(id,depth) AS (SELECT {task},0 UNION SELECT d.parent_task,u.depth+1 FROM delegations d JOIN up u ON d.task_id=u.id WHERE d.parent_task IS NOT NULL AND u.depth<64) SELECT {0} FROM up u JOIN tasks t ON t.id=u.id WHERE t.bot_id=?1 AND {0} NOT LIKE '{1}%' ORDER BY u.depth LIMIT 1),'')", of("u.id"), crate::fleet::background::THREAD_PREFIX)
}
/// None means the ID has no tab row yet.
pub fn owned_open(c: &Connection, bot: &str, thread: &str) -> rusqlite::Result<Option<bool>> {
    c.query_row(
        "SELECT bot_id=?2 AND NOT EXISTS(SELECT 1 FROM closed_bot_threads WHERE thread_id=?1) FROM bot_threads WHERE id=?1",
        params![thread, bot],
        |r| r.get(0),
    )
    .optional()
}
/// Accepts an open tab of this bot or a fresh draft ID.
pub fn validate(c: &Connection, bot: &str, thread: &str) -> Result<(), ApiError> {
    if thread.is_empty() {
        return Ok(());
    }
    if thread.len() > 64
        || !thread
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
    {
        return Err(unknown("找不到这段对话"));
    }
    if !owned_open(c, bot, thread)?.unwrap_or(true) {
        return Err(unknown("找不到这段对话"));
    }
    Ok(())
}
/// Records the run's validated tab, opening it on the first send.
pub fn place(c: &Connection, bot: &str, thread: &str, task: &str) -> Result<(), ApiError> {
    if thread.is_empty() {
        return Ok(());
    }
    c.execute(
        "INSERT OR IGNORE INTO bot_threads(id,bot_id) VALUES(?1,?2)",
        params![thread, bot],
    )?;
    c.execute(
        "INSERT INTO thread_tasks(task_id,thread_id) VALUES(?1,?2)",
        params![task, thread],
    )?;
    Ok(())
}
/// The model a tab picked for itself. It counts only while the bot stays on the engine and vendor
/// it was picked on; after a switch the tab follows the bot again.
fn picked(
    a: &crate::App,
    c: &Connection,
    bot: &str,
    thread: &str,
) -> rusqlite::Result<Option<Value>> {
    if a.hooks.policy().shared(a) {
        return Ok(None);
    }
    let choice = bot_config::model_choice(c, bot);
    c.query_row(
        "SELECT m.model,m.effort,m.speed FROM thread_models m JOIN bot_threads th ON th.id=m.thread_id JOIN bots b ON b.id=th.bot_id WHERE m.thread_id=?1 AND th.bot_id=?2 AND m.provider=b.provider AND m.vendor IS ?3",
        params![thread, bot, choice.vendor],
        |r| {
            Ok(json!({
                "model": r.get::<_, Option<String>>(0)?,
                "effort": r.get::<_, Option<String>>(1)?,
                "speed": r.get::<_, Option<String>>(2)?,
            }))
        },
    )
    .optional()
}
/// The bot's model choice, or the one the run's tab picked.
pub fn choice(a: &crate::App, c: &Connection, bot: &str, thread: &str) -> bot_config::ModelChoice {
    let mut choice = bot_config::model_choice(c, bot);
    if let Ok(Some(tab)) = picked(a, c, bot, thread) {
        let text = |key: &str| tab[key].as_str().map(str::to_owned);
        choice.model = text("model");
        choice.effort = text("effort");
        choice.speed = text("speed");
    }
    choice
}
/// Patch only the supplied settings against the latest choice. An empty object follows the bot;
/// an explicit null model selects the CLI default, even if all three settings are null.
pub async fn pick(
    State(a): State<App>,
    Path((bot, thread)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> ApiResult {
    let fields = body.as_object().ok_or_else(|| bad("必须是对象"))?;
    if fields
        .keys()
        .any(|k| !["model", "effort", "speed"].contains(&k.as_str()))
    {
        return Err(bad("每段对话只能单独选模型、思考强度和速度"));
    }
    let text = |key: &str| -> Result<Option<String>, ApiError> {
        match &fields.get(key).unwrap_or(&Value::Null) {
            Value::Null => Ok(None),
            Value::String(v) if bot_config::valid_choice(v) => Ok(Some(v.clone())),
            _ => Err(bad("模型设置无效")),
        }
    };
    let (model, effort, speed) = (text("model")?, text("effort")?, text("speed")?);
    let (provider, vendor) = {
        let c = a.read_db();
        if thread.is_empty() {
            return Err(unknown("找不到这段对话"));
        }
        validate(&c, &bot, &thread)?;
        let found = super::bot(&a, &c, &bot)?;
        if a.hooks.policy().company_model_applies(&a, &c, &found) {
            return Err(unknown("找不到这个接口"));
        }
        if found.get("members").is_some() {
            return Err(bad("群聊按每个成员自己的模型运行"));
        }
        (
            found["provider"].as_str().unwrap_or_default().to_owned(),
            bot_config::model_choice(&c, &bot).vendor,
        )
    };
    // Older clients send desktop-hosted team Bot changes through this tab endpoint.
    if a.hooks.policy().shared(&a) {
        if !fields.is_empty() {
            let _ = bot_config::patch(State(a), Path(bot), Json(body)).await?;
        }
        return Ok(Json(json!({"id":thread,"model":null})));
    }
    let wanted = bot_config::ModelChoice {
        model: model.clone(),
        vendor: vendor.clone(),
        ..Default::default()
    };
    crate::providers::validate_for(&a, &bot, &provider, &wanted)
        .await
        .map_err(bad)?;
    let c = a.db.lock().unwrap();
    validate(&c, &bot, &thread)?;
    let found = super::bot(&a, &c, &bot)?;
    if a.hooks.policy().company_model_applies(&a, &c, &found) {
        return Err(unknown("找不到这个接口"));
    }
    let current = choice(&a, &c, &bot, &thread);
    if found["provider"] != provider || current.vendor != vendor {
        return Err(conflict("Bot 的引擎变了，请重新选择"));
    }
    // Read after validation's await: independent rapid picks must merge with the last commit,
    // not the UI snapshot or the choice seen before another request finished.
    let model = if fields.contains_key("model") {
        model
    } else {
        current.model
    };
    let effort = if fields.contains_key("effort") {
        effort
    } else {
        current.effort
    };
    let speed = if fields.contains_key("speed") {
        speed
    } else {
        current.speed
    };
    let tx = c.unchecked_transaction()?;
    tx.execute(
        "INSERT OR IGNORE INTO bot_threads(id,bot_id) VALUES(?1,?2)",
        params![thread, bot],
    )?;
    if fields.is_empty() {
        tx.execute("DELETE FROM thread_models WHERE thread_id=?1", [&thread])?;
    } else {
        tx.execute(
            "INSERT OR REPLACE INTO thread_models VALUES(?1,?2,?3,?4,?5,?6)",
            params![thread, provider, vendor, model, effort, speed],
        )?;
    }
    tx.commit()?;
    crate::sync_hub::bump_chat_for_thread(&a, &bot, &thread);
    Ok(Json(
        json!({"id":thread,"model":picked(&a, &c, &bot, &thread)?}),
    ))
}
fn deserialize_some<'de, T, D>(deserializer: D) -> Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

#[derive(Default, Deserialize)]
pub struct ThreadMetaPatch {
    #[serde(default, deserialize_with = "deserialize_some")]
    pub title: Option<Option<String>>,
    #[serde(default)]
    pub pinned: Option<bool>,
}

/// Display width of a character for compact conversation titles (wide/CJK = 2, ASCII = 1).
fn title_char_width(ch: char) -> usize {
    if ch.is_ascii() {
        1
    } else {
        2
    }
}

fn title_display_width(text: &str) -> usize {
    text.chars().map(title_char_width).sum()
}

/// Strip markdown inline links `[label](url)` -> `label` without dropping plain brackets.
fn unwrap_markdown_links(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        if let Some(mid) = after_open.find("](") {
            let label = &after_open[..mid];
            let after_mid = &after_open[mid + 2..];
            if let Some(close) = after_mid.find(')') {
                let url = &after_mid[..close];
                if !label.is_empty() && !url.contains(char::is_whitespace) {
                    out.push_str(label);
                    rest = &after_mid[close + 1..];
                    continue;
                }
            }
        }
        out.push('[');
        rest = after_open;
    }
    out.push_str(rest);
    out
}

/// Strip leading markdown block syntax (headings, blockquotes, bullet/numbered lists).
fn strip_leading_markdown(mut line: &str) -> &str {
    loop {
        let before = line;
        line = line.trim_start();
        if let Some(rest) = line.strip_prefix('#') {
            let hashes = rest.trim_start_matches('#');
            if hashes.starts_with(char::is_whitespace) {
                line = hashes.trim_start();
                continue;
            }
        }
        if let Some(rest) = line.strip_prefix('>') {
            line = rest.trim_start();
            continue;
        }
        for bullet in ["- ", "* ", "+ ", "• "] {
            if let Some(rest) = line.strip_prefix(bullet) {
                line = rest.trim_start();
                break;
            }
        }
        if line != before {
            continue;
        }
        // Numbered list prefix like "1. " or "12) "
        let digits = line.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && digits <= 3 {
            let tail = &line[digits..];
            if let Some(rest) = tail.strip_prefix(". ").or_else(|| tail.strip_prefix(") ")) {
                line = rest.trim_start();
                continue;
            }
        }
        break;
    }
    line
}

fn strip_handoff_prefix(mut text: &str) -> &str {
    loop {
        let trimmed = text.trim_start();
        if let Some(rest) = trimmed
            .strip_prefix("续接：")
            .or_else(|| trimmed.strip_prefix("续接:"))
        {
            text = rest.trim_start();
        } else {
            return trimmed;
        }
    }
}

/// Extract a clean, concise single-clause title source from raw prompt text.
fn clean_title_source(raw: &str) -> String {
    let mut in_fence = false;
    let mut outside_line = None;
    let mut fallback_line = None;
    for raw_line in raw.lines() {
        let cleaned: String = raw_line
            .chars()
            .map(|ch| if ch.is_control() { ' ' } else { ch })
            .collect();
        let trimmed = cleaned.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if trimmed.is_empty()
            || trimmed
                .chars()
                .all(|c| matches!(c, '-' | '_' | '*' | '=' | ' '))
        {
            continue;
        }
        if !in_fence && outside_line.is_none() {
            outside_line = Some(trimmed.to_owned());
            break;
        }
        if fallback_line.is_none() {
            fallback_line = Some(trimmed.to_owned());
        }
    }
    let first_line = outside_line.or(fallback_line).unwrap_or_default();
    if first_line.is_empty() {
        return String::new();
    }
    let stripped = strip_leading_markdown(&first_line);
    let unlinked = unwrap_markdown_links(stripped);
    let no_md: String = unlinked
        .replace("**", "")
        .replace("__", "")
        .replace("~~", "")
        .replace('`', "");
    let collapsed = no_md.split_whitespace().collect::<Vec<_>>().join(" ");
    let collapsed = if let Some(rest) = collapsed
        .strip_prefix("续接：")
        .or_else(|| collapsed.strip_prefix("续接:"))
    {
        let inner = strip_handoff_prefix(rest);
        if inner.is_empty() {
            "续接对话".to_owned()
        } else {
            format!("续接：{inner}")
        }
    } else {
        collapsed
    };
    // Stop at the first sentence terminator once a meaningful clause (>= 8 display units) is present.
    let mut width = 0usize;
    let mut sentence_end = None;
    let mut iter = collapsed.char_indices().peekable();
    while let Some((idx, ch)) = iter.next() {
        let is_cjk_stop = matches!(ch, '。' | '！' | '？' | '；');
        let is_ascii_stop = matches!(ch, '.' | '!' | '?' | ';')
            && iter.peek().is_none_or(|(_, next)| next.is_whitespace());
        if (is_cjk_stop || is_ascii_stop) && width >= 8 {
            sentence_end = Some(idx);
            break;
        }
        width += title_char_width(ch);
    }
    let clause = sentence_end.map_or(collapsed.as_str(), |end| &collapsed[..end]);
    clause
        .trim()
        .trim_end_matches(|ch: char| {
            matches!(
                ch,
                '？' | '?' | '！' | '!' | '。' | '.' | '，' | ',' | '、' | '；' | ';' | '：' | ':'
            )
        })
        .trim()
        .to_owned()
}

/// Clip `text` to at most `max_units` display columns (CJK = 2, ASCII = 1), preferring ASCII word
/// boundaries and appending `…` only when truncated.
fn clip_title_width(text: &str, max_units: usize) -> String {
    if title_display_width(text) <= max_units {
        return text.to_owned();
    }
    // Reserve 2 units for the ellipsis `…` so the visible width stays within `max_units`.
    let limit = max_units.saturating_sub(2);
    let mut used = 0usize;
    let mut cut_byte = 0usize;
    let mut last_space_byte = None;
    for (idx, ch) in text.char_indices() {
        let w = title_char_width(ch);
        if used + w > limit {
            break;
        }
        used += w;
        cut_byte = idx + ch.len_utf8();
        if ch == ' ' {
            last_space_byte = Some(idx);
        }
    }
    // If cutting in the middle of an ASCII word, backtrack to the nearest space when close enough.
    if let Some(next_ch) = text[cut_byte..].chars().next() {
        if next_ch.is_ascii_alphanumeric() {
            if let Some(space_idx) = last_space_byte {
                if cut_byte.saturating_sub(space_idx) <= 8
                    && title_display_width(&text[..space_idx]) >= 6
                {
                    cut_byte = space_idx;
                }
            }
        }
    }
    let clipped = text[..cut_byte]
        .trim_end()
        .trim_end_matches(|ch: char| {
            matches!(
                ch,
                '，' | ',' | '、' | '；' | ';' | '：' | ':' | '-' | '/' | '(' | '（' | '【'
            )
        })
        .trim_end();
    if clipped.is_empty() {
        return text.chars().take(max_units / 2).collect();
    }
    format!("{clipped}…")
}

/// Maximum display width for auto-generated conversation titles (20 units ≈ 10 CJK or 20 ASCII).
const AUTO_TITLE_MAX_UNITS: usize = 20;
const HANDOFF_BODY_MAX_UNITS: usize = 14;

pub(super) fn auto_title(first: Option<String>) -> String {
    let clean = clean_title_source(first.as_deref().unwrap_or_default());
    if clean.is_empty() {
        return String::new();
    }
    clip_title_width(&clean, AUTO_TITLE_MAX_UNITS)
}

fn first_prompt(c: &Connection, bot: &str, thread: &str) -> rusqlite::Result<Option<String>> {
    c.query_row(
        "SELECT COALESCE(NULLIF(TRIM(json_extract(bm.payload, '$.display_content')), ''), t.prompt)
         FROM thread_tasks x
         JOIN tasks t ON t.id = x.task_id
         LEFT JOIN bot_messages bm ON bm.task_id = t.id
         WHERE x.thread_id = ?1
           AND t.bot_id = ?2
           AND t.status <> 'usage'
           AND (bm.task_id IS NULL OR (bm.origin NOT IN ('notice', 'compact') AND json_extract(bm.payload, '$.hidden') IS NULL))
           AND NOT (t.status = 'queued' AND COALESCE(json_extract(bm.payload, '$.queue'), 0) = 1)
           AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)
         ORDER BY t.created_at, t.rowid
         LIMIT 1",
        params![thread, bot],
        |r| r.get(0),
    )
    .optional()
}

pub(super) fn effective_title(
    c: &Connection,
    bot: &str,
    thread: &str,
) -> rusqlite::Result<(String, bool)> {
    if thread.is_empty() {
        return Ok((String::new(), false));
    }
    let custom: Option<Option<String>> = c
        .query_row(
            "SELECT title FROM thread_meta WHERE thread_id=?1",
            [thread],
            |r| r.get(0),
        )
        .optional()?;
    match custom.flatten().filter(|t| !t.trim().is_empty()) {
        Some(t) => Ok((t, true)),
        None => Ok((auto_title(first_prompt(c, bot, thread)?), false)),
    }
}

const THREAD_TITLE_MAX_CHARS: usize = 60;
const FORK_TITLE_SUFFIX: &str = " (分支)";

pub async fn set_meta(
    State(a): State<App>,
    Path((bot, thread)): Path<(String, String)>,
    headers: axum::http::HeaderMap,
    Json(body): Json<ThreadMetaPatch>,
) -> ApiResult {
    if thread.is_empty()
        || !a
            .hooks
            .policy()
            .central_can_see_thread(&a, &headers, &thread)
    {
        return Err(unknown("找不到这段对话"));
    }
    if a.hooks.policy().shared(&a)
        && (thread == crate::hooks::CENTRAL_ORIGINAL_MAIN
            || a.hooks.policy().central_named_main(&thread))
    {
        return Err(bad("这一项不能改名或删除"));
    }
    let user = a.hooks.policy().author(&a, &headers).map(|(user, _)| user);
    a.hooks.policy().central_watch_only(
        &a,
        (user.as_deref(), a.hooks.policy().admin(&headers)),
        &bot,
        &thread,
    )?;
    let next_title = match body.title {
        None => None,
        Some(None) => Some(None),
        Some(Some(raw)) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Some(None)
            } else if trimmed.chars().count() > THREAD_TITLE_MAX_CHARS {
                return Err(bad("对话标题最多 60 个字"));
            } else if trimmed.chars().any(char::is_control) {
                return Err(bad("输入无效"));
            } else if crate::chat_secrets::contains(trimmed.as_bytes()) {
                return Err(bad(crate::chat_secrets::REJECTED));
            } else {
                Some(Some(trimmed.to_owned()))
            }
        }
    };
    let (title, custom_title, pinned) = {
        let c = a.db.lock().unwrap();
        quota::execution(&a, &c, &bot, None)?;
        validate(&c, &bot, &thread)?;
        let _ = super::bot(&a, &c, &bot)?;
        let (cur_title, cur_pinned): (Option<String>, bool) = c
            .query_row(
                "SELECT title, pinned FROM thread_meta WHERE thread_id=?1",
                [&thread],
                |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, i64>(1)? != 0)),
            )
            .optional()?
            .unwrap_or((None, false));
        let final_title = match next_title {
            None => cur_title,
            Some(title) => title,
        };
        let final_pinned = body.pinned.unwrap_or(cur_pinned);
        let tx = c.unchecked_transaction()?;
        tx.execute(
            "INSERT OR IGNORE INTO bot_threads(id,bot_id) VALUES(?1,?2)",
            params![thread, bot],
        )?;
        tx.execute(
            "INSERT INTO thread_meta(thread_id, title, pinned) VALUES(?1, ?2, ?3)
             ON CONFLICT(thread_id) DO UPDATE SET title=excluded.title, pinned=excluded.pinned",
            params![thread, final_title, i64::from(final_pinned)],
        )?;
        tx.commit()?;
        let (effective, is_custom) = match final_title.filter(|t| !t.trim().is_empty()) {
            Some(t) => (t, true),
            None => (auto_title(first_prompt(&c, &bot, &thread)?), false),
        };
        (effective, is_custom, final_pinned)
    };
    crate::sync_hub::bump_chat_for_thread(&a, &bot, &thread);
    Ok(Json(json!({
        "id": thread,
        "title": title,
        "custom_title": custom_title,
        "pinned": pinned,
    })))
}

pub(super) fn pending_approvals_by_thread(
    a: &crate::App,
    c: &Connection,
    bot: &str,
    main: &str,
    reader: Option<approvals::TeamReader<'_>>,
) -> rusqlite::Result<std::collections::HashMap<String, u64>> {
    let sleeping = json!(quota::sleeping(a, c)?).to_string();
    let sql = format!(
        "WITH RECURSIVE visible(task_id) AS (
             SELECT id FROM tasks WHERE bot_id=?1
             UNION SELECT task_id FROM room_runs WHERE room_id=?1
             UNION SELECT d.task_id FROM delegations d JOIN visible v ON d.parent_task=v.task_id
         ), sleeping(id) AS (SELECT value FROM json_each(?3))
         SELECT {},
                ca.task_id,
                ca.connector,
                COALESCE(json_extract(ca.request, '$.path'), ''),
                json_type(ca.request, '$.body.production') IS 'true'
         FROM connector_actions ca
         WHERE ca.task_id IN (SELECT task_id FROM visible)
           AND ca.status='pending'
           AND ca.expires_at>?2
           AND ca.bot_id NOT IN (SELECT id FROM sleeping)
           AND NOT EXISTS(
               SELECT 1 FROM events e WHERE e.task_id=ca.task_id
                 AND e.kind='connector_action_started' AND json_extract(e.data,'$.automatic')=1
                 AND json_extract(e.data,'$.action_id')=ca.id
           )
           AND NOT EXISTS(
               SELECT 1 FROM room_runs r WHERE r.task_id=ca.task_id AND r.room_id IN (SELECT id FROM sleeping)
           )",
        shown_sql("ca.task_id")
    );
    let mut stmt = c.prepare_cached(&sql)?;
    let rows = stmt.query_map(params![bot, crate::approvals::now(), sleeping], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, bool>(4)?,
        ))
    })?;
    let shared = a.hooks.policy().shared(a);
    let mut map = std::collections::HashMap::new();
    for row in rows {
        let (thread, task_id, connector, path, production) = row?;
        if shared && a.hooks.policy().central_archived_main(&thread, main) {
            continue;
        }
        if let Some(reader) = reader.filter(|_| shared) {
            let author = a.hooks.policy().author_of(c, &task_id)?;
            let prod = connector == crate::bot_tools::deployment::CONNECTOR && production;
            if !reader.can_act_on_pending(&connector, &path, prod, author.as_deref()) {
                continue;
            }
        }
        *map.entry(thread).or_insert(0) += 1;
    }
    Ok(map)
}

/// The open tabs, named by custom title or how each began, with pinning, pending approvals,
/// and the model each picked for itself.
pub(super) fn list_with_main_pending(
    a: &crate::App,
    c: &Connection,
    bot: &str,
    main: &str,
    reader: Option<approvals::TeamReader<'_>>,
) -> rusqlite::Result<(Vec<Value>, u64)> {
    let pending = pending_approvals_by_thread(a, c, bot, main, reader)?;
    let main_pending = pending.get(main).copied().unwrap_or(0);
    let mut tabs: Vec<Value> = c
        .prepare_cached(
            "SELECT th.id,
                    (SELECT COALESCE(NULLIF(TRIM(json_extract(bm.payload, '$.display_content')), ''), t.prompt)
                     FROM thread_tasks x
                     JOIN tasks t ON t.id=x.task_id
                     LEFT JOIN bot_messages bm ON bm.task_id=t.id
                     WHERE x.thread_id=th.id
                       AND t.bot_id=th.bot_id
                       AND t.status<>'usage'
                       AND (bm.task_id IS NULL OR (bm.origin NOT IN ('notice', 'compact') AND json_extract(bm.payload, '$.hidden') IS NULL))
                       AND NOT (t.status='queued' AND COALESCE(json_extract(bm.payload, '$.queue'), 0)=1)
                       AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id=t.id)
                     ORDER BY t.created_at,t.rowid LIMIT 1),
                    tm.title,
                    COALESCE(tm.pinned,0)
             FROM bot_threads th
             LEFT JOIN thread_meta tm ON tm.thread_id=th.id
             WHERE th.bot_id=?1
               AND NOT EXISTS(SELECT 1 FROM closed_bot_threads WHERE thread_id=th.id)
             ORDER BY COALESCE(tm.pinned,0) DESC, th.created_at, th.rowid",
        )?
        .query_map([bot], |r| {
            let id: String = r.get(0)?;
            let first: Option<String> = r.get(1)?;
            let custom: Option<String> = r.get(2)?;
            let pinned = r.get::<_, i64>(3)? != 0;
            let (title, custom_title) = match custom.filter(|t| !t.trim().is_empty()) {
                Some(t) => (t, true),
                None => (auto_title(first), false),
            };
            let pending_approvals = pending.get(&id).copied().unwrap_or(0);
            Ok(json!({
                "id": id,
                "title": title,
                "custom_title": custom_title,
                "pinned": pinned,
                "pending_approvals": pending_approvals,
            }))
        })?
        .collect::<Result<_, _>>()?;
    if !tabs.is_empty() {
        let shared = a.hooks.policy().shared(a);
        let company = a.hooks.policy().company_models(a)
            && (!shared || a.hooks.execution().chosen(a, c, bot).is_none());
        let mut picked_by_thread: HashMap<String, Value> = HashMap::new();
        if !company && !shared {
            let choice = bot_config::model_choice(c, bot);
            let mut stmt = c.prepare_cached(
                "SELECT m.thread_id,m.model,m.effort,m.speed
                 FROM thread_models m
                 JOIN bot_threads th ON th.id=m.thread_id
                 JOIN bots b ON b.id=th.bot_id
                 WHERE th.bot_id=?1 AND m.provider=b.provider AND m.vendor IS ?2",
            )?;
            let mut rows = stmt.query(params![bot, choice.vendor])?;
            while let Some(r) = rows.next()? {
                picked_by_thread.insert(
                    r.get::<_, String>(0)?,
                    json!({
                        "model": r.get::<_, Option<String>>(1)?,
                        "effort": r.get::<_, Option<String>>(2)?,
                        "speed": r.get::<_, Option<String>>(3)?,
                    }),
                );
            }
        }
        let mut owners_by_thread: HashMap<String, String> = HashMap::new();
        if shared {
            let tab_ids: Vec<&str> = tabs.iter().filter_map(|t| t["id"].as_str()).collect();
            let mut stmt = c.prepare_cached(
                "SELECT x.thread_id, m.author_name
                 FROM thread_tasks x
                 JOIN bot_messages m ON m.task_id=x.task_id
                 WHERE x.thread_id IN (SELECT value FROM json_each(?1))
                   AND m.author_name IS NOT NULL
                 ORDER BY x.thread_id, m.rowid",
            )?;
            let mut rows = stmt.query([json!(tab_ids).to_string()])?;
            while let Some(r) = rows.next()? {
                let tid: String = r.get(0)?;
                owners_by_thread
                    .entry(tid)
                    .or_insert(r.get::<_, String>(1)?);
            }
        }
        for tab in &mut tabs {
            let model = if !company && !shared {
                tab["id"]
                    .as_str()
                    .and_then(|id| picked_by_thread.remove(id))
            } else {
                None
            };
            let owner = if shared {
                Some(
                    tab["id"]
                        .as_str()
                        .and_then(|id| owners_by_thread.remove(id)),
                )
            } else {
                None
            };
            if let Some(model) = model {
                tab["model"] = model;
            }
            // A team Bot's admin sees whose each conversation is.
            if let Some(owner) = owner {
                tab["owner"] = owner.into();
            }
        }
    }
    Ok((tabs, main_pending))
}

#[cfg(test)]
pub(super) fn list(a: &crate::App, c: &Connection, bot: &str) -> rusqlite::Result<Vec<Value>> {
    let main = a.hooks.policy().central_main_thread(a, bot)?;
    Ok(list_with_main_pending(a, c, bot, &main, None)?.0)
}

pub async fn list_route(
    State(a): State<App>,
    Path(bot): Path<String>,
    headers: axum::http::HeaderMap,
) -> ApiResult {
    let author = a.hooks.policy().author(&a, &headers);
    let reader = author.as_ref().map(|(user, _)| approvals::TeamReader {
        user,
        admin: a.hooks.policy().admin(&headers),
        head: a.hooks.policy().central_approver(&headers),
    });
    let c = a.read_db();
    quota::execution(&a, &c, &bot, None)?;
    let _ = super::bot(&a, &c, &bot)?;
    let main = {
        let from_entry = a.hooks.policy().central_main_thread(&a, &bot)?;
        if !from_entry.is_empty() || !a.hooks.policy().shared(&a) {
            from_entry
        } else {
            a.hooks.policy().central_main_header(&headers).to_owned()
        }
    };
    let (mut threads, main_pending_approvals) =
        list_with_main_pending(&a, &c, &bot, &main, reader)?;
    if a.hooks.policy().shared(&a) {
        threads.retain(|tab| {
            tab["id"]
                .as_str()
                .is_some_and(|id| a.hooks.policy().central_can_see_thread(&a, &headers, id))
        });
    }
    Ok(Json(json!({
        "threads": threads,
        "main_pending_approvals": main_pending_approvals,
    })))
}
fn safe_thread_tab(thread: &str) -> bool {
    !thread.is_empty()
        && thread.len() <= 64
        && !thread.contains("..")
        && !thread.contains('/')
        && !thread.contains('\\')
        && thread
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn remove_thread_home_dir(a: &App, home: &std::path::Path, thread: &str) {
    if !safe_thread_tab(thread) {
        return;
    }
    let dir = home.join(a.hooks.execution().tab_home_name(thread));
    if dir.parent() != Some(home) {
        return;
    }
    if std::fs::symlink_metadata(&dir)
        .is_ok_and(|meta| meta.is_dir() && !crate::attachments::workspace_files::is_link(&meta))
    {
        if let Err(error) = std::fs::remove_dir_all(&dir) {
            if error.kind() != std::io::ErrorKind::NotFound {
                eprintln!(
                    "could not remove closed thread directory {}: {error}",
                    dir.display()
                );
            }
        }
    }
}

/// Closes a tab: its turns leave the chat the way a deleted message does, and stay with the bot.
pub async fn close(
    State(a): State<App>,
    Path((bot, thread)): Path<(String, String)>,
    headers: axum::http::HeaderMap,
) -> ApiResult {
    let own = a.hooks.policy().central_own(&a, &headers);
    if !a
        .hooks
        .policy()
        .central_can_see_thread(&a, &headers, &thread)
    {
        return Err(unknown("找不到这段对话"));
    }
    if a.hooks.policy().shared(&a) && a.hooks.policy().central_named_main(&thread) {
        return Err(bad("团队主对话和归档不能关闭"));
    }
    let c = a.db.lock().unwrap();
    if owned_open(&c, &bot, &thread)? != Some(true) {
        return Err(unknown("找不到这段对话"));
    }
    // The default private conversation stays open. Extra conversations belong to their author.
    if a.hooks.policy().central_reserved(&a, &thread)
        && own.as_deref().is_none_or(|own| own == thread)
    {
        return Err(bad("员工自己的对话不能关掉"));
    }
    let mut busy: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM thread_tasks x JOIN tasks t ON t.id=x.task_id WHERE x.thread_id=?1 AND t.bot_id=?2 AND (t.status IN ('queued','running') OR EXISTS(SELECT 1 FROM connector_actions a WHERE a.task_id=t.id AND a.status='approved')))",
        params![thread, bot],
        |r| r.get(0),
    )?;
    // Work another bot is still doing for this tab would come back to it.
    let tasks: Vec<String> = c
        .prepare("SELECT x.task_id FROM thread_tasks x JOIN tasks t ON t.id=x.task_id WHERE x.thread_id=?1 AND t.bot_id=?2")?
        .query_map(params![thread, bot], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for task in &tasks {
        busy |= crate::fleet::active_descendants(&c, task)? > 0;
    }
    // Nor may it close on a background run whose result or approval is still on its way back.
    busy |= c.query_row(
        &format!(
            "SELECT EXISTS(SELECT 1 FROM background_runs b JOIN tasks t ON t.id=b.task_id
             WHERE (t.status IN ('queued','running')
                    OR EXISTS(SELECT 1 FROM connector_actions a WHERE a.task_id=t.id AND a.status IN ('pending','approved')))
               AND {}=?1 AND t.bot_id=?2)",
            of("b.parent_task")
        ),
        params![thread, bot],
        |r| r.get::<_, bool>(0),
    )?;
    if busy {
        return Err(conflict("请等这段对话的回复结束"));
    }
    let tx = c.unchecked_transaction()?;
    // A card still waiting there has nowhere left to be answered.
    for task in &tasks {
        crate::approvals::cancel_task(&tx, task)?;
        crate::search::delete_task(&tx, task)?;
    }
    tx.execute(
        "INSERT OR IGNORE INTO forgotten_turns(task_id,bot_id) SELECT x.task_id,t.bot_id FROM thread_tasks x JOIN tasks t ON t.id=x.task_id WHERE x.thread_id=?1 AND t.bot_id=?2",
        params![thread, bot],
    )?;
    tx.execute(
        "DELETE FROM message_reactions WHERE entry_id IN (SELECT id FROM bot_chat_entries WHERE bot_id=?2 AND task_id IN (SELECT task_id FROM thread_tasks WHERE thread_id=?1))",
        params![thread, bot],
    )?;
    tx.execute(
        "DELETE FROM message_bookmarks WHERE bot_id=?2 AND (thread_id=?1 OR entry_id IN (SELECT id FROM bot_chat_entries WHERE bot_id=?2 AND task_id IN (SELECT task_id FROM thread_tasks WHERE thread_id=?1)))",
        params![thread, bot],
    )?;
    tx.execute(
        "DELETE FROM bot_chat_entries WHERE bot_id=?2 AND task_id IN (SELECT task_id FROM thread_tasks WHERE thread_id=?1)",
        params![thread, bot],
    )?;
    tx.execute(
        "INSERT INTO closed_bot_threads(thread_id) VALUES(?1)",
        [&thread],
    )?;
    crate::bot_pulls::purge_thread(&tx, &bot, &thread)?;
    if safe_thread_tab(&thread) {
        let tab_home = a.hooks.execution().tab_home_name(&thread);
        let dir = a.profile.home.join(&tab_home);
        let work_dir = dir.join(crate::attachments::WORK);
        let is_real_dir = |p: &std::path::Path| {
            std::fs::symlink_metadata(p).is_ok_and(|meta| {
                meta.is_dir() && !crate::attachments::workspace_files::is_link(&meta)
            })
        };
        let valid_canon_work = if is_real_dir(&dir) && is_real_dir(&work_dir) {
            a.profile
                .home
                .canonicalize()
                .ok()
                .zip(work_dir.canonicalize().ok())
                .and_then(|(canon_home, cw)| {
                    cw.starts_with(canon_home.join(&tab_home)).then_some(cw)
                })
        } else {
            None
        };
        if let Some(cw) = valid_canon_work {
            if crate::schema::table_exists(&tx, "github_clones")? {
                let paths: Vec<String> = tx
                    .prepare("SELECT path FROM github_clones WHERE bot_id=?1")?
                    .query_map([&bot], |r| r.get(0))?
                    .collect::<Result<_, _>>()?;
                for path in paths {
                    let candidate = std::path::Path::new(&path);
                    if candidate.starts_with(&work_dir) || candidate.starts_with(&cw) {
                        tx.execute(
                            "DELETE FROM github_clones WHERE bot_id=?1 AND path=?2",
                            params![bot, path],
                        )?;
                    }
                }
            }
        }
    }
    tx.commit()?;
    drop(c);
    crate::sync_hub::bump_chat_for_thread(&a, &bot, &thread);
    a.sync.bump_bots();
    a.sync.bump_waiting();
    if a.hooks.policy().shared(&a) {
        remove_thread_home_dir(&a, &a.profile.home, &thread);
    }
    Ok(Json(json!({ "closed": thread })))
}

const HANDOFF_MAX_TURNS: usize = 24;
const HANDOFF_MAX_BYTES: usize = 24 * 1024;

#[derive(Default, Deserialize)]
pub struct HandoffThreadRequest {
    #[serde(default)]
    pub source_thread: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
}

fn collect_changed_files<'a>(
    c: &Connection,
    task_ids: impl IntoIterator<Item = &'a str>,
) -> rusqlite::Result<BTreeSet<String>> {
    let mut changed_files = BTreeSet::new();
    let mut fc_stmt = c.prepare(
        "SELECT data FROM events WHERE task_id = ?1 AND kind = 'file_changes' ORDER BY id DESC LIMIT 1",
    )?;
    for task_id in task_ids {
        if let Some(data) = fc_stmt
            .query_row([task_id], |r| r.get::<_, String>(0))
            .optional()?
        {
            if let Ok(parsed) = serde_json::from_str::<Value>(&data) {
                let reverted: BTreeSet<&str> = parsed["reverted_files"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                for file in parsed["files"].as_array().into_iter().flatten() {
                    if let Some(path) = file["path"].as_str() {
                        if !reverted.contains(path) {
                            changed_files.insert(path.to_owned());
                        }
                    }
                }
            }
        }
    }
    Ok(changed_files)
}

fn seed_output_event(provider: &str, summary: &str) -> Value {
    if provider == "codex" {
        json!({
            "type": "item.completed",
            "item": {
                "type": "agent_message",
                "text": summary,
            }
        })
    } else {
        json!({
            "type": "result",
            "subtype": "success",
            "is_error": false,
            "result": summary,
        })
    }
}

fn build_handoff_summary(
    c: &Connection,
    bot: &str,
    source_thread: &str,
    bot_provider: &str,
) -> rusqlite::Result<(String, Option<String>)> {
    build_handoff_summary_excluding(c, bot, source_thread, bot_provider, None)
}

fn build_handoff_summary_excluding(
    c: &Connection,
    bot: &str,
    source_thread: &str,
    bot_provider: &str,
    exclude_task: Option<&str>,
) -> rusqlite::Result<(String, Option<String>)> {
    let thread_sql = of("t.id");
    let mut stmt = c.prepare(&format!(
        "SELECT t.id, t.prompt, COALESCE(tc.provider, ?3), COALESCE(bm.origin, ''), t.status
         FROM tasks t
         LEFT JOIN task_context tc ON tc.task_id = t.id
         LEFT JOIN bot_messages bm ON bm.task_id = t.id
         WHERE t.bot_id = ?1
           AND t.status <> 'usage'
           AND {thread_sql} = ?2
           AND (?5 IS NULL OR t.id <> ?5)
           AND (bm.task_id IS NULL OR (bm.origin <> 'notice' AND json_extract(bm.payload, '$.hidden') IS NULL))
           AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)
         ORDER BY t.created_at DESC, t.rowid DESC
         LIMIT ?4"
    ))?;
    let raw_rows: Vec<(String, String, String, String, String)> = stmt
        .query_map(
            params![
                bot,
                source_thread,
                bot_provider,
                HANDOFF_MAX_TURNS as i64,
                exclude_task
            ],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )?
        .collect::<rusqlite::Result<_>>()?;
    // Walk backwards and stop at the latest completed compaction boundary, keeping that boundary
    // summary and any subsequent turns without pulling pre-compaction turns back in.
    let mut rows: Vec<(String, String, String, bool)> = Vec::new();
    for (id, prompt, provider, origin, status) in raw_rows {
        if origin == "compact" {
            if status != "completed" {
                continue;
            }
            rows.push((id, prompt, provider, true));
            break;
        }
        rows.push((id, prompt, provider, false));
    }
    rows.reverse();

    let latest_prompt = rows
        .iter()
        .rev()
        .find(|(_, prompt, _, is_compact)| !*is_compact && !prompt.trim().is_empty())
        .map(|(_, prompt, _, _)| {
            crate::upgrade::without_secrets(prompt.trim())
                .trim()
                .to_owned()
        })
        .filter(|prompt| !prompt.is_empty());

    // Collect non-reverted modified files across those turns.
    let changed_files = collect_changed_files(c, rows.iter().map(|(id, _, _, _)| id.as_str()))?;

    let tracked_pr = crate::bot_pulls::latest_for_thread(c, bot, source_thread)?;

    let mut out = String::from("## 对话上下文摘要\n");
    if let Some(goal) = &latest_prompt {
        out.push_str("\n### 当前目标\n");
        out.push_str(&super::clip(goal, 800));
        out.push('\n');
    }

    // Reserve room for trailing files/PR section.
    let mut footer = String::new();
    if !changed_files.is_empty() || tracked_pr.is_some() {
        footer.push_str("\n### 涉及文件与分支\n");
        if !changed_files.is_empty() {
            let list: Vec<String> = changed_files
                .iter()
                .take(30)
                .map(|p| format!("`{}`", super::clip(&scrub_path(p), 160)))
                .collect();
            footer.push_str(&format!("- 变更文件：{}\n", list.join(", ")));
        }
        if let Some(pr) = tracked_pr {
            let branch = pr
                .head_branch
                .as_deref()
                .map(|b| format!("（分支：`{b}`）"))
                .unwrap_or_default();
            footer.push_str(&format!("- 关联 PR：{}#{}{}\n", pr.repo, pr.number, branch));
        }
    }

    let body_budget = HANDOFF_MAX_BYTES.saturating_sub(out.len() + footer.len() + 64);
    let mut turn_lines = Vec::new();
    let mut used = 0usize;
    for (task_id, prompt, provider, is_compact) in rows.iter().rev() {
        let reply = super::last_reply(c, task_id, provider)?.unwrap_or_default();
        let clean_reply = crate::upgrade::without_secrets(reply.trim());
        let entry = if *is_compact {
            let s = super::clip(clean_reply.trim(), 2400);
            if s.is_empty() {
                continue;
            }
            format!("- 此前已压缩摘要：{s}\n")
        } else {
            let clean_prompt = crate::upgrade::without_secrets(prompt.trim());
            let p = super::clip(clean_prompt.trim(), 500);
            let r = super::clip(clean_reply.trim(), 900);
            if r.is_empty() {
                format!("- 用户：{p}\n")
            } else {
                format!("- 用户：{p}\n  助手：{r}\n")
            }
        };
        if used + entry.len() > body_budget {
            break;
        }
        used += entry.len();
        turn_lines.push(entry);
    }

    if !turn_lines.is_empty() {
        turn_lines.reverse();
        out.push_str("\n### 最近进展与结论\n");
        for line in turn_lines {
            out.push_str(&line);
        }
    } else if latest_prompt.is_none() {
        out.push_str("\n当前对话暂无历史消息。\n");
    }

    out.push_str(&footer);
    Ok((out, latest_prompt))
}

fn default_handoff_title(source_title: Option<&str>, latest_prompt: Option<&str>) -> String {
    for candidate in [source_title, latest_prompt].into_iter().flatten() {
        let scrubbed = crate::upgrade::without_secrets(candidate);
        let cleaned = clean_title_source(&scrubbed);
        let stripped = strip_handoff_prefix(&cleaned);
        if !stripped.is_empty() && stripped != "续接对话" {
            let clipped = clip_title_width(stripped, HANDOFF_BODY_MAX_UNITS);
            return format!("续接：{clipped}");
        }
    }
    "续接对话".to_owned()
}

/// `POST /api/bots/{id}/threads/handoff`: create a fresh thread seeded with a structured handoff
/// summary from `source_thread` so the bot receives it immediately on its next turn.
pub async fn handoff_thread(
    State(a): State<App>,
    Path(bot): Path<String>,
    headers: axum::http::HeaderMap,
    Json(req): Json<HandoffThreadRequest>,
) -> ApiResult {
    let shared = a.hooks.policy().shared(&a);
    let is_admin = a.hooks.policy().admin(&headers);
    let author = a.hooks.policy().author(&a, &headers);
    let own = a.hooks.policy().central_own(&a, &headers);
    if shared && !a.hooks.policy().central_bot_allowed(&headers, &bot) {
        return Err(ApiError(StatusCode::FORBIDDEN, "无权续接这段对话".into()));
    }

    let source_thread = req.source_thread.as_deref().unwrap_or("");
    let resolved_source = if shared {
        let main_hdr = a.hooks.policy().central_main_header(&headers);
        let candidate = match source_thread {
            crate::hooks::CENTRAL_SHARED_THREAD => main_hdr.to_owned(),
            "" => own.clone().unwrap_or_else(|| main_hdr.to_owned()),
            other
                if other == crate::hooks::CENTRAL_ORIGINAL_MAIN
                    && is_admin
                    && !main_hdr.is_empty() =>
            {
                String::new()
            }
            other => other.to_owned(),
        };
        if !a
            .hooks
            .policy()
            .central_can_see_thread(&a, &headers, &candidate)
            || !crate::bot_pulls::thread_visible_for_pulls(&a, &headers, &bot, &candidate)
        {
            return Err(ApiError(StatusCode::FORBIDDEN, "无权续接这段对话".into()));
        }
        a.hooks.policy().central_watch_only(
            &a,
            (author.as_ref().map(|(u, _)| u.as_str()), is_admin),
            &bot,
            &candidate,
        )?;
        candidate
    } else {
        source_thread.to_owned()
    };

    if req.title.as_ref().is_some_and(|t| {
        t.len() > 256 || t.contains('\0') || crate::chat_secrets::contains(t.as_bytes())
    }) {
        return Err(bad("续接标题无效"));
    }
    if req.summary.as_ref().is_some_and(|s| {
        s.len() > 32_000 || s.contains('\0') || crate::chat_secrets::contains(s.as_bytes())
    }) {
        return Err(bad("续接摘要无效"));
    }

    let new_thread_id = if shared && !is_admin {
        let Some(own_prefix) = own else {
            return Err(ApiError(
                StatusCode::FORBIDDEN,
                "当前团队 Bot 不支持私密新对话".into(),
            ));
        };
        let suffix = &Uuid::new_v4().simple().to_string()[..12];
        format!("{own_prefix}-{suffix}")
    } else {
        Uuid::new_v4().to_string()
    };

    let (title, summary) = {
        let mut c = a.db.lock().unwrap();
        if a.shutting_down.load(Ordering::SeqCst) {
            return Err(ApiError(
                StatusCode::SERVICE_UNAVAILABLE,
                "服务器正在关闭".into(),
            ));
        }
        a.hooks.policy().require_admission(&a)?;
        a.hooks.policy().require_policy(&a)?;
        let bot_info = super::bot(&a, &c, &bot)?;
        let provider = bot_info["provider"].as_str().unwrap_or_default().to_owned();
        if provider == rooms::PROVIDER {
            return Err(bad("群聊只有一段对话"));
        }
        validate(&c, &bot, &resolved_source)?;
        if shared {
            let main_thread = a.hooks.policy().central_main_thread(&a, &bot)?;
            if a.hooks
                .policy()
                .central_archived_main(&resolved_source, &main_thread)
                && !is_admin
            {
                return Err(ApiError(StatusCode::FORBIDDEN, "无权续接这段对话".into()));
            }
        }

        let (auto_summary, latest_prompt) =
            build_handoff_summary(&c, &bot, &resolved_source, &provider)?;
        let summary = req
            .summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or(auto_summary);
        let source_custom_title: Option<String> = if resolved_source.is_empty() {
            None
        } else {
            c.query_row(
                "SELECT title FROM thread_meta WHERE thread_id = ?1",
                [&resolved_source],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten()
            .filter(|t| !t.trim().is_empty())
            .map(|t| crate::upgrade::without_secrets(&t))
        };
        let scrubbed_latest_prompt = latest_prompt
            .as_deref()
            .map(crate::upgrade::without_secrets);
        let title = req
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(|t| t.chars().take(64).collect::<String>())
            .unwrap_or_else(|| {
                default_handoff_title(
                    source_custom_title.as_deref(),
                    scrubbed_latest_prompt.as_deref(),
                )
            });

        let tx = c.transaction()?;
        tx.execute(
            "INSERT INTO bot_threads(id, bot_id) VALUES(?1, ?2)",
            params![new_thread_id, bot],
        )?;
        let task_id = Uuid::new_v4().to_string();
        let message_id = Uuid::new_v4().to_string();
        let request_id = format!("handoff:{task_id}");
        let payload = json!({
            "handoff": true,
            "source_thread": resolved_source,
            "display_content": title,
        })
        .to_string();
        tx.execute(
            "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key)
             VALUES(?1, ?2, ?3, 'completed', ?4)",
            params![task_id, bot, title, request_id],
        )?;
        tx.execute(
            "INSERT INTO thread_tasks(task_id, thread_id) VALUES(?1, ?2)",
            params![task_id, new_thread_id],
        )?;
        tx.execute(
            "INSERT INTO bot_messages(id, bot_id, request_id, task_id, payload, continuation, continuation_reason, origin, author, author_name)
             VALUES(?1, ?2, ?3, ?4, ?5, 'handoff', '从上一轮对话续接', 'handoff', ?6, ?7)",
            params![
                message_id,
                bot,
                request_id,
                task_id,
                payload,
                author.as_ref().map(|(u, _)| u.as_str()),
                author.as_ref().map(|(_, n)| n.as_str()),
            ],
        )?;
        let output_event = seed_output_event(&provider, &summary);
        crate::event(&tx, &task_id, "output", output_event)?;
        crate::event(&tx, &task_id, "completed", json!({ "handoff": true }))?;
        tx.commit()?;
        (title, summary)
    };

    crate::sync_hub::bump_chat_for_thread(&a, &bot, &new_thread_id);
    a.sync.bump_bots();

    Ok(Json(json!({
        "ok": true,
        "thread_id": new_thread_id,
        "title": title,
        "source_thread": resolved_source,
        "summary": summary,
    })))
}

#[derive(Default, Deserialize)]
pub struct CompactThreadRequest {
    #[serde(default)]
    pub source_thread: Option<String>,
}

/// `POST /api/bots/{id}/threads/compact`: enqueue an in-place read-only summarization turn in the
/// current thread (`origin = 'compact'`). While running, the model resumes the active session to
/// summarize real context; once completed (or automatically fallen back to structured extraction
/// on model failure), subsequent turns start a fresh session seeded only with this summary.
pub async fn compact_thread(
    State(a): State<App>,
    Path(bot): Path<String>,
    headers: axum::http::HeaderMap,
    Json(req): Json<CompactThreadRequest>,
) -> ApiResult {
    let shared = a.hooks.policy().shared(&a);
    let is_admin = a.hooks.policy().admin(&headers);
    let author = a.hooks.policy().author(&a, &headers);
    let own = a.hooks.policy().central_own(&a, &headers);
    let workbench_guest = a.hooks.policy().workbench_guest(&a, &headers);
    if shared && !a.hooks.policy().central_bot_allowed(&headers, &bot) {
        return Err(ApiError(StatusCode::FORBIDDEN, "无权压缩这段对话".into()));
    }

    let source_thread = req.source_thread.as_deref().unwrap_or("");
    let resolved_source = if shared {
        let main_hdr = a.hooks.policy().central_main_header(&headers);
        let candidate = match source_thread {
            crate::hooks::CENTRAL_SHARED_THREAD => main_hdr.to_owned(),
            "" => own.clone().unwrap_or_else(|| main_hdr.to_owned()),
            other
                if other == crate::hooks::CENTRAL_ORIGINAL_MAIN
                    && is_admin
                    && !main_hdr.is_empty() =>
            {
                String::new()
            }
            other => other.to_owned(),
        };
        if !a
            .hooks
            .policy()
            .central_can_see_thread(&a, &headers, &candidate)
            || !crate::bot_pulls::thread_visible_for_pulls(&a, &headers, &bot, &candidate)
        {
            return Err(ApiError(StatusCode::FORBIDDEN, "无权压缩这段对话".into()));
        }
        // Non-admin team members may only compact their own private threads in place, never the
        // shared team main conversation.
        if !is_admin
            && !(own.is_some()
                && author.as_ref().is_some_and(|(u, _)| {
                    a.hooks
                        .policy()
                        .central_owns_private_thread(u, &bot, &candidate)
                }))
        {
            return Err(ApiError(StatusCode::FORBIDDEN, "无权压缩这段对话".into()));
        }
        a.hooks.policy().central_watch_only(
            &a,
            (author.as_ref().map(|(u, _)| u.as_str()), is_admin),
            &bot,
            &candidate,
        )?;
        candidate
    } else {
        source_thread.to_owned()
    };

    let personal_node_author =
        (a.hooks.policy().in_team(&a) && !shared && a.hooks.policy().moves_bots(&a, &headers))
            .then(|| {
                headers
                    .get(crate::hooks::TEAM_USER_HEADER)?
                    .to_str()
                    .ok()
                    .map(str::to_owned)
            })
            .flatten();

    let task_id = {
        let mut c = a.db.lock().unwrap();
        if a.shutting_down.load(Ordering::SeqCst) {
            return Err(ApiError(
                StatusCode::SERVICE_UNAVAILABLE,
                "服务器正在关闭".into(),
            ));
        }
        a.hooks.policy().require_admission(&a)?;
        a.hooks.policy().require_policy(&a)?;
        let bot_info = super::bot(&a, &c, &bot)?;
        let provider = bot_info["provider"].as_str().unwrap_or_default().to_owned();
        if provider == rooms::PROVIDER {
            return Err(bad("群聊暂不支持压缩上下文"));
        }
        validate(&c, &bot, &resolved_source)?;
        if shared {
            let main_thread = a.hooks.policy().central_main_thread(&a, &bot)?;
            if a.hooks
                .policy()
                .central_archived_main(&resolved_source, &main_thread)
                && !is_admin
            {
                return Err(ApiError(StatusCode::FORBIDDEN, "无权压缩这段对话".into()));
            }
        }
        let thread_sql = of("t.id");
        let busy: bool = c.query_row(
            &format!(
                "SELECT EXISTS(
                    SELECT 1 FROM tasks t
                    WHERE t.bot_id = ?1
                      AND {thread_sql} = ?2
                      AND t.status IN ('queued', 'running')
                      AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)
                )"
            ),
            params![bot, resolved_source],
            |r| r.get(0),
        )?;
        if busy {
            return Err(conflict("当前对话正在执行中，请等这一轮结束后再压缩上下文"));
        }

        // Require at least one visible non-compact turn since the latest completed compaction.
        let latest_compact: Option<(String, i64)> = c
            .query_row(
                &format!(
                    "SELECT t.created_at, t.rowid
                     FROM tasks t
                     JOIN bot_messages bm ON bm.task_id = t.id
                     WHERE t.bot_id = ?1
                       AND {thread_sql} = ?2
                       AND bm.origin = 'compact'
                       AND t.status = 'completed'
                       AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)
                     ORDER BY t.created_at DESC, t.rowid DESC
                     LIMIT 1"
                ),
                params![bot, resolved_source],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let has_turns: bool = if let Some((compact_at, compact_rowid)) = latest_compact {
            c.query_row(
                &format!(
                    "SELECT EXISTS(
                        SELECT 1 FROM tasks t
                        LEFT JOIN bot_messages bm ON bm.task_id = t.id
                        WHERE t.bot_id = ?1
                          AND t.status <> 'usage'
                          AND {thread_sql} = ?2
                          AND (t.created_at > ?3 OR (t.created_at = ?3 AND t.rowid > ?4))
                          AND (bm.task_id IS NULL OR (bm.origin NOT IN ('notice', 'compact') AND json_extract(bm.payload, '$.hidden') IS NULL))
                          AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)
                    )"
                ),
                params![bot, resolved_source, compact_at, compact_rowid],
                |r| r.get(0),
            )?
        } else {
            c.query_row(
                &format!(
                    "SELECT EXISTS(
                        SELECT 1 FROM tasks t
                        LEFT JOIN bot_messages bm ON bm.task_id = t.id
                        WHERE t.bot_id = ?1
                          AND t.status <> 'usage'
                          AND {thread_sql} = ?2
                          AND (bm.task_id IS NULL OR (bm.origin NOT IN ('notice', 'compact') AND json_extract(bm.payload, '$.hidden') IS NULL))
                          AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)
                    )"
                ),
                params![bot, resolved_source],
                |r| r.get(0),
            )?
        };
        if !has_turns {
            return Err(bad("当前对话暂无可压缩的上下文"));
        }

        let tx = c.transaction()?;
        let request_id = format!("compact:{}", Uuid::new_v4());
        let mut payload = json!({
            "compact": true,
            "mode": "compact",
            "display_content": "压缩上下文",
        });
        if is_admin && author.is_some() {
            payload["team_admin"] = true.into();
        }
        if let Some(user) = personal_node_author.as_deref() {
            payload["personal_node_author"] = user.into();
        }
        if let Some(guest) = workbench_guest {
            payload["workbench_guest"] = guest.into();
        }
        let task_id = super::messages::insert_from_as(
            &a,
            &tx,
            &bot,
            &request_id,
            "压缩上下文",
            super::messages::COMPACT_CONTEXT_PROMPT,
            &payload.to_string(),
            "compact",
            author.as_ref(),
        )?;
        place(&tx, &bot, &resolved_source, &task_id)?;
        tx.commit()?;
        task_id
    };

    crate::sync_hub::bump_chat_for_thread(&a, &bot, &resolved_source);
    a.sync.bump_bots();
    super::execution::drain(&a, &bot);

    Ok(Json(json!({
        "ok": true,
        "thread_id": resolved_source,
        "task_id": task_id,
        "in_place": true,
    })))
}

/// Automatic structured fallback when a model-based in-place compaction fails or produces no text.
/// Emits a deterministic summary output event for `task_id` so the compaction completes cleanly
/// and still resets the underlying session boundary for subsequent turns.
pub fn fallback_compact_summary(tx: &Connection, task_id: &str) -> rusqlite::Result<bool> {
    let Some((bot, bot_provider)) = tx
        .query_row(
            "SELECT t.bot_id, COALESCE(tc.provider, b.provider)
             FROM tasks t
             JOIN bots b ON b.id = t.bot_id
             LEFT JOIN task_context tc ON tc.task_id = t.id
             WHERE t.id = ?1",
            [task_id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?
    else {
        return Ok(false);
    };
    let thread = thread_of(tx, task_id)?;
    let (summary, _) =
        build_handoff_summary_excluding(tx, &bot, &thread, &bot_provider, Some(task_id))?;
    let mut output_event = seed_output_event(&bot_provider, &summary);
    output_event["compact_fallback"] = true.into();
    crate::event(tx, task_id, "output", output_event)?;
    tx.execute(
        "UPDATE bot_messages SET payload = json_set(payload, '$.fallback', json('true')) WHERE task_id = ?1",
        [task_id],
    )?;
    Ok(true)
}

#[derive(Default, Deserialize)]
pub struct ForkThreadRequest {
    #[serde(default)]
    pub source_thread: Option<String>,
    #[serde(default)]
    pub up_to_task_id: String,
    #[serde(default)]
    pub title: Option<String>,
}

fn format_fork_title(base: &str) -> String {
    let clean: String = base
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut trimmed = clean.as_str();
    while let Some(without_suffix) = trimmed.strip_suffix(FORK_TITLE_SUFFIX) {
        trimmed = without_suffix.trim_end();
    }
    if trimmed.is_empty() {
        return "对话分支".to_owned();
    }
    let suffix_chars = FORK_TITLE_SUFFIX.chars().count();
    let max_base_chars = THREAD_TITLE_MAX_CHARS.saturating_sub(suffix_chars);
    let base_count = trimmed.chars().count();
    let clipped = if base_count > max_base_chars {
        let mut s: String = trimmed
            .chars()
            .take(max_base_chars.saturating_sub(1))
            .collect();
        s.push('…');
        s
    } else {
        trimmed.to_owned()
    };
    format!("{clipped}{FORK_TITLE_SUFFIX}")
}

fn scrub_path(path: &str) -> String {
    let scrubbed = path
        .split('/')
        .map(crate::upgrade::without_secrets)
        .collect::<Vec<_>>()
        .join("/");
    crate::upgrade::without_secrets(&scrubbed)
}

fn fork_turn_reply(c: &Connection, task_id: &str) -> rusqlite::Result<Option<String>> {
    let mut stmt = c.prepare(
        "SELECT data FROM events WHERE task_id = ?1 AND kind = 'output' ORDER BY id DESC LIMIT 400",
    )?;
    for data in stmt.query_map([task_id], |r| r.get::<_, String>(0))? {
        let Ok(v) = serde_json::from_str::<Value>(&data?) else {
            continue;
        };
        if super::output_failed(&v) {
            continue;
        }
        if v["type"] == "result" {
            if v.get("subtype")
                .and_then(Value::as_str)
                .is_some_and(|s| s != "success")
            {
                continue;
            }
            if let Some(reply) = crate::runner::final_reply("claude", &v) {
                return Ok(Some(reply));
            }
        } else if let Some(reply) = crate::runner::final_reply("codex", &v) {
            return Ok(Some(reply));
        } else if v["type"] == "assistant" && v["truncated"] != true {
            let text = v
                .pointer("/message/content")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| bot_config::display_text(&v));
            if let Some(reply) = text.filter(|s| !s.trim().is_empty()) {
                return Ok(Some(reply));
            }
        }
    }
    Ok(None)
}

fn visible_first_prompt(
    c: &Connection,
    bot: &str,
    thread: &str,
    anchor_created_at: &str,
    anchor_rowid: i64,
) -> rusqlite::Result<Option<String>> {
    c.query_row(
        "SELECT COALESCE(NULLIF(TRIM(json_extract(bm.payload, '$.display_content')), ''), t.prompt)
         FROM thread_tasks x
         JOIN tasks t ON t.id = x.task_id
         INNER JOIN bot_messages bm ON bm.task_id = t.id
         WHERE x.thread_id = ?1
           AND t.bot_id = ?2
           AND t.status <> 'usage'
           AND (t.created_at < ?3 OR (t.created_at = ?3 AND t.rowid <= ?4))
           AND bm.origin NOT IN ('notice', 'compact')
           AND json_extract(bm.payload, '$.hidden') IS NULL
           AND NOT (t.status = 'queued' AND COALESCE(json_extract(bm.payload, '$.queue'), 0) = 1)
           AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)
         ORDER BY t.created_at, t.rowid
         LIMIT 1",
        params![thread, bot, anchor_created_at, anchor_rowid],
        |r| r.get(0),
    )
    .optional()
}

fn build_fork_summary(
    c: &Connection,
    bot: &str,
    source_thread: &str,
    anchor_created_at: &str,
    anchor_rowid: i64,
) -> rusqlite::Result<(String, usize)> {
    let thread_sql = of("t.id");
    let mut stmt = c.prepare(&format!(
        "SELECT t.id,
                COALESCE(NULLIF(TRIM(json_extract(bm.payload, '$.display_content')), ''), t.prompt),
                COALESCE(bm.origin, ''),
                t.status
         FROM tasks t
         INNER JOIN bot_messages bm ON bm.task_id = t.id
         WHERE t.bot_id = ?1
           AND t.status <> 'usage'
           AND {thread_sql} = ?2
           AND (t.created_at < ?3 OR (t.created_at = ?3 AND t.rowid <= ?4))
           AND bm.origin <> 'notice'
           AND json_extract(bm.payload, '$.hidden') IS NULL
           AND NOT (t.status = 'queued' AND COALESCE(json_extract(bm.payload, '$.queue'), 0) = 1)
           AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)
         ORDER BY t.created_at DESC, t.rowid DESC
         LIMIT ?5"
    ))?;
    let raw_rows: Vec<(String, String, String, String)> = stmt
        .query_map(
            params![
                bot,
                source_thread,
                anchor_created_at,
                anchor_rowid,
                HANDOFF_MAX_TURNS as i64,
            ],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?
        .collect::<rusqlite::Result<_>>()?;
    // Stop at the latest completed compaction boundary before/at the fork anchor so forking
    // carries the compacted summary + subsequent turns without pulling pre-compaction turns back in.
    let mut rows: Vec<(String, String, bool)> = Vec::new();
    for (id, prompt, origin, status) in raw_rows {
        if origin == "compact" {
            if status != "completed" {
                continue;
            }
            rows.push((id, prompt, true));
            break;
        }
        rows.push((id, prompt, false));
    }
    rows.reverse();

    let changed_files = collect_changed_files(c, rows.iter().map(|(id, _, _)| id.as_str()))?;

    let mut out = String::from("## 对话分叉上下文\n");
    let mut footer = String::new();
    if !changed_files.is_empty() {
        footer.push_str("\n### 涉及文件\n");
        let list: Vec<String> = changed_files
            .iter()
            .take(30)
            .map(|p| format!("`{}`", super::clip(&scrub_path(p), 160)))
            .collect();
        footer.push_str(&format!("- 变更文件：{}\n", list.join(", ")));
    }

    let section_header = "\n### 分叉前对话记录\n";
    let body_budget =
        HANDOFF_MAX_BYTES.saturating_sub(out.len() + section_header.len() + footer.len());
    let mut turn_lines = Vec::new();
    let mut used = 0usize;
    for (task_id, prompt, is_compact) in rows.iter().rev() {
        let reply = fork_turn_reply(c, task_id)?.unwrap_or_default();
        let clean_reply = crate::upgrade::without_secrets(reply.trim());
        let entry = if *is_compact {
            let s = super::clip(clean_reply.trim(), 2400);
            if s.is_empty() {
                continue;
            }
            format!("- 此前已压缩摘要：{s}\n")
        } else {
            let clean_prompt = crate::upgrade::without_secrets(prompt.trim());
            let p = super::clip(clean_prompt.trim(), 500);
            let r = super::clip(clean_reply.trim(), 900);
            if r.is_empty() {
                format!("- 用户：{p}\n")
            } else {
                format!("- 用户：{p}\n  助手：{r}\n")
            }
        };
        if used + entry.len() > body_budget {
            break;
        }
        used += entry.len();
        turn_lines.push(entry);
    }
    let included_turns = turn_lines.len();
    if !turn_lines.is_empty() {
        turn_lines.reverse();
        out.push_str(section_header);
        for line in turn_lines {
            out.push_str(&line);
        }
    }
    out.push_str(&footer);
    Ok((out, included_turns))
}

/// `POST /api/bots/{id}/threads/fork`: branch a new thread from an existing turn in `source_thread`,
/// seeding only the chronological prefix up to and including `up_to_task_id` without mutating the source.
pub async fn fork_thread(
    State(a): State<App>,
    Path(bot): Path<String>,
    headers: axum::http::HeaderMap,
    Json(req): Json<ForkThreadRequest>,
) -> ApiResult {
    let shared = a.hooks.policy().shared(&a);
    let is_admin = a.hooks.policy().admin(&headers);
    let author = a.hooks.policy().author(&a, &headers);
    let own = a.hooks.policy().central_own(&a, &headers);
    if shared && !a.hooks.policy().central_bot_allowed(&headers, &bot) {
        return Err(ApiError(StatusCode::FORBIDDEN, "无权续接这段对话".into()));
    }

    let up_to_task_id = req.up_to_task_id.trim().to_owned();
    if up_to_task_id.is_empty() || up_to_task_id.len() > 128 || up_to_task_id.contains('\0') {
        return Err(bad("输入无效"));
    }

    let custom_title = match req.title.as_deref() {
        None => None,
        Some(raw) => {
            if raw.chars().any(char::is_control) {
                return Err(bad("输入无效"));
            }
            if crate::chat_secrets::contains(raw.as_bytes()) {
                return Err(bad(crate::chat_secrets::REJECTED));
            }
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else if trimmed.chars().count() > THREAD_TITLE_MAX_CHARS {
                return Err(bad("对话标题最多 60 个字"));
            } else {
                Some(trimmed.to_owned())
            }
        }
    };

    let source_thread = req.source_thread.as_deref().unwrap_or("");
    let resolved_source = if shared {
        let main_hdr = a.hooks.policy().central_main_header(&headers);
        let candidate = match source_thread {
            crate::hooks::CENTRAL_SHARED_THREAD => main_hdr.to_owned(),
            "" => own.clone().unwrap_or_else(|| main_hdr.to_owned()),
            other
                if other == crate::hooks::CENTRAL_ORIGINAL_MAIN
                    && is_admin
                    && !main_hdr.is_empty() =>
            {
                String::new()
            }
            other => other.to_owned(),
        };
        if !a
            .hooks
            .policy()
            .central_can_see_thread(&a, &headers, &candidate)
            || !crate::bot_pulls::thread_visible_for_pulls(&a, &headers, &bot, &candidate)
        {
            return Err(ApiError(StatusCode::FORBIDDEN, "无权续接这段对话".into()));
        }
        a.hooks.policy().central_watch_only(
            &a,
            (author.as_ref().map(|(u, _)| u.as_str()), is_admin),
            &bot,
            &candidate,
        )?;
        candidate
    } else {
        source_thread.to_owned()
    };

    let new_thread_id = if shared && !is_admin {
        let Some(own_prefix) = own else {
            return Err(ApiError(
                StatusCode::FORBIDDEN,
                "当前团队 Bot 不支持私密新对话".into(),
            ));
        };
        let suffix = &Uuid::new_v4().simple().to_string()[..12];
        format!("{own_prefix}-{suffix}")
    } else {
        Uuid::new_v4().to_string()
    };

    let reader = author.as_ref().map(|(user, _)| approvals::TeamReader {
        user,
        admin: is_admin,
        head: a.hooks.policy().central_approver(&headers),
    });

    let (title, summary, included_turns, threads) = {
        let mut c = a.db.lock().unwrap();
        if a.shutting_down.load(Ordering::SeqCst) {
            return Err(ApiError(
                StatusCode::SERVICE_UNAVAILABLE,
                "服务器正在关闭".into(),
            ));
        }
        a.hooks.policy().require_admission(&a)?;
        a.hooks.policy().require_policy(&a)?;
        quota::execution(&a, &c, &bot, None)?;
        let bot_info = super::bot(&a, &c, &bot)?;
        let provider = bot_info["provider"].as_str().unwrap_or_default().to_owned();
        if provider == rooms::PROVIDER {
            return Err(bad("群聊只有一段对话"));
        }
        validate(&c, &bot, &resolved_source)?;
        if shared {
            let main_thread = a.hooks.policy().central_main_thread(&a, &bot)?;
            if a.hooks
                .policy()
                .central_archived_main(&resolved_source, &main_thread)
                && !is_admin
            {
                return Err(ApiError(StatusCode::FORBIDDEN, "无权续接这段对话".into()));
            }
        }

        let thread_sql = of("t.id");
        let anchor: Option<(String, i64, String)> = c
            .query_row(
                &format!(
                    "SELECT t.created_at,
                            t.rowid,
                            COALESCE(NULLIF(TRIM(json_extract(bm.payload, '$.display_content')), ''), t.prompt)
                     FROM tasks t
                     INNER JOIN bot_messages bm ON bm.task_id = t.id
                     WHERE t.id = ?1
                       AND t.bot_id = ?2
                       AND t.status <> 'usage'
                       AND {thread_sql} = ?3
                       AND bm.origin <> 'notice'
                       AND json_extract(bm.payload, '$.hidden') IS NULL
                       AND NOT (t.status = 'queued' AND COALESCE(json_extract(bm.payload, '$.queue'), 0) = 1)
                       AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)"
                ),
                params![up_to_task_id, bot, resolved_source],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((anchor_created_at, anchor_rowid, anchor_prompt)) = anchor else {
            return Err(unknown("找不到这条消息"));
        };

        let (summary, included_turns) =
            build_fork_summary(&c, &bot, &resolved_source, &anchor_created_at, anchor_rowid)?;

        let title = match custom_title {
            Some(explicit) => explicit,
            None => {
                let custom_source_title = if resolved_source.is_empty() {
                    None
                } else {
                    c.query_row(
                        "SELECT title FROM thread_meta WHERE thread_id = ?1",
                        [&resolved_source],
                        |r| r.get::<_, Option<String>>(0),
                    )
                    .optional()?
                    .flatten()
                    .filter(|t| !t.trim().is_empty())
                };
                let title_base = if let Some(source_title) = custom_source_title {
                    crate::upgrade::without_secrets(&source_title)
                } else {
                    let raw_prompt = if resolved_source.is_empty() {
                        anchor_prompt
                    } else {
                        visible_first_prompt(
                            &c,
                            &bot,
                            &resolved_source,
                            &anchor_created_at,
                            anchor_rowid,
                        )?
                        .filter(|p| !p.trim().is_empty())
                        .unwrap_or(anchor_prompt)
                    };
                    auto_title(Some(crate::upgrade::without_secrets(&raw_prompt)))
                };
                format_fork_title(&title_base)
            }
        };

        let tx = c.transaction()?;
        tx.execute(
            "INSERT INTO bot_threads(id, bot_id) VALUES(?1, ?2)",
            params![new_thread_id, bot],
        )?;
        tx.execute(
            "INSERT INTO thread_meta(thread_id, title, pinned) VALUES(?1, ?2, 0)
             ON CONFLICT(thread_id) DO UPDATE SET title = excluded.title",
            params![new_thread_id, title],
        )?;
        let task_id = Uuid::new_v4().to_string();
        let message_id = Uuid::new_v4().to_string();
        let request_id = format!("fork:{task_id}");
        let payload = json!({
            "handoff": true,
            "fork": true,
            "source_thread": resolved_source,
            "forked_from_task": up_to_task_id,
            "display_content": title,
        })
        .to_string();
        tx.execute(
            "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key)
             VALUES(?1, ?2, ?3, 'completed', ?4)",
            params![task_id, bot, title, request_id],
        )?;
        tx.execute(
            "INSERT INTO thread_tasks(task_id, thread_id) VALUES(?1, ?2)",
            params![task_id, new_thread_id],
        )?;
        tx.execute(
            "INSERT INTO bot_messages(id, bot_id, request_id, task_id, payload, continuation, continuation_reason, origin, author, author_name)
             VALUES(?1, ?2, ?3, ?4, ?5, 'handoff', '从历史对话分叉', 'handoff', ?6, ?7)",
            params![
                message_id,
                bot,
                request_id,
                task_id,
                payload,
                author.as_ref().map(|(u, _)| u.as_str()),
                author.as_ref().map(|(_, n)| n.as_str()),
            ],
        )?;
        let output_event = seed_output_event(&provider, &summary);
        crate::event(&tx, &task_id, "output", output_event)?;
        crate::event(
            &tx,
            &task_id,
            "completed",
            json!({
                "handoff": true,
                "fork": true,
                "forked_from_task": up_to_task_id,
            }),
        )?;
        tx.commit()?;

        let main = {
            let from_entry = a.hooks.policy().central_main_thread(&a, &bot)?;
            if !from_entry.is_empty() || !shared {
                from_entry
            } else {
                a.hooks.policy().central_main_header(&headers).to_owned()
            }
        };
        let (mut threads, _) = list_with_main_pending(&a, &c, &bot, &main, reader)?;
        if shared {
            threads.retain(|tab| {
                tab["id"]
                    .as_str()
                    .is_some_and(|id| a.hooks.policy().central_can_see_thread(&a, &headers, id))
            });
        }
        (title, summary, included_turns, threads)
    };

    crate::sync_hub::bump_chat_for_thread(&a, &bot, &new_thread_id);
    a.sync.bump_bots();

    Ok(Json(json!({
        "ok": true,
        "thread": new_thread_id,
        "thread_id": new_thread_id,
        "source_thread": resolved_source,
        "forked_from_task": up_to_task_id,
        "included_turns": included_turns,
        "title": title,
        "summary": summary,
        "threads": threads,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn handoff_preserves_task_context_generation_and_rejects_disallowed_source_threads() {
        let (a, _dir) = crate::tests::with_bot();
        {
            let c = a.db.lock().unwrap();
            c.execute(
                "INSERT OR REPLACE INTO bot_execution_versions(bot_id, generation) VALUES('b', 7)",
                [],
            )
            .unwrap();
        }

        for bad_source in ["bg:task-1", "room:group-1", "bad/thread"] {
            let err = handoff_thread(
                State(a.clone()),
                Path("b".into()),
                axum::http::HeaderMap::new(),
                Json(HandoffThreadRequest {
                    source_thread: Some(bad_source.into()),
                    title: None,
                    summary: None,
                }),
            )
            .await
            .unwrap_err();
            assert_eq!(err.0, StatusCode::NOT_FOUND, "should reject {bad_source}");
        }

        let Json(res) = handoff_thread(
            State(a.clone()),
            Path("b".into()),
            axum::http::HeaderMap::new(),
            Json(HandoffThreadRequest {
                source_thread: None,
                title: None,
                summary: None,
            }),
        )
        .await
        .unwrap();
        let new_thread = res["thread_id"].as_str().unwrap();
        let c = a.db.lock().unwrap();
        let generation: i64 = c
            .query_row(
                "SELECT tc.generation
                 FROM task_context tc
                 JOIN thread_tasks tt ON tt.task_id = tc.task_id
                 WHERE tt.thread_id = ?1",
                [new_thread],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            generation, 7,
            "handoff must preserve task_context.generation"
        );
    }

    #[tokio::test]
    async fn thread_meta_custom_title_clear_pin_ordering_and_validation() {
        let (a, _dir) = crate::tests::with_bot();
        {
            let c = a.db.lock().unwrap();
            c.execute(
                "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key) VALUES('t-a','b','first alpha prompt here','completed','k-a')",
                [],
            )
            .unwrap();
            c.execute(
                "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key) VALUES('t-b','b','second beta prompt here','completed','k-b')",
                [],
            )
            .unwrap();
            place(&c, "b", "tab-a", "t-a").unwrap();
            place(&c, "b", "tab-b", "t-b").unwrap();
        }

        let initial = list(&a, &a.db(), "b").unwrap();
        assert_eq!(initial.len(), 2);
        assert_eq!(initial[0]["id"], "tab-a");
        assert_eq!(initial[0]["title"], "first alpha prompt…");
        assert_eq!(initial[0]["custom_title"], false);
        assert_eq!(initial[0]["pinned"], false);
        assert_eq!(initial[1]["id"], "tab-b");

        // Set custom title on tab-b
        let patch: ThreadMetaPatch =
            serde_json::from_value(json!({ "title": "  架构评审  " })).unwrap();
        let Json(res) = set_meta(
            State(a.clone()),
            Path(("b".into(), "tab-b".into())),
            axum::http::HeaderMap::new(),
            Json(patch),
        )
        .await
        .unwrap();
        assert_eq!(
            res,
            json!({
                "id": "tab-b",
                "title": "架构评审",
                "custom_title": true,
                "pinned": false
            })
        );

        // Pin tab-b without touching title: title must be preserved and tab-b sorted first
        let patch: ThreadMetaPatch = serde_json::from_value(json!({ "pinned": true })).unwrap();
        let Json(res) = set_meta(
            State(a.clone()),
            Path(("b".into(), "tab-b".into())),
            axum::http::HeaderMap::new(),
            Json(patch),
        )
        .await
        .unwrap();
        assert_eq!(
            res,
            json!({
                "id": "tab-b",
                "title": "架构评审",
                "custom_title": true,
                "pinned": true
            })
        );
        let ordered = list(&a, &a.db(), "b").unwrap();
        assert_eq!(ordered[0]["id"], "tab-b");
        assert_eq!(ordered[0]["title"], "架构评审");
        assert_eq!(ordered[0]["custom_title"], true);
        assert_eq!(ordered[0]["pinned"], true);
        assert_eq!(ordered[1]["id"], "tab-a");

        // Explicit null clears custom title back to auto while keeping pinned=true
        let patch: ThreadMetaPatch = serde_json::from_value(json!({ "title": null })).unwrap();
        let Json(res) = set_meta(
            State(a.clone()),
            Path(("b".into(), "tab-b".into())),
            axum::http::HeaderMap::new(),
            Json(patch),
        )
        .await
        .unwrap();
        assert_eq!(
            res,
            json!({
                "id": "tab-b",
                "title": "second beta prompt…",
                "custom_title": false,
                "pinned": true
            })
        );

        // Whitespace-only title also clears back to auto
        let _ = set_meta(
            State(a.clone()),
            Path(("b".into(), "tab-b".into())),
            axum::http::HeaderMap::new(),
            Json(serde_json::from_value(json!({ "title": "临时名称" })).unwrap()),
        )
        .await
        .unwrap();
        let Json(res) = set_meta(
            State(a.clone()),
            Path(("b".into(), "tab-b".into())),
            axum::http::HeaderMap::new(),
            Json(serde_json::from_value(json!({ "title": "   " })).unwrap()),
        )
        .await
        .unwrap();
        assert_eq!(res["custom_title"], false);
        assert_eq!(res["title"], "second beta prompt…");

        // Boundary: 60 chars accepted, 61 chars rejected
        let sixty = "字".repeat(60);
        let Json(res) = set_meta(
            State(a.clone()),
            Path(("b".into(), "tab-a".into())),
            axum::http::HeaderMap::new(),
            Json(serde_json::from_value(json!({ "title": sixty })).unwrap()),
        )
        .await
        .unwrap();
        assert_eq!(res["custom_title"], true);

        let sixty_one = "字".repeat(61);
        let err = set_meta(
            State(a.clone()),
            Path(("b".into(), "tab-a".into())),
            axum::http::HeaderMap::new(),
            Json(serde_json::from_value(json!({ "title": sixty_one })).unwrap()),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, StatusCode::BAD_REQUEST);
        assert_eq!(err.1, "对话标题最多 60 个字");

        // Empty thread id rejected
        let err = set_meta(
            State(a.clone()),
            Path(("b".into(), String::new())),
            axum::http::HeaderMap::new(),
            Json(serde_json::from_value(json!({ "pinned": true })).unwrap()),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, StatusCode::NOT_FOUND);

        // Draft thread gets created in bot_threads + thread_meta
        let Json(draft_res) = set_meta(
            State(a.clone()),
            Path(("b".into(), "tab-draft".into())),
            axum::http::HeaderMap::new(),
            Json(serde_json::from_value(json!({ "title": "草稿对话", "pinned": true })).unwrap()),
        )
        .await
        .unwrap();
        assert_eq!(draft_res["title"], "草稿对话");
        assert_eq!(draft_res["custom_title"], true);
        assert_eq!(draft_res["pinned"], true);
    }

    #[tokio::test]
    async fn threads_list_counts_unexpired_pending_approvals_per_thread_and_main() {
        let (a, _dir) = crate::tests::with_bot();
        let now = crate::approvals::now();
        {
            let c = a.db.lock().unwrap();
            c.execute(
                "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key) VALUES
                 ('t-main','b','main task','completed','k-main'),
                 ('t-1','b','tab one task','completed','k-1'),
                 ('t-2','b','tab two task','completed','k-2')",
                [],
            )
            .unwrap();
            place(&c, "b", "tab-1", "t-1").unwrap();
            place(&c, "b", "tab-2", "t-2").unwrap();

            // Main thread: 2 active pending, 1 expired pending, 1 approved
            c.execute(
                "INSERT INTO connector_actions(id, bot_id, task_id, connector, request, payload_hash, status, expires_at) VALUES
                 ('a1','b','t-main','github','{}','h','pending',?1),
                 ('a2','b','t-main','github','{}','h','pending',?1),
                 ('a3','b','t-main','github','{}','h','pending',?2),
                 ('a4','b','t-main','github','{}','h','approved',?1),
                 ('a5','b','t-1','github','{}','h','pending',?1),
                 ('a6','b','t-1','github','{}','h','pending',?2),
                 ('a7','b','t-2','github','{}','h','rejected',?1)",
                params![now + 3600, now - 60],
            )
            .unwrap();
        }

        let Json(resp) = list_route(
            State(a.clone()),
            Path("b".into()),
            axum::http::HeaderMap::new(),
        )
        .await
        .unwrap();
        assert_eq!(resp["main_pending_approvals"], 2);
        let tabs = resp["threads"].as_array().unwrap();
        let tab1 = tabs.iter().find(|t| t["id"] == "tab-1").unwrap();
        let tab2 = tabs.iter().find(|t| t["id"] == "tab-2").unwrap();
        assert_eq!(tab1["pending_approvals"], 1);
        assert_eq!(tab2["pending_approvals"], 0);

        // Chat endpoint also includes main_pending_approvals and per-thread counts
        let Json(chat_resp) = super::super::chat(
            State(a.clone()),
            Path("b".into()),
            Query(super::super::ChatQuery {
                after: 0,
                latest: false,
                before: None,
                thread: String::new(),
            }),
        )
        .await
        .unwrap();
        assert_eq!(chat_resp["main_pending_approvals"], 2);
        let chat_tabs = chat_resp["threads"].as_array().unwrap();
        assert_eq!(
            chat_tabs.iter().find(|t| t["id"] == "tab-1").unwrap()["pending_approvals"],
            1
        );
    }

    #[tokio::test]
    async fn fork_from_turn_two_includes_only_prefix_seeds_next_turn_and_leaves_source_untouched() {
        let (a, _dir) = crate::tests::with_bot();
        {
            let c = a.db.lock().unwrap();
            c.execute(
                "INSERT OR REPLACE INTO bot_execution_versions(bot_id, generation) VALUES('b', 9)",
                [],
            )
            .unwrap();
            // Four turns in tab-src: turns 2 & 3 share the exact same created_at to prove
            // rowid tie-breaking strictly excludes turns after up_to_task_id.
            let turns = [
                (
                    "t1",
                    "2026-05-01T08:00:00.000Z",
                    "Step 1: design schema",
                    "Reply 1: designed schema tables",
                ),
                (
                    "t2",
                    "2026-05-01T08:01:00.000Z",
                    "Step 2: add fork endpoint",
                    "Reply 2: wired fork handler",
                ),
                (
                    "t3",
                    "2026-05-01T08:01:00.000Z",
                    "Step 3: SECRET_AFTER_FORK_THREE",
                    "Reply 3: LATER_REPLY_THREE",
                ),
                (
                    "t4",
                    "2026-05-01T08:02:00.000Z",
                    "Step 4: SECRET_AFTER_FORK_FOUR",
                    "Reply 4: LATER_REPLY_FOUR",
                ),
            ];
            for (id, ts, prompt, reply) in turns {
                c.execute(
                    "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key, created_at)
                     VALUES(?1, 'b', ?2, 'completed', ?1, ?3)",
                    params![id, prompt, ts],
                )
                .unwrap();
                place(&c, "b", "tab-src", id).unwrap();
                c.execute(
                    "INSERT INTO bot_messages(id, bot_id, request_id, task_id, payload, continuation, continuation_reason, origin)
                     VALUES(?1, 'b', ?1, ?1, '{}', 'fresh', '', 'user')",
                    [id],
                )
                .unwrap();
                crate::event(
                    &c,
                    id,
                    "output",
                    json!({ "type": "result", "subtype": "success", "is_error": false, "result": reply }),
                )
                .unwrap();
            }
            // Custom title on source thread
            c.execute(
                "INSERT INTO thread_meta(thread_id, title, pinned) VALUES('tab-src', '原对话主题', 0)",
                [],
            )
            .unwrap();
            // File changes across turns 1..4 (with one reverted file on turn 2)
            crate::event(
                &c,
                "t1",
                "file_changes",
                json!({ "files": [{ "path": "src/turn1.rs" }] }),
            )
            .unwrap();
            crate::event(
                &c,
                "t2",
                "file_changes",
                json!({
                    "files": [{ "path": "src/turn2_keep.rs" }, { "path": "src/turn2_reverted.rs" }],
                    "reverted_files": ["src/turn2_reverted.rs"]
                }),
            )
            .unwrap();
            crate::event(
                &c,
                "t3",
                "file_changes",
                json!({ "files": [{ "path": "src/turn3_excluded.rs" }] }),
            )
            .unwrap();
            crate::event(
                &c,
                "t4",
                "file_changes",
                json!({ "files": [{ "path": "src/turn4_excluded.rs" }] }),
            )
            .unwrap();
        }

        let Json(res) = fork_thread(
            State(a.clone()),
            Path("b".into()),
            axum::http::HeaderMap::new(),
            Json(ForkThreadRequest {
                source_thread: Some("tab-src".into()),
                up_to_task_id: "t2".into(),
                title: None,
            }),
        )
        .await
        .unwrap();

        assert_eq!(res["ok"], true);
        let new_thread = res["thread"].as_str().unwrap().to_owned();
        assert!(!new_thread.is_empty());
        assert_eq!(res["thread_id"], new_thread);
        assert_eq!(res["source_thread"], "tab-src");
        assert_eq!(res["forked_from_task"], "t2");
        assert_eq!(res["included_turns"], 2);
        assert_eq!(res["title"], "原对话主题 (分支)");

        let summary = res["summary"].as_str().unwrap();
        assert!(summary.starts_with("## 对话分叉上下文\n"));
        assert!(summary.len() <= HANDOFF_MAX_BYTES);
        // Turns 1 & 2 included in chronological order
        let p1_pos = summary.find("Step 1: design schema").unwrap();
        let p2_pos = summary.find("Step 2: add fork endpoint").unwrap();
        assert!(p1_pos < p2_pos, "prefix summary must be chronological");
        assert!(summary.contains("Reply 1: designed schema tables"));
        assert!(summary.contains("Reply 2: wired fork handler"));
        assert!(summary.contains("src/turn1.rs"));
        assert!(summary.contains("src/turn2_keep.rs"));
        // Turns 3 & 4 and reverted file strictly excluded
        assert!(!summary.contains("SECRET_AFTER_FORK_THREE"));
        assert!(!summary.contains("LATER_REPLY_THREE"));
        assert!(!summary.contains("SECRET_AFTER_FORK_FOUR"));
        assert!(!summary.contains("LATER_REPLY_FOUR"));
        assert!(!summary.contains("src/turn2_reverted.rs"));
        assert!(!summary.contains("src/turn3_excluded.rs"));
        assert!(!summary.contains("src/turn4_excluded.rs"));

        // Response includes updated threads list with custom title on the new branch
        let threads = res["threads"].as_array().unwrap();
        let forked_tab = threads
            .iter()
            .find(|t| t["id"] == new_thread)
            .expect("threads response must include the forked thread");
        assert_eq!(forked_tab["title"], "原对话主题 (分支)");
        assert_eq!(forked_tab["custom_title"], true);

        // Next user turn in the forked thread automatically receives the seeded prefix via execution::handoff
        {
            let c = a.db.lock().unwrap();
            c.execute(
                "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key)
                 VALUES('t-fork-next', 'b', 'Explore alternative design', 'queued', 't-fork-next')",
                [],
            )
            .unwrap();
            place(&c, "b", &new_thread, "t-fork-next").unwrap();
            let fed = crate::bot_workbench::handoff(&c, "b", "t-fork-next")
                .unwrap()
                .expect("next turn in forked thread must receive seeded fork context");
            assert!(fed.contains("Step 1: design schema"));
            assert!(fed.contains("Reply 2: wired fork handler"));
            assert!(fed.contains("src/turn2_keep.rs"));
            assert!(!fed.contains("SECRET_AFTER_FORK_THREE"));
            assert!(!fed.contains("LATER_REPLY_FOUR"));

            // Seeded fork task preserves task_context.generation
            let generation: i64 = c
                .query_row(
                    "SELECT tc.generation
                     FROM task_context tc
                     JOIN thread_tasks tt ON tt.task_id = tc.task_id
                     JOIN bot_messages bm ON bm.task_id = tc.task_id
                     WHERE tt.thread_id = ?1 AND bm.origin = 'handoff'",
                    [&new_thread],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(generation, 9);

            // Source thread remains open with all 4 original turns untouched
            assert_eq!(owned_open(&c, "b", "tab-src").unwrap(), Some(true));
            let source_count: i64 = c
                .query_row(
                    "SELECT COUNT(*) FROM thread_tasks WHERE thread_id = 'tab-src'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(source_count, 4);
        }
    }

    #[test]
    fn fork_title_clipping_never_exceeds_max_chars_or_splits_utf8() {
        assert_eq!(format_fork_title(""), "对话分支");
        assert_eq!(format_fork_title("   \n\t\r  "), "对话分支");
        assert_eq!(format_fork_title("架构评审"), "架构评审 (分支)");
        assert_eq!(
            format_fork_title("多行\n标题\t测试"),
            "多行 标题 测试 (分支)"
        );

        let units = ["a", "汉", "🚀", "🎉", "👨‍👩‍👧‍👦", "a汉🚀"];
        for unit in units {
            for repeat in 0..=120 {
                let raw = unit.repeat(repeat);
                let formatted = format_fork_title(&raw);
                let char_len = formatted.chars().count();
                assert!(
                    char_len <= THREAD_TITLE_MAX_CHARS,
                    "title exceeded max chars ({char_len} > {THREAD_TITLE_MAX_CHARS}) for unit={unit:?} repeat={repeat}"
                );
                assert!(
                    !formatted.chars().any(char::is_control),
                    "formatted title must not contain control chars"
                );
                if repeat > 0 {
                    assert!(
                        formatted.ends_with(FORK_TITLE_SUFFIX),
                        "non-empty title must end with suffix: {formatted:?}"
                    );
                }
            }
        }

        // Exact boundary: 55 CJK chars fits without ellipsis -> 60 chars total;
        // 56 CJK chars clips to 54 + '…' + the branch suffix -> 60 chars total.
        let fit = format_fork_title(&"字".repeat(55));
        assert_eq!(fit.chars().count(), THREAD_TITLE_MAX_CHARS);
        assert!(!fit.contains('…'));

        let over = format_fork_title(&"🚀".repeat(56));
        assert_eq!(over.chars().count(), THREAD_TITLE_MAX_CHARS);
        assert!(over.ends_with("… (分支)"));
    }

    #[tokio::test]
    async fn fork_scrubs_secrets_excludes_failed_results_and_extracts_assistant_replies() {
        let (a, _dir) = crate::tests::with_bot();
        let prompt_secret = concat!("sk-ant-", "api03-1111111111abcdef1111111111abcdef");
        let reply_secret = concat!("ghp_", "2222222222abcdef2222222222abcdef2222");
        let path_secret = concat!("sk-ant-", "api03-3333333333abcdef3333333333abcdef");
        let failed_secret = concat!("sk-ant-", "api03-4444444444abcdef4444444444abcdef");
        let asst_secret = concat!("ghp_", "5555555555abcdef5555555555abcdef5555");
        let meta_secret = concat!("sk-ant-", "api03-6666666666abcdef6666666666abcdef");
        {
            let c = a.db.lock().unwrap();
            let t1_prompt = format!("Configure {prompt_secret} in env");
            for (id, ts, prompt) in [
                ("t1", "2026-05-01T08:00:00.000Z", t1_prompt.as_str()),
                ("t2", "2026-05-01T08:01:00.000Z", "Run failing deploy"),
                (
                    "t3",
                    "2026-05-01T08:02:00.000Z",
                    "Streamed assistant turn without result",
                ),
            ] {
                c.execute(
                    "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key, created_at)
                     VALUES(?1, 'b', ?2, 'completed', ?1, ?3)",
                    params![id, prompt, ts],
                )
                .unwrap();
                place(&c, "b", "tab-sec", id).unwrap();
                c.execute(
                    "INSERT INTO bot_messages(id, bot_id, request_id, task_id, payload, continuation, continuation_reason, origin)
                     VALUES(?1, 'b', ?1, ?1, '{}', 'fresh', '', 'user')",
                    [id],
                )
                .unwrap();
            }
            crate::event(
                &c,
                "t1",
                "output",
                json!({
                    "type": "result",
                    "subtype": "success",
                    "is_error": false,
                    "result": format!("Saved token {reply_secret} safely")
                }),
            )
            .unwrap();
            crate::event(
                &c,
                "t1",
                "file_changes",
                json!({
                    "files": [{ "path": format!("src/{path_secret}/config.rs") }]
                }),
            )
            .unwrap();
            crate::event(
                &c,
                "t2",
                "output",
                json!({
                    "type": "result",
                    "subtype": "error_during_execution",
                    "is_error": true,
                    "result": format!("FAILED_CLI_TRACE {failed_secret}")
                }),
            )
            .unwrap();
            crate::event(
                &c,
                "t3",
                "output",
                json!({
                    "type": "assistant",
                    "message": {
                        "content": [
                            { "type": "text", "text": format!("Assistant spoken reply with {asst_secret}") }
                        ]
                    }
                }),
            )
            .unwrap();
            crate::event(
                &c,
                "t3",
                "output",
                json!({
                    "type": "result",
                    "subtype": "error_during_execution",
                    "is_error": true,
                    "result": "SECOND_FAILED_TRACE"
                }),
            )
            .unwrap();
        }

        let Json(res) = fork_thread(
            State(a.clone()),
            Path("b".into()),
            axum::http::HeaderMap::new(),
            Json(ForkThreadRequest {
                source_thread: Some("tab-sec".into()),
                up_to_task_id: "t3".into(),
                title: None,
            }),
        )
        .await
        .unwrap();

        let new_thread = res["thread"].as_str().unwrap().to_owned();
        let title = res["title"].as_str().unwrap();
        let summary = res["summary"].as_str().unwrap();
        assert!(summary.contains("Configure [密钥 ANTHROPIC_API_KEY] in env"));
        assert!(summary.contains("Saved token [密钥 GITHUB_TOKEN] safely"));
        assert!(summary.contains("src/[密钥 ANTHROPIC_API_KEY]/config.rs"));
        assert!(summary.contains("Assistant spoken reply with [密钥 GITHUB_TOKEN]"));
        assert!(!summary.contains("FAILED_CLI_TRACE"));
        assert!(!summary.contains("SECOND_FAILED_TRACE"));
        assert!(!crate::chat_secrets::contains(title.as_bytes()));
        assert!(!crate::chat_secrets::contains(summary.as_bytes()));

        let leaked_needles = [
            "1111111111abcdef",
            "2222222222abcdef",
            "3333333333abcdef",
            "4444444444abcdef",
            "5555555555abcdef",
            "FAILED_CLI_TRACE",
            "SECOND_FAILED_TRACE",
        ];
        for needle in leaked_needles {
            assert!(!title.contains(needle), "title leaked {needle}: {title}");
            assert!(
                !summary.contains(needle),
                "summary leaked {needle}: {summary}"
            );
        }

        {
            let c = a.db.lock().unwrap();
            let (seeded_task_id, seeded_prompt, seeded_payload): (String, String, String) = c
                .query_row(
                    "SELECT t.id, t.prompt, bm.payload
                     FROM thread_tasks tt
                     JOIN tasks t ON t.id = tt.task_id
                     JOIN bot_messages bm ON bm.task_id = t.id
                     WHERE tt.thread_id = ?1",
                    [&new_thread],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap();
            let stored_meta_title: String = c
                .query_row(
                    "SELECT title FROM thread_meta WHERE thread_id = ?1",
                    [&new_thread],
                    |r| r.get(0),
                )
                .unwrap();
            let stored_events: Vec<String> = c
                .prepare("SELECT data FROM events WHERE task_id = ?1")
                .unwrap()
                .query_map([&seeded_task_id], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            let stored_entries: Vec<String> = c
                .prepare("SELECT COALESCE(content, '') FROM bot_chat_entries WHERE task_id = ?1")
                .unwrap()
                .query_map([&seeded_task_id], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            let stored_fts: Vec<String> = c
                .prepare(
                    "SELECT fts.tokens
                     FROM chat_search_fts fts
                     JOIN bot_chat_entries ce ON ce.id = fts.rowid
                     WHERE ce.task_id = ?1",
                )
                .unwrap()
                .query_map([&seeded_task_id], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();

            for blob in [
                seeded_prompt.as_str(),
                seeded_payload.as_str(),
                stored_meta_title.as_str(),
            ]
            .into_iter()
            .chain(stored_events.iter().map(String::as_str))
            .chain(stored_entries.iter().map(String::as_str))
            .chain(stored_fts.iter().map(String::as_str))
            {
                assert!(
                    !crate::chat_secrets::contains(blob.as_bytes()),
                    "DB artifact contained secret: {blob}"
                );
                for needle in leaked_needles {
                    assert!(
                        !blob.contains(needle),
                        "DB artifact leaked {needle}: {blob}"
                    );
                }
            }

            // Legacy custom thread_meta.title containing a secret must also be scrubbed on fork.
            c.execute(
                "INSERT INTO thread_meta(thread_id, title, pinned) VALUES('tab-sec', ?1, 0)",
                [format!("Legacy {meta_secret} title")],
            )
            .unwrap();
        }

        let Json(res_meta) = fork_thread(
            State(a.clone()),
            Path("b".into()),
            axum::http::HeaderMap::new(),
            Json(ForkThreadRequest {
                source_thread: Some("tab-sec".into()),
                up_to_task_id: "t1".into(),
                title: None,
            }),
        )
        .await
        .unwrap();
        let meta_fork_thread = res_meta["thread"].as_str().unwrap();
        let meta_fork_title = res_meta["title"].as_str().unwrap();
        assert!(!meta_fork_title.contains("6666666666abcdef"));
        assert!(meta_fork_title.contains("[密钥 ANTHROPIC_API_KEY]"));
        let c = a.db.lock().unwrap();
        let persisted_title: String = c
            .query_row(
                "SELECT title FROM thread_meta WHERE thread_id = ?1",
                [meta_fork_thread],
                |r| r.get(0),
            )
            .unwrap();
        assert!(!persisted_title.contains("6666666666abcdef"));
    }

    #[tokio::test]
    async fn fork_prefers_display_content_and_never_leaks_hidden_forgotten_notice_or_queued_turns()
    {
        let (a, _dir) = crate::tests::with_bot();
        {
            let c = a.db.lock().unwrap();
            for (id, ts, prompt, status) in [
                (
                    "t-forgotten",
                    "2026-05-01T08:00:00.000Z",
                    "LEAK_FORGOTTEN",
                    "completed",
                ),
                (
                    "t-hidden",
                    "2026-05-01T08:01:00.000Z",
                    "LEAK_HIDDEN",
                    "completed",
                ),
                (
                    "t-notice",
                    "2026-05-01T08:02:00.000Z",
                    "LEAK_NOTICE",
                    "completed",
                ),
                ("t-usage", "2026-05-01T08:03:00.000Z", "LEAK_USAGE", "usage"),
                (
                    "t-queued",
                    "2026-05-01T08:05:00.000Z",
                    "LEAK_QUEUED",
                    "queued",
                ),
                (
                    "t-visible",
                    "2026-05-01T08:06:00.000Z",
                    "RAW_EXPANDED_TEMPLATE_BODY",
                    "completed",
                ),
            ] {
                c.execute(
                    "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key, created_at)
                     VALUES(?1, 'b', ?2, ?3, ?1, ?4)",
                    params![id, prompt, status, ts],
                )
                .unwrap();
                place(&c, "b", "tab-vis", id).unwrap();
            }
            c.execute(
                "INSERT INTO forgotten_turns(task_id, bot_id) VALUES('t-forgotten', 'b')",
                [],
            )
            .unwrap();
            for (id, payload, origin) in [
                ("t-forgotten", "{}", "user"),
                ("t-hidden", r#"{"hidden":true}"#, "user"),
                ("t-notice", "{}", "notice"),
                ("t-usage", "{}", "user"),
                ("t-queued", r#"{"queue":true}"#, "user"),
                ("t-visible", r#"{"display_content":"友好展示标题"}"#, "user"),
            ] {
                c.execute(
                    "INSERT INTO bot_messages(id, bot_id, request_id, task_id, payload, continuation, continuation_reason, origin)
                     VALUES(?1, 'b', ?1, ?1, ?2, 'fresh', '', ?3)",
                    params![id, payload, origin],
                )
                .unwrap();
            }
            crate::event(
                &c,
                "t-visible",
                "output",
                json!({ "type": "result", "subtype": "success", "is_error": false, "result": "Visible reply" }),
            )
            .unwrap();

            assert_eq!(
                effective_title(&c, "b", "tab-vis").unwrap(),
                ("友好展示标题".to_owned(), false)
            );

            // Insert an earlier orphan task (no bot_messages row) to verify fork's INNER JOIN excludes it too.
            c.execute(
                "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key, created_at)
                 VALUES('t-orphan', 'b', 'LEAK_ORPHAN', 'completed', 't-orphan', '2026-05-01T08:04:00.000Z')",
                [],
            )
            .unwrap();
            place(&c, "b", "tab-vis", "t-orphan").unwrap();

            // Main thread task with display_content
            c.execute(
                "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key, created_at)
                 VALUES('t-main-disp', 'b', 'RAW_MAIN_TEMPLATE', 'completed', 't-main-disp', '2026-05-01T08:10:00.000Z')",
                [],
            )
            .unwrap();
            c.execute(
                "INSERT INTO bot_messages(id, bot_id, request_id, task_id, payload, continuation, continuation_reason, origin)
                 VALUES('bm-main-disp', 'b', 'rq-main-disp', 't-main-disp', '{\"display_content\":\"主对话展示名\"}', 'fresh', '', 'user')",
                [],
            )
            .unwrap();
        }

        // Hidden, notice, orphan (no bot_messages), and unclaimed queued turns cannot be fork anchors
        for blocked_id in ["t-hidden", "t-notice", "t-orphan", "t-queued"] {
            let err = fork_thread(
                State(a.clone()),
                Path("b".into()),
                axum::http::HeaderMap::new(),
                Json(ForkThreadRequest {
                    source_thread: Some("tab-vis".into()),
                    up_to_task_id: blocked_id.into(),
                    title: None,
                }),
            )
            .await
            .unwrap_err();
            assert_eq!(
                err.0,
                StatusCode::NOT_FOUND,
                "should reject anchor {blocked_id}"
            );
        }

        let Json(res) = fork_thread(
            State(a.clone()),
            Path("b".into()),
            axum::http::HeaderMap::new(),
            Json(ForkThreadRequest {
                source_thread: Some("tab-vis".into()),
                up_to_task_id: "t-visible".into(),
                title: None,
            }),
        )
        .await
        .unwrap();

        let new_thread = res["thread"].as_str().unwrap();
        let title = res["title"].as_str().unwrap();
        let summary = res["summary"].as_str().unwrap();
        assert_eq!(res["included_turns"], 1);
        assert_eq!(title, "友好展示标题 (分支)");
        assert!(summary.contains("友好展示标题"));
        assert!(summary.contains("Visible reply"));
        let stored_title: String =
            a.db.lock()
                .unwrap()
                .query_row(
                    "SELECT title FROM thread_meta WHERE thread_id = ?1",
                    [new_thread],
                    |r| r.get(0),
                )
                .unwrap();
        assert_eq!(stored_title, "友好展示标题 (分支)");
        for forbidden in [
            "LEAK_FORGOTTEN",
            "LEAK_HIDDEN",
            "LEAK_NOTICE",
            "LEAK_USAGE",
            "LEAK_ORPHAN",
            "LEAK_QUEUED",
            "RAW_EXPANDED_TEMPLATE_BODY",
        ] {
            assert!(!title.contains(forbidden), "title leaked {forbidden}");
            assert!(!summary.contains(forbidden), "summary leaked {forbidden}");
            assert!(
                !stored_title.contains(forbidden),
                "stored_title leaked {forbidden}"
            );
        }

        // Main thread fork also prefers display_content over raw t.prompt
        let Json(main_res) = fork_thread(
            State(a),
            Path("b".into()),
            axum::http::HeaderMap::new(),
            Json(ForkThreadRequest {
                source_thread: None,
                up_to_task_id: "t-main-disp".into(),
                title: None,
            }),
        )
        .await
        .unwrap();
        assert_eq!(main_res["title"], "主对话展示名 (分支)");
        let main_summary = main_res["summary"].as_str().unwrap();
        assert!(main_summary.contains("主对话展示名"));
        assert!(!main_summary.contains("RAW_MAIN_TEMPLATE"));
    }

    #[test]
    fn auto_handoff_and_fork_titles_stay_compact_clean_and_non_stacking() {
        // Strips markdown syntax, trailing punctuation, and stops at first sentence.
        assert_eq!(
            auto_title(Some("## 修复登录报错。顺便重构侧边栏".into())),
            "修复登录报错"
        );
        assert_eq!(
            auto_title(Some(
                "> - 查看 [GitHub 仓库](https://github.com/a/b) 状态？".into()
            )),
            "查看 GitHub 仓库…"
        );
        assert_eq!(
            auto_title(Some("```\ncode()\n```\n修复缓存泄漏".into())),
            "修复缓存泄漏"
        );
        // Display-width bounded (20 units ≈ 10 CJK or 20 ASCII).
        let cjk = auto_title(Some("你看得见github仓库吗这个问题太长了".into()));
        assert!(title_display_width(&cjk) <= AUTO_TITLE_MAX_UNITS, "{cjk}");
        assert!(cjk.ends_with('…'), "{cjk}");

        assert_eq!(
            default_handoff_title(Some("架构评审"), Some("很长的一段最新对话提问")),
            "续接：架构评审"
        );
        assert_eq!(
            default_handoff_title(Some("续接：续接：架构评审"), None),
            "续接：架构评审"
        );
        let handoff = default_handoff_title(None, Some("你看得见github仓库吗？"));
        assert!(handoff.starts_with("续接："), "{handoff}");
        assert!(
            title_display_width(&handoff) <= AUTO_TITLE_MAX_UNITS,
            "{handoff}"
        );
        let scrubbed_handoff =
            default_handoff_title(None, Some("用 API_KEY=supersecret987654321 登录"));
        assert!(
            !scrubbed_handoff.contains("supersecret987654321"),
            "handoff title must scrub secrets from latest_prompt: {scrubbed_handoff}"
        );

        assert_eq!(format_fork_title("架构评审 (分支)"), "架构评审 (分支)");
        assert_eq!(
            format_fork_title("架构评审 (分支) (分支)"),
            "架构评审 (分支)"
        );
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(64))]

        #[test]
        fn auto_and_handoff_titles_always_respect_display_width_and_no_control_chars(
            raw in "(.|\n){0,120}",
        ) {
            let title = auto_title(Some(raw.clone()));
            proptest::prop_assert!(
                title_display_width(&title) <= AUTO_TITLE_MAX_UNITS,
                "auto_title too wide: {:?}",
                title
            );
            proptest::prop_assert!(!title.chars().any(char::is_control));

            let handoff = default_handoff_title(None, Some(&raw));
            proptest::prop_assert!(
                title_display_width(&handoff) <= AUTO_TITLE_MAX_UNITS,
                "handoff title too wide: {:?}",
                handoff
            );
            proptest::prop_assert!(!handoff.starts_with("续接：续接："));
            proptest::prop_assert!(!handoff.chars().any(char::is_control));
        }
    }

    #[tokio::test]
    async fn compact_thread_enqueues_in_place_resets_session_and_falls_back_cleanly() {
        let (a, _dir) = crate::tests::with_bot();
        {
            let c = a.db.lock().unwrap();
            c.execute("UPDATE bots SET provider = 'claude' WHERE id = 'b'", [])
                .unwrap();
            c.execute(
                "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key, created_at, updated_at) VALUES
                 ('t1', 'b', 'PRE_COMPACT_SECRET_PROMPT_ONE', 'completed', 'k-t1', strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-2 minutes'), strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-2 minutes')),
                 ('t2', 'b', 'Follow-up detail two', 'completed', 'k-t2', strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-1 minutes'), strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-1 minutes'))",
                [],
            )
            .unwrap();
            place(&c, "b", "tab-cmp", "t1").unwrap();
            place(&c, "b", "tab-cmp", "t2").unwrap();
            c.execute(
                "INSERT INTO bot_messages(id, bot_id, request_id, task_id, payload, continuation, continuation_reason, origin)
                 VALUES ('m1', 'b', 'r1', 't1', '{}', 'fresh', '', 'user'),
                        ('m2', 'b', 'r2', 't2', '{}', 'native', '', 'user')",
                [],
            )
            .unwrap();
            crate::event(
                &c,
                "t1",
                "output",
                json!({"type": "result", "subtype": "success", "session_id": "sess-bloated-1", "result": "Reply 1 details"}),
            )
            .unwrap();
            crate::event(
                &c,
                "t2",
                "output",
                json!({"type": "result", "subtype": "success", "session_id": "sess-bloated-1", "result": "Reply 2 details"}),
            )
            .unwrap();
        }

        // 1. Trigger in-place compaction: stays in tab-cmp, creates no new thread, enqueues compact turn.
        let Json(res) = compact_thread(
            State(a.clone()),
            Path("b".into()),
            axum::http::HeaderMap::new(),
            Json(CompactThreadRequest {
                source_thread: Some("tab-cmp".into()),
            }),
        )
        .await
        .unwrap();
        assert_eq!(res["ok"], true);
        assert_eq!(res["in_place"], true);
        assert_eq!(res["thread_id"], "tab-cmp");
        let compact_id = res["task_id"].as_str().unwrap().to_owned();

        // 2. While compact turn is queued/running, another compact request gets 409 CONFLICT.
        let busy = compact_thread(
            State(a.clone()),
            Path("b".into()),
            axum::http::HeaderMap::new(),
            Json(CompactThreadRequest {
                source_thread: Some("tab-cmp".into()),
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(busy.0, StatusCode::CONFLICT);

        {
            let c = a.db.lock().unwrap();
            assert!(super::messages::turn_compact_mode(&c, &compact_id));
            let thread_count: i64 = c
                .query_row(
                    "SELECT COUNT(*) FROM bot_threads WHERE bot_id = 'b'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(
                thread_count, 1,
                "in-place compact must not create a new thread"
            );

            // The compact turn itself resumes the active bloated session so the model reads full context.
            let compact_plan =
                super::execution::plan_start(&c, "b", &compact_id, Some("claude"), None, None)
                    .unwrap();
            assert_eq!(
                compact_plan.resume_id.as_deref(),
                Some("sess-bloated-1"),
                "compact turn should resume existing session to summarize full context"
            );

            // Simulate the model finishing compaction with a concise summary.
            crate::event(
                &c,
                &compact_id,
                "output",
                json!({
                    "type": "result",
                    "subtype": "success",
                    "session_id": "sess-bloated-1",
                    "result": "## 摘要\n- 关键结论 COMPACT_SUMMARY_ALPHA"
                }),
            )
            .unwrap();
            c.execute(
                "UPDATE tasks SET status = 'completed' WHERE id = ?1",
                [&compact_id],
            )
            .unwrap();
        }

        // 3. Compacting immediately again with no new turns since compaction is rejected (400).
        let nothing_new = compact_thread(
            State(a.clone()),
            Path("b".into()),
            axum::http::HeaderMap::new(),
            Json(CompactThreadRequest {
                source_thread: Some("tab-cmp".into()),
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(nothing_new.0, StatusCode::BAD_REQUEST);

        // 4. Next user turn in the SAME thread starts a fresh session (resume_id = None)
        //    and receives ONLY the compact summary (never leaking pre-compaction prompts).
        {
            let c = a.db.lock().unwrap();
            c.execute(
                "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key, created_at)
                 VALUES('t3', 'b', 'Post-compact question three', 'queued', 'k-t3', strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '+1 minutes'))",
                [],
            )
            .unwrap();
            place(&c, "b", "tab-cmp", "t3").unwrap();
            c.execute(
                "INSERT INTO bot_messages(id, bot_id, request_id, task_id, payload, continuation, continuation_reason, origin)
                 VALUES ('m3', 'b', 'r3', 't3', '{}', 'queued', '', 'user')",
                [],
            )
            .unwrap();

            let next_plan =
                super::execution::plan_start(&c, "b", "t3", Some("claude"), None, None).unwrap();
            assert_eq!(
                next_plan.resume_id, None,
                "turn after compaction must start a fresh engine session"
            );
            let fed = crate::bot_workbench::handoff(&c, "b", "t3")
                .unwrap()
                .expect("turn after compaction must receive compact summary");
            assert!(
                fed.contains("COMPACT_SUMMARY_ALPHA"),
                "must carry compact summary forward: {fed}"
            );
            assert!(
                !fed.contains("PRE_COMPACT_SECRET_PROMPT_ONE"),
                "must NOT leak pre-compaction turns: {fed}"
            );

            // Complete t3 so we can test a second compaction with automatic fallback summary.
            c.execute("UPDATE tasks SET status = 'completed' WHERE id = 't3'", [])
                .unwrap();
            crate::event(
                &c,
                "t3",
                "output",
                json!({"type": "result", "subtype": "success", "result": "Post-compact reply three"}),
            )
            .unwrap();
        }

        // 5. Second compaction fails -> fallback_compact_summary builds deterministic summary
        //    carrying prior compact summary + t3, still without leaking t1.
        let Json(res2) = compact_thread(
            State(a.clone()),
            Path("b".into()),
            axum::http::HeaderMap::new(),
            Json(CompactThreadRequest {
                source_thread: Some("tab-cmp".into()),
            }),
        )
        .await
        .unwrap();
        let compact_id_2 = res2["task_id"].as_str().unwrap().to_owned();
        {
            let c = a.db.lock().unwrap();
            assert!(fallback_compact_summary(&c, &compact_id_2).unwrap());
            let fb_text = super::last_reply(&c, &compact_id_2, "claude")
                .unwrap()
                .expect("fallback summary output event");
            assert!(
                fb_text.contains("COMPACT_SUMMARY_ALPHA"),
                "fallback must preserve prior compact summary: {fb_text}"
            );
            assert!(
                fb_text.contains("Post-compact question three"),
                "fallback must include post-compact turn: {fb_text}"
            );
            assert!(
                !fb_text.contains("PRE_COMPACT_SECRET_PROMPT_ONE"),
                "fallback must not reach past prior compact boundary: {fb_text}"
            );
            let payload: String = c
                .query_row(
                    "SELECT payload FROM bot_messages WHERE task_id = ?1",
                    [&compact_id_2],
                    |r| r.get(0),
                )
                .unwrap();
            let parsed: Value = serde_json::from_str(&payload).unwrap();
            assert_eq!(parsed["fallback"], true);
        }
    }
}
