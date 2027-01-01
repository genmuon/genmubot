//! Emoji on a message. A cheap model glances at it for the bot and mostly stays quiet.
use super::*;
use crate::bot_config::valid_emoji as is_emoji;
use crate::runner::Access;
use crate::tool_proxy::ToolLease;
use rusqlite::OptionalExtension;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// However fast the taps come, a bot looks up once in this long; the rest wait for its next turn.
const QUIET: Duration = Duration::from_secs(30);
static LOOKED: Mutex<BTreeMap<String, Instant>> = Mutex::new(BTreeMap::new());

pub fn init(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch("CREATE TABLE IF NOT EXISTS message_reactions(entry_id INTEGER NOT NULL,who TEXT NOT NULL,bot_id TEXT NOT NULL,emoji TEXT NOT NULL,quoted TEXT NOT NULL DEFAULT '',answer TEXT,noted INTEGER NOT NULL DEFAULT 0,PRIMARY KEY(entry_id,who));CREATE INDEX IF NOT EXISTS message_reactions_bot ON message_reactions(bot_id,noted);")
}
/// The marks on `bot`'s messages; with a `thread`, only those in that conversation.
pub fn for_bot(c: &Connection, bot: &str, thread: Option<&str>) -> rusqlite::Result<Value> {
    let mut q = c.prepare(&format!(
        "SELECT r.entry_id,r.who,r.emoji FROM message_reactions r
         LEFT JOIN bot_chat_entries e ON e.id=r.entry_id
         WHERE r.bot_id=?1 AND (?2 IS NULL OR {}=?2)",
        crate::bot_workbench::thread_sql("e.task_id")
    ))?;
    let rows = q
        .query_map(params![bot, thread], |r| {
            Ok(json!({"entry":r.get::<_,i64>(0)?,"who":r.get::<_,String>(1)?,"emoji":r.get::<_,String>(2)?}))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!(rows))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reaction {
    entry: i64,
    /// Left out, the owner takes theirs back.
    #[serde(default)]
    emoji: Option<String>,
    /// The message as the owner read it: a stream's words are not in any one record.
    #[serde(default)]
    text: String,
}
fn due(a: &App, c: &Connection, bot: &str) -> rusqlite::Result<bool> {
    if task_context::running(a, c, bot)? {
        return Ok(false);
    }
    let mut looked = LOOKED.lock().unwrap_or_else(|e| e.into_inner());
    let recent = looked.get(bot).is_some_and(|at| at.elapsed() < QUIET);
    if !recent {
        looked.insert(bot.to_owned(), Instant::now());
    }
    Ok(!recent)
}
pub async fn set(
    State(a): State<App>,
    Path(bot): Path<String>,
    headers: axum::http::HeaderMap,
    Json(r): Json<Reaction>,
) -> ApiResult {
    // Someone who only chats with a team Bot marks messages in the conversations they see.
    if r.emoji.as_deref().is_some_and(|e| !is_emoji(e)) {
        return Err(bad("请选一个表情"));
    }
    let mut c = a.db.lock().unwrap();
    let found: Option<(String, String)> = c
        .query_row(
            &format!(
                "SELECT e.kind,{} FROM bot_chat_entries e WHERE e.id=?1 AND e.bot_id=?2",
                crate::bot_workbench::thread_sql("e.task_id")
            ),
            params![r.entry, bot],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let (kind, thread) = found.ok_or_else(|| unknown("找不到这条消息"))?;
    crate::bot_workbench::bookmarks::check_thread_write(&a, &headers, &bot, &thread)?;
    // They get back the marks of that conversation only.
    let own = (!a.hooks.policy().admin(&headers)
        && a.hooks.policy().author(&a, &headers).is_some())
    .then_some(thread.as_str());
    let Some(emoji) = r.emoji else {
        c.execute(
            "DELETE FROM message_reactions WHERE entry_id=?1 AND who='user'",
            [r.entry],
        )?;
        crate::sync_hub::bump_chat_for_thread(&a, &bot, &thread);
        return Ok(Json(json!({"reactions":for_bot(&c, &bot, own)?})));
    };
    let quoted = if crate::chat_secrets::contains(r.text.as_bytes()) {
        String::new()
    } else {
        r.text
    };
    // Their own message tells the bot nothing.
    // Known limit: a room only keeps the mark. Which member looks up, and where it answers, wants
    // deciding once rooms are in real use.
    let at_bot = kind != "user_message" && !rooms::is_room(&c, &bot)?;
    c.execute(
        "INSERT OR REPLACE INTO message_reactions(entry_id,who,bot_id,emoji,quoted,noted) VALUES(?1,'user',?2,?3,?4,?5)",
        params![r.entry, bot, emoji, quoted.chars().take(200).collect::<String>(), !at_bot],
    )?;
    crate::sync_hub::bump_chat_for_thread(&a, &bot, &thread);
    let recipient = a.hooks.policy().author(&a, &headers);
    if at_bot
        && due(&a, &c, &bot)?
        && !cat::purr(&a, &mut c, &bot, r.entry, &emoji, recipient.as_ref())?
    {
        tokio::spawn(glance(
            a.clone(),
            bot.clone(),
            r.entry,
            emoji,
            quoted,
            recipient,
        ));
    }
    Ok(Json(json!({"reactions":for_bot(&c, &bot, own)?})))
}
fn ask(name: &str, said: &str, text: &str, emoji: &str) -> String {
    format!(
        "你是{name}。用户给你的一条消息贴了 {emoji}，这是个很小的动作，就像聊天时别人顺手点了一下。\n\n用户之前说：\n{said}\n\n你的那条消息：\n{text}\n\n大多数时候不用理。只输出一行 JSON，不要别的：{{\"emoji\":null,\"text\":null}}\n- 认可、感谢、开心、收到：都填 null，最多在 emoji 里回一个表情。不要说话，不要道谢。\n- 看起来疑惑或者不满意：text 写一句不超过 30 个字的话，问哪里不对，或者补上最关键的一句。\n- 不要调用工具，不要开始做事，不要承诺什么。"
    )
}
/// The model is told to stay small; this holds it there whatever it wrote.
fn parse(reply: &str) -> (Option<String>, Option<String>) {
    let json = reply
        .find('{')
        .zip(reply.rfind('}'))
        .and_then(|(from, to)| reply.get(from..=to))
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .unwrap_or_default();
    let emoji = json["emoji"].as_str().filter(|e| is_emoji(e));
    let text = json["text"]
        .as_str()
        .and_then(|t| t.lines().next())
        .map(str::trim)
        .filter(|t| !t.is_empty());
    (
        emoji.map(str::to_owned),
        text.map(|t| t.chars().take(60).collect()),
    )
}
async fn glance(
    a: App,
    bot: String,
    entry: i64,
    emoji: String,
    text: String,
    recipient: Option<(String, String)>,
) {
    if let Err(e) = look(&a, &bot, entry, &emoji, &text, recipient.as_ref()).await {
        eprintln!("reaction glance failed: {e}");
    }
}
/// Rewrites only get the supplied text, with the same isolated Claude runner used for reviews.
pub async fn rewrite(a: &App, bot: &str, prompt: &str) -> Result<String, String> {
    quick(a, bot, prompt, Quick::Rewrite)
        .await
        .map_err(|error| plain_failure(&error, "Bot 没有改出来，再试一次"))
}

/// What a page says when a quick run it asked for failed: a known cause, the server's own
/// Chinese line, or `fallback`.
pub(crate) fn plain_failure(error: &str, fallback: &str) -> String {
    let trimmed = error.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("took too long") || lower.contains("timed out") {
        return "等太久了".into();
    }
    if trimmed == runner::LIMITED {
        return "模型的额度用完了或请求太频繁，过一会儿再试".into();
    }
    if trimmed.starts_with("Cannot launch ") {
        return "这个模型的程序还没装好，请到设置的「模型供应商」安装".into();
    }
    let has_han = trimmed.chars().any(|c| matches!(c as u32, 0x4E00..=0x9FFF));
    if has_han && !trimmed.contains('\n') && trimmed.len() <= 200 {
        return trimmed.into();
    }
    eprintln!(
        "quick run failed: {}",
        trimmed.chars().take(200).collect::<String>()
    );
    fallback.into()
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Quick {
    Reaction,
    Rewrite,
    Memory,
}

/// How a read-only run nobody sends and nobody watches starts on `os`: its tier, and whether as a
/// compaction. Windows starts only runs of a Full Bot, so its `own` tier goes in and the runner
/// lowers the compaction to reading. None where a CLI's own flags alone would hold it to reading,
/// which is enough for a compaction the owner asks for but not here. Only Codex has a wall there.
pub(crate) fn unwatched(provider: &str, own: Access, os: &str) -> Option<(Access, bool)> {
    match (provider, os) {
        ("codex", "windows") => Some((own, true)),
        (_, "windows") => None,
        _ => Some((Access::ReadOnly, false)),
    }
}

/// One small question outside the conversation, with no session, connectors or vault keys.
pub(crate) async fn quick(a: &App, bot: &str, prompt: &str, kind: Quick) -> Result<String, String> {
    let isolated = kind == Quick::Rewrite;
    let compact = kind == Quick::Memory;
    if crate::chat_secrets::contains(prompt.as_bytes()) {
        return Err(crate::chat_secrets::REJECTED.into());
    }
    if !runner::ENABLED && !compact {
        return Err(runner::UNAVAILABLE.into());
    }
    a.admit_unqueued().map_err(|error| error.1)?;
    let fail = |e: rusqlite::Error| e.to_string();
    let (provider, project, choice, company, access, lowered, managed) = {
        let c = a.read_db();
        let (provider, project) = c
            .query_row(
                "SELECT provider,project FROM bots WHERE id=?1",
                [bot],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .map_err(fail)?;
        let company = a.hooks.policy().company();
        let (provider, choice) = match company {
            Some(models) => models.resolve(a, &c, bot, None, None)?,
            None => (provider, bot_config::model_choice(&c, bot)),
        };
        if isolated && provider != "claude" {
            return Err("请使用自己的 Claude Code Bot 改写".into());
        }
        let own = bot_config::run_settings(&c, bot).map_err(fail)?.0;
        let (access, lowered) = unwatched(&provider, own, std::env::consts::OS)
            .ok_or("Windows 上只有用 Codex 的 Bot 能整理记忆。")?;
        let managed = if crate::isolate_workspaces() {
            bot_config::managed_project(a, &c, bot, &project)
        } else {
            None
        };
        (
            provider,
            project,
            choice,
            company.is_some(),
            access,
            lowered,
            managed,
        )
    };
    // After the lock: Codex's model list is read from its cache file, which can be megabytes.
    let choice = providers::quick_choice(a, &provider, choice);
    if !company {
        providers::validate_choice(a, &provider, &choice).await?;
    }
    let vendor = match &choice.vendor {
        Some(id) => Some(providers::launch_model_vendor(a, id, choice.model.as_deref()).await?),
        None => None,
    };
    // An empty Genmubot tool list; the isolated runner also disables the CLI's own tools.
    let none: crate::tool_proxy::Executor =
        Arc::new(|_, _| Box::pin(async { Err("This quick response has no tools".into()) }));
    providers::check_company_launch(a, &provider, &choice)?;
    let sandbox = (a.in_team() && cfg!(unix)).then(|| uuid::Uuid::new_v4().to_string());
    let lease = match &sandbox {
        #[cfg(unix)]
        Some(run) => match sandbox_lease(a, None, run, None, json!([]), none).await {
            Ok(lease) => lease,
            Err(error) => {
                end_sandbox(a, None, run).await;
                return Err(error);
            }
        },
        _ => ToolLease::start(json!([]), none, None).await?,
    };
    let origins = a.origins();
    let data = a.data_dir();
    let (_keep, stop) = watch::channel(false);
    let (tx, mut rx) = tokio::sync::mpsc::channel::<(String, Value)>(128);
    let run = runner::run(
        runner::Launch {
            app: a,
            bot_id: Some(bot),
            provider: &provider,
            project: &project,
            prompt,
            connector_directory: None,
            resume_id: None,
            access,
            choice: &choice,
            vendor: vendor.as_ref(),
            lease: Some(&lease),
            redact: vec![lease.config().token.clone()],
            vault_keys: Default::default(),
            managed_project: managed.as_deref(),
            review: isolated,
            plan_mode: false,
            compact_mode: compact || lowered,
            keep_awake: false,
            workspaces: &a.workspace_root,
            data: &data,
            origins: &origins,
            profile: &a.profile,
            run: sandbox.as_deref(),
            scoped_desktop_profile: None,
            team_desktop: false,
        },
        stop,
        tx,
    );
    let read = async {
        let mut last = None;
        while let Some((kind, value)) = rx.recv().await {
            // A sandboxed run's come bundled by line.
            for (kind, value) in crate::event_parts(&kind, &value) {
                if kind == "output" {
                    last = bot_config::display_text(value).or(last);
                }
            }
        }
        last
    };
    let both = async { tokio::join!(run, read) };
    let ran = tokio::time::timeout(Duration::from_secs(60), both).await;
    drop(lease);
    #[cfg(unix)]
    if let Some(run) = &sandbox {
        end_sandbox(a, None, run).await;
    }
    let (result, reply) = ran.map_err(|_| "took too long".to_string())?;
    result?;
    Ok(reply.unwrap_or_default())
}
async fn look(
    a: &App,
    bot: &str,
    entry: i64,
    emoji: &str,
    text: &str,
    recipient: Option<&(String, String)>,
) -> Result<(), String> {
    let fail = |e: rusqlite::Error| e.to_string();
    let (name, said) = {
        let c = a.db.lock().unwrap();
        let name: String = c
            .query_row("SELECT name FROM bots WHERE id=?1", [bot], |r| r.get(0))
            .map_err(fail)?;
        let said: Option<String> = c
            .query_row(
                &format!(
                    "SELECT ce.content FROM bot_chat_entries ce JOIN bot_messages m ON m.task_id=ce.task_id
                     JOIN bot_chat_entries target ON target.id=?2 AND target.bot_id=?1
                     WHERE ce.bot_id=?1 AND ce.id<?2 AND ce.kind='user_message' AND m.origin='user'
                     AND {}={} ORDER BY ce.id DESC LIMIT 1",
                    bot_workbench::thread_sql("ce.task_id"), bot_workbench::thread_sql("target.task_id"),
                ),
                params![bot, entry],
                |r| r.get(0),
            )
            .optional()
            .map_err(fail)?
            .flatten();
        (name, said)
    };
    let prompt = ask(&name, &said.unwrap_or_default(), text, emoji);
    let reply = quick(a, bot, &prompt, Quick::Reaction).await?;
    let (back, words) = parse(&reply);
    let mut c = a.db.lock().unwrap();
    // They may have taken it back, or started talking, while this was out.
    let current: Option<String> = c
        .query_row(
            "SELECT emoji FROM message_reactions WHERE entry_id=?1 AND who='user'",
            [entry],
            |r| r.get(0),
        )
        .optional()
        .map_err(fail)?;
    if current.as_deref() != Some(emoji) {
        return Ok(());
    }
    if let Some(back) = back {
        c.execute(
            "INSERT OR REPLACE INTO message_reactions(entry_id,who,bot_id,emoji,noted) VALUES(?1,'bot',?2,?3,1)",
            params![entry, bot, back],
        )
        .map_err(fail)?;
        a.sync.bump_chat(bot);
    }
    let talking = task_context::running(a, &c, bot).map_err(fail)?;
    if let Some(words) = words.filter(|_| !talking) {
        bot_workbench::remark(a, &mut c, bot, entry, &words, recipient).map_err(|e| e.1)?;
        c.execute(
            "UPDATE message_reactions SET answer=?2 WHERE entry_id=?1 AND who='user'",
            params![entry, words],
        )
        .map_err(fail)?;
    }
    Ok(())
}
/// What the bot's next real turn in this conversation should know.
pub fn note(c: &Connection, bot: &str, task: &str) -> rusqlite::Result<String> {
    let pending = format!(
        "bot_id=?1 AND who='user' AND noted=0 AND EXISTS(
           SELECT 1 FROM bot_chat_entries ce WHERE ce.id=message_reactions.entry_id AND ce.bot_id=?1
           AND {}={})",
        bot_workbench::thread_sql("ce.task_id"),
        bot_workbench::thread_sql("?2"),
    );
    let mut q = c.prepare(&format!(
        "SELECT emoji,quoted,answer FROM message_reactions WHERE {pending} ORDER BY rowid DESC LIMIT 5",
    ))?;
    let seen = q
        .query_map(params![bot, task], |r| {
            let (emoji, quoted): (String, String) = (r.get(0)?, r.get(1)?);
            let answer: Option<String> = r.get(2)?;
            let said = answer.map_or(String::new(), |a| format!("，你回了「{a}」"));
            Ok(format!("给「{quoted}」贴了 {emoji}{said}"))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    if seen.is_empty() {
        return Ok(String::new());
    }
    c.execute(
        &format!("UPDATE message_reactions SET noted=1 WHERE {pending}"),
        params![bot, task],
    )?;
    Ok(format!(
        "（用户之前的小反应，知道就好，不用提：{}。）\n\n",
        seen.join("；")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unwatched_runs_start_on_windows_only_behind_a_wall() {
        for own in [Access::ReadOnly, Access::Workspace, Access::Full] {
            for provider in ["claude", "opencode", "gemini", "cursor", "antigravity"] {
                assert_eq!(unwatched(provider, own, "windows"), None, "{provider}");
            }
            // The runner checks this tier and lowers the compaction to reading.
            assert_eq!(unwatched("codex", own, "windows"), Some((own, true)));
            for (provider, os) in [("codex", "macos"), ("claude", "linux")] {
                assert_eq!(
                    unwatched(provider, own, os),
                    Some((Access::ReadOnly, false)),
                    "{provider} on {os}"
                );
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_quick_reply_without_tools_leaves_no_run_behind() {
        let (mut a, dir) = crate::tests::with_bot();
        let run = dir.path().join("run");
        std::fs::create_dir(&run).unwrap();
        // A file where the run's calls are kept: its tools cannot start.
        std::fs::write(run.join("calls"), "").unwrap();
        a.hooks = std::sync::Arc::new(crate::turn_engine::tests::Sandboxes(run.clone()));
        a.team_user = Some("member".into());
        let error = quick(&a, "b", "hi", Quick::Reaction).await.unwrap_err();
        assert!(error.ends_with("Cannot keep tool calls"), "{error}");
        assert!(!run.exists());
    }

    #[test]
    fn a_failed_quick_run_names_a_known_cause_and_hides_the_rest() {
        let missing = runner::launch_error("claude", &std::io::ErrorKind::NotFound.into());
        for (error, shown) in [
            ("took too long", "等太久了"),
            (
                runner::LIMITED,
                "模型的额度用完了或请求太频繁，过一会儿再试",
            ),
            (
                missing.as_str(),
                "这个模型的程序还没装好，请到设置的「模型供应商」安装",
            ),
            (runner::NOT_SIGNED_IN, runner::NOT_SIGNED_IN),
            ("当前套餐暂不支持此功能", "当前套餐暂不支持此功能"),
            ("Error: spawn claude ENOENT\nstack trace", "fallback"),
        ] {
            assert_eq!(plain_failure(error, "fallback"), shown, "{error}");
        }
    }

    #[test]
    fn a_turn_reads_and_consumes_only_its_own_reaction_hints() {
        let a = crate::solo_app();
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        c.execute_batch(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','Bot','codex','');
INSERT INTO bot_threads(id,bot_id) VALUES('a','b'),('other','b');
INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES
    ('main-turn','b','main','completed','main-turn'),
    ('a-turn','b','a','completed','a-turn'),
    ('b-turn','b','b','completed','b-turn');
INSERT INTO thread_tasks(task_id,thread_id) VALUES('a-turn','a'),('b-turn','other');
INSERT INTO bot_chat_entries(id,bot_id,task_id,source_key,kind,created_at) VALUES
    (1,'b','main-turn','main','task_event','now'),
    (2,'b','a-turn','a','task_event','now'),
    (3,'b','b-turn','b','task_event','now');
INSERT INTO message_reactions(entry_id,who,bot_id,emoji,quoted) VALUES
    (1,'user','b','👍','main quote'),
    (2,'user','b','🤔','A quote'),
    (3,'user','b','👀','B quote');",
        )
        .unwrap();
        for (task, own, other) in [
            ("b-turn", "B quote", ["A quote", "main quote"]),
            ("a-turn", "A quote", ["B quote", "main quote"]),
            ("main-turn", "main quote", ["A quote", "B quote"]),
        ] {
            let prompt = turn_prompt(&a, &c, task, "codex", "next question", None, true, false);
            assert!(prompt.contains(own), "{prompt}");
            assert!(other.iter().all(|text| !prompt.contains(text)), "{prompt}");
            let again = turn_prompt(&a, &c, task, "codex", "another question", None, true, false);
            assert!(!again.contains(own), "{again}");
        }
    }

    #[test]
    fn a_reply_stays_small_whatever_the_model_wrote() {
        assert_eq!(parse("{\"emoji\":null,\"text\":null}"), (None, None));
        assert_eq!(parse("not json"), (None, None));
        let (emoji, text) = parse(&format!(
            "好的 {{\"emoji\":\"🙂\",\"text\":\"第一行{}\\n第二行\"}}",
            "长".repeat(100)
        ));
        assert_eq!(emoji.as_deref(), Some("🙂"));
        assert_eq!(text.unwrap().chars().count(), 60);
        assert_eq!(parse("{\"emoji\":\"好的\",\"text\":\" \"}"), (None, None));
    }
    #[test]
    fn only_emoji_count() {
        assert!(!is_emoji("123") && !is_emoji("<>") && !is_emoji("👍👍"));
        assert!(is_emoji("👍") && is_emoji("🇦🇴") && is_emoji("1️⃣"));
        assert!(!is_emoji("ok") && !is_emoji("好") && !is_emoji("") && !is_emoji("👍 👍"));
    }
}
