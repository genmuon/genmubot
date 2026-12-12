//! The recent words a Bot said while working, for the Bot list.
use super::*;
use std::{collections::HashMap, sync::Mutex};

const TEXT_BYTES: usize = 1024;

#[derive(Default)]
pub struct AssistantPreview {
    line: String,
    block: Option<(i64, String)>,
}

impl AssistantPreview {
    pub fn line(&self) -> &str {
        &self.line
    }

    /// Observe only the assistant text events that can appear in the conversation.
    pub fn observe(&mut self, output: &Value) -> bool {
        if output["truncated"] == true || output_failed(output) {
            return false;
        }
        let line = match output["type"].as_str() {
            Some("stream_event") => self.stream(&output["event"]).and_then(one_line),
            _ => message_line(output),
        };
        if let Some(line) = line {
            self.line = line;
            return true;
        }
        false
    }

    fn stream(&mut self, event: &Value) -> Option<&str> {
        if output_failed(event) {
            return None;
        }
        match event["type"].as_str()? {
            "message_start" | "message_stop" | "content_block_stop" => {
                self.block = None;
                None
            }
            "content_block_start" => {
                self.block = None;
                let text = &event["content_block"];
                if text["type"] != "text" {
                    return None;
                }
                let index = event["index"].as_i64()?;
                let text = text["text"].as_str().unwrap_or_default();
                let text = &text[..text.floor_char_boundary(TEXT_BYTES)];
                Some(&self.block.insert((index, text.into())).1)
            }
            "content_block_delta" if event["delta"]["type"] == "text_delta" => {
                let (index, text) = self.block.as_mut()?;
                if event["index"] != *index {
                    return None;
                }
                let delta = event["delta"]["text"].as_str()?;
                let end = delta.floor_char_boundary(TEXT_BYTES - text.len());
                if end == 0 {
                    return None;
                }
                text.push_str(&delta[..end]);
                Some(text)
            }
            _ => None,
        }
    }
}

pub fn preview_output_line(output: &Value) -> Option<String> {
    if output["truncated"] == true || output_failed(output) {
        return None;
    }
    message_line(output)
}

pub fn preview_text_line(content: &str) -> Option<String> {
    let text: String = content
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(160)
        .collect();
    (!text.is_empty()).then_some(text)
}

fn message_line(output: &Value) -> Option<String> {
    match output["type"].as_str()? {
        "item.started" | "item.updated" | "item.completed"
            if output["item"]["type"] == "agent_message" =>
        {
            output["item"]["text"].as_str().and_then(one_line)
        }
        "assistant" => {
            let content = &output["message"]["content"];
            content.as_str().and_then(one_line).or_else(|| {
                content
                    .as_array()?
                    .iter()
                    .rev()
                    .filter(|block| block["type"] == "text")
                    .find_map(|block| one_line(block["text"].as_str()?))
            })
        }
        "result" if output["subtype"] == "success" || output["subtype"].is_null() => {
            output["result"].as_str().and_then(one_line)
        }
        _ => None,
    }
}

