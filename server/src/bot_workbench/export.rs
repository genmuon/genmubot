//! Export a bot conversation thread to clean Markdown (download or save to Space).
use super::*;
use crate::attachments::workspace_files as workspace_fs;
use std::collections::HashSet;

const EXPORT_DIR: &str = "对话导出";
const MAX_EXPORT_ENTRIES: usize = 2000;
const MAX_EXPORT_BYTES: usize = 2 * 1024 * 1024;
const TRUNCATION_NOTE: &str = "\n---\n\n> 内容过长，后续记录已截断。\n";

fn single_line_heading(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Default, Deserialize)]
pub struct ExportQuery {
    #[serde(default)]
    pub thread: String,
}

#[derive(Default, Deserialize)]
pub struct ExportSpaceBody {
    #[serde(default)]
    pub thread: Option<String>,
}

fn sanitize_part(raw: &str, max_chars: usize) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| {
            if ch.is_control() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
            {
                ' '
            } else {
                ch
            }
        })
        .collect();
    let mut joined = cleaned.split_whitespace().collect::<Vec<_>>().join("-");
    while joined.contains("..") {
        joined = joined.replace("..", "");
    }
    let trimmed = joined.trim_matches(|ch| ch == '.' || ch == '-');
    let capped: String = trimmed.chars().take(max_chars).collect();
    capped.trim_matches(|ch| ch == '.' || ch == '-').to_owned()
}

fn build_filename(bot_name: &str, thread_title: &str, yyyymmdd: &str) -> String {
    let safe_bot = sanitize_part(bot_name, 30);
    let safe_bot = if safe_bot.is_empty() {
        "bot".to_owned()
    } else {
        safe_bot
    };
    let safe_title = sanitize_part(thread_title, 30);
    let mut stem = if safe_title.is_empty() {
        format!("{safe_bot}-{yyyymmdd}")
    } else {
        format!("{safe_bot}-{safe_title}-{yyyymmdd}")
    };
    if stem.chars().count() > 72 {
        stem = stem
            .chars()
            .take(72)
            .collect::<String>()
            .trim_matches(|ch| ch == '.' || ch == '-')
            .to_owned();
    }
    if stem.is_empty() {
        stem = format!("export-{yyyymmdd}");
    }
    format!("{stem}.md")
}

enum ExportTurn {
    User {
        ts: String,
        body: String,
    },
    BotSpoken {
        speaker: String,
        ts: String,
        body: String,
    },
    BotResultFallback {
        task_id: String,
        speaker: String,
        ts: String,
        body: String,
    },
}

