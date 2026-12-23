//! Shortcuts back to bookmarked entries and recent cards in a Bot's conversations.
use super::*;
use std::collections::HashSet;

pub fn init(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS message_bookmarks(
             bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
             user TEXT NOT NULL DEFAULT '',
             entry_id INTEGER NOT NULL,
             thread_id TEXT NOT NULL DEFAULT '',
             sender TEXT NOT NULL DEFAULT 'bot',
             preview TEXT NOT NULL DEFAULT '',
             created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
             PRIMARY KEY(bot_id, user, entry_id)
         );",
    )?;
    let has_user: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('message_bookmarks') WHERE name='user')",
        [],
        |r| r.get(0),
    )?;
    if !has_user {
        let tx = c.unchecked_transaction()?;
        tx.execute_batch(
            "CREATE TABLE message_bookmarks_v2(
                 bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
                 user TEXT NOT NULL DEFAULT '',
                 entry_id INTEGER NOT NULL,
                 thread_id TEXT NOT NULL DEFAULT '',
                 sender TEXT NOT NULL DEFAULT 'bot',
                 preview TEXT NOT NULL DEFAULT '',
                 created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
                 PRIMARY KEY(bot_id, user, entry_id)
             );
             INSERT INTO message_bookmarks_v2(bot_id, user, entry_id, thread_id, sender, preview, created_at)
             SELECT bot_id, '', entry_id, thread_id, sender, preview, created_at FROM message_bookmarks;
             DROP TABLE message_bookmarks;
             ALTER TABLE message_bookmarks_v2 RENAME TO message_bookmarks;",
        )?;
        tx.commit()?;
    }
    c.execute_batch(
        "DROP INDEX IF EXISTS message_bookmarks_bot_created;
         CREATE INDEX IF NOT EXISTS message_bookmarks_bot_user_created
             ON message_bookmarks(bot_id, user, created_at DESC, entry_id DESC);",
    )
}

#[derive(Deserialize)]
pub struct BookmarkRequest {
    pub entry_id: i64,
}

fn bookmark_user(a: &App, headers: &axum::http::HeaderMap) -> String {
    a.hooks
        .policy()
        .author(a, headers)
        .map(|(user, _)| user)
        .unwrap_or_default()
}

pub(crate) fn effective_main(
    a: &App,
    bot: &str,
    headers: &axum::http::HeaderMap,
) -> rusqlite::Result<String> {
    if !a.hooks.policy().shared(a) {
        return Ok(String::new());
    }
    let from_entry = a.hooks.policy().central_main_thread(a, bot)?;
    if !from_entry.is_empty() {
        Ok(from_entry)
    } else {
        Ok(a.hooks.policy().central_main_header(headers).to_owned())
    }
}

pub(crate) fn display_thread_for_bot(
    a: &App,
    headers: &axum::http::HeaderMap,
    bot: &str,
    main: &str,
    raw_thread: String,
) -> String {
    let policy = a.hooks.policy();
    if !policy.shared(a) {
        return raw_thread;
    }
    let own = if policy.admin(headers) {
        None
    } else {
        policy.central_own(a, headers).or_else(|| {
            if !policy.central_private_enabled(headers) {
                return None;
            }
            let (user, _) = policy.author(a, headers)?;
            let t = policy.central_private_thread(&user, bot);
            (!t.is_empty()).then_some(t)
        })
    };
    if own.as_deref() == Some(raw_thread.as_str()) {
        return String::new();
    }
    let has_own = own.is_some();
    if !main.is_empty() {
        if raw_thread == main {
            return if has_own {
                crate::hooks::CENTRAL_SHARED_THREAD.to_owned()
            } else {
                String::new()
            };
        }
        if raw_thread.is_empty() {
            return crate::hooks::CENTRAL_ORIGINAL_MAIN.to_owned();
        }
    } else if raw_thread.is_empty() && has_own {
        return crate::hooks::CENTRAL_SHARED_THREAD.to_owned();
    }
    raw_thread
}

fn extract_output_text(data: &str) -> Option<String> {
    if let Some(spoken) = crate::search::spoken(data) {
        if !spoken.trim().is_empty() {
            return Some(spoken);
        }
    }
    let v: Value = serde_json::from_str(data).ok()?;
    if v["type"] == "assistant" {
        if let Some(text) = v.pointer("/message/content").and_then(Value::as_str) {
            if !text.trim().is_empty() {
                return Some(genmubot_widget::reply::readable(text).into_owned());
            }
        }
    }
    if v["type"] == "result" && !super::output_failed(&v) {
        if let Some(text) = crate::runner::final_reply("claude", &v) {
            if !text.trim().is_empty() {
                return Some(crate::search::readable_reply(text));
            }
        }
    }
    None
}