/// The newest chat message from the requested tab, or across all open tabs for a personal Bot.
/// For an admin, also include private tabs they started, identified by their first author.
pub(super) fn latest_message(
    c: &Connection,
    previews: &LivePreviews,
    bot: &str,
    tabs: Option<&[&str]>,
    admin: Option<&str>,
) -> rusqlite::Result<String> {
    let live_by_event: HashMap<i64, String> = {
        let live = previews.0.lock().unwrap();
        live.values()
            .filter_map(|slot| slot.as_ref().map(|u| (u.event, u.line.clone())))
            .collect()
    };
    let live_event_ids = (!live_by_event.is_empty())
        .then(|| json!(live_by_event.keys().copied().collect::<Vec<_>>()).to_string());
    let mut query = c.prepare_cached(
        "SELECT
           CASE WHEN ce.kind='user_message' THEN
             COALESCE(NULLIF(TRIM(COALESCE(json_extract(m.payload,'$.display_content'),ce.content)), ''),
                (SELECT a.filename FROM task_attachments ta JOIN attachments a ON a.id=ta.attachment_id
                 WHERE ta.task_id=ce.task_id ORDER BY ta.position LIMIT 1))
           WHEN e.kind='bot_file' THEN json_extract(e.data,'$.file.filename') END,
           CASE WHEN e.kind='output' THEN e.data END,
           ce.task_id, ce.event_id
         FROM bot_chat_entries ce
         LEFT JOIN bot_messages m ON m.task_id=ce.task_id
         LEFT JOIN events e ON e.id=ce.event_id
         LEFT JOIN thread_tasks x ON x.task_id=ce.task_id
         WHERE ce.bot_id=?1 AND json_extract(m.payload,'$.hidden') IS NULL
           AND COALESCE(x.thread_id,'') NOT LIKE 'bg:%'
           AND NOT EXISTS(SELECT 1 FROM closed_bot_threads WHERE thread_id=x.thread_id)
           AND (?2 IS NULL OR COALESCE(x.thread_id,'') IN (SELECT value FROM json_each(?2))
                OR (?3 IS NOT NULL AND x.thread_id NOT LIKE 'u-%' AND ?3=(
                    SELECT first.author FROM thread_tasks starts
                    JOIN bot_messages first ON first.task_id=starts.task_id
                    WHERE starts.thread_id=x.thread_id AND first.bot_id=ce.bot_id
                      AND first.author IS NOT NULL ORDER BY first.rowid LIMIT 1)))
           AND ((ce.kind='user_message' AND COALESCE(m.origin,'user') IN ('user','notice','room'))
                OR e.kind='bot_file'
                OR (e.kind='output' AND (json_extract(e.data,'$.type') IN ('assistant','result')
                    OR (?4 IS NOT NULL AND ce.event_id IN (SELECT value FROM json_each(?4))
                        AND json_extract(e.data,'$.type')='stream_event' AND EXISTS(
                        SELECT 1 FROM tasks WHERE id=ce.task_id AND status='running'))
                    OR (json_extract(e.data,'$.type') IN ('item.started','item.updated','item.completed')
                        AND json_extract(e.data,'$.item.type')='agent_message'))))
         ORDER BY ce.id DESC",
    )?;
    let mut rows = query.query(params![
        bot,
        tabs.map(|tabs| json!(tabs).to_string()),
        admin,
        live_event_ids
    ])?;
    while let Some(row) = rows.next()? {
        if let Some(content) = row.get::<_, Option<String>>(0)? {
            if let Some(text) = preview_text_line(&content) {
                return Ok(text);
            }
        }
        let output = row
            .get::<_, Option<String>>(1)?
            .and_then(|data| serde_json::from_str::<Value>(&data).ok())
            .filter(|output| output["truncated"] != true && !output_failed(output));
        if let Some(output) = output {
            if output["type"] == "stream_event" {
                let event: i64 = row.get(3)?;
                if let Some(line) = live_by_event.get(&event) {
                    return Ok(line.clone());
                }
            } else if let Some(line) = message_line(&output) {
                return Ok(line);
            }
        }
    }
    Ok(String::new())
}