pub fn render_thread_markdown(
    a: &App,
    c: &Connection,
    bot_id: &str,
    thread: &str,
) -> Result<(String, String), ApiError> {
    let bot_info = super::bot(a, c, bot_id)?;
    threads::validate(c, bot_id, thread)?;
    let raw_bot_name = bot_info["name"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Bot");
    let bot_name = single_line_heading(&crate::upgrade::without_secrets(raw_bot_name));
    let bot_name = if bot_name.is_empty() {
        "Bot".to_owned()
    } else {
        bot_name
    };
    let (raw_thread_title, _) = threads::effective_title(c, bot_id, thread)?;
    let thread_title = single_line_heading(&crate::upgrade::without_secrets(&raw_thread_title));
    let (exported_at, yyyymmdd): (String, String) = c.query_row(
        "SELECT strftime('%Y-%m-%d %H:%M UTC', 'now'), strftime('%Y%m%d', 'now')",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;

    let sql = format!(
        "SELECT ce.task_id,
                ce.kind,
                ce.content,
                COALESCE(strftime('%Y-%m-%d %H:%M', ce.created_at), replace(substr(ce.created_at, 1, 16), 'T', ' ')),
                e.kind,
                e.data,
                bm.payload,
                tb.name
         FROM bot_chat_entries ce
         LEFT JOIN events e ON e.id = ce.event_id
         LEFT JOIN bot_messages bm ON bm.task_id = ce.task_id
         LEFT JOIN tasks t ON t.id = ce.task_id
         LEFT JOIN bots tb ON tb.id = t.bot_id
         WHERE ce.bot_id = ?1
           AND {} = ?2
           AND (ce.kind <> 'user_message'
                OR ((COALESCE(bm.origin, 'user') <> 'notice' OR ce.content <> '')
                    AND (bm.payload IS NULL OR json_extract(bm.payload, '$.hidden') IS NULL)))
           AND (e.kind IS NOT 'output' OR json_extract(e.data, '$.type') IS NOT 'stream_event')
         ORDER BY ce.id ASC
         LIMIT ?3",
        threads::entry_shown("ce.task_id", "ce.bot_id")
    );
    let mut stmt = c.prepare(&sql)?;
    let rows = stmt.query_map(
        params![bot_id, thread, (MAX_EXPORT_ENTRIES + 1) as i64],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, Option<String>>(7)?,
            ))
        },
    )?;

    let mut turns = Vec::new();
    let mut tasks_with_spoken = HashSet::new();
    let mut truncated = false;
    for (scanned, row) in rows.enumerate() {
        if scanned >= MAX_EXPORT_ENTRIES {
            truncated = true;
            break;
        }
        let (task_id, kind, content, ts, event_kind, event_data, payload, speaker_name) = row?;
        if kind == "user_message" {
            let display = payload
                .as_deref()
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .and_then(|v| {
                    v.get("display_content")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .filter(|s| !s.trim().is_empty());
            let body = display.or(content).unwrap_or_default();
            let body = body.trim();
            if !body.is_empty() {
                turns.push(ExportTurn::User {
                    ts,
                    body: crate::upgrade::without_secrets(body),
                });
            }
        } else if event_kind.as_deref() == Some("output") {
            let Some(data) = event_data.as_deref() else {
                continue;
            };
            let speaker = speaker_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| single_line_heading(&crate::upgrade::without_secrets(s)))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| bot_name.clone());
            if let Some(text) = crate::search::spoken(data) {
                let text = text.trim();
                if !text.is_empty() {
                    tasks_with_spoken.insert(task_id);
                    turns.push(ExportTurn::BotSpoken {
                        speaker,
                        ts,
                        body: crate::upgrade::without_secrets(text),
                    });
                }
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            if v["type"] == "assistant" {
                if let Some(text) = v.pointer("/message/content").and_then(Value::as_str) {
                    let text = text.trim();
                    if !text.is_empty() {
                        tasks_with_spoken.insert(task_id);
                        turns.push(ExportTurn::BotSpoken {
                            speaker,
                            ts,
                            body: crate::upgrade::without_secrets(
                                &genmubot_widget::reply::readable(text),
                            ),
                        });
                    }
                }
            } else if v["type"] == "result" && !super::output_failed(&v) {
                if let Some(text) = crate::runner::final_reply("claude", &v) {
                    let text = text.trim();
                    if !text.is_empty() {
                        turns.push(ExportTurn::BotResultFallback {
                            task_id,
                            speaker,
                            ts,
                            body: crate::upgrade::without_secrets(
                                &genmubot_widget::reply::readable(text),
                            ),
                        });
                    }
                }
            }
        }
    }

    let mut md = String::new();
    if thread_title.is_empty() {
        md.push_str(&format!("# {bot_name}\n\n"));
    } else {
        md.push_str(&format!("# {bot_name} — {thread_title}\n\n"));
    }
    md.push_str(&format!("导出时间：{exported_at}\n"));

    let body_limit = MAX_EXPORT_BYTES.saturating_sub(TRUNCATION_NOTE.len());
    for turn in turns {
        let section = match turn {
            ExportTurn::User { ts, body } => format!("\n## 用户 · {ts}\n\n{body}\n"),
            ExportTurn::BotSpoken { speaker, ts, body } => {
                format!("\n## {speaker} · {ts}\n\n{body}\n")
            }
            ExportTurn::BotResultFallback {
                task_id,
                speaker,
                ts,
                body,
            } => {
                if tasks_with_spoken.contains(&task_id) {
                    continue;
                }
                format!("\n## {speaker} · {ts}\n\n{body}\n")
            }
        };
        if md.len() + section.len() > body_limit {
            truncated = true;
            break;
        }
        md.push_str(&section);
    }
    if truncated {
        md.push_str(TRUNCATION_NOTE);
    }

    let filename = build_filename(&bot_name, &thread_title, &yyyymmdd);
    Ok((filename, md))
}