pub async fn list(
    State(a): State<App>,
    Path(bot): Path<String>,
    headers: axum::http::HeaderMap,
) -> ApiResult {
    let user = bookmark_user(&a, &headers);
    let main = effective_main(&a, &bot, &headers)?;
    let c = a.read_db();
    let _ = super::bot(&a, &c, &bot)?;
    let mut stmt = c.prepare(
        "SELECT b.entry_id, b.thread_id, b.sender, b.preview, b.created_at
         FROM message_bookmarks b
         JOIN bot_chat_entries ce ON ce.id = b.entry_id AND ce.bot_id = b.bot_id
         WHERE b.bot_id = ?1 AND b.user = ?2
         ORDER BY b.created_at DESC, b.entry_id DESC",
    )?;
    let rows = stmt.query_map(params![&bot, &user], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
        ))
    })?;
    let mut bookmarks = Vec::new();
    for row in rows {
        let (entry_id, thread, sender, preview, created_at) = row?;
        if !a
            .hooks
            .policy()
            .central_can_see_thread(&a, &headers, &thread)
        {
            continue;
        }
        let thread = display_thread_for_bot(&a, &headers, &bot, &main, thread);
        bookmarks.push(json!({
            "entry_id": entry_id,
            "thread": thread,
            "from": sender,
            "preview": preview,
            "created_at": created_at,
        }));
    }
    Ok(Json(json!({ "bookmarks": bookmarks })))
}

#[path = "../../../shared/run_model.rs"]
mod run_model;

