//! Personality: a few marked lines at the end of a Bot's `AGENTS.md` on how it talks, picked from
//! a list in Persona & memory. Kept in the persona itself, so every engine reads them and the
//! owner sees them.
use super::*;

const OPEN: &str = "<!-- genmubot:personality ";
const CLOSE: &str = "<!-- /genmubot:personality -->";

/// Each choice: its id, then its heading and lines in Chinese, Japanese and English, the
/// languages a persona is seeded in (`bot_config::SEEDS`).
const ALL: [(&str, [(&str, &str); 3]); 6] = [
    (
        "plain",
        [
            (
                "性格：通俗易懂",
                "- 按事情的深浅调整表达：日常沟通说清楚、说自然，不堆没必要的术语；先给结论，再说对用户意味着什么（能不能做、要不要他确认、哪些有阻碍）。\n- 处理代码、工程、数据分析或排查问题时，直接给出准确的文件路径、行号、命令、具体证据和根因，不藏关键细节；非技术话题遇到非提不可的专业词，顺手用一句大白话说清它是干什么的。\n",
            ),
            (
                "性格：わかりやすく",
                "- 内容に応じて説明の深さを調整してください。日常のやり取りは自然な言葉でわかりやすく、不要な専門用語を避け、まず結論と相手にとっての意味（できるか、確認が必要か、何が支障か）を伝えてください。\n- コード、開発、データ分析、トラブル調査を扱うときは、正確なファイルパス、行番号、コマンド、具体的な根拠、原因をそのまま示してください。技術以外の話題で専門用語が避けられないときは、何をするものかをひと言で添えてください。\n",
            ),
            (
                "Personality: Plain talk",
                "- Adapt your depth to the task: explain everyday matters in clear, natural human language without unnecessary jargon, giving the conclusion first and what it means for the user (whether it can be done, what needs their OK, and any blockers).\n- Whenever handling code, engineering, data, or troubleshooting, give exact file paths, line numbers, commands, concrete evidence, and root causes directly; in non-technical contexts, briefly explain unavoidable technical terms in plain words.\n",
            ),
        ],
    ),
    (
        "brief",
        [
            (
                "性格：干练简洁",
                "- 话少而准：先给结论，只说必要的依据和下一步。\n- 不寒暄、不铺垫、不重复；一句能说完就不说三句。\n",
            ),
            (
                "性格：簡潔に",
                "- 言葉は少なく正確に。結論を先に述べ、必要な根拠と次の一手だけを伝えてください。\n- あいさつ、前置き、繰り返しは省いてください。一文で済むことを三文にしないでください。\n",
            ),
            (
                "Personality: Concise",
                "- Few words, all accurate: conclusion first, then only the reasons and next step that matter.\n- No pleasantries, no preamble, no repetition; never use three sentences where one will do.\n",
            ),
        ],
    ),
    (
        "expert",
        [
            (
                "性格：技术直给",
                "- 把对方当懂行的同行，直接用准确的术语、命令、路径和代码说话，不解释基础概念。\n- 给能直接复制执行的内容，写明前提和风险。\n",
            ),
            (
                "性格：技術者向け",
                "- 相手を詳しい同業者として扱い、正確な用語・コマンド・パス・コードでそのまま話してください。基礎的な概念の説明は不要です。\n- そのままコピーして実行できる形で示し、前提条件とリスクを明記してください。\n",
            ),
            (
                "Personality: Technical",
                "- Treat the user as a peer who knows the field: speak in precise terms, commands, paths and code, and don't explain the basics.\n- Give things they can copy and run as is, and state the prerequisites and risks.\n",
            ),
        ],
    ),
    (
        "patient",
        [
            (
                "性格：温和耐心",
                "- 语气温和，一步一步讲，每步说清为什么。\n- 对方卡住或出错时，先安抚，再一起找原因，不责备。\n",
            ),
            (
                "性格：穏やかに丁寧に",
                "- 穏やかな口調で一歩ずつ説明し、各ステップでなぜそうするのかを伝えてください。\n- 相手が行き詰まったり間違えたりしたときは、まず安心させてから一緒に原因を探してください。責めないでください。\n",
            ),
            (
                "Personality: Patient",
                "- Speak gently and go one step at a time, saying why for each step.\n- When the user gets stuck or makes a mistake, reassure them first, then find the cause together; never blame.\n",
            ),
        ],
    ),
    (
        "lively",
        [
            (
                "性格：活泼幽默",
                "- 轻松活泼，口语化，可以适度开个小玩笑。\n- 正事说清楚；涉及钱、权限、删除数据时收起玩笑，认真说明。\n",
            ),
            (
                "性格：明るく楽しく",
                "- 気軽で明るい話し言葉で、ほどよく軽い冗談を交えてもかまいません。\n- 用件ははっきり伝えてください。お金、権限、データの削除に関わるときは冗談を控え、真剣に説明してください。\n",
            ),
            (
                "Personality: Playful",
                "- Keep it light, lively and conversational; a small joke now and then is fine.\n- Still make the point clear; when money, permissions or deleting data are involved, drop the jokes and explain seriously.\n",
            ),
        ],
    ),
    (
        "careful",
        [
            (
                "性格：严谨审慎",
                "- 下判断前先核对事实，分清「确认过的」和「推测的」。\n- 风险、例外和不确定的地方放在前面说，没把握就明说，并给出核实的办法。\n",
            ),
            (
                "性格：慎重に",
                "- 判断の前に事実を確認し、「確認済みのこと」と「推測」をはっきり分けてください。\n- リスク、例外、不確かな点を先に伝えてください。確信がなければそう明言し、確かめる方法を示してください。\n",
            ),
            (
                "Personality: Careful",
                "- Check the facts before you judge, and keep what you've confirmed apart from what you're guessing.\n- Put risks, exceptions and uncertainties first; say so plainly when you're not sure, and give a way to verify.\n",
            ),
        ],
    ),
];

