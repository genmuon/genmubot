//! Personal workbenches have a single reader across their signed-in devices. Only delivered
//! replies are pending. Forgetting a turn or removing a silent run removes its receipt too.
use super::*;

pub enum ReadRequest {
    Mark,
    Seen { tab: String, cursor: i64 },
}

impl ReadRequest {
    pub fn parse(body: &[u8]) -> Result<Self, ApiError> {
        #[derive(Deserialize)]
        #[serde(untagged, deny_unknown_fields)]
        enum Wire {
            Mark {
                unread: bool,
            },
            Seen {
                tab: String,
                cursor: i64,
                #[serde(rename = "needed")]
                _needed: Option<bool>,
            },
        }
        match serde_json::from_slice(body) {
            Ok(Wire::Mark { unread: true }) => Ok(Self::Mark),
            Ok(Wire::Seen { tab, cursor, .. }) if cursor >= 0 => Ok(Self::Seen { tab, cursor }),
            _ => Err(bad("已读游标无效")),
        }
    }
}

pub(super) fn init(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS personal_unread_entries(
            entry_id INTEGER PRIMARY KEY REFERENCES bot_chat_entries(id) ON DELETE CASCADE,
            bot_id TEXT NOT NULL, tab TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS personal_unread_bot ON personal_unread_entries(bot_id,entry_id);",
    )
}

/// The terminal event or a directly delivered notice, saved in the same transaction as that entry.
pub fn delivered(a: &App, c: &Connection, task: &str) -> rusqlite::Result<()> {
    if !a.hooks.policy().shared(a) {
        c.prepare_cached(
            "INSERT INTO personal_unread_entries(entry_id,bot_id,tab)
             SELECT ce.id,ce.bot_id,CASE WHEN COALESCE(tt.thread_id,'')='room:'||ce.bot_id THEN ''
               ELSE COALESCE(tt.thread_id,'') END FROM bot_chat_entries ce
             JOIN bot_messages m ON m.task_id=ce.task_id
             LEFT JOIN thread_tasks tt ON tt.task_id=ce.task_id
             WHERE ce.task_id=?1 AND ce.kind='task_event'
               AND json_extract(m.payload,'$.hidden') IS NULL
               AND COALESCE(tt.thread_id,'') NOT LIKE 'bg:%'
               AND (COALESCE(tt.thread_id,'') NOT LIKE 'room:%' OR tt.thread_id='room:'||ce.bot_id)
             ORDER BY ce.id DESC LIMIT 1",
        )?
        .execute([task])?;
    }
    Ok(())
}

pub fn latest(c: &Connection, bot: &str) -> rusqlite::Result<i64> {
    c.prepare_cached(
        "SELECT COALESCE(MAX(entry_id),0) FROM personal_unread_entries WHERE bot_id=?1",
    )?
    .query_row([bot], |r| r.get(0))
}

pub fn latest_all(c: &Connection) -> rusqlite::Result<std::collections::HashMap<String, i64>> {
    let mut stmt = c.prepare_cached(
        "SELECT bot_id, MAX(entry_id) FROM personal_unread_entries GROUP BY bot_id",
    )?;
    let mut out = std::collections::HashMap::new();
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        out.insert(r.get::<_, String>(0)?, r.get::<_, i64>(1)?);
    }
    Ok(out)
}

fn notice_from_row(
    c: &Connection,
    cursor: i64,
    task: &str,
    provider: &str,
    kind: &str,
    data: &str,
    tab: String,
) -> rusqlite::Result<Value> {
    let data: Value = serde_json::from_str(data).unwrap_or_default();
    let text = match kind {
        "output" => data
            .pointer("/item/text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        "failed" if data["routine_alert"] == true => {
            data["message"].as_str().unwrap_or("没有完成").to_owned()
        }
        "failed" => "没有完成".to_owned(),
        _ => super::last_reply(c, task, provider)?.unwrap_or_default(),
    };
    Ok(json!({
        "cursor":cursor,
        "preview":bot_config::plain(&text).chars().take(160).collect::<String>(),
        "failed":kind=="failed",
        "routine_alert":data["routine_alert"],
        "tab":tab,
    }))
}

/// Notification previews use the delivered turn. A newer prompt or another tab's activity can
/// already be the Bot's sidebar preview by the time the client next polls.
pub fn notice(c: &Connection, cursor: i64) -> rusqlite::Result<Value> {
    if cursor == 0 {
        return Ok(json!({"cursor":0,"preview":"","failed":false,"routine_alert":null,"tab":null}));
    }
    let (task, provider, kind, data, tab): (String, String, String, String, String) = c.prepare_cached(
        "SELECT ce.task_id, COALESCE(x.provider,b.provider), e.kind, e.data,
         CASE WHEN COALESCE(tt.thread_id,'')='room:'||ce.bot_id THEN '' ELSE COALESCE(tt.thread_id,'') END FROM bot_chat_entries ce
         JOIN events e ON e.id=ce.event_id JOIN bots b ON b.id=ce.bot_id
         LEFT JOIN task_context x ON x.task_id=ce.task_id LEFT JOIN thread_tasks tt ON tt.task_id=ce.task_id WHERE ce.id=?1",
    )?.query_row([cursor], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))?;
    notice_from_row(c, cursor, &task, &provider, &kind, &data, tab)
}

