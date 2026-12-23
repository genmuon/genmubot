//! The recent words a Bot said while working, for the Bot list.
use super::*;
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
};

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
                let limit = preview_slice_limit(text);
                let text = &text[..text.floor_char_boundary(limit)];
                Some(&self.block.insert((index, text.into())).1)
            }
            "content_block_delta" if event["delta"]["type"] == "text_delta" => {
                let (index, text) = self.block.as_mut()?;
                if event["index"] != *index {
                    return None;
                }
                let delta = event["delta"]["text"].as_str()?;
                let limit = if preview_slice_limit(text) > TEXT_BYTES
                    || preview_slice_limit(delta) > TEXT_BYTES
                {
                    genmubot_widget::reply::MAX_BYTES
                } else {
                    TEXT_BYTES
                };
                let end = delta.floor_char_boundary(limit.saturating_sub(text.len()));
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

/// One snapshot per list request. Never hold the writer's mutex while reading SQLite.
#[derive(Default)]
pub(super) struct ListPreviews {
    pub working: HashMap<String, String>,
    by_event: HashMap<i64, String>,
    event_ids: Option<String>,
}

macro_rules! preview_select_cols {
    () => {
        "CASE WHEN ce.kind='user_message' THEN
           COALESCE(NULLIF(TRIM(COALESCE(json_extract(m.payload,'$.display_content'),ce.content)), ''),
              (SELECT a.filename FROM task_attachments ta JOIN attachments a ON a.id=ta.attachment_id
               WHERE ta.task_id=ce.task_id ORDER BY ta.position LIMIT 1))
         WHEN e.kind='bot_file' THEN json_extract(e.data,'$.file.filename') END,
         CASE WHEN e.kind='output' THEN e.data END,
         ce.event_id"
    };
}

macro_rules! preview_entry_joins {
    ($ce:literal, $m:literal, $e:literal, $x:literal) => {
        concat!(
            "FROM bot_chat_entries ",
            $ce,
            "
             LEFT JOIN bot_messages ",
            $m,
            " ON ",
            $m,
            ".task_id=",
            $ce,
            ".task_id
             LEFT JOIN events ",
            $e,
            " ON ",
            $e,
            ".id=",
            $ce,
            ".event_id
             LEFT JOIN thread_tasks ",
            $x,
            " ON ",
            $x,
            ".task_id=",
            $ce,
            ".task_id"
        )
    };
}

macro_rules! preview_visible_where {
    ($ce:literal, $m:literal, $e:literal, $x:literal, $event_ids_param:literal) => {
        concat!(
            "json_extract(",
            $m,
            ".payload,'$.hidden') IS NULL
             AND COALESCE(",
            $x,
            ".thread_id,'') NOT LIKE 'bg:%'
             AND NOT EXISTS(SELECT 1 FROM closed_bot_threads WHERE thread_id=",
            $x,
            ".thread_id)
             AND ((",
            $ce,
            ".kind='user_message' AND COALESCE(",
            $m,
            ".origin,'user') IN ('user','notice','room'))
                  OR ",
            $e,
            ".kind='bot_file'
                  OR (",
            $e,
            ".kind='output' AND (json_extract(",
            $e,
            ".data,'$.type') IN ('assistant','result')
                      OR (",
            $event_ids_param,
            " IS NOT NULL AND ",
            $ce,
            ".event_id IN (SELECT value FROM json_each(",
            $event_ids_param,
            "))
                          AND json_extract(",
            $e,
            ".data,'$.type')='stream_event' AND EXISTS(
                          SELECT 1 FROM tasks WHERE id=",
            $ce,
            ".task_id AND status='running'))
                      OR (json_extract(",
            $e,
            ".data,'$.type') IN ('item.started','item.updated','item.completed')
                          AND json_extract(",
            $e,
            ".data,'$.item.type')='agent_message'))))"
        )
    };
}

impl ListPreviews {
    fn resolve_row(
        &self,
        content: Option<String>,
        output_data: Option<String>,
        event_id: Option<i64>,
    ) -> Option<String> {
        if let Some(content) = content {
            if let Some(text) = preview_text_line(&content) {
                return Some(text);
            }
        }
        let output = output_data
            .and_then(|data| serde_json::from_str::<Value>(&data).ok())
            .filter(|output| output["truncated"] != true && !output_failed(output))?;
        if output["type"] == "stream_event" {
            let event = event_id?;
            return self.by_event.get(&event).cloned();
        }
        message_line(&output)
    }

    fn first_visible_row(&self, mut rows: rusqlite::Rows<'_>) -> rusqlite::Result<String> {
        while let Some(row) = rows.next()? {
            if let Some(text) = self.resolve_row(row.get(0)?, row.get(1)?, row.get(2)?) {
                return Ok(text);
            }
        }
        Ok(String::new())
    }

    /// Batched preview resolution for all active bots in one index-seeking query, falling back
    /// per-bot only when a bot's newest candidate row yields no visible preview text.
    pub(super) fn latest_messages_all(
        &self,
        c: &Connection,
    ) -> rusqlite::Result<HashMap<String, String>> {
        let mut query = c.prepare_cached(concat!(
            "SELECT b.id, ",
            preview_select_cols!(),
            ", ce.id
             FROM bots b
             LEFT JOIN bot_metadata bm ON bm.bot_id=b.id
             LEFT JOIN bot_chat_entries ce ON ce.id = (
                 SELECT ce2.id ",
            preview_entry_joins!("ce2", "m2", "e2", "x2"),
            " WHERE ce2.bot_id=b.id AND ",
            preview_visible_where!("ce2", "m2", "e2", "x2", "?1"),
            " ORDER BY ce2.id DESC LIMIT 1
             )
             LEFT JOIN bot_messages m ON m.task_id=ce.task_id
             LEFT JOIN events e ON e.id=ce.event_id
             WHERE bm.deleted_at IS NULL",
        ))?;
        let mut results = HashMap::new();
        let mut fallback_bots = Vec::new();
        let mut rows = query.query(params![self.event_ids])?;
        while let Some(row) = rows.next()? {
            let bot_id: String = row.get(0)?;
            let entry_id: Option<i64> = row.get(4)?;
            let Some(entry_id) = entry_id else {
                results.insert(bot_id, String::new());
                continue;
            };
            let content: Option<String> = row.get(1)?;
            let output_data: Option<String> = row.get(2)?;
            let event_id: Option<i64> = row.get(3)?;
            if let Some(text) = self.resolve_row(content, output_data, event_id) {
                results.insert(bot_id, text);
            } else {
                fallback_bots.push((bot_id, entry_id));
            }
        }
        drop(rows);
        for (bot_id, before_id) in fallback_bots {
            let text = self.latest_message_before(c, &bot_id, before_id)?;
            results.insert(bot_id, text);
        }
        Ok(results)
    }

    fn latest_message_before(
        &self,
        c: &Connection,
        bot: &str,
        before_id: i64,
    ) -> rusqlite::Result<String> {
        let mut query = c.prepare_cached(concat!(
            "SELECT ",
            preview_select_cols!(),
            " ",
            preview_entry_joins!("ce", "m", "e", "x"),
            " WHERE ce.bot_id=?1 AND ce.id<?2 AND ",
            preview_visible_where!("ce", "m", "e", "x", "?3"),
            " ORDER BY ce.id DESC",
        ))?;
        let res = self.first_visible_row(query.query(params![bot, before_id, self.event_ids])?);
        res
    }

    /// Seek from the newest entry for this bot and stop on the first visible message.
    /// Ranking every entry first makes each live update proportional to the entire history.
    pub(super) fn latest_message(
        &self,
        c: &Connection,
        bot: &str,
        tabs: Option<&[&str]>,
        admin: Option<&str>,
    ) -> rusqlite::Result<String> {
        if tabs == Some(&[]) && admin.is_none() {
            return Ok(String::new());
        }
        let mut query = c.prepare_cached(concat!(
            "SELECT ",
            preview_select_cols!(),
            " ",
            preview_entry_joins!("ce", "m", "e", "x"),
            " WHERE ce.bot_id=?1
               AND (?2 IS NULL OR COALESCE(x.thread_id,'') IN (SELECT value FROM json_each(?2))
                    OR (?3 IS NOT NULL AND x.thread_id IN (
                        SELECT s.tab FROM (
                            SELECT starts.thread_id AS tab, MIN(first.rowid) AS first_id
                            FROM bot_messages first JOIN thread_tasks starts ON starts.task_id=first.task_id
                            WHERE first.bot_id=?1 AND first.author IS NOT NULL AND starts.thread_id NOT LIKE 'u-%'
                            GROUP BY starts.thread_id
                        ) s JOIN bot_messages author ON author.rowid=s.first_id WHERE author.author=?3)))
               AND ",
            preview_visible_where!("ce", "m", "e", "x", "?4"),
            " ORDER BY ce.id DESC",
        ))?;
        let res = self.first_visible_row(query.query(params![
            bot,
            tabs.map(|tabs| json!(tabs).to_string()),
            admin,
            self.event_ids
        ])?);
        res
    }
}

fn preview_slice_limit(text: &str) -> usize {
    if text.contains("genmubot-") || text.contains("](tone:") {
        genmubot_widget::reply::MAX_BYTES
    } else {
        TEXT_BYTES
    }
}

fn one_line(text: &str) -> Option<String> {
    let limit = preview_slice_limit(text);
    let text = text[..text.floor_char_boundary(limit)].trim();
    if routines::SILENT.starts_with(text) {
        return None;
    }
    let text = bot_config::plain_reply(text);
    let line: String = text.trim().chars().take(160).collect();
    (!line.is_empty()).then_some(line)
}

#[derive(Default)]
pub struct LivePreviews {
    entries: Mutex<HashMap<String, Option<PreviewUpdate>>>,
    rev: AtomicU64,
}

#[derive(Clone)]
struct PreviewUpdate {
    event: i64,
    line: String,
}

impl LivePreviews {
    pub fn revision(&self) -> u64 {
        self.rev.load(Ordering::SeqCst)
    }

    pub fn register(&self, task: &str) {
        self.entries.lock().unwrap().insert(task.into(), None);
        self.rev.fetch_add(1, Ordering::SeqCst);
    }

    pub fn finish(&self, task: &str) {
        if self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(task)
            .is_some()
        {
            self.rev.fetch_add(1, Ordering::SeqCst);
        }
    }

    pub fn publish(&self, task: &str, event: i64, line: &str) {
        // A late writer after its worker died must not put a finished registration back.
        if let Some(slot) = self.entries.lock().unwrap().get_mut(task) {
            *slot = Some(PreviewUpdate {
                event,
                line: line.into(),
            });
            self.rev.fetch_add(1, Ordering::SeqCst);
        }
    }

    pub(super) fn snapshot(
        &self,
        a: &crate::App,
        c: &Connection,
    ) -> rusqlite::Result<ListPreviews> {
        let previews: Vec<_> = self
            .entries
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(task, slot)| Some((task.clone(), slot.as_ref()?.clone())))
            .collect();
        if previews.is_empty() {
            return Ok(ListPreviews::default());
        }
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
        for (task, update) in &previews {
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
        let working = by_bot
            .into_iter()
            .map(|(bot, update)| (bot, update.line.clone()))
            .collect();
        let event_ids =
            Some(json!(previews.iter().map(|(_, u)| u.event).collect::<Vec<_>>()).to_string());
        let by_event = previews
            .into_iter()
            .map(|(_, u)| (u.event, u.line))
            .collect();
        Ok(ListPreviews {
            working,
            by_event,
            event_ids,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn preview_survives_more_than_50_tool_use_only_assistant_events() {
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

        let a = app(c);
        {
            let c = a.db();
            let previews = a.live_previews.snapshot(&a, &c).unwrap();
            assert_eq!(
                previews.latest_message(&c, "b1", None, None).unwrap(),
                "Earlier real reply"
            );
        }
        let Json(listed) = list(State(a)).await.unwrap();
        assert_eq!(
            listed["bots"][0]["last_message_preview"],
            "Earlier real reply"
        );
    }

    #[test]
    fn one_line_projects_large_untitled_cards_tone_spans_and_strips_cat_actions() {
        let mut rows = Vec::new();
        for i in 0..80 {
            rows.push(json!([
                format!("Metric {i:02}"),
                format!("Value {}", i * 100)
            ]));
        }
        let untitled_card = format!(
            "```genmubot-card\n{}\n```",
            json!([{"t": "pairs", "p": {"items": rows}}])
        );
        assert!(untitled_card.len() > TEXT_BYTES + 500);
        let projected = one_line(&untitled_card).expect("untitled >1 KiB card should project");
        assert!(projected.contains("Metric 00"), "{projected}");
        assert!(projected.contains("Value 0"), "{projected}");
        assert!(!projected.contains("genmubot-card"), "{projected}");
        assert!(!projected.contains("\"t\""), "{projected}");

        let long_intro = "前情分析说明。".repeat(80);
        let with_tone_past_1kb = format!("{long_intro}核心指标 [增长 42%](tone:success) 已确认。");
        assert!(with_tone_past_1kb.find("](tone:").unwrap() > TEXT_BYTES);
        let full_plain = bot_config::plain_reply(&with_tone_past_1kb);
        assert!(full_plain.contains("核心指标 增长 42% 已确认。"));
        assert!(!full_plain.contains("tone:success"));
        assert!(one_line("[增长 42%](tone:success)").unwrap().eq("增长 42%"));

        let cat_reply = format!(
            "{}\n```genmubot-cat-actions\n[{{\"kind\":\"open\",\"target\":\"models\",\"label\":\"打开模型\"}}]\n```",
            "喵，模型配置在设置里。"
        );
        assert_eq!(
            one_line(&cat_reply).as_deref(),
            Some("喵，模型配置在设置里。")
        );
    }
}