fn reply_text(v: &Value) -> Option<String> {
    if super::output_failed(v) || v["truncated"] == true {
        return None;
    }
    if v["type"] == "assistant" {
        let content = &v["message"]["content"];
        let text = match content.as_str() {
            Some(text) => text.to_owned(),
            None => content
                .as_array()?
                .iter()
                .filter(|p| p["type"] == "text")
                .filter_map(|p| p["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n"),
        };
        return (!text.trim().is_empty()).then_some(text);
    }
    if v["type"] == "result" && v["subtype"] != "success" {
        return None;
    }
    crate::runner::final_reply("codex", v)
}

// Only tasks found through the card index need this check. A later snapshot
// can replace a card with plain text, so it may be absent from that index.
fn visible_card_events(c: &Connection, task: &str) -> rusqlite::Result<HashSet<i64>> {
    let mut runs = c.prepare_cached(
        "SELECT id,kind,data FROM events WHERE task_id=?1 AND kind IN ('running','fallback') ORDER BY id",
    )?;
    let mut markers = Vec::new();
    let mut rows = runs.query([task])?;
    while let Some(row) = rows.next()? {
        if let Ok(data) = serde_json::from_str::<Value>(&row.get::<_, String>(2)?) {
            markers.push((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, data));
        }
    }
    let mut model = run_model::RunModel::default();
    let mut boundaries = Vec::new();
    for (id, kind, data) in &markers {
        model.observe(kind, data);
        if model.phase > boundaries.len() {
            boundaries.push(*id);
        }
    }
    let mut outputs = c.prepare_cached(
        "SELECT id,data FROM events WHERE task_id=?1 AND kind='output'
         AND (instr(data,'\"assistant\"')>0 OR instr(data,'\"agent_message\"')>0
              OR instr(data,'genmubot-card')>0) ORDER BY id DESC",
    )?;
    let mut rows = outputs.query([task])?;
    let mut snapshots = HashSet::new();
    let mut messages = HashSet::new();
    let mut results = Vec::new();
    let mut visible = HashSet::new();
    while let Some(row) = rows.next()? {
        let event: i64 = row.get(0)?;
        let Ok(v) = serde_json::from_str::<Value>(&row.get::<_, String>(1)?) else {
            continue;
        };
        let Some(text) = reply_text(&v) else { continue };
        let phase = boundaries.partition_point(|id| *id < event);
        if v["type"] == "result" {
            results.push((event, phase));
            continue;
        }
        messages.insert(phase);
        let id = v["message"]["id"]
            .as_str()
            .or_else(|| v["item"]["id"].as_str());
        if id.is_some_and(|id| !snapshots.insert((phase, id.to_owned()))) {
            continue;
        }
        if text.contains("genmubot-card") {
            visible.insert(event);
        }
    }
    for (event, phase) in results {
        if !messages.contains(&phase) {
            visible.insert(event);
        }
    }
    Ok(visible)
}

/// Walk the sparse card index from the newest event. Other conversations and
/// ordinary messages must not consume the reader's five available slots.
pub async fn recent_cards(
    State(a): State<App>,
    Path(bot): Path<String>,
    headers: axum::http::HeaderMap,
) -> ApiResult {
    use genmubot_widget::reply::{card_titles, RECENT_CARDS};
    let policy = a.hooks.policy();
    let main = effective_main(&a, &bot, &headers)?;
    let c = a.read_db();
    super::bot_with_main(&a, &c, &bot, policy.shared(&a).then_some(main.as_str()))?;
    let mut stmt = c.prepare_cached(&format!(
        "SELECT ce.id, ce.created_at, {}, e.data, ce.task_id, e.id
         FROM events e INDEXED BY events_reply_cards
         CROSS JOIN bot_chat_entries ce ON ce.event_id=e.id
         JOIN bot_messages bm ON bm.task_id=ce.task_id
         LEFT JOIN thread_tasks tt ON tt.task_id=ce.task_id
         WHERE e.kind='output' AND instr(e.data,'genmubot-card')>0 AND ce.bot_id=?1
           AND bm.origin NOT IN ('setup','compact','notice')
           AND json_extract(bm.payload,'$.hidden') IS NULL
         ORDER BY e.id DESC",
        threads::entry_tab("tt.thread_id", "ce.bot_id")
    ))?;
    let mut rows = stmt.query([&bot])?;
    let mut cards = Vec::new();
    let mut tasks = HashSet::new();
    let mut visible = HashSet::new();
    while let Some(row) = rows.next()? {
        let thread = row.get::<_, String>(2)?;
        if threads::validate(&c, &bot, &thread).is_err()
            || !policy.central_can_see_thread(&a, &headers, &thread)
            || !crate::bot_pulls::thread_visible_for_pulls(&a, &headers, &bot, &thread)
        {
            continue;
        }
        let task = row.get::<_, String>(4)?;
        if tasks.insert(task.clone()) {
            visible.extend(visible_card_events(&c, &task)?);
        }
        if !visible.remove(&row.get::<_, i64>(5)?) {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&row.get::<_, String>(3)?) else {
            continue;
        };
        let Some(text) = reply_text(&v) else { continue };
        let thread = display_thread_for_bot(&a, &headers, &bot, &main, thread);
        let entry_id: i64 = row.get(0)?;
        let created_at = row.get::<_, String>(1)?;
        for (ordinal, title) in card_titles(&text).take(RECENT_CARDS - cards.len()) {
            cards.push(json!({
                "entry_id":entry_id, "thread":thread, "ordinal":ordinal,
                "title":crate::upgrade::without_secrets(&title), "created_at":created_at,
            }));
        }
        if cards.len() == RECENT_CARDS {
            break;
        }
    }
    Ok(Json(json!({ "cards": cards })))
}

pub async fn add(
    State(a): State<App>,
    Path(bot): Path<String>,
    headers: axum::http::HeaderMap,
    Json(body): Json<BookmarkRequest>,
) -> ApiResult {
    let author = a.hooks.policy().author(&a, &headers).map(|(user, _)| user);
    let user = author.clone().unwrap_or_default();
    let admin = a.hooks.policy().admin(&headers);
    let main = effective_main(&a, &bot, &headers)?;
    let (raw_thread, from, preview, created_at) = {
        let c = a.db.lock().unwrap();
        let _ = super::bot(&a, &c, &bot)?;
        let entry_sql = format!(
            "SELECT ce.kind, ce.content, bm.payload, e.kind, e.data, {}
             FROM bot_chat_entries ce
             LEFT JOIN bot_messages bm ON bm.task_id = ce.task_id
             LEFT JOIN events e ON e.id = ce.event_id
             WHERE ce.id = ?1 AND ce.bot_id = ?2
               AND (ce.kind <> 'user_message'
                    OR ((COALESCE(bm.origin, 'user') <> 'notice' OR COALESCE(ce.content, '') <> '')
                        AND (bm.payload IS NULL OR json_extract(bm.payload, '$.hidden') IS NULL)))
               AND (e.kind IS NOT 'output'
                    OR (json_extract(e.data, '$.type') IS NOT 'stream_event'
                        AND (json_extract(e.data, '$.type') IS NOT 'system'
                             OR json_extract(e.data, '$.subtype') IS NOT 'thinking_tokens')))",
            threads::entry_shown("ce.task_id", "ce.bot_id")
        );
        struct EntryRow {
            kind: String,
            content: Option<String>,
            payload: Option<String>,
            event_kind: Option<String>,
            event_data: Option<String>,
            thread: String,
        }
        let found: Option<EntryRow> = c
            .query_row(&entry_sql, params![body.entry_id, bot], |r| {
                Ok(EntryRow {
                    kind: r.get(0)?,
                    content: r.get(1)?,
                    payload: r.get(2)?,
                    event_kind: r.get(3)?,
                    event_data: r.get(4)?,
                    thread: r.get(5)?,
                })
            })
            .optional()?;
        let Some(EntryRow {
            kind,
            content,
            payload,
            event_kind,
            event_data,
            thread,
        }) = found
        else {
            return Err(unknown("找不到这条消息"));
        };
        if !a
            .hooks
            .policy()
            .central_can_see_thread(&a, &headers, &thread)
        {
            return Err(unknown("找不到这条消息"));
        }
        if a.hooks.policy().shared(&a) && a.hooks.policy().central_archived_main(&thread, &main) {
            return Err(conflict("这段主对话已经归档"));
        }
        a.hooks
            .policy()
            .central_watch_only(&a, (author.as_deref(), admin), &bot, &thread)?;
        let (from, raw_text) = if kind == "user_message" {
            let display = payload
                .as_deref()
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .and_then(|v| {
                    v.get("display_content")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .filter(|s| !s.trim().is_empty());
            ("user", display.or(content).unwrap_or_default())
        } else if kind == "task_event" && event_kind.as_deref() == Some("output") {
            let Some(spoken) = event_data.as_deref().and_then(extract_output_text) else {
                return Err(unknown("找不到这条消息"));
            };
            ("bot", spoken)
        } else {
            return Err(unknown("找不到这条消息"));
        };
        let scrubbed = crate::upgrade::without_secrets(&raw_text);
        let preview: String = bot_config::plain(&scrubbed).chars().take(160).collect();
        c.execute(
            "INSERT OR REPLACE INTO message_bookmarks(bot_id, user, entry_id, thread_id, sender, preview)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
            params![bot, user, body.entry_id, thread, from, preview],
        )?;
        let created_at: String = c.query_row(
            "SELECT created_at FROM message_bookmarks WHERE bot_id=?1 AND user=?2 AND entry_id=?3",
            params![bot, user, body.entry_id],
            |r| r.get(0),
        )?;
        (thread, from, preview, created_at)
    };
    crate::sync_hub::bump_chat_for_thread(&a, &bot, &raw_thread);
    let shown_thread = display_thread_for_bot(&a, &headers, &bot, &main, raw_thread);
    Ok(Json(json!({
        "entry_id": body.entry_id,
        "thread": shown_thread,
        "from": from,
        "preview": preview,
        "created_at": created_at,
    })))
}

pub async fn remove(
    State(a): State<App>,
    Path((bot, entry_id)): Path<(String, i64)>,
    headers: axum::http::HeaderMap,
) -> ApiResult {
    let author = a.hooks.policy().author(&a, &headers).map(|(user, _)| user);
    let user = author.clone().unwrap_or_default();
    let admin = a.hooks.policy().admin(&headers);
    let main = effective_main(&a, &bot, &headers)?;
    let (deleted, thread) = {
        let c = a.db.lock().unwrap();
        let _ = super::bot(&a, &c, &bot)?;
        let existing_thread: Option<String> = c
            .query_row(
                "SELECT thread_id FROM message_bookmarks WHERE bot_id=?1 AND user=?2 AND entry_id=?3",
                params![bot, user, entry_id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(ref thread) = existing_thread {
            if !a
                .hooks
                .policy()
                .central_can_see_thread(&a, &headers, thread)
            {
                return Err(unknown("找不到这条消息"));
            }
            if a.hooks.policy().shared(&a) && a.hooks.policy().central_archived_main(thread, &main)
            {
                return Err(conflict("这段主对话已经归档"));
            }
            a.hooks
                .policy()
                .central_watch_only(&a, (author.as_deref(), admin), &bot, thread)?;
        }
        let changed = c.execute(
            "DELETE FROM message_bookmarks WHERE bot_id=?1 AND user=?2 AND entry_id=?3",
            params![bot, user, entry_id],
        )?;
        (changed > 0, existing_thread)
    };
    if deleted {
        crate::sync_hub::bump_chat_for_thread(&a, &bot, thread.as_deref().unwrap_or_default());
    }
    Ok(Json(json!({ "deleted": deleted })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn recent_cards_span_open_threads_without_exposing_payloads_or_duplicate_results() {
        let (a, _dir) = crate::tests::with_bot();
        let card = |title: &str| {
            format!(
                "~~~genmubot-card\n{}\n~~~",
                json!({"t":"card","p":{"title":title},"c":[{"t":"input","p":{"key":"note","value":"private field value"}}]})
            )
        };
        let (first, other) = {
            let c = a.db.lock().unwrap();
            for task in ["alpha", "beta", "closed"] {
                c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES(?1,'b','prompt','completed',?1)", [task]).unwrap();
                c.execute("INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason)
                           VALUES(?1,'b',?1,?1,'{}','new','')", [task]).unwrap();
            }
            threads::place(&c, "b", "project", "beta").unwrap();
            threads::place(&c, "b", "old", "closed").unwrap();
            c.execute("INSERT INTO closed_bot_threads VALUES('old')", [])
                .unwrap();
            let output = |task: &str, v: Value| {
                c.execute(
                    "INSERT INTO events(task_id,kind,data) VALUES(?1,'output',?2)",
                    params![task, v.to_string()],
                )
                .unwrap();
                super::super::append_event(&c, c.last_insert_rowid(), false)
                    .unwrap()
                    .unwrap()
            };
            let first = output(
                "alpha",
                json!({"type":"item.completed","item":{"type":"agent_message","text":card("Initial")}}),
            );
            let pair = format!(
                "{}\n~~~genmubot-card\ninvalid\n~~~\n{}",
                card("First"),
                card("Last")
            );
            let snapshot = |text: &str| json!({"type":"assistant","message":{"id":"m","content":[{"type":"text","text":text}]}});
            output("beta", snapshot(&card("Superseded")));
            let other = output("beta", snapshot(&pair));
            output(
                "beta",
                json!({"type":"result","subtype":"success","result":pair}),
            );
            output("closed", snapshot(&card("Closed")));
            output(
                "alpha",
                json!({"type":"assistant","message":{"content":[{"type":"tool_use","text":card("Tool")}]}}),
            );
            output(
                "alpha",
                json!({"type":"result","is_error":true,"result":card("Error")}),
            );
            (first, other)
        };
        let Json(page) = recent_cards(
            State(a.clone()),
            Path("b".into()),
            axum::http::HeaderMap::new(),
        )
        .await
        .unwrap();
        let cards = page["cards"].as_array().unwrap();
        assert_eq!(cards.len(), 3, "{page}");
        assert_eq!(cards[0]["entry_id"], other);
        assert_eq!(cards[0]["ordinal"], 2);
        assert_eq!(cards[0]["title"], "Last");
        assert_eq!(cards[0]["thread"], "project");
        assert_eq!(cards[1]["ordinal"], 0);
        assert_eq!(cards[2]["entry_id"], first);
        assert_eq!(cards[2]["thread"], "");
        assert!(!page.to_string().contains("private field value"));

        // A single long reply can fill the list. Keep the last five, in reverse
        // order, and keep their original ordinal for the jump back into chat.
        {
            let c = a.db.lock().unwrap();
            let many = (0..8)
                .map(|i| card(&format!("Card {i}")))
                .collect::<Vec<_>>()
                .join("\n");
            let result =
                json!({"type":"item.completed","item":{"type":"agent_message","text":many}});
            c.execute(
                "INSERT INTO events(task_id,kind,data) VALUES('beta','output',?1)",
                [result.to_string()],
            )
            .unwrap();
            super::super::append_event(&c, c.last_insert_rowid(), false).unwrap();
        }
        let Json(page) = recent_cards(State(a), Path("b".into()), axum::http::HeaderMap::new())
            .await
            .unwrap();
        let cards = page["cards"].as_array().unwrap();
        assert_eq!(cards.len(), 5);
        assert_eq!(cards[0]["title"], "Card 7");
        assert_eq!(cards[4]["ordinal"], 3);
    }

    #[tokio::test]
    async fn recent_cards_follow_visible_snapshots_in_each_model_phase() {
        let (a, _dir) = crate::tests::with_bot();
        let card = |title: &str| format!("~~~genmubot-card\n{}\n~~~", json!([title]));
        let (first, second, fallback) = {
            let c = a.db.lock().unwrap();
            c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','prompt','completed','t')", []).unwrap();
            c.execute("INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason)
                       VALUES('t','b','t','t','{}','new','')", []).unwrap();
            let emit = |kind: &str, data: Value| {
                c.execute(
                    "INSERT INTO events(task_id,kind,data) VALUES('t',?1,?2)",
                    params![kind, data.to_string()],
                )
                .unwrap();
                super::super::append_event(&c, c.last_insert_rowid(), false)
                    .unwrap()
                    .unwrap()
            };
            let run = |model: &str| emit("running", json!({"provider":"codex","model":model}));
            let snapshot = |text: &str| {
                emit(
                    "output",
                    json!({"type":"assistant","message":{"id":"shared","content":[{"type":"text","text":text}]}}),
                )
            };
            let result = |title: &str| {
                emit(
                    "output",
                    json!({"type":"result","subtype":"success","result":card(title)}),
                )
            };
            run("a");
            snapshot(&card("Withdrawn"));
            run("a");
            snapshot("Plain text replaces the card");
            result("Hidden by plain text");
            run("b");
            let first = snapshot(&card("First"));
            run("c");
            let second = snapshot(&card("Second"));
            emit("fallback", json!({"from":"codex","to":"claude"}));
            (first, second, result("Fallback"))
        };
        let Json(page) = recent_cards(State(a), Path("b".into()), axum::http::HeaderMap::new())
            .await
            .unwrap();
        let cards = page["cards"].as_array().unwrap();
        assert_eq!(cards.len(), 3, "{page}");
        assert_eq!(cards[0]["entry_id"], fallback);
        assert_eq!(cards[1]["entry_id"], second);
        assert_eq!(cards[2]["entry_id"], first);
    }

    #[tokio::test]
    async fn bookmarks_crud_orphan_filter_and_cleanup_on_forget_and_close() {
        let (a, _dir) = crate::tests::with_bot();
        let (user_entry_id, bot_entry_id, orphan_entry_id) = {
            let c = a.db.lock().unwrap();
            c.execute(
                "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key) VALUES
                 ('t-main','b','raw prompt','completed','bm-k1'),
                 ('t-tab','b','tab prompt','completed','bm-k2'),
                 ('t-orphan','b','orphan prompt','completed','bm-k3')",
                [],
            )
            .unwrap();
            threads::place(&c, "b", "tab-1", "t-tab").unwrap();
            c.execute(
                "INSERT INTO bot_messages(id, bot_id, request_id, task_id, payload, continuation, continuation_reason)
                 VALUES('m1','b','r1','t-main',?1,'new',''),
                       ('m2','b','r2','t-tab','{}','new',''),
                       ('m3','b','r3','t-orphan','{}','new','')",
                [json!({ "display_content": "**重要**的[文档](https://example.com)" }).to_string()],
            )
            .unwrap();
            let long_reply = format!("## 标题\n`code` {}", "很长的回复内容".repeat(40));
            let ev_id: i64 = {
                c.execute(
                    "INSERT INTO events(task_id, kind, data) VALUES('t-tab', 'output', ?1)",
                    [json!({
                        "type": "assistant",
                        "message": { "content": [{ "type": "text", "text": long_reply }] }
                    })
                    .to_string()],
                )
                .unwrap();
                c.last_insert_rowid()
            };
            c.execute(
                "INSERT INTO bot_chat_entries(bot_id, task_id, source_key, kind, content, created_at)
                 VALUES('b','t-main','prompt:t-main','user_message','raw prompt','2026-05-01T10:00:00.000Z')",
                [],
            )
            .unwrap();
            let u_id = c.last_insert_rowid();
            c.execute(
                "INSERT INTO bot_chat_entries(bot_id, task_id, source_key, kind, event_id, created_at)
                 VALUES('b','t-tab','event:tab','task_event',?1,'2026-05-01T10:01:00.000Z')",
                [ev_id],
            )
            .unwrap();
            let b_id = c.last_insert_rowid();
            c.execute(
                "INSERT INTO bot_chat_entries(bot_id, task_id, source_key, kind, content, created_at)
                 VALUES('b','t-orphan','prompt:t-orphan','user_message','will vanish','2026-05-01T10:02:00.000Z')",
                [],
            )
            .unwrap();
            let o_id = c.last_insert_rowid();
            (u_id, b_id, o_id)
        };

        // Missing entry returns 404
        let err = add(
            State(a.clone()),
            Path("b".into()),
            axum::http::HeaderMap::new(),
            Json(BookmarkRequest { entry_id: 999_999 }),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, StatusCode::NOT_FOUND);
        assert_eq!(err.1, "找不到这条消息");

        // Bookmark user entry in main thread
        let Json(bm1) = add(
            State(a.clone()),
            Path("b".into()),
            axum::http::HeaderMap::new(),
            Json(BookmarkRequest {
                entry_id: user_entry_id,
            }),
        )
        .await
        .unwrap();
        assert_eq!(bm1["entry_id"], user_entry_id);
        assert_eq!(bm1["thread"], "");
        assert_eq!(bm1["from"], "user");
        assert_eq!(bm1["preview"], "重要的文档");
        assert!(bm1["created_at"].as_str().is_some_and(|s| !s.is_empty()));

        // Bookmark bot entry in tab-1 (preview stripped of markdown & capped at 160 chars)
        let Json(bm2) = add(
            State(a.clone()),
            Path("b".into()),
            axum::http::HeaderMap::new(),
            Json(BookmarkRequest {
                entry_id: bot_entry_id,
            }),
        )
        .await
        .unwrap();
        assert_eq!(bm2["entry_id"], bot_entry_id);
        assert_eq!(bm2["thread"], "tab-1");
        assert_eq!(bm2["from"], "bot");
        let preview = bm2["preview"].as_str().unwrap();
        assert!(preview.chars().count() <= 160);
        assert!(!preview.contains('`'));
        assert!(preview.contains("标题"));

        // Bookmark orphan entry, then delete its bot_chat_entries row directly
        let _ = add(
            State(a.clone()),
            Path("b".into()),
            axum::http::HeaderMap::new(),
            Json(BookmarkRequest {
                entry_id: orphan_entry_id,
            }),
        )
        .await
        .unwrap();
        a.db()
            .execute(
                "DELETE FROM bot_chat_entries WHERE id=?1",
                [orphan_entry_id],
            )
            .unwrap();

        // List excludes orphan and returns newest first
        let Json(listed) = list(
            State(a.clone()),
            Path("b".into()),
            axum::http::HeaderMap::new(),
        )
        .await
        .unwrap();
        let items = listed["bookmarks"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|b| b["entry_id"] != orphan_entry_id));

        // Delete works and second delete returns deleted: false
        let Json(del1) = remove(
            State(a.clone()),
            Path(("b".into(), user_entry_id)),
            axum::http::HeaderMap::new(),
        )
        .await
        .unwrap();
        assert_eq!(del1["deleted"], true);
        let Json(del2) = remove(
            State(a.clone()),
            Path(("b".into(), user_entry_id)),
            axum::http::HeaderMap::new(),
        )
        .await
        .unwrap();
        assert_eq!(del2["deleted"], false);

        // Re-add user bookmark and verify forget() cleans it up
        let _ = add(
            State(a.clone()),
            Path("b".into()),
            axum::http::HeaderMap::new(),
            Json(BookmarkRequest {
                entry_id: user_entry_id,
            }),
        )
        .await
        .unwrap();
        let _ = super::super::forget(
            State(a.clone()),
            Path(("b".into(), "t-main".into())),
            axum::http::HeaderMap::new(),
        )
        .await
        .unwrap();
        let count_main: i64 = a
            .db()
            .query_row(
                "SELECT COUNT(*) FROM message_bookmarks WHERE bot_id='b' AND entry_id=?1",
                [user_entry_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count_main, 0);

        // Verify closing tab-1 cleans up its bookmark
        let _ = threads::close(
            State(a.clone()),
            Path(("b".into(), "tab-1".into())),
            axum::http::HeaderMap::new(),
        )
        .await
        .unwrap();
        let count_tab: i64 = a
            .db()
            .query_row(
                "SELECT COUNT(*) FROM message_bookmarks WHERE bot_id='b' AND entry_id=?1",
                [bot_entry_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count_tab, 0);
    }

    #[tokio::test]
    async fn bookmarks_add_blocks_hidden_internal_events_and_scrubs_secrets() {
        let (a, _dir) = crate::tests::with_bot();
        let secret = concat!("sk-ant-", "api03-1234567890abcdef1234567890abcdef");
        let (hidden_id, notice_id, stream_id, tool_id, non_output_id, secret_bot_id) = {
            let c = a.db.lock().unwrap();
            c.execute(
                "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key) VALUES
                 ('t-hid','b','vault secret','completed','bm-h1'),
                 ('t-not','b','','completed','bm-h2'),
                 ('t-ev','b','run','completed','bm-h3')",
                [],
            )
            .unwrap();
            c.execute(
                "INSERT INTO bot_messages(id, bot_id, request_id, task_id, payload, continuation, continuation_reason, origin)
                 VALUES('mh1','b','rh1','t-hid',?1,'new','','user'),
                       ('mh2','b','rh2','t-not','{}','new','','notice'),
                       ('mh3','b','rh3','t-ev','{}','new','','user')",
                [json!({ "hidden": true }).to_string()],
            )
            .unwrap();
            c.execute(
                "INSERT INTO bot_chat_entries(bot_id, task_id, source_key, kind, content, created_at)
                 VALUES('b','t-hid','prompt:t-hid','user_message','vault secret payload','2026-05-01T10:00:00.000Z')",
                [],
            )
            .unwrap();
            let hidden_id = c.last_insert_rowid();
            c.execute(
                "INSERT INTO bot_chat_entries(bot_id, task_id, source_key, kind, content, created_at)
                 VALUES('b','t-not','prompt:t-not','user_message','','2026-05-01T10:01:00.000Z')",
                [],
            )
            .unwrap();
            let notice_id = c.last_insert_rowid();

            let insert_ev = |c: &Connection, kind: &str, data: Value, key: &str| -> i64 {
                c.execute(
                    "INSERT INTO events(task_id, kind, data) VALUES('t-ev', ?1, ?2)",
                    params![kind, data.to_string()],
                )
                .unwrap();
                let ev_id = c.last_insert_rowid();
                c.execute(
                    "INSERT INTO bot_chat_entries(bot_id, task_id, source_key, kind, event_id, created_at)
                     VALUES('b','t-ev',?1,'task_event',?2,'2026-05-01T10:02:00.000Z')",
                    params![key, ev_id],
                )
                .unwrap();
                c.last_insert_rowid()
            };
            let stream_id = insert_ev(
                &c,
                "output",
                json!({ "type": "stream_event", "delta": { "text": "delta" } }),
                "ev:stream",
            );
            let tool_id = insert_ev(
                &c,
                "output",
                json!({ "type": "assistant", "message": { "content": [{ "type": "tool_use", "name": "bash", "input": { "command": "cat /etc/shadow" } }] } }),
                "ev:tool",
            );
            let non_output_id = insert_ev(
                &c,
                "connector_action",
                json!({ "action_id": "act-1", "connector": "github" }),
                "ev:action",
            );
            let secret_bot_id = insert_ev(
                &c,
                "output",
                json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": format!("已保存 {secret} 请妥善保管") }] } }),
                "ev:secret",
            );
            (
                hidden_id,
                notice_id,
                stream_id,
                tool_id,
                non_output_id,
                secret_bot_id,
            )
        };

        for blocked_id in [hidden_id, notice_id, stream_id, tool_id, non_output_id] {
            let err = add(
                State(a.clone()),
                Path("b".into()),
                axum::http::HeaderMap::new(),
                Json(BookmarkRequest {
                    entry_id: blocked_id,
                }),
            )
            .await
            .unwrap_err();
            assert_eq!(
                err.0,
                StatusCode::NOT_FOUND,
                "entry {blocked_id} must be rejected"
            );
        }

        let Json(bm) = add(
            State(a.clone()),
            Path("b".into()),
            axum::http::HeaderMap::new(),
            Json(BookmarkRequest {
                entry_id: secret_bot_id,
            }),
        )
        .await
        .unwrap();
        let preview = bm["preview"].as_str().unwrap();
        assert!(
            !preview.contains(secret),
            "preview must scrub secrets: {preview}"
        );
        assert!(preview.contains("[密钥 "));
    }

    #[tokio::test]
    async fn recent_cards_excludes_hidden_tasks() {
        let (a, _dir) = crate::tests::with_bot();
        {
            let c = a.db.lock().unwrap();
            for (task, payload, title) in [
                ("t-vis", json!({}), "Visible card"),
                ("t-hid", json!({"hidden": true}), "Hidden internal card"),
            ] {
                c.execute(
                    "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES(?1,'b','p','completed',?1)",
                    [task],
                )
                .unwrap();
                c.execute(
                    "INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason,origin)
                     VALUES(?1,'b',?1,?1,?2,'new','','user')",
                    params![task, payload.to_string()],
                )
                .unwrap();
                let card = format!(
                    "```genmubot-card\n{}\n```",
                    json!({"t":"card","p":{"title":title},"c":["ok"]})
                );
                let ev =
                    json!({"type":"item.completed","item":{"type":"agent_message","text":card}});
                c.execute(
                    "INSERT INTO events(task_id,kind,data) VALUES(?1,'output',?2)",
                    params![task, ev.to_string()],
                )
                .unwrap();
                super::super::append_event(&c, c.last_insert_rowid(), false).unwrap();
            }
        }
        let Json(page) = recent_cards(State(a), Path("b".into()), axum::http::HeaderMap::new())
            .await
            .unwrap();
        let titles: Vec<&str> = page["cards"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["title"].as_str().unwrap())
            .collect();
        assert_eq!(titles, ["Visible card"]);
    }
}