pub fn notices_batch(
    c: &Connection,
    cursors: &[i64],
) -> rusqlite::Result<std::collections::HashMap<i64, Value>> {
    if cursors.is_empty() {
        return Ok(std::collections::HashMap::new());
    }
    let mut stmt = c.prepare_cached(
        "SELECT ce.id, ce.task_id, COALESCE(x.provider,b.provider), e.kind, e.data,
         CASE WHEN COALESCE(tt.thread_id,'')='room:'||ce.bot_id THEN '' ELSE COALESCE(tt.thread_id,'') END FROM bot_chat_entries ce
         JOIN events e ON e.id=ce.event_id JOIN bots b ON b.id=ce.bot_id
         LEFT JOIN task_context x ON x.task_id=ce.task_id LEFT JOIN thread_tasks tt ON tt.task_id=ce.task_id
         WHERE ce.id IN (SELECT value FROM json_each(?1))",
    )?;
    let mut out = std::collections::HashMap::with_capacity(cursors.len());
    let mut rows = stmt.query([json!(cursors).to_string()])?;
    while let Some(r) = rows.next()? {
        let cursor: i64 = r.get(0)?;
        let task: String = r.get(1)?;
        let provider: String = r.get(2)?;
        let kind: String = r.get(3)?;
        let data: String = r.get(4)?;
        let tab: String = r.get(5)?;
        out.insert(
            cursor,
            notice_from_row(c, cursor, &task, &provider, &kind, &data, tab)?,
        );
    }
    Ok(out)
}

pub(super) fn needs_read(
    c: &Connection,
    bot: &str,
    tab: &str,
    cursor: i64,
) -> rusqlite::Result<bool> {
    c.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM personal_unread_entries WHERE bot_id=?1 AND tab=?2 AND entry_id<=?3)
             OR EXISTS(SELECT 1 FROM bot_metadata WHERE bot_id=?1 AND unread=1)",
    )?
    .query_row(params![bot, tab, cursor], |r| r.get(0))
}

pub async fn read(
    State(a): State<App>,
    Path(bot): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    if a.hooks.policy().shared(&a) {
        let parsed_tab = ReadRequest::parse(&body).ok().and_then(|req| match req {
            ReadRequest::Seen { tab, .. } => Some(tab),
            ReadRequest::Mark => None,
        });
        let reader = a.hooks.policy().author(&a, &headers).map(|(user, _)| user);
        let reply = a
            .hooks
            .policy()
            .central_read(&a, bot.clone(), headers, body)
            .await?;
        if let Some(tab) = parsed_tab.as_deref() {
            crate::sync_hub::bump_chat_for_thread(&a, &bot, tab);
        } else if let Some(user) = reader.as_deref() {
            a.sync.bump_private_chat(&bot, user);
        } else {
            a.sync.bump_chat(&bot);
        }
        a.sync.bump_bots();
        return Ok(reply);
    }
    let request = ReadRequest::parse(&body)?;
    let mut c = a.db();
    let tx = c.transaction()?;
    super::bot(&a, &tx, &bot)?;
    match request {
        ReadRequest::Mark => {
            tx.execute(
                "INSERT INTO bot_metadata(bot_id,unread) VALUES(?1,1)
                 ON CONFLICT(bot_id) DO UPDATE SET unread=1",
                [&bot],
            )?;
        }
        ReadRequest::Seen { tab, cursor } => {
            if !tab.is_empty() && threads::owned_open(&tx, &bot, &tab)? != Some(true) {
                return Err(unknown("找不到这段对话"));
            }
            let valid: bool = tx.query_row(
                &format!(
                    "SELECT CASE WHEN ?3=0 THEN NOT EXISTS(
                        SELECT 1 FROM bot_chat_entries ce WHERE ce.bot_id=?1 AND {thread}=?2
                    ) ELSE EXISTS(
                        SELECT 1 FROM bot_chat_entries ce WHERE ce.id=?3 AND ce.bot_id=?1 AND {thread}=?2
                    ) END",
                    thread = threads::entry_shown("ce.task_id", "ce.bot_id"),
                ),
                params![bot, tab, cursor],
                |r| r.get(0),
            )?;
            if !valid {
                return Err(unknown("找不到这个已读游标"));
            }
            tx.execute(
                "DELETE FROM personal_unread_entries WHERE bot_id=?1 AND tab=?2 AND entry_id<=?3",
                params![bot, tab, cursor],
            )?;
            // This bit only represents a manually marked Bot (including pre-upgrade Bot-level dots).
            tx.execute(
                "UPDATE bot_metadata SET unread=0 WHERE bot_id=?1 AND unread=1",
                [&bot],
            )?;
        }
    }
    tx.commit()?;
    a.sync.bump_chat(&bot);
    a.sync.bump_bots();
    Ok(Json(json!({"ok":true})))
}