/// Batched version of `latest_message(c, previews, bot, None, None)` across multiple personal bots
/// in one SQL query.
pub(super) fn latest_messages_personal(
    c: &Connection,
    previews: &LivePreviews,
    bots: &[&str],
) -> rusqlite::Result<HashMap<String, String>> {
    if bots.is_empty() {
        return Ok(HashMap::new());
    }
    let live_by_event: HashMap<i64, String> = {
        let live = previews.0.lock().unwrap();
        live.values()
            .filter_map(|slot| slot.as_ref().map(|u| (u.event, u.line.clone())))
            .collect()
    };
    let live_event_ids = (!live_by_event.is_empty())
        .then(|| json!(live_by_event.keys().copied().collect::<Vec<_>>()).to_string());
    let mut query = c.prepare_cached(
        "WITH ranked AS (
           SELECT
             ce.bot_id,
             CASE WHEN ce.kind='user_message' THEN
               COALESCE(NULLIF(TRIM(COALESCE(json_extract(m.payload,'$.display_content'),ce.content)), ''),
                  (SELECT a.filename FROM task_attachments ta JOIN attachments a ON a.id=ta.attachment_id
                   WHERE ta.task_id=ce.task_id ORDER BY ta.position LIMIT 1))
             WHEN e.kind='bot_file' THEN json_extract(e.data,'$.file.filename') END AS text_val,
             CASE WHEN e.kind='output' THEN e.data END AS output_val,
             ce.event_id,
             ROW_NUMBER() OVER (PARTITION BY ce.bot_id ORDER BY ce.id DESC) AS rn
           FROM bot_chat_entries ce
           LEFT JOIN bot_messages m ON m.task_id=ce.task_id
           LEFT JOIN events e ON e.id=ce.event_id
           LEFT JOIN thread_tasks x ON x.task_id=ce.task_id
           WHERE ce.bot_id IN (SELECT value FROM json_each(?1))
             AND json_extract(m.payload,'$.hidden') IS NULL
             AND COALESCE(x.thread_id,'') NOT LIKE 'bg:%'
             AND NOT EXISTS(SELECT 1 FROM closed_bot_threads WHERE thread_id=x.thread_id)
             AND ((ce.kind='user_message' AND COALESCE(m.origin,'user') IN ('user','notice','room'))
                  OR e.kind='bot_file'
                  OR (e.kind='output' AND (json_extract(e.data,'$.type') IN ('assistant','result')
                      OR (?2 IS NOT NULL AND ce.event_id IN (SELECT value FROM json_each(?2))
                          AND json_extract(e.data,'$.type')='stream_event' AND EXISTS(
                          SELECT 1 FROM tasks WHERE id=ce.task_id AND status='running'))
                      OR (json_extract(e.data,'$.type') IN ('item.started','item.updated','item.completed')
                          AND json_extract(e.data,'$.item.type')='agent_message'))))
         )
         SELECT bot_id, text_val, output_val, event_id, rn
         FROM ranked
         WHERE rn <= 50
         ORDER BY bot_id, rn",
    )?;
    let mut out = HashMap::with_capacity(bots.len());
    let mut needs_fallback: Vec<String> = Vec::new();
    {
        let mut rows = query.query(params![json!(bots).to_string(), live_event_ids])?;
        while let Some(row) = rows.next()? {
            let bot_id: String = row.get(0)?;
            if out.contains_key(&bot_id) {
                continue;
            }
            if let Some(content) = row.get::<_, Option<String>>(1)? {
                if let Some(text) = preview_text_line(&content) {
                    out.insert(bot_id, text);
                    continue;
                }
            }
            let output = row
                .get::<_, Option<String>>(2)?
                .and_then(|data| serde_json::from_str::<Value>(&data).ok())
                .filter(|output| output["truncated"] != true && !output_failed(output));
            if let Some(output) = output {
                if output["type"] == "stream_event" {
                    let event: i64 = row.get(3)?;
                    if let Some(line) = live_by_event.get(&event) {
                        out.insert(bot_id, line.clone());
                        continue;
                    }
                } else if let Some(line) = message_line(&output) {
                    out.insert(bot_id, line);
                    continue;
                }
            }
            let rn: i64 = row.get(4)?;
            if rn == 50 {
                needs_fallback.push(bot_id);
            }
        }
    }
    for bot_id in needs_fallback {
        if let std::collections::hash_map::Entry::Vacant(entry) = out.entry(bot_id) {
            let fallback = latest_message(c, previews, entry.key(), None, None)?;
            if !fallback.is_empty() {
                entry.insert(fallback);
            }
        }
    }
    Ok(out)
}

fn one_line(text: &str) -> Option<String> {
    let text = text[..text.floor_char_boundary(TEXT_BYTES)].trim();
    if routines::SILENT.starts_with(text) {
        return None;
    }
    let text = bot_config::plain(text);
    let line: String = text.trim().chars().take(160).collect();
    (!line.is_empty()).then_some(line)
}

#[derive(Default)]
pub struct LivePreviews(Mutex<HashMap<String, Option<PreviewUpdate>>>);

struct PreviewUpdate {
    event: i64,
    line: String,
}

impl LivePreviews {
    pub fn register(&self, task: &str) {
        self.0.lock().unwrap().insert(task.into(), None);
    }