pub async fn get_export(
    State(a): State<App>,
    Path(bot): Path<String>,
    Query(q): Query<ExportQuery>,
    headers: axum::http::HeaderMap,
) -> ApiResult {
    if !a
        .hooks
        .policy()
        .central_can_see_thread(&a, &headers, &q.thread)
    {
        return Err(unknown("找不到这段对话"));
    }
    let thread = q.thread;
    let (filename, markdown) = tokio::task::spawn_blocking(move || {
        let c = a.read_db();
        render_thread_markdown(&a, &c, &bot, &thread)
    })
    .await
    .map_err(|_| bad("没能读取这些对话"))??;
    Ok(Json(json!({
        "filename": filename,
        "markdown": markdown,
    })))
}

pub async fn export_to_space(
    State(a): State<App>,
    Path(bot): Path<String>,
    headers: axum::http::HeaderMap,
    Json(body): Json<ExportSpaceBody>,
) -> ApiResult {
    if a.hooks.policy().read_only(&a) {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "公司已将你的 Bot 设为只读".into(),
        ));
    }
    if a.hooks.policy().shared(&a) {
        return Err(ApiError(StatusCode::FORBIDDEN, "这里的资料只能看".into()));
    }
    let thread = body.thread.unwrap_or_default();
    if !a
        .hooks
        .policy()
        .central_can_see_thread(&a, &headers, &thread)
    {
        return Err(unknown("找不到这段对话"));
    }
    let render_app = a.clone();
    let (filename, markdown) = tokio::task::spawn_blocking(move || {
        let c = render_app.read_db();
        render_thread_markdown(&render_app, &c, &bot, &thread)
    })
    .await
    .map_err(|_| bad("没能保存"))??;
    if !crate::space::segment(&filename) {
        return Err(bad("没能保存"));
    }
    let space_root = a.space.root.clone();
    let final_filename = crate::space::on_disk(&a.space.live, move || {
        use std::io::Write;
        if let Ok(meta) = std::fs::symlink_metadata(&space_root) {
            if workspace_fs::is_link(&meta) || !meta.is_dir() {
                return Err(bad("没能保存"));
            }
        }
        workspace_fs::create_dir_no_follow(&space_root).map_err(|_| bad("没能建文件夹"))?;
        let export_dir = space_root.join(EXPORT_DIR);
        if let Ok(meta) = std::fs::symlink_metadata(&export_dir) {
            if workspace_fs::is_link(&meta) || !meta.is_dir() {
                return Err(bad("没能保存"));
            }
        }
        workspace_fs::create_dir_no_follow(&export_dir).map_err(|_| bad("没能建文件夹"))?;
        let dir_meta = std::fs::symlink_metadata(&export_dir).map_err(|_| bad("没能保存"))?;
        if workspace_fs::is_link(&dir_meta) || !dir_meta.is_dir() {
            return Err(bad("没能保存"));
        }

        let mut temp = tempfile::NamedTempFile::new_in(&export_dir).map_err(|_| bad("没能保存"))?;
        temp.write_all(markdown.as_bytes())
            .map_err(|_| bad("没能保存"))?;

        let stem = filename.strip_suffix(".md").unwrap_or(&filename);
        let mut final_filename = None;
        for index in 1..=1000usize {
            let candidate_name = if index == 1 {
                format!("{stem}.md")
            } else {
                format!("{stem}-{index}.md")
            };
            if !crate::space::segment(&candidate_name) {
                return Err(bad("没能保存"));
            }
            let candidate_path = export_dir.join(&candidate_name);
            match std::fs::symlink_metadata(&candidate_path) {
                Ok(_) => continue,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err(bad("没能保存")),
            }
            match temp.persist_noclobber(&candidate_path) {
                Ok(_) => {
                    final_filename = Some(candidate_name);
                    break;
                }
                Err(err) if err.error.kind() == std::io::ErrorKind::AlreadyExists => {
                    temp = err.file;
                    continue;
                }
                Err(_) => return Err(bad("没能保存")),
            }
        }
        final_filename.ok_or_else(|| conflict("已经有同名的了"))
    })
    .await?;
    let space_path = format!("mine/{EXPORT_DIR}/{final_filename}");
    a.space.live.touched(&space_path);
    Ok(Json(json!({
        "path": space_path,
        "filename": final_filename,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn render_thread_markdown_and_export_space_dedup_and_symlink_safety() {
        let (mut a, dir) = crate::tests::with_bot();
        a.space = Arc::new(crate::space::Hub::new(
            dir.path().join("space"),
            dir.path().join("files"),
        ));
        {
            let c = a.db.lock().unwrap();
            c.execute("UPDATE bots SET name='Dev / Bot: v1' WHERE id='b'", [])
                .unwrap();
            c.execute(
                "INSERT INTO tasks(id, bot_id, prompt, status, idempotency_key) VALUES
                 ('t1','b','raw turn one','completed','exp-k1'),
                 ('t2','b','codex turn','completed','exp-k2'),
                 ('t3','b','handoff turn','completed','exp-k3'),
                 ('t4','b','secret hidden','completed','exp-k4')",
                [],
            )
            .unwrap();
            for t in ["t1", "t2", "t3", "t4"] {
                threads::place(&c, "b", "tab-exp", t).unwrap();
            }
            c.execute(
                "INSERT INTO thread_meta(thread_id, title, pinned) VALUES('tab-exp', '设计 / 评审', 0)",
                [],
            )
            .unwrap();
            c.execute(
                "INSERT INTO bot_messages(id, bot_id, request_id, task_id, payload, continuation, continuation_reason)
                 VALUES('m1','b','r1','t1',?1,'new',''),
                       ('m2','b','r2','t2','{}','new',''),
                       ('m3','b','r3','t3','{}','handoff',''),
                       ('m4','b','r4','t4',?2,'new','')",
                params![
                    json!({ "display_content": "帮我看看这个 PR" }).to_string(),
                    json!({ "hidden": true }).to_string(),
                ],
            )
            .unwrap();

            // User message for t1
            c.execute(
                "INSERT INTO bot_chat_entries(bot_id, task_id, source_key, kind, content, created_at)
                 VALUES('b','t1','prompt:t1','user_message','raw turn one','2026-05-01T08:15:00.000Z')",
                [],
            )
            .unwrap();
            // Stream delta event (must be skipped)
            c.execute(
                "INSERT INTO events(task_id, kind, data) VALUES('t1','output',?1)",
                [
                    json!({ "type": "stream_event", "delta": { "text": "DELTA_NOISE" } })
                        .to_string(),
                ],
            )
            .unwrap();
            let ev_stream = c.last_insert_rowid();
            c.execute(
                "INSERT INTO bot_chat_entries(bot_id, task_id, source_key, kind, event_id, created_at)
                 VALUES('b','t1','e:stream','task_event',?1,'2026-05-01T08:15:01.000Z')",
                [ev_stream],
            )
            .unwrap();
            // Tool use event (non-spoken, must be skipped)
            c.execute(
                "INSERT INTO events(task_id, kind, data) VALUES('t1','output',?1)",
                [json!({ "type": "assistant", "message": { "content": [{ "type": "tool_use", "name": "bash" }] } }).to_string()],
            )
            .unwrap();
            let ev_tool = c.last_insert_rowid();
            c.execute(
                "INSERT INTO bot_chat_entries(bot_id, task_id, source_key, kind, event_id, created_at)
                 VALUES('b','t1','e:tool','task_event',?1,'2026-05-01T08:15:02.000Z')",
                [ev_tool],
            )
            .unwrap();
            // Spoken Claude assistant event
            c.execute(
                "INSERT INTO events(task_id, kind, data) VALUES('t1','output',?1)",
                [json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": "这里有**两点**建议。" }] } }).to_string()],
            )
            .unwrap();
            let ev_asst = c.last_insert_rowid();
            c.execute(
                "INSERT INTO bot_chat_entries(bot_id, task_id, source_key, kind, event_id, created_at)
                 VALUES('b','t1','e:asst','task_event',?1,'2026-05-01T08:16:00.000Z')",
                [ev_asst],
            )
            .unwrap();
            // Duplicate Claude result event (must NOT duplicate assistant text)
            c.execute(
                "INSERT INTO events(task_id, kind, data) VALUES('t1','output',?1)",
                [json!({ "type": "result", "subtype": "success", "is_error": false, "result": "这里有**两点**建议。" }).to_string()],
            )
            .unwrap();
            let ev_res = c.last_insert_rowid();
            c.execute(
                "INSERT INTO bot_chat_entries(bot_id, task_id, source_key, kind, event_id, created_at)
                 VALUES('b','t1','e:res','task_event',?1,'2026-05-01T08:16:01.000Z')",
                [ev_res],
            )
            .unwrap();
            // Codex item.completed agent_message for t2
            c.execute(
                "INSERT INTO events(task_id, kind, data) VALUES('t2','output',?1)",
                [json!({ "type": "item.completed", "item": { "type": "agent_message", "text": "已修复测试。" } }).to_string()],
            )
            .unwrap();
            let ev_codex = c.last_insert_rowid();
            c.execute(
                "INSERT INTO bot_chat_entries(bot_id, task_id, source_key, kind, event_id, created_at)
                 VALUES('b','t2','e:codex','task_event',?1,'2026-05-01T08:20:00.000Z')",
                [ev_codex],
            )
            .unwrap();
            // Result-only turn for t3 (e.g., handoff summary)
            c.execute(
                "INSERT INTO events(task_id, kind, data) VALUES('t3','output',?1)",
                [json!({ "type": "result", "subtype": "success", "is_error": false, "result": "续接摘要内容" }).to_string()],
            )
            .unwrap();
            let ev_handoff = c.last_insert_rowid();
            c.execute(
                "INSERT INTO bot_chat_entries(bot_id, task_id, source_key, kind, event_id, created_at)
                 VALUES('b','t3','e:handoff','task_event',?1,'2026-05-01T08:25:00.000Z')",
                [ev_handoff],
            )
            .unwrap();
            // Hidden user message for t4 (must be skipped)
            c.execute(
                "INSERT INTO bot_chat_entries(bot_id, task_id, source_key, kind, content, created_at)
                 VALUES('b','t4','prompt:t4','user_message','secret hidden','2026-05-01T08:30:00.000Z')",
                [],
            )
            .unwrap();
        }

        // GET /export
        let Json(exported) = get_export(
            State(a.clone()),
            Path("b".into()),
            Query(ExportQuery {
                thread: "tab-exp".into(),
            }),
            axum::http::HeaderMap::new(),
        )
        .await
        .unwrap();
        let filename = exported["filename"].as_str().unwrap();
        let markdown = exported["markdown"].as_str().unwrap();
        assert!(filename.ends_with(".md"));
        assert!(filename.chars().count() <= 80);
        assert!(crate::space::segment(filename));
        assert!(!filename.contains('/'));
        assert!(!filename.contains(':'));
        assert!(markdown.starts_with("# Dev / Bot: v1 — 设计 / 评审\n\n导出时间："));
        assert!(markdown.contains("## 用户 · 2026-05-01 08:15\n\n帮我看看这个 PR"));
        assert!(markdown.contains("## Dev / Bot: v1 · 2026-05-01 08:16\n\n这里有**两点**建议。"));
        assert_eq!(markdown.matches("这里有**两点**建议。").count(), 1);
        assert!(markdown.contains("## Dev / Bot: v1 · 2026-05-01 08:20\n\n已修复测试。"));
        assert!(markdown.contains("## Dev / Bot: v1 · 2026-05-01 08:25\n\n续接摘要内容"));
        assert!(!markdown.contains("DELTA_NOISE"));
        assert!(!markdown.contains("secret hidden"));

        // POST /export-space writes first file and notifies space.live
        let Json(first) = export_to_space(
            State(a.clone()),
            Path("b".into()),
            axum::http::HeaderMap::new(),
            Json(ExportSpaceBody {
                thread: Some("tab-exp".into()),
            }),
        )
        .await
        .unwrap();
        let first_name = first["filename"].as_str().unwrap().to_owned();
        let first_path = first["path"].as_str().unwrap().to_owned();
        assert_eq!(first_name, filename);
        assert_eq!(first_path, format!("mine/{EXPORT_DIR}/{first_name}"));
        let disk_first = a.space.root.join(EXPORT_DIR).join(&first_name);
        assert_eq!(std::fs::read_to_string(&disk_first).unwrap(), markdown);
        assert!(a.space.live.changed().contains_key(&first_path));

        // Second export avoids overwriting by appending -2
        let Json(second) = export_to_space(
            State(a.clone()),
            Path("b".into()),
            axum::http::HeaderMap::new(),
            Json(ExportSpaceBody {
                thread: Some("tab-exp".into()),
            }),
        )
        .await
        .unwrap();
        let second_name = second["filename"].as_str().unwrap();
        let stem = first_name.strip_suffix(".md").unwrap();
        assert_eq!(second_name, format!("{stem}-2.md"));
        assert!(a.space.root.join(EXPORT_DIR).join(second_name).is_file());

        // Symlink safety tests on Unix
        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            let trap = outside.path().join("escaped.md");
            // 1. Dangling symlink at -3.md must not be followed; export skips to -4.md
            let link_three = a.space.root.join(EXPORT_DIR).join(format!("{stem}-3.md"));
            std::os::unix::fs::symlink(&trap, &link_three).unwrap();
            let Json(fourth) = export_to_space(
                State(a.clone()),
                Path("b".into()),
                axum::http::HeaderMap::new(),
                Json(ExportSpaceBody {
                    thread: Some("tab-exp".into()),
                }),
            )
            .await
            .unwrap();
            assert_eq!(fourth["filename"], format!("{stem}-4.md"));
            assert!(!trap.exists(), "must never write through file symlink");

            // 2. Symlinked conversation export directory must be refused
            let export_dir = a.space.root.join(EXPORT_DIR);
            std::fs::remove_dir_all(&export_dir).unwrap();
            std::os::unix::fs::symlink(outside.path(), &export_dir).unwrap();
            let err = export_to_space(
                State(a.clone()),
                Path("b".into()),
                axum::http::HeaderMap::new(),
                Json(ExportSpaceBody {
                    thread: Some("tab-exp".into()),
                }),
            )
            .await
            .unwrap_err();
            assert_eq!(err.0, StatusCode::BAD_REQUEST);
            assert!(
                std::fs::read_dir(outside.path()).unwrap().next().is_none(),
                "must never write through symlinked export dir"
            );
        }
    }
}