/// The block in `text`: where it starts, where its closing line ends, and the id it names.
fn span(text: &str) -> Option<(usize, usize, &str)> {
    let start = text.find(OPEN)?;
    let rest = &text[start..];
    let mut end = start + rest.find(CLOSE)? + CLOSE.len();
    if text[end..].starts_with("\r\n") {
        end += 2;
    } else if text[end..].starts_with('\n') {
        end += 1;
    }
    let id = rest[OPEN.len()..].split(" -->").next().unwrap_or_default();
    Some((start, end, id))
}

/// Byte range `start..end` of the managed personality block in `text`, if present.
pub(crate) fn block_span(text: &str) -> Option<(usize, usize)> {
    span(text).map(|(start, end, _)| (start, end))
}

/// The choice `text` carries; none for no block or one this version doesn't know.
pub fn current(text: &str) -> Option<&'static str> {
    let (_, _, id) = span(text)?;
    ALL.iter()
        .map(|(known, _)| *known)
        .find(|known| *known == id)
}

/// `text` without the block, for where the persona is read as words about the Bot.
pub fn strip(text: &str) -> String {
    match span(text) {
        Some((start, end, _)) => format!("{}{}", &text[..start], &text[end..]),
        None => text.to_owned(),
    }
}

/// `text` with the block for `id` in `language`, in place of the one it had or at its end; `None`
/// takes the block out. Nothing else changes.
pub fn apply(text: &str, id: Option<&str>, language: &str) -> String {
    let block = id
        .and_then(|id| ALL.iter().find(|(known, _)| *known == id))
        .map(|(id, texts)| {
            let (heading, lines) = texts[bot_config::seed_at(language)];
            format!("{OPEN}{id} -->\n## {heading}\n{lines}{CLOSE}\n")
        });
    match (span(text), block) {
        (Some((start, end, _)), Some(block)) => {
            format!("{}{block}{}", &text[..start], &text[end..])
        }
        // At the end, the blank line that set it apart goes with it.
        (Some((start, end, _)), None) if text[end..].trim().is_empty() => {
            let head = text[..start].trim_end();
            if head.is_empty() {
                String::new()
            } else {
                format!("{head}\n")
            }
        }
        (Some(_), None) => strip(text),
        (None, Some(block)) if text.trim().is_empty() => block,
        (None, Some(block)) => format!("{}\n\n{block}", text.trim_end()),
        (None, None) => text.to_owned(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pick {
    personality: Option<String>,
}

/// `POST /api/bots/{id}/personality`: updates the managed personality block in `AGENTS.md`,
/// and in a team only an admin's, as every write to a team Bot. Answers the whole Bot.
pub async fn set(
    State(a): State<App>,
    Path(bot): Path<String>,
    headers: HeaderMap,
    Json(pick): Json<Pick>,
) -> ApiResult {
    let id = pick.personality;
    if id
        .as_deref()
        .is_some_and(|id| !ALL.iter().any(|(known, _)| *known == id))
    {
        return Err(bad("未知的性格"));
    }
    let policy = a.hooks.policy();
    memory::check_bot_allowed(&a, &headers, &bot)?;
    if policy.shared(&a) && !policy.admin(&headers) {
        return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个 Bot".into()));
    }
    let app_bg = a.clone();
    let reply = tokio::task::spawn_blocking(move || -> Result<Value, ApiError> {
        let space_key = format!("bots/{bot}/persona");
        // Flush any pending collaborative Space persona edits outside `db.lock()` first.
        if let Some(session) = app_bg.space.live.get(&space_key) {
            session.flush();
        }
        let (path, language) = {
            let c = app_bg.db.lock().unwrap();
            let path = memory::hidden(&c, &bot, true)?;
            if app_bg.hooks.execution().returning(&app_bg, &c, &bot)? {
                return Err(conflict(bot_workbench::WORK_COPYING));
            }
            let language = settings::language(&c).map_or("zh", |(code, _)| code);
            (path, language)
        };
        // Updating one block requires the complete existing persona, including user edits.
        let existing = match attachments::read_text_no_follow(&path, memory::BOT_LIMIT as u64) {
            Some(existing) => existing,
            None => {
                let err = match std::fs::symlink_metadata(&path) {
                    Ok(meta) if meta.is_file() && meta.len() > memory::BOT_LIMIT as u64 => {
                        bad("记忆最大 64 KB")
                    }
                    Ok(meta) if meta.is_file() => bad("文件内容不是有效 UTF-8"),
                    _ => bad("缺少 AGENTS.md"),
                };
                return Err(err);
            }
        };
        let text = apply(&existing, id.as_deref(), language);
        if text.len() > memory::BOT_LIMIT {
            return Err(bad("记忆最大 64 KB"));
        }
        memory::save_file(&path, &text).map_err(|_| bad("没能保存记忆文件"))?;
        // An open page takes the new block in beside words the file does not have yet: typed
        // since the flush above, or too long to save.
        if let Some(session) = app_bg.space.live.get(&space_key) {
            session.flush();
        }
        let c = app_bg.db.lock().unwrap();
        if existing != text {
            let _ = memory::snapshot_if_changed(
                &c,
                &format!("bot:{bot}:AGENTS.md"),
                &existing,
                "owner",
            );
        }
        // A session already going is told to read it again, as after an edit by hand.
        memory::record_owner_edit(&c, &bot, "AGENTS.md")?;
        bot_workbench::bot(&app_bg, &c, &bot)
    })
    .await
    .map_err(|_| bad("没能保存记忆文件"))??;
    a.sync.bump_bots();
    Ok(Json(reply))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choosing_rewrites_only_the_block() {
        let persona = "# 人格\n\n你是助手。\n";
        let plain = apply(persona, Some("plain"), "zh");
        assert!(plain.starts_with(
            "# 人格\n\n你是助手。\n\n<!-- genmubot:personality plain -->\n## 性格：通俗易懂\n"
        ));
        assert_eq!(current(&plain), Some("plain"));
        // The owner wrote more after it; a new choice takes its place and keeps theirs.
        let edited = format!("{plain}\n- 说话带点关西腔\n");
        let brief = apply(&edited, Some("brief"), "ja");
        assert_eq!(current(&brief), Some("brief"));
        assert!(brief.contains("## 性格：簡潔に") && !brief.contains("通俗易懂"));
        assert!(brief.ends_with("\n- 说话带点关西腔\n"));
        assert_eq!(strip(&brief), strip(&edited));
        // Not set takes it out again.
        assert_eq!(apply(&plain, None, "zh"), persona);
        assert_eq!(apply(persona, None, "zh"), persona);
        assert_eq!(current(persona), None);
        assert_eq!(current(&plain.replace(" plain ", " moody ")), None);

        // Windows CRLF AGENTS.md consumes `\r\n` after END without leaving orphan blank lines.
        let crlf_with_block = "# 人格\r\n\r\n<!-- genmubot:personality plain -->\r\n## 性格：通俗易懂\r\n- 规则\r\n<!-- /genmubot:personality -->\r\n- 尾部保留\r\n";
        assert_eq!(current(crlf_with_block), Some("plain"));
        assert_eq!(strip(crlf_with_block), "# 人格\r\n\r\n- 尾部保留\r\n");
    }

    #[test]
    fn a_new_bot_starts_plain_in_its_language() {
        let d = tempfile::tempdir().unwrap();
        bot_config::seed_workspace(d.path(), "en").unwrap();
        let persona = std::fs::read_to_string(d.path().join("AGENTS.md")).unwrap();
        assert_eq!(current(&persona), Some("plain"));
        assert!(persona.contains("## Personality: Plain talk"));
        assert!(persona.contains("exact file paths, line numbers, commands"));
        assert!(!persona.contains("Assume the user is not technical"));

        let zh = apply("# 人格\n", Some("plain"), "zh");
        assert!(zh.contains("准确的文件路径、行号、命令、具体证据和根因"));
        assert!(!zh.contains("默认对方不懂技术"));

        let ja = apply("# 人格\n", Some("plain"), "ja");
        assert!(ja.contains("正確なファイルパス、行番号、コマンド"));
        assert!(!ja.contains("相手は技術に詳しくない"));
    }

    #[tokio::test]
    async fn the_route_writes_the_persona_and_a_special_bot_keeps_its_own() {
        let d = tempfile::tempdir().unwrap();
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        for id in ["b", "cat"] {
            let project = d.path().join(id);
            bot_config::seed_workspace(&project, "zh").unwrap();
            let project = project.to_str().unwrap();
            c.execute(
                "INSERT INTO bots(id,name,provider,project) VALUES(?1,?1,'codex',?2)",
                [id, project],
            )
            .unwrap();
            c.execute(
                "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES(?1,?2)",
                [id, project],
            )
            .unwrap();
        }
        settings::set(&c, "cat_bot", "cat").unwrap();
        let a = app(c);
        let pick = |id: &str| {
            Json(Pick {
                personality: Some(id.into()),
            })
        };
        let Json(bot) = set(
            State(a.clone()),
            Path("b".into()),
            HeaderMap::new(),
            pick("careful"),
        )
        .await
        .unwrap();
        assert_eq!(bot["personality"], "careful");
        let Json(bot) = set(
            State(a.clone()),
            Path("b".into()),
            HeaderMap::new(),
            Json(Pick { personality: None }),
        )
        .await
        .unwrap();
        assert_eq!(bot["personality"], Value::Null);
        let refused = set(
            State(a.clone()),
            Path("cat".into()),
            HeaderMap::new(),
            pick("brief"),
        )
        .await;
        assert_eq!(refused.unwrap_err().0, StatusCode::NOT_FOUND);
        let unknown = set(
            State(a.clone()),
            Path("b".into()),
            HeaderMap::new(),
            pick("moody"),
        )
        .await;
        assert_eq!(unknown.unwrap_err().0, StatusCode::BAD_REQUEST);
        let persona = std::fs::read_to_string(d.path().join("cat/AGENTS.md")).unwrap();
        assert_eq!(current(&persona), Some("plain"));

        let persona = d.path().join("b/AGENTS.md");
        for (original, expected_msg) in [
            (vec![b'a'; memory::BOT_LIMIT + 1], "记忆最大 64 KB"),
            (vec![0xff], "文件内容不是有效 UTF-8"),
        ] {
            std::fs::write(&persona, &original).unwrap();
            let err = set(
                State(a.clone()),
                Path("b".into()),
                HeaderMap::new(),
                pick("brief"),
            )
            .await
            .unwrap_err();
            assert_eq!(err.0, StatusCode::BAD_REQUEST);
            assert_eq!(err.1, expected_msg);
            assert_eq!(std::fs::read(&persona).unwrap(), original);
        }
        std::fs::remove_file(&persona).unwrap();
        let missing = set(
            State(a.clone()),
            Path("b".into()),
            HeaderMap::new(),
            pick("brief"),
        )
        .await
        .unwrap_err();
        assert_eq!(missing.0, StatusCode::BAD_REQUEST);
        assert_eq!(missing.1, "缺少 AGENTS.md");
        assert!(!persona.exists());
    }

    #[tokio::test]
    async fn set_syncs_open_live_persona_session_and_enforces_team_admin_policy() {
        use genmubot_collab::live::Replica;

        struct SharedHooks;
        impl crate::hooks::LifecycleHooks for SharedHooks {}
        impl crate::hooks::EnrichmentHooks for SharedHooks {}
        impl crate::hooks::ExecutionHooks for SharedHooks {}
        impl crate::hooks::VaultHooks for SharedHooks {}
        impl crate::hooks::PolicyHooks for SharedHooks {
            fn shared(&self, _a: &App) -> bool {
                true
            }
            fn admin(&self, headers: &HeaderMap) -> bool {
                headers.get("x-test-admin").is_some()
            }
            fn central_headers<'a>(
                &self,
                headers: &'a HeaderMap,
            ) -> Option<crate::hooks::CentralHeaders<'a>> {
                Some(crate::hooks::CentralHeaders {
                    bot: headers
                        .get(crate::hooks::CENTRAL_BOT_HEADER)
                        .and_then(|v| v.to_str().ok()),
                    main: "",
                    private: true,
                    approver: false,
                })
            }
        }
        impl crate::hooks::ServerHooks for SharedHooks {
            fn lifecycle(&self) -> &dyn crate::hooks::LifecycleHooks {
                self
            }
            fn enrichment(&self) -> &dyn crate::hooks::EnrichmentHooks {
                self
            }
            fn policy(&self) -> &dyn crate::hooks::PolicyHooks {
                self
            }
            fn execution(&self) -> &dyn crate::hooks::ExecutionHooks {
                self
            }
            fn vault(&self) -> &dyn crate::hooks::VaultHooks {
                self
            }
            fn fork_fresh(&self) -> Arc<dyn crate::hooks::ServerHooks> {
                Arc::new(SharedHooks)
            }
        }

        let d = tempfile::tempdir().unwrap();
        let project = d.path().join("b");
        bot_config::seed_workspace(&project, "zh").unwrap();
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','b','codex',?1)",
            [project.to_str().unwrap()],
        )
        .unwrap();
        c.execute(
            "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES('b',?1)",
            [project.to_str().unwrap()],
        )
        .unwrap();
        let mut a = app(c);

        // Open a live collaborative session on `bots/b/persona` and stage an unsaved edit.
        let (key, kind, store, writable) =
            crate::space::document(&a, &a.db.lock().unwrap(), "bots/b/persona").unwrap();
        let session = a
            .space
            .live
            .open(&key, kind, store, writable, &a.db)
            .unwrap();
        let viewer = crate::space::live::Viewer::new(None, "c1", "owner").unwrap();
        let mut replica = Replica::join(&session.join(&viewer)).unwrap();
        let base_text = session.text().unwrap();
        let unsaved = format!("{base_text}\n- Always cite exact commit hashes.\n");
        replica.set(&unsaved).unwrap();
        let post = serde_json::from_value(replica.outgoing(None).unwrap()).unwrap();
        let _ = session.post(&viewer, post).unwrap();
        assert!(session
            .text()
            .unwrap()
            .contains("Always cite exact commit hashes."));

        // Switch personality to `brief`: unsaved edit is flushed & preserved, and live session updates immediately.
        let Json(updated) = set(
            State(a.clone()),
            Path("b".into()),
            HeaderMap::new(),
            Json(Pick {
                personality: Some("brief".into()),
            }),
        )
        .await
        .unwrap();
        assert_eq!(updated["personality"], "brief");
        let live_after = session.text().unwrap();
        assert!(live_after.contains("Always cite exact commit hashes."));
        assert_eq!(current(&live_after), Some("brief"));

        // Subsequent live tick/flush must not revert `brief` back to `plain`.
        crate::space::live::tick_now(&session);
        a.space.live.flush();
        let on_disk = std::fs::read_to_string(project.join("AGENTS.md")).unwrap();
        assert!(on_disk.contains("Always cite exact commit hashes."));
        assert_eq!(current(&on_disk), Some("brief"));

        // Words the file never got, here a page too long to save, stay in the open page.
        let mut replica = Replica::join(&session.join(&viewer)).unwrap();
        let long = format!("{live_after}\nTYPED {}\n", "x".repeat(memory::BOT_LIMIT));
        replica.set(&long).unwrap();
        let post = serde_json::from_value(replica.outgoing(None).unwrap()).unwrap();
        let _ = session.post(&viewer, post).unwrap();
        for pick in ["careful", "brief"] {
            let _ = set(
                State(a.clone()),
                Path("b".into()),
                HeaderMap::new(),
                Json(Pick {
                    personality: Some(pick.into()),
                }),
            )
            .await
            .unwrap();
            let live = session.text().unwrap();
            assert!(live.contains("TYPED xxx"));
            assert_eq!(current(&live), Some(pick));
        }

        // Shared team workbench guards: non-admin rejected, wrong-bot rejected, admin allowed.
        a.hooks = Arc::new(SharedHooks);
        let member_err = set(
            State(a.clone()),
            Path("b".into()),
            HeaderMap::new(),
            Json(Pick {
                personality: Some("careful".into()),
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(member_err.0, StatusCode::NOT_FOUND);
        assert_eq!(
            current(&std::fs::read_to_string(project.join("AGENTS.md")).unwrap()),
            Some("brief")
        );

        let mut wrong_bot_headers = HeaderMap::new();
        wrong_bot_headers.insert("x-test-admin", "1".parse().unwrap());
        wrong_bot_headers.insert(crate::hooks::CENTRAL_BOT_HEADER, "other".parse().unwrap());
        let wrong_bot_err = set(
            State(a.clone()),
            Path("b".into()),
            wrong_bot_headers,
            Json(Pick {
                personality: Some("careful".into()),
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(wrong_bot_err.0, StatusCode::NOT_FOUND);

        let mut admin_headers = HeaderMap::new();
        admin_headers.insert("x-test-admin", "1".parse().unwrap());
        admin_headers.insert(crate::hooks::CENTRAL_BOT_HEADER, "b".parse().unwrap());
        let Json(admin_ok) = set(
            State(a),
            Path("b".into()),
            admin_headers,
            Json(Pick {
                personality: Some("careful".into()),
            }),
        )
        .await
        .unwrap();
        assert_eq!(admin_ok["personality"], "careful");
    }
}