    pub fn finish(&self, task: &str) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(task);
    }

    pub fn has_updates(&self) -> bool {
        self.0.lock().unwrap().values().any(Option::is_some)
    }

    pub fn publish(&self, task: &str, event: i64, line: &str) {
        // A late writer after its worker died must not put a finished registration back.
        if let Some(slot) = self.0.lock().unwrap().get_mut(task) {
            *slot = Some(PreviewUpdate {
                event,
                line: line.into(),
            });
        }
    }

    pub(super) fn by_bot(
        &self,
        a: &crate::App,
        c: &Connection,
    ) -> rusqlite::Result<HashMap<String, String>> {
        let previews = self.0.lock().unwrap();
        // Look up only live tasks with something to preview, by ID. Group output belongs
        // to the group row, and shared workbenches preview only their main conversation.
        let mut visible = c.prepare_cached(
            "SELECT COALESCE(r.room_id,t.bot_id) FROM tasks t
             LEFT JOIN room_runs r ON r.task_id=t.id
             JOIN bot_messages m ON m.task_id=t.id
             WHERE t.id=?1 AND t.status='running'
               AND json_extract(m.payload,'$.hidden') IS NULL
               AND NOT EXISTS(SELECT 1 FROM thread_tasks tt WHERE tt.task_id=t.id
                              AND tt.thread_id LIKE 'bg:%')
               AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id=t.id)
               AND (?2=0 OR NOT EXISTS(SELECT 1 FROM thread_tasks tt WHERE tt.task_id=t.id AND tt.thread_id<>''))",
        )?;
        let shared = a.hooks.policy().shared(a);
        let mut by_bot = HashMap::new();
        for (task, update) in &*previews {
            let Some(update) = update else { continue };
            let bot: Option<String> = visible
                .query_row(params![task, shared], |row| row.get(0))
                .optional()?;
            if let Some(bot) = bot {
                let newest = by_bot.entry(bot).or_insert(update);
                if update.event > newest.event {
                    *newest = update;
                }
            }
        }
        Ok(by_bot
            .into_iter()
            .map(|(bot, update)| (bot, update.line.clone()))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_survives_more_than_50_tool_use_only_assistant_events() {
        let c = Connection::open_in_memory().unwrap();
        crate::init_db(&c).unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b1','Bot','claude','/tmp')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t1','b1','hello','completed','k1')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason,origin) VALUES('m1','b1','r1','t1','{}','fresh','','user')",
            [],
        )
        .unwrap();
        let text_data = json!({
            "type": "assistant",
            "message": {"content": [{"type": "text", "text": "Earlier real reply"}]}
        })
        .to_string();
        c.execute(
            "INSERT INTO events(task_id,kind,data) VALUES('t1','output',?1)",
            params![text_data],
        )
        .unwrap();
        let text_event = c.last_insert_rowid();
        c.execute(
            "INSERT INTO bot_chat_entries(bot_id,task_id,source_key,kind,event_id,created_at) VALUES('b1','t1','ev:text','event',?1,'2026-01-01T00:00:00Z')",
            params![text_event],
        )
        .unwrap();

        let tool_only = json!({
            "type": "assistant",
            "message": {"content": [{"type": "tool_use", "id": "tu_1", "name": "bash", "input": {}}]}
        })
        .to_string();
        for i in 0..55 {
            c.execute(
                "INSERT INTO events(task_id,kind,data) VALUES('t1','output',?1)",
                params![tool_only],
            )
            .unwrap();
            let ev = c.last_insert_rowid();
            c.execute(
                "INSERT INTO bot_chat_entries(bot_id,task_id,source_key,kind,event_id,created_at) VALUES('b1','t1',?1,'event',?2,'2026-01-01T00:00:01Z')",
                params![format!("ev:tool:{i}"), ev],
            )
            .unwrap();
        }

        let previews = LivePreviews::default();
        assert_eq!(
            latest_message(&c, &previews, "b1", None, None).unwrap(),
            "Earlier real reply",
            "single-bot latest_message must scan past >50 tool_use-only assistant events"
        );
        let batched = latest_messages_personal(&c, &previews, &["b1"]).unwrap();
        assert_eq!(
            batched.get("b1").map(String::as_str),
            Some("Earlier real reply"),
            "batched latest_messages_personal must fall back past 50 tool_use-only assistant events"
        );
    }
}
