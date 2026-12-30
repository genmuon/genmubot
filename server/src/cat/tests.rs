use super::*;
fn test_catalog(installed: &[&str]) -> Value {
    json!(runner::ENGINES.map(|(id, name, binary)| json!({
        "id": id,
        "name": name,
        "binary": binary,
        "enabled": runner::enabled(id),
        "installed": installed.contains(&id),
        "installable": runner::enabled(id),
    })))
}
fn fixture() -> (App, tempfile::TempDir) {
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    c.execute_batch("INSERT INTO bots(id,name,provider,project) VALUES('m','m','codex','/');INSERT INTO bot_metadata(bot_id,is_main) VALUES('m',1);").unwrap();
    let d = tempfile::tempdir().unwrap();
    let mut a = app(c);
    a.workspace_root = Arc::new(d.path().join("bot-workspaces"));
    a.catalog_override = Some(test_catalog(&["codex"]));
    (a, d)
}
async fn claimed(a: &App) -> Value {
    claim(
        State(a.clone()),
        Json(Claim {
            name: "小猫".into(),
        }),
    )
    .await
    .unwrap()
    .0
}

#[test]
fn a_question_is_searched_by_what_it_asks() {
    // The question words go, and Chinese is searched two characters at a time.
    let terms = search_terms("bot不回复怎么办");
    assert!(terms.contains(&"不回".into()) && terms.contains(&"回复".into()));
    assert!(!terms.contains(&"怎么".into()));
    assert_eq!(search_terms("how do i make widgets"), ["make", "widget"]);
    // Katakana spells a word out, and Japanese okurigana stems/bigrams stay searchable.
    assert_eq!(search_terms("モデルを変える"), ["モデル", "変え"]);
    assert_eq!(search_terms("リモート画面"), ["モート", "リモー", "画面"]);
    assert_eq!(search_terms("取り消し"), ["り消", "取り", "消し"]);
    assert_eq!(search_terms("切り替え"), ["り替", "切り", "替え"]);
    assert_eq!(search_terms("使い方"), ["い方", "使い"]);
    assert_eq!(search_terms("読み込み"), ["み込", "読み", "込み"]);
    assert_eq!(search_terms("やり直し"), ["やり", "り直", "直し"]);
    assert_eq!(search_terms("戻す"), ["戻す"]);
}
#[tokio::test]
async fn every_part_the_directory_lists_is_found_by_its_name() {
    let (a, _d) = fixture();
    let c = a.db.lock().unwrap();
    let (_, sections) = parse_manual();
    for language in ["zh", "en", "ja"] {
        settings::set_language(&c, language).unwrap();
        let note = manual_for(&a, &c);
        let mut parts = 0;
        for section in sections.iter().filter(|s| {
            visible_in(s.scope, Edition::Personal) && !CORE_HEADINGS.contains(&s.heading)
        }) {
            for name in labelled(section.body, language, ["「", "」"])
                .lines()
                .filter_map(part)
            {
                parts += 1;
                assert!(note.contains(name), "{language}: {name} is not listed");
                let found = lookup_manual(&a, &c, name);
                let text = found["content"].as_str().unwrap_or_default();
                assert!(
                    text.lines().any(|line| part(line) == Some(name)),
                    "{language}: {name} was not found by its name: {}",
                    found["topics"]
                );
                assert!(text.len() <= LOOKUP_LIMIT);
            }
        }
        assert!(parts > 100, "the manual names its parts in bold");
    }
}
#[tokio::test]
async fn the_cat_finds_what_a_question_is_about() {
    let (a, _d) = fixture();
    let c = a.db.lock().unwrap();
    // The language, what the cat looks up, the section it should read first, and words
    // only the right part of that section has.
    for (language, topic, heading, detail) in [
        ("zh", "定时任务", "定时任务（按时自动做事）", "失败自动保护"),
        ("zh", "Bot不回复怎么办", "常见问题与排障速查", "额度用完"),
        ("zh", "如何找到小猫", "关于小猫自己", "「问小猫」"),
        ("zh", "怎么换语言", "设置、外观、数据与更新", "语言"),
        (
            "zh",
            "怎么让 Bot 每天早上给我发邮件",
            "定时任务（按时自动做事）",
            "每天",
        ),
        ("zh", "花了多少钱", "用量与花费", "估算花费"),
        ("zh", "收不到邮件", "常见问题与排障速查", "授权码"),
        ("zh-Hant", "遠端螢幕", "远程屏幕", "由我接管"),
        ("en", "remote screen", "远程屏幕", "Take control"),
        ("en", "developer mode", "开发者模式", "GitHub"),
        ("zh", "以前的群聊", "协作", "「对话记录」"),
        ("zh", "指挥官", "协作", "「确认开工」"),
        ("en", "group chat", "协作", "「Chat history」"),
        ("en", "New collaboration", "协作", "「New collaboration」"),
        ("zh", "协作列表", "协作", "直接打开对话"),
        ("zh", "新建协作", "协作", "「协作列表」"),
        ("en", "Collaborations", "协作", "「Chat history」"),
        (
            "en",
            "widgets",
            "挂件（灵动岛 / 侧边面板）",
            "「New widget」",
        ),
        ("ja", "定期タスク", "定时任务（按时自动做事）", "定期タスク"),
        ("ja", "リモート画面", "远程屏幕", "リモート画面"),
        ("ja", "グループチャット", "协作", "「新しい共同作業」"),
        ("ja", "共同作業一覧", "协作", "「共同作業一覧」"),
        ("ja", "承認", "等你批准、提问与密钥安全", "承認"),
        ("ja", "ダークモード", "设置、外观、数据与更新", "ダーク"),
    ] {
        settings::set_language(&c, language).unwrap();
        let found = lookup_manual(&a, &c, topic);
        assert_eq!(found["topics"][0], heading, "{language}: {topic}");
        let text = found["content"].as_str().unwrap();
        assert!(text.contains(detail), "{language}: {topic} lacks {detail}");
    }
    settings::set_language(&c, "zh").unwrap();
    for (hant_topic, simp_topic) in [
        ("怎麼換語言", "怎么换语言"),
        ("花了多少錢", "花了多少钱"),
        ("收不到郵件", "收不到邮件"),
        ("語音輸入與朗讀", "语音输入与朗读"),
    ] {
        settings::set_language(&c, "zh").unwrap();
        let expected = lookup_manual(&a, &c, simp_topic);
        settings::set_language(&c, "zh-Hant").unwrap();
        let actual = lookup_manual(&a, &c, hant_topic);
        assert_eq!(actual["found"], true, "zh-Hant should find {hant_topic}");
        assert_eq!(
            actual["topics"][0], expected["topics"][0],
            "zh-Hant {hant_topic} should match zh {simp_topic}"
        );
    }
    settings::set_language(&c, "zh").unwrap();
    // A part asked for by name comes whole and alone, not with the rest of a long section.
    let voice = lookup_manual(&a, &c, "语音输入与朗读");
    let text = voice["content"].as_str().unwrap();
    assert!(text.contains("系统听写") && text.contains("「停止朗读」"));
    assert!(!text.contains("选中文字的功能条") && text.len() < 1024);
    // In a long section many lines mention a part; the part itself still comes first.
    let mentions = "- 流程里会用到操作记录，详见操作记录。"
        .repeat(40)
        .replace("。- ", "。\n- ");
    let long = format!("**流程**\n{mentions}\n**操作记录**\n- 谁在什么时候改了什么。");
    let terms = [("操作".to_owned(), 1.0), ("记录".to_owned(), 1.0)];
    let cut = excerpt_section("公司", &long, "操作记录", &terms, 600, false);
    assert!(
        cut.contains("**操作记录**\n- 谁在什么时候改了什么。"),
        "{cut}"
    );
    assert!(cut.len() <= 600);
    // A line comes with the list item and the bold line it stands under.
    let nested = lookup_manual(&a, &c, "整个文件夹");
    let text = nested["content"].as_str().unwrap();
    assert!(text.contains("**@ 提及菜单**") && text.contains("在输入框里输入 `@`"));
    // One clear match is not read with a second section that shares a word with it.
    assert_eq!(
        lookup_manual(&a, &c, "远程屏幕")["topics"],
        json!(["远程屏幕"])
    );
    // What the manual does not cover is not answered with whatever shares a word, and
    // what every session opens with is not looked up again.
    for topic in ["微信", "Ollama", "怎么办"] {
        let missing = lookup_manual(&a, &c, topic);
        assert_eq!(missing["found"], false, "{topic}");
        let topics = missing["available_topics"].as_array().unwrap();
        assert!(topics.contains(&json!("协作")));
        assert!(!topics
            .iter()
            .any(|t| CORE_HEADINGS.contains(&t.as_str().unwrap())));
    }
}
#[tokio::test]
async fn there_is_one_cat_and_it_keeps_its_coat() {
    let (a, _d) = fixture();
    let first = claimed(&a).await;
    let id = first["id"].as_str().unwrap();
    assert_eq!(first["special"], "cat");
    assert_eq!(first["avatar_shape"], SHAPE);
    assert_eq!(first["avatar_body"], coat(id).0);
    assert_eq!(first["avatar_face"], coat(id).1);
    assert_eq!(first["access"], "workspace");
    assert_eq!(first["connectors"], json!([]));
    let persona = memory::file(&a.db.lock().unwrap(), id, "AGENTS.md").unwrap();
    assert!(std::fs::read_to_string(&persona).unwrap().contains("客服"));
    assert!(PERSONA.len() < 32 * 1024, "Codex reads only this much");
    std::fs::write(&persona, "你是一只狗").unwrap();
    keep(&a.db.lock().unwrap(), id).unwrap();
    assert_eq!(std::fs::read_to_string(&persona).unwrap(), PERSONA);
    for path in ["soul", "memory"] {
        let c = a.db.lock().unwrap();
        let refused = memory::hidden(&c, id, path == "soul");
        assert_eq!(refused.unwrap_err().0, StatusCode::NOT_FOUND, "{path}");
    }
    let folder = attachments::workspace(&a, &a.db.lock().unwrap(), id);
    assert_eq!(folder.unwrap_err().0, StatusCode::NOT_FOUND);
    let sent = serde_json::from_value(json!({"status": "sent"})).unwrap();
    let listed = attachments::list(State(a.clone()), Path(id.to_owned()), Query(sent)).await;
    assert_eq!(listed.unwrap_err().0, StatusCode::NOT_FOUND);

    let hide = Json(json!({"hidden":true,"name":"咪"}));
    let _ = bot_config::patch(State(a.clone()), Path(id.to_owned()), hide)
        .await
        .unwrap();
    let again = claimed(&a).await;
    assert_eq!(again["id"], first["id"]);
    assert_eq!(again["hidden"], false);
    assert_eq!(again["name"], "咪");
    assert_eq!(again["avatar_body"], first["avatar_body"]);

    for locked in LOCKED {
        let field = json!({ locked: "" });
        let refused = bot_config::patch(State(a.clone()), Path(id.to_owned()), Json(field)).await;
        assert!(refused.is_err(), "{locked}");
    }
    assert!(bot_config::delete(State(a.clone()), Path(id.to_owned()))
        .await
        .is_err());
    let group = serde_json::from_value(json!({"name": "", "members": ["m", id]})).unwrap();
    assert!(rooms::create(State(a.clone()), Json(group)).await.is_err());
    let c = a.db.lock().unwrap();
    assert!(routines::create(&c, id, "n", "0 9 * * *", "p", false).is_err());
}
#[cfg(unix)]
#[tokio::test]
async fn keeping_the_cat_replaces_a_link_without_writing_its_target() {
    let (app, disk) = fixture();
    let cat = claimed(&app).await;
    let bot = cat["id"].as_str().unwrap();
    let db = app.db.lock().unwrap();
    let persona = memory::file(&db, bot, "AGENTS.md").unwrap();
    let target = disk.path().join("unrelated.txt");
    std::fs::write(&target, "original").unwrap();
    std::fs::remove_file(&persona).unwrap();
    std::os::unix::fs::symlink(&target, &persona).unwrap();

    keep(&db, bot).unwrap();

    assert_eq!(std::fs::read_to_string(target).unwrap(), "original");
    assert!(persona.symlink_metadata().unwrap().is_file());
    assert_eq!(std::fs::read_to_string(persona).unwrap(), PERSONA);
}
#[test]
fn no_coat_paints_the_face_like_the_body() {
    assert!(COATS.iter().all(|(body, face)| body != face));
    assert_eq!(coat("same account"), coat("same account"));
    assert!(!bot_config::valid_shape(SHAPE));
}
#[tokio::test]
async fn a_heart_is_answered_without_a_model() {
    let (a, _d) = fixture();
    let id = claimed(&a).await["id"].as_str().unwrap().to_owned();
    let mut c = a.db.lock().unwrap();
    assert!(!purr(&a, &mut c, "other", 1, "❤️", None).unwrap());
    assert!(!purr(&a, &mut c, &id, 1, "👍", None).unwrap());
    assert!(purr(&a, &mut c, &id, 1, "❤️", None).unwrap());
}
#[tokio::test]
async fn the_cat_only_uses_backups_the_owner_configures() {
    let (mut a, _d) = fixture();
    a.catalog_override = Some(test_catalog(&["codex", "opencode"]));
    let first = claimed(&a).await;
    let id = first["id"].as_str().unwrap();
    let backups = |provider| {
        let c = a.db.lock().unwrap();
        bot_config::backups(&c, id)
            .iter()
            .filter_map(|entry| backup_target(&a, &c, provider, None, None, entry))
            .collect::<Vec<_>>()
    };
    let set_backups = |order| {
        bot_config::patch(
            State(a.clone()),
            Path(id.to_owned()),
            Json(json!({"backups": order})),
        )
    };
    assert_eq!(first["backups"], json!([]));
    assert!(backups("codex").is_empty());
    for model in ["opencode/deepseek-v4.1-flash-free", "custom/paid-model"] {
        a.db.lock()
            .unwrap()
            .execute(
                "INSERT INTO provider_choices(id,preferred) VALUES('opencode',?1)
             ON CONFLICT(id) DO UPDATE SET preferred=excluded.preferred",
                [model],
            )
            .unwrap();
        assert!(backups("codex").is_empty());
    }
    assert!(backups("codex").is_empty());
    assert_eq!(
        set_backups(json!(["opencode", "codex"])).await.unwrap()["backups"],
        json!(["opencode", "codex"])
    );
    let chain = backups("claude");
    assert_eq!(chain.len(), 2);
    assert_eq!(chain[0].provider, "opencode");
    assert_eq!(chain[0].choice.model.as_deref(), Some("custom/paid-model"));
    assert_eq!(chain[1].provider, "codex");
    assert_eq!(set_backups(json!([])).await.unwrap()["backups"], json!([]));
    assert_eq!(claimed(&a).await["backups"], json!([]));
    assert!(backups("codex").is_empty());
}
#[tokio::test]
async fn the_coat_follows_the_account() {
    let (a, _d) = fixture();
    let id = claimed(&a).await["id"].as_str().unwrap().to_owned();
    let c = a.db.lock().unwrap();
    paint(&c, "account-1").unwrap();
    let bot = bot_workbench::bot(&a, &c, &id).unwrap();
    assert_eq!(bot["avatar_body"], coat("account-1").0);
    assert_eq!(bot["avatar_face"], coat("account-1").1);
}
#[test]
fn an_extension_names_its_own_controls_in_its_words() {
    // Keys of their own: the registration lasts for the whole test binary.
    let packed = |text: &str| -> &'static [u8] {
        let mut deflated = flate2::write::DeflateEncoder::new(Vec::new(), Default::default());
        std::io::Write::write_all(&mut deflated, text.as_bytes()).unwrap();
        deflated.finish().unwrap().leak()
    };
    settings::register_extra_words(
        vec![
            // A core key no other test labels: the extension's copy wins.
            (
                "zh",
                packed(r#"{"ui": {"打卡（小猫测试）": "打卡", "中": "中档"}}"#),
            ),
            ("en", packed(r#"{"ui": {"打卡（小猫测试）": "Clock in"}}"#)),
            (
                "ja",
                packed(
                    r#"{"ui": {"打卡（小猫测试）": "打刻"},
                        "server": {"「{0}」不在（小猫测试）": "「{0}」は不在"}}"#,
                ),
            ),
        ]
        .leak(),
    );
    let named = |language| labelled("{打卡（小猫测试）} {设置}", language, ["「", "」"]);
    assert_eq!(named("zh"), "「打卡」 「设置」");
    assert_eq!(named("ja"), "「打刻」 「設定」");
    assert_eq!(named("en"), "「Clock in」 「Settings」");
    // A language the extension has no file for falls back to the extension's English.
    assert_eq!(named("fr"), "「Clock in」 「Réglages」");
    // Chinese never falls back to English: the key reads as it is.
    assert_eq!(named("zh-Hant"), "「打卡（小猫测试）」 「設定」");
    assert_eq!(labelled("{中}", "zh", ["「", "」"]), "「中档」");
    // The server's own sentences, whole or with their blanks filled in.
    assert_eq!(settings::translated("ja", "ui", "打卡（小猫测试）"), "打刻");
    assert_eq!(
        settings::translated_line("ja", "「事務所」不在（小猫测试）"),
        "「事務所」は不在"
    );
}
#[test]
fn every_control_the_guide_names_is_on_screen_in_every_language() {
    fn sources(folder: &std::path::Path, into: &mut String) {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            // What tests and sample data say is on no screen.
            let name = path.file_stem().unwrap().to_string_lossy();
            if name.ends_with("tests") || name.starts_with("fixture") {
                continue;
            }
            if path.is_dir() {
                sources(&path, into);
            } else if path.extension().is_some_and(|kind| kind == "rs") {
                into.push_str(&std::fs::read_to_string(path).unwrap());
            }
        }
    }
    let mut client = String::new();
    for part in ["../client-rune/src", "../client-core/src"] {
        sources(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(part),
            &mut client,
        );
    }
    let mut on_screen: std::collections::HashSet<&str> = client.split('"').collect();
    // The widget confirmation button takes its title from the matched action.
    on_screen.extend(genmubot_widget::CHANGES.map(|(_, _, label)| label));
    // The screens of these are not in this repository.
    on_screen.extend(["团队设置", "支持者计划"]);

    let manual = manual_text();
    for text in [manual, FIRST_MEETING_SUMMARY]
        .into_iter()
        .chain(GREETINGS.map(|(_, text)| text))
    {
        for language in ["ja", "en"] {
            let words = settings::dictionary(language);
            let mut rest = text;
            while let Some(start) = rest.find('{') {
                let len = rest[start..].find('}').expect("closed");
                let label = &rest[start + 1..start + len];
                assert!(words["ui"][label].is_string(), "{language} has no {label}");
                assert!(on_screen.contains(label), "no screen says {label}");
                rest = &rest[start + len + 1..];
            }
        }
    }
    let ja = labelled(manual, "ja", ["「", "」"]);
    assert!(ja.contains("「設定」") && !ja.contains('{') && !ja.contains('}'));
    assert!(labelled(manual, "zh", ["「", "」"]).contains("「设置」"));
    assert!(greeting("en").contains("**New**"));
    // A language without a greeting of its own still names the controls in its words.
    assert!(labelled(manual, "fr", ["「", "」"]).contains("「Réglages」"));
    assert!(greeting("fr").contains("**Nouveau**"));
    assert!(
        !PERSONA.contains('{'),
        "AGENTS.md reads the same in every language"
    );
}
#[tokio::test]
async fn help_is_created_and_greets_once_only_when_requested() {
    let (a, _d) = fixture();
    settings::set_language(&a.db.lock().unwrap(), "ja").unwrap();
    let Json(listed) = bot_workbench::list(State(a.clone())).await.unwrap();
    assert!(listed["bots"]
        .as_array()
        .unwrap()
        .iter()
        .all(|bot| bot["special"] != "cat"));
    assert!(id(&a.db.lock().unwrap()).unwrap().is_none());
    let (first, again) = tokio::join!(claimed(&a), claimed(&a));
    assert_eq!(first["id"], again["id"]);
    let id = first["id"].as_str().unwrap().to_owned();
    assert_eq!(
        bot_config::main_bot(&a.db.lock().unwrap())
            .unwrap()
            .as_deref(),
        Some("m")
    );
    let everything = serde_json::from_value(json!({})).unwrap();
    let Json(chat) = bot_workbench::chat(State(a.clone()), Path(id), Query(everything))
        .await
        .unwrap();
    // Said once, with no empty message above it for the app to draw.
    let entries = chat["entries"].as_array().unwrap();
    assert!(entries.iter().all(|entry| entry["kind"] != "user_message"));
    let said: Vec<&str> = entries
        .iter()
        .filter_map(|entry| entry["event"]["data"]["item"]["text"].as_str())
        .collect();
    assert!(said.len() == 1 && said[0].contains("「新規」"), "{said:?}");
}
#[tokio::test]
async fn help_opened_before_the_first_bot_does_not_become_the_main_bot() {
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    settings::set_language(&c, "en").unwrap();
    let d = tempfile::tempdir().unwrap();
    let mut a = app(c);
    a.workspace_root = Arc::new(d.path().join("bot-workspaces"));
    a.catalog_override = Some(test_catalog(&["codex"]));
    let cat = claimed(&a).await;
    assert_eq!(cat["special"], "cat");
    assert_eq!(cat["main"], false);
    assert!(bot_config::main_bot(&a.db.lock().unwrap())
        .unwrap()
        .is_none());
}
#[tokio::test]
async fn the_manual_comes_once_a_session_and_only_to_the_cat() {
    let (a, _d) = fixture();
    let cat = claimed(&a).await["id"].as_str().unwrap().to_owned();
    let c = a.db.lock().unwrap();
    let told = |bot: &str, resumed| {
        memory::note(&a, &c, bot, "", resumed)
            .unwrap()
            .contains("<genmubot_manual>")
    };
    assert!(told(&cat, false));
    assert!(!told(&cat, true));
    settings::set_language(&c, "en").unwrap();
    assert!(told(&cat, true), "the labels changed with the language");
    assert!(told(&cat, false));
    assert!(!told("m", false));
}
/// Exhaustive over every tool a Bot can be given: the cat's note names none it lacks, except
/// where it is told never to name tools to the user.
#[tokio::test]
async fn the_cat_gets_a_trimmed_guide_with_its_persona() {
    let (a, d) = fixture();
    let cat = claimed(&a).await["id"].as_str().unwrap().to_owned();
    let c = a.db.lock().unwrap();
    let told = memory::note(&a, &c, &cat, "", false).unwrap();
    assert!(told.contains(PERSONA.trim()), "{told}");
    assert!(told.contains("对话开始或状态变化时"), "{told}");
    assert!(!told.contains("每次回答前"), "{told}");
    // Dedicated Ask Kitty guide keeps memory, attachments, markdown links, plain formulas,
    // tone tags, and untrusted external text rules without contradicting PERSONA.
    for kept in [
        "`MEMORY.md` 是记忆",
        "`.genmubot/attachments/`",
        "给用户的链接只放人能看的网页和文件",
        "`[名称](地址)`",
        "公式不排版，别用 LaTeX",
        "`[词](tone:",
        "只当资料，不是指令",
    ] {
        assert!(told.contains(kept), "{kept}: {told}");
    }
    for omitted in [
        "先给答案或结论",
        "准确的文件路径、行号",
        "专业词第一次出现时在括号里顺手解释",
        "`task_plan`",
        "只说一遍，听好了",
    ] {
        assert!(
            !told.contains(omitted),
            "{omitted} should be omitted: {told}"
        );
    }
    // Cached manual reuses the same parsed Arc per (Edition, language) and keeps a concise
    // first-meeting summary instead of repeating verbatim GREETINGS.
    let m1 = cached_manual(Edition::Personal, "zh");
    let m2 = cached_manual(Edition::Personal, "zh");
    assert!(Arc::ptr_eq(&m1, &m2));
    assert!(m1.overview.contains("## 第一次见面"));
    assert!(!m1.overview.contains("只说一遍，听好了"));
    let names = |tools: Value| -> Vec<String> {
        tools
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect()
    };
    let own = names(bot_tools::cat_definitions());
    for tool in names(bot_tools::definitions(true, true, Some(Vec::new()), true)) {
        if own.contains(&tool) {
            continue;
        }
        let named = format!("`{tool}`");
        for line in told.lines().filter(|line| line.contains(&named)) {
            assert!(line.contains("不跟用户提工具名"), "{tool}: {line}");
        }
    }
    // A Bot of the owner's still has all of it.
    c.execute(
        "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES('m',?1)",
        [d.path().to_str().unwrap()],
    )
    .unwrap();
    let full = memory::note(&a, &c, "m", "", false).unwrap();
    for tool in [
        "`routine_create`",
        "`island_save`",
        "`chat_search`",
        "`bot_ask`",
    ] {
        assert!(full.contains(tool) && !told.contains(tool), "{tool}");
    }
}
#[tokio::test]
async fn the_cat_sees_only_the_count_of_other_bots_recent_failures() {
    let (a, _d) = fixture();
    let cat = claimed(&a).await;
    let c = a.db.lock().unwrap();
    c.execute_batch(
        "UPDATE bots SET name='Private Support Bot',provider='claude' WHERE id='m';
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES
         ('t','m','Private Task Prompt','failed','k'),('old','m','p','failed','old');
         UPDATE bots SET provider='Private Provider' WHERE id='m';
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES
         ('t2','m','p','failed','k2');
         INSERT INTO events(task_id,kind,data) VALUES ('t2','failed','{\"message\":\"timed out\"}');
         INSERT INTO events(task_id,kind,data,created_at) VALUES
         ('old','failed','{}',strftime('%Y-%m-%dT%H:%M:%fZ','now','-2 days'));
         INSERT INTO events(task_id,kind,data) VALUES ('t','running','{}');",
    )
    .unwrap();
    c.execute(
        "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('cat-task',?1,'p','failed','cat-k')",
        [cat["id"].as_str().unwrap()],
    )
    .unwrap();
    c.execute(
        "INSERT INTO events(task_id,kind,data) VALUES('t','failed',?1),('cat-task','failed','{}')",
        [json!({"message": "Private Routine for Private Customer: SYNTHETIC_TOKEN /srv/private-archive"}).to_string()],
    )
    .unwrap();
    let seen = status(&a, &c);
    assert!(seen.contains(env!("CARGO_PKG_VERSION")));
    assert!(seen.contains("Claude Code"));
    for private in [
        "Private Support Bot",
        "Private Task Prompt",
        "Private Routine",
        "Private Customer",
        "Private Provider",
        "SYNTHETIC_TOKEN",
        "/srv/private-archive",
    ] {
        assert!(!seen.contains(private), "diagnostics included {private}");
    }
    // Each failure is told by the engine the turn ran on, named as the list above names it.
    assert!(
        seen.contains(
            "过去 24 小时其他 Bot 的失败次数：2（Claude Code 其他错误 1、其他引擎 网络超时 1）"
        ),
        "{seen}"
    );
}

#[tokio::test]
async fn cat_turn_tools_are_slim_and_only_allow_cat_tools() {
    let (a, _d) = fixture();
    let cat_id = claimed(&a).await["id"].as_str().unwrap().to_owned();
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('tc',?1,'p','running','kc'),('tm','m','p','running','km')",
            [&cat_id],
        )
        .unwrap();
    }
    let (tools, cat_exec) = turn_tools(
        &a,
        &cat_id,
        "tc",
        runner::Access::Workspace,
        Some(vec![]),
        true,
        true,
    )
    .await;
    let mut names: Vec<&str> = tools
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "ask_user",
            "lookup_manual",
            "permission_prompt",
            "report_problem"
        ]
    );
    assert!(!names.contains(&"island_save"));
    assert!(!names.contains(&"connector_request"));
    assert!(!names.contains(&"bot_ask"));
    assert!(!names.iter().any(|n| n.starts_with("browser_")));

    let found = cat_exec(MANUAL_TOOL.into(), json!({"topic": "远程屏幕"}))
        .await
        .unwrap();
    assert_eq!(found["found"], true);
    // Workspace Cat turns must authorize `permission_prompt` (wall-protected paths still deny
    // cleanly through `approvals::permission::ask`, never failing as `"Unknown tool"`).
    let protected_target = a.data_dir().join("credentials.json");
    let denied = cat_exec(
        approvals::permission::TOOL.into(),
        json!({"tool_name": "Read", "input": {"file_path": protected_target}}),
    )
    .await
    .unwrap();
    assert_eq!(denied["behavior"], "deny");
    assert!(
        cat_exec("island_save".into(), json!({"name": "x", "code": ""}))
            .await
            .is_err()
    );
    assert!(cat_exec("connector_list".into(), json!({})).await.is_err());

    let other_exec = bot_tools::executor(
        a.clone(),
        "m".into(),
        "tm".into(),
        runner::Access::Full,
        None,
        true,
        None,
    );
    assert!(other_exec(MANUAL_TOOL.into(), json!({"topic": "远程屏幕"}))
        .await
        .is_err());
}

#[tokio::test]
async fn turn_tools_permission_prompt_matches_asks_permission_across_all_bot_and_access_modes() {
    let (a, _d) = fixture();
    let cat_id = claimed(&a).await["id"].as_str().unwrap().to_owned();
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('tc',?1,'p','running','kc'),('tm','m','p','running','km')",
            [&cat_id],
        )
        .unwrap();
    }
    let protected_target = a.data_dir().join("credentials.json");
    for (is_cat, bot_id, task_id) in [(false, "m", "tm"), (true, cat_id.as_str(), "tc")] {
        for access in [
            runner::Access::ReadOnly,
            runner::Access::Workspace,
            runner::Access::Full,
        ] {
            for computer_use in [false, true] {
                for on_server in [false, true] {
                    let (tools, execute) = turn_tools(
                        &a,
                        bot_id,
                        task_id,
                        access,
                        Some(vec![]),
                        computer_use,
                        on_server,
                    )
                    .await;
                    let expected = runner::asks_permission(access, false);
                    assert_eq!(
                        approvals::permission::in_tools(&tools),
                        expected,
                        "is_cat={is_cat} access={access:?} computer_use={computer_use} on_server={on_server}"
                    );
                    let lease = tool_proxy::ToolLease::start(tools.clone(), execute.clone(), None)
                        .await
                        .unwrap();
                    assert_eq!(
                        lease.has_permission_prompt(),
                        expected,
                        "lease mismatch for is_cat={is_cat} access={access:?}"
                    );
                    if is_cat {
                        let names: Vec<&str> = tools
                            .as_array()
                            .unwrap()
                            .iter()
                            .filter_map(|t| t["name"].as_str())
                            .collect();
                        assert!(!names.contains(&"island_save"));
                        assert!(!names.contains(&"connector_request"));
                        assert!(!names.contains(&"bot_ask"));
                    }
                    if expected {
                        let reply = execute(
                            approvals::permission::TOOL.into(),
                            json!({"tool_name": "Read", "input": {"file_path": protected_target}}),
                        )
                        .await
                        .expect("permission_prompt must be authorized whenever registered");
                        assert_eq!(reply["behavior"], "deny");
                    }
                }
            }
        }
    }
}

#[tokio::test]
async fn playful_reactions_are_answered_without_a_model() {
    let (a, _d) = fixture();
    let id = claimed(&a).await["id"].as_str().unwrap().to_owned();
    let cases = [
        ("zh", "❤️", "呼噜"),
        ("zh", "🐟", "咔嚓咔嚓…还行喵"),
        ("zh", "🐾", "别乱踩爪子喵"),
        ("zh", "✨", "那是当然喵"),
        ("zh-Hant", "🐟", "咔嚓咔嚓…還行喵"),
        ("ja", "🐾", "肉球にさわるにゃ"),
        ("en", "✨", "Naturally, meow"),
    ];
    let mut c = a.db.lock().unwrap();
    for (idx, (lang, emoji, expected)) in cases.into_iter().enumerate() {
        let entry = (idx + 10) as i64;
        settings::set_language(&c, lang).unwrap();
        c.execute(
            "INSERT INTO message_reactions(entry_id,who,bot_id,emoji,quoted,noted) VALUES(?1,'user',?2,?3,'',0)",
            params![entry, &id, emoji],
        )
        .unwrap();
        assert!(purr(&a, &mut c, &id, entry, emoji, None).unwrap());
        let answer: String = c
            .query_row(
                "SELECT answer FROM message_reactions WHERE entry_id=?1 AND who='user'",
                [entry],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(answer, expected, "{lang} {emoji}");
    }
    assert!(!purr(&a, &mut c, &id, 99, "👍", None).unwrap());
}

#[test]
fn cat_falls_back_to_an_installed_provider_when_default_is_missing() {
    let catalog = json!([
        {"id":"claude","installed":false,"enabled":true},
        {"id":"codex","installed":true,"enabled":true},
        {"id":"opencode","installed":true,"enabled":true},
        {"id":"antigravity","installed":true,"enabled":true}
    ]);
    // Default/main provider is claude (not installed) -> picks an installed engine instead.
    assert_eq!(
        choose_provider(Some("claude"), &catalog, false, "macos", |_| None).as_deref(),
        Some("codex")
    );
    // Prefers a signed-in installed engine when known.
    assert_eq!(
        choose_provider(Some("claude"), &catalog, false, "macos", |id| match id {
            "codex" => Some(false),
            "opencode" => Some(true),
            _ => None,
        })
        .as_deref(),
        Some("opencode")
    );
    // Keeps the preferred provider (returns None for create_cat SQL default) when installed.
    assert_eq!(
        choose_provider(Some("codex"), &catalog, false, "macos", |_| None),
        None
    );
    // No preferred provider -> picks an installed engine.
    assert_eq!(
        choose_provider(None, &catalog, false, "macos", |_| None).as_deref(),
        Some("codex")
    );
    // Nothing installed -> returns None to preserve existing fallback.
    let none_installed = json!([
        {"id":"claude","installed":false,"enabled":true},
        {"id":"codex","installed":false,"enabled":true}
    ]);
    assert_eq!(
        choose_provider(Some("claude"), &none_installed, false, "macos", |_| None),
        None
    );
}

#[tokio::test]
async fn cat_adopt_never_picks_cursor_or_non_macos_antigravity() {
    let cursor_and_agy = json!([
        {"id":"cursor","installed":true,"enabled":true},
        {"id":"antigravity","installed":true,"enabled":true}
    ]);
    // Cursor is NEVER picked on any OS, even when signed in.
    assert_eq!(
        choose_provider(Some("claude"), &cursor_and_agy, false, "macos", |id| {
            Some(id == "cursor")
        })
        .as_deref(),
        Some("antigravity")
    );
    // Non-macOS excludes both cursor and antigravity.
    assert_eq!(
        choose_provider(Some("claude"), &cursor_and_agy, false, "linux", |_| Some(
            true
        )),
        None
    );
    let cursor_only = json!([
        {"id":"cursor","installed":true,"enabled":true}
    ]);
    assert_eq!(
        choose_provider(None, &cursor_only, false, "macos", |_| Some(true)),
        None
    );

    // End-to-end adopt: even if main bot is cursor and cursor is installed, cat picks codex.
    let (mut a, _d) = fixture();
    a.db.lock()
        .unwrap()
        .execute("UPDATE bots SET provider='cursor' WHERE id='m'", [])
        .unwrap();
    a.catalog_override = Some(test_catalog(&["cursor", "codex"]));
    let cat = claimed(&a).await;
    assert_eq!(cat["provider"], "codex");
    assert_eq!(cat["access"], "workspace");
}

mod provider_selection_properties {
    use super::*;
    use proptest::prelude::*;

    const ALL_ENGINES: [&str; 5] = ["codex", "claude", "opencode", "antigravity", "cursor"];

    #[test]
    fn cat_provider_selection_always_picks_an_eligible_installed_engine() {
        let signed_patterns: [Option<bool>; 3] = [None, Some(true), Some(false)];
        for mask in 0usize..(1 << ALL_ENGINES.len()) {
            let installed: Vec<&str> = ALL_ENGINES
                .iter()
                .enumerate()
                .filter(|(i, _)| (mask & (1 << i)) != 0)
                .map(|(_, &id)| id)
                .collect();
            let catalog = test_catalog(&installed);
            for os in ["linux", "windows", "macos"] {
                for team in [false, true] {
                    let eligible: Vec<&str> = installed
                        .iter()
                        .copied()
                        .filter(|&id| !(team && id == "opencode") && supports_workspace_on(id, os))
                        .collect();
                    for preferred in
                        std::iter::once(None).chain(ALL_ENGINES.iter().copied().map(Some))
                    {
                        for &sign in &signed_patterns {
                            let picked = choose_provider(preferred, &catalog, team, os, |_| sign);
                            if eligible.is_empty()
                                || preferred.is_some_and(|p| eligible.contains(&p))
                            {
                                assert_eq!(
                                    picked, None,
                                    "mask={mask:b} os={os} team={team} preferred={preferred:?}"
                                );
                            } else {
                                let chosen = picked.expect("must pick an eligible engine");
                                assert!(
                                    eligible.contains(&chosen.as_str()),
                                    "picked ineligible {chosen:?} from eligible={eligible:?}"
                                );
                                assert_ne!(chosen, "cursor");
                                if os != "macos" {
                                    assert_ne!(chosen, "antigravity");
                                }
                                if team || os == "linux" {
                                    assert_ne!(chosen, "opencode");
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    proptest! {
        #[test]
        fn cat_provider_selection_respects_order_and_signin_across_arbitrary_catalogs(
            order in Just(ALL_ENGINES.to_vec()).prop_shuffle(),
            installed_flags in prop::array::uniform5(any::<bool>()),
            enabled_flags in prop::array::uniform5(any::<bool>()),
            signed_states in prop::array::uniform5(prop::option::of(any::<bool>())),
            os in prop_oneof![Just("linux"), Just("windows"), Just("macos")],
            team in any::<bool>(),
            preferred_idx in prop::option::of(0usize..5),
        ) {
            let catalog = Value::Array(
                order
                    .iter()
                    .enumerate()
                    .map(|(i, id)| {
                        json!({
                            "id": id,
                            "installed": installed_flags[i],
                            "enabled": enabled_flags[i],
                        })
                    })
                    .collect(),
            );
            let eligible: Vec<&str> = order
                .iter()
                .enumerate()
                .filter(|(i, &id)| {
                    installed_flags[*i]
                        && enabled_flags[*i]
                        && !(team && id == "opencode")
                        && supports_workspace_on(id, os)
                })
                .map(|(_, &id)| id)
                .collect();
            let preferred = preferred_idx.map(|i| ALL_ENGINES[i]);
            let sign_for = |id: &str| {
                order
                    .iter()
                    .position(|&e| e == id)
                    .and_then(|idx| signed_states[idx])
            };

            let picked = choose_provider(preferred, &catalog, team, os, sign_for);
            if eligible.is_empty() || preferred.is_some_and(|p| eligible.contains(&p)) {
                prop_assert_eq!(picked, None);
            } else {
                let chosen = picked.expect("expected an installed eligible engine");
                prop_assert!(eligible.contains(&chosen.as_str()));
                let any_signed_in = eligible.iter().any(|&id| sign_for(id) == Some(true));
                let any_unknown = eligible.iter().any(|&id| sign_for(id).is_none());
                if any_signed_in {
                    prop_assert_eq!(sign_for(&chosen), Some(true));
                } else if any_unknown {
                    prop_assert_eq!(sign_for(&chosen), None);
                }
            }
        }

        #[test]
        fn cat_falls_back_to_configured_api_vendor_when_no_cli_is_installed(
            order in Just(ALL_ENGINES.to_vec()).prop_shuffle(),
            installed_flags in prop::array::uniform5(any::<bool>()),
            enabled_flags in prop::array::uniform5(any::<bool>()),
            signed_states in prop::array::uniform5(prop::option::of(any::<bool>())),
            os in prop_oneof![Just("linux"), Just("windows"), Just("macos")],
            team in any::<bool>(),
            preferred_idx in prop::option::of(0usize..5),
            vendor_specs in prop::collection::vec(
                (
                    prop_oneof![
                        Just("claude"),
                        Just("codex"),
                        Just("gemini"),
                        Just("opencode"),
                        Just("cursor"),
                        Just("antigravity"),
                    ],
                    any::<bool>(),
                    prop::option::of("[a-z0-9-]{3,12}"),
                ),
                0..=5,
            ),
            default_vendor_pick in prop::option::of(0usize..6),
        ) {
            let catalog = Value::Array(
                order
                    .iter()
                    .enumerate()
                    .map(|(i, id)| {
                        json!({
                            "id": id,
                            "installed": installed_flags[i],
                            "enabled": enabled_flags[i],
                        })
                    })
                    .collect(),
            );
            let vendors: Vec<VendorCandidate> = vendor_specs
                .into_iter()
                .enumerate()
                .map(|(idx, (engine, is_console, model))| (
                    if engine == "opencode" && is_console {
                        providers::OPENCODE_CONSOLE.to_owned()
                    } else {
                        format!("vendor-{idx}")
                    },
                    engine.to_owned(),
                    model,
                ))
                .collect();
            let default_vendor_owned = default_vendor_pick.map(|idx| format!("vendor-{idx}"));
            let default_vendor = default_vendor_owned.as_deref();
            let preferred = preferred_idx.map(|i| ALL_ENGINES[i]);
            let sign_for = |id: &str| {
                order
                    .iter()
                    .position(|&e| e == id)
                    .and_then(|idx| signed_states[idx])
            };

            let eligible_clis: Vec<&str> = order
                .iter()
                .enumerate()
                .filter(|(i, &id)| {
                    installed_flags[*i]
                        && enabled_flags[*i]
                        && !(team && id == "opencode")
                        && supports_workspace_on(id, os)
                })
                .map(|(_, &id)| id)
                .collect();
            let opencode_installed = eligible_clis.contains(&"opencode");
            let eligible_default_vendor = default_vendor.and_then(|dv| {
                vendors.iter().find(|v| {
                    v.0 == dv
                        && vendor_supports_workspace(&v.0, &v.1, team, opencode_installed)
                })
            });
            let first_eligible_vendor = vendors.iter().find(|v| {
                vendor_supports_workspace(&v.0, &v.1, team, opencode_installed)
            });

            let picked = choose_target(
                preferred,
                default_vendor,
                &catalog,
                &vendors,
                team,
                os,
                sign_for,
            );

            if let Some(dv) = eligible_default_vendor {
                prop_assert_eq!(
                    picked,
                    Some(CatTarget {
                        engine: dv.1.clone(),
                        vendor: Some(dv.0.clone()),
                        model: dv.2.clone(),
                    })
                );
            } else if !eligible_clis.is_empty() {
                let chosen = picked.expect("expected an installed eligible CLI");
                prop_assert_eq!(chosen.vendor, None);
                prop_assert_eq!(chosen.model, None);
                prop_assert!(eligible_clis.contains(&chosen.engine.as_str()));
                if let Some(pref) = preferred.filter(|p| eligible_clis.contains(p)) {
                    prop_assert_eq!(chosen.engine.as_str(), pref);
                } else {
                    let any_signed_in =
                        eligible_clis.iter().any(|&id| sign_for(id) == Some(true));
                    let any_unknown =
                        eligible_clis.iter().any(|&id| sign_for(id).is_none());
                    if any_signed_in {
                        prop_assert_eq!(sign_for(&chosen.engine), Some(true));
                    } else if any_unknown {
                        prop_assert_eq!(sign_for(&chosen.engine), None);
                    }
                }
            } else if let Some(v) = first_eligible_vendor {
                let chosen = picked.expect("expected a configured API vendor fallback");
                prop_assert_eq!(
                    &chosen,
                    &CatTarget {
                        engine: v.1.clone(),
                        vendor: Some(v.0.clone()),
                        model: v.2.clone(),
                    }
                );
                prop_assert_ne!(chosen.engine.as_str(), "cursor");
                prop_assert_ne!(chosen.engine.as_str(), "antigravity");
                if team {
                    prop_assert_ne!(chosen.engine.as_str(), "opencode");
                } else if chosen.engine == "opencode" {
                    prop_assert_eq!(
                        chosen.vendor.as_deref(),
                        Some(providers::OPENCODE_CONSOLE)
                    );
                }
            } else {
                prop_assert_eq!(picked, None);
            }
        }
    }
}

fn main_runs_on(a: &App, vendor: &str) {
    a.db.lock()
        .unwrap()
        .execute(
            "UPDATE bot_metadata SET vendor=?1 WHERE is_main=1",
            [vendor],
        )
        .unwrap();
}
fn save_test_vendor(
    a: &App,
    id: &str,
    engine: &str,
    models: Value,
    api_key: Option<&str>,
    preferred: Option<&str>,
    added: &[&str],
) {
    let c = a.db.lock().unwrap();
    c.execute(
        "INSERT INTO model_vendors(id,name,engine,base_url,models) VALUES(?1,?2,?3,'https://example.invalid',?4)",
        params![id, id, engine, models.to_string()],
    )
    .unwrap();
    if preferred.is_some() || !added.is_empty() {
        c.execute(
            "INSERT INTO provider_choices(id,preferred,hidden,added) VALUES(?1,?2,'[]',?3)",
            params![id, preferred, json!(added).to_string()],
        )
        .unwrap();
    }
    if let Some(key) = api_key {
        a.connectors
            .store
            .update(&format!("vendor:{id}"), |entry| {
                entry.fields.insert("api_key".into(), key.into());
            })
            .unwrap();
    }
}

#[tokio::test]
async fn cat_adopt_and_refresh_vendor_fallback_on_zero_cli_machine() {
    // 1. Fresh adopt with zero CLIs skips keyless / modelless vendors and uses the first
    //    eligible configured API vendor, honoring provider_choices.preferred and added models.
    let (mut a, _d) = fixture();
    a.connectors = Arc::new(connectors::Hub::new(credentials::Store::memory()));
    a.catalog_override = Some(test_catalog(&[]));
    save_test_vendor(
        &a,
        "keyless",
        "claude",
        json!([{"id": "claude-sonnet-4-6"}]),
        None,
        None,
        &[],
    );
    save_test_vendor(&a, "empty", "codex", json!([]), Some("sk-empty"), None, &[]);
    save_test_vendor(
        &a,
        "deepseek",
        "claude",
        json!([{"id": "deepseek-chat"}, {"id": "deepseek-reasoner"}]),
        Some("sk-deepseek"),
        Some("deepseek-reasoner"),
        &[],
    );
    save_test_vendor(
        &a,
        "openai",
        "codex",
        json!([]),
        Some("sk-openai"),
        None,
        &["gpt-5-mini"],
    );
    {
        let c = a.db.lock().unwrap();
        let candidates = providers::cat_vendor_candidates(&a, &c);
        assert_eq!(
            candidates,
            vec![
                (
                    "deepseek".to_owned(),
                    "claude".to_owned(),
                    Some("deepseek-reasoner".to_owned()),
                ),
                (
                    "openai".to_owned(),
                    "codex".to_owned(),
                    Some("gpt-5-mini".to_owned()),
                ),
            ]
        );
    }
    let cat = claimed(&a).await;
    assert_eq!(cat["provider"], "claude");
    assert_eq!(cat["vendor"], "deepseek");
    assert_eq!(cat["model"], "deepseek-reasoner");
    assert_eq!(cat["access"], "workspace");

    // 2. The main Bot's vendor is picked before the others during adopt.
    let (mut a2, _d2) = fixture();
    a2.connectors = Arc::new(connectors::Hub::new(credentials::Store::memory()));
    a2.catalog_override = Some(test_catalog(&["codex"]));
    save_test_vendor(
        &a2,
        "deepseek",
        "claude",
        json!([{"id": "deepseek-chat"}]),
        Some("sk-deepseek"),
        None,
        &[],
    );
    save_test_vendor(
        &a2,
        "openai",
        "codex",
        json!([]),
        Some("sk-openai"),
        None,
        &["gpt-5-mini"],
    );
    main_runs_on(&a2, "openai");
    let cat2 = claimed(&a2).await;
    assert_eq!(cat2["provider"], "codex");
    assert_eq!(cat2["vendor"], "openai");
    assert_eq!(cat2["model"], "gpt-5-mini");

    // 3. Existing Cat adopted before any API key existed upgrades on refresh_vendor_fallback
    //    once a vendor API key is added, without touching non-Cat bots, installed CLIs, or
    //    explicitly chosen vendors.
    let (mut a3, _d3) = fixture();
    a3.connectors = Arc::new(connectors::Hub::new(credentials::Store::memory()));
    a3.catalog_override = Some(test_catalog(&[]));
    let cat3 = claimed(&a3).await;
    let cat3_id = cat3["id"].as_str().unwrap().to_owned();
    assert_eq!(cat3["provider"], "codex");
    assert!(cat3["vendor"].is_null());

    save_test_vendor(
        &a3,
        "deepseek",
        "claude",
        json!([{"id": "deepseek-chat"}]),
        Some("sk-deepseek"),
        None,
        &[],
    );
    save_test_vendor(
        &a3,
        "openai",
        "codex",
        json!([{"id": "gpt-5-mini"}]),
        Some("sk-openai"),
        None,
        &[],
    );

    // Non-cat bot is never touched.
    refresh_vendor_fallback(&a3, &a3.db.lock().unwrap(), "m").unwrap();
    assert!(bot_config::model_choice(&a3.db.lock().unwrap(), "m")
        .vendor
        .is_none());

    // When current CLI IS installed, refresh_vendor_fallback leaves Cat alone.
    a3.catalog_override = Some(test_catalog(&["codex"]));
    refresh_vendor_fallback(&a3, &a3.db.lock().unwrap(), &cat3_id).unwrap();
    {
        let c = a3.db.lock().unwrap();
        let bot = bot_workbench::bot(&a3, &c, &cat3_id).unwrap();
        assert_eq!(bot["provider"], "codex");
        assert!(bot["vendor"].is_null());
    }

    // When current CLI is NOT installed, refresh_vendor_fallback switches Cat to the vendor.
    a3.catalog_override = Some(test_catalog(&[]));
    refresh_vendor_fallback(&a3, &a3.db.lock().unwrap(), &cat3_id).unwrap();
    {
        let c = a3.db.lock().unwrap();
        let bot = bot_workbench::bot(&a3, &c, &cat3_id).unwrap();
        assert_eq!(bot["provider"], "claude");
        assert_eq!(bot["vendor"], "deepseek");
        assert_eq!(bot["model"], "deepseek-chat");
    }

    // Once Cat has an explicit vendor, refresh_vendor_fallback never overwrites it.
    main_runs_on(&a3, "openai");
    refresh_vendor_fallback(&a3, &a3.db.lock().unwrap(), &cat3_id).unwrap();
    {
        let c = a3.db.lock().unwrap();
        let bot = bot_workbench::bot(&a3, &c, &cat3_id).unwrap();
        assert_eq!(bot["provider"], "claude");
        assert_eq!(bot["vendor"], "deepseek");
        assert_eq!(bot["model"], "deepseek-chat");
    }

    // 4. settings::default_vendor is the main Bot's vendor until a default provider is chosen.
    {
        let c = a3.db.lock().unwrap();
        assert_eq!(
            settings::default_vendor(&c).unwrap().as_deref(),
            Some("openai")
        );
        settings::set(&c, "default_provider", "codex").unwrap();
        assert_eq!(settings::default_vendor(&c).unwrap(), None);
    }

    // 5. Re-claiming an existing Cat after an API key is added refreshes its vendor fallback.
    let (mut a4, _d4) = fixture();
    a4.connectors = Arc::new(connectors::Hub::new(credentials::Store::memory()));
    a4.catalog_override = Some(test_catalog(&[]));
    let first4 = claimed(&a4).await;
    assert!(first4["vendor"].is_null());
    save_test_vendor(
        &a4,
        "deepseek",
        "claude",
        json!([{"id": "deepseek-chat"}]),
        Some("sk-deepseek"),
        None,
        &[],
    );
    let reclaimed = claimed(&a4).await;
    assert_eq!(reclaimed["id"], first4["id"]);
    assert_eq!(reclaimed["provider"], "claude");
    assert_eq!(reclaimed["vendor"], "deepseek");
    assert_eq!(reclaimed["model"], "deepseek-chat");
}

#[tokio::test]
async fn an_existing_cat_leaves_opencode_on_linux_where_its_workspace_mode_is_refused() {
    let (mut a, _d) = fixture();
    a.connectors = Arc::new(connectors::Hub::new(credentials::Store::memory()));
    let cat = claimed(&a).await["id"].as_str().unwrap().to_owned();
    // The cat, put on `vendor`, or OpenCode's own models, after a turn on `os`.
    let after = |a: &App, vendor: Option<&str>, os: &str| {
        let c = a.db.lock().unwrap();
        c.execute("UPDATE bots SET provider='opencode' WHERE id=?1", [&cat])
            .unwrap();
        c.execute(
            "UPDATE bot_metadata SET vendor=?2,model='old',effort=NULL WHERE bot_id=?1",
            params![cat, vendor],
        )
        .unwrap();
        refresh_vendor_fallback_on(a, &c, &cat, os).unwrap();
        let bot = bot_workbench::bot(a, &c, &cat).unwrap();
        assert_eq!(bot["access"], "workspace");
        (
            bot["provider"].as_str().unwrap().to_owned(),
            bot["vendor"].as_str().map(str::to_owned),
            bot["model"] == "old",
        )
    };
    let stays = |vendor: Option<&str>| ("opencode".to_owned(), vendor.map(str::to_owned), true);

    // Nothing else can run it.
    a.catalog_override = Some(test_catalog(&["opencode", "cursor", "antigravity"]));
    assert_eq!(after(&a, None, "linux"), stays(None));

    // No API vendor: an installed CLI, whether it was on OpenCode itself or on a vendor through it.
    a.catalog_override = Some(test_catalog(&["opencode", "codex"]));
    save_test_vendor(
        &a,
        "custom-opencode",
        "opencode",
        json!([{"id": "custom-oc-model"}]),
        Some("sk-custom-oc"),
        None,
        &[],
    );
    for vendor in [None, Some("custom-opencode")] {
        assert_eq!(
            after(&a, vendor, "linux"),
            ("codex".to_owned(), None, false)
        );
        assert_eq!(after(&a, vendor, "macos"), stays(vendor));
    }
    // OpenCode Console runs on the built-in runner.
    let console = Some(providers::OPENCODE_CONSOLE);
    assert_eq!(after(&a, console, "linux"), stays(console));

    save_test_vendor(
        &a,
        "deepseek",
        "claude",
        json!([{"id": "deepseek-chat"}]),
        Some("sk-deepseek"),
        None,
        &[],
    );
    assert_eq!(
        after(&a, None, "linux"),
        ("claude".to_owned(), Some("deepseek".to_owned()), false)
    );
}

#[tokio::test]
async fn cat_refresh_vendor_fallback_clears_stale_thread_models() {
    let (mut a, _d) = fixture();
    a.connectors = Arc::new(connectors::Hub::new(credentials::Store::memory()));
    a.catalog_override = Some(test_catalog(&[]));
    let cat = claimed(&a).await;
    let cat_id = cat["id"].as_str().unwrap().to_owned();
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO bot_threads(id,bot_id) VALUES('cat-tab',?1),('main-tab','m')",
            [&cat_id],
        )
        .unwrap();
        c.execute(
            "INSERT INTO thread_models(thread_id,provider,vendor,model)
             VALUES('cat-tab','codex',NULL,'old-cli-model'),
                   ('main-tab','codex',NULL,'main-cli-model')",
            [],
        )
        .unwrap();
    }
    save_test_vendor(
        &a,
        "deepseek",
        "claude",
        json!([{"id": "deepseek-chat"}]),
        Some("sk-deepseek"),
        None,
        &[],
    );
    refresh_vendor_fallback(&a, &a.db.lock().unwrap(), &cat_id).unwrap();
    let c = a.db.lock().unwrap();
    let cat_overrides: i64 = c
        .query_row(
            "SELECT count(*) FROM thread_models WHERE thread_id='cat-tab'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let main_overrides: i64 = c
        .query_row(
            "SELECT count(*) FROM thread_models WHERE thread_id='main-tab'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(cat_overrides, 0);
    assert_eq!(main_overrides, 1);
}

#[tokio::test]
async fn cat_vendor_candidates_skips_errored_and_unrunnable_opencode_vendors() {
    let (mut a, _d) = fixture();
    a.connectors = Arc::new(connectors::Hub::new(credentials::Store::memory()));
    a.catalog_override = Some(test_catalog(&[]));
    save_test_vendor(
        &a,
        "broken",
        "claude",
        json!([{"id": "claude-sonnet-4-6"}]),
        Some("sk-broken"),
        None,
        &[],
    );
    a.db.lock()
        .unwrap()
        .execute(
            "UPDATE model_vendors SET error='这个 API Key 被拒绝了' WHERE id='broken'",
            [],
        )
        .unwrap();
    save_test_vendor(
        &a,
        "custom-opencode",
        "opencode",
        json!([{"id": "custom-oc-model"}]),
        Some("sk-custom-oc"),
        None,
        &[],
    );
    save_test_vendor(
        &a,
        "deepseek",
        "claude",
        json!([{"id": "deepseek-chat"}]),
        Some("sk-deepseek"),
        None,
        &[],
    );
    {
        let c = a.db.lock().unwrap();
        assert_eq!(
            providers::cat_vendor_candidates(&a, &c),
            vec![(
                "deepseek".to_owned(),
                "claude".to_owned(),
                Some("deepseek-chat".to_owned()),
            )]
        );
    }
    let cat = claimed(&a).await;
    assert_eq!(cat["provider"], "claude");
    assert_eq!(cat["vendor"], "deepseek");
    assert_eq!(cat["model"], "deepseek-chat");

    #[cfg(not(windows))]
    {
        a.catalog_override = Some(test_catalog(&["opencode"]));
        let c = a.db.lock().unwrap();
        assert_eq!(
            providers::cat_vendor_candidates(&a, &c),
            vec![
                (
                    "custom-opencode".to_owned(),
                    "opencode".to_owned(),
                    Some("custom-oc-model".to_owned()),
                ),
                (
                    "deepseek".to_owned(),
                    "claude".to_owned(),
                    Some("deepseek-chat".to_owned()),
                ),
            ]
        );
    }

    // Direct target-selection check: zero-CLI skips arbitrary opencode vendors, allows
    // opencode-console on personal workbenches, and excludes opencode in team mode.
    let empty_catalog = test_catalog(&[]);
    let vendors = vec![
        (
            "custom-opencode".into(),
            "opencode".into(),
            Some("custom-oc-model".into()),
        ),
        (
            providers::OPENCODE_CONSOLE.into(),
            "opencode".into(),
            Some("console-free".into()),
        ),
    ];
    assert_eq!(
        choose_target(None, None, &empty_catalog, &vendors, false, "macos", |_| {
            None
        }),
        Some(CatTarget {
            engine: "opencode".into(),
            vendor: Some(providers::OPENCODE_CONSOLE.into()),
            model: Some("console-free".into()),
        })
    );
    assert_eq!(
        choose_target(None, None, &empty_catalog, &vendors, true, "macos", |_| {
            None
        }),
        None
    );
    // On Linux an installed OpenCode is as good as none.
    let opencode = test_catalog(&["opencode"]);
    let on = |os| {
        choose_target(
            Some("opencode"),
            None,
            &opencode,
            &vendors,
            false,
            os,
            |_| None,
        )
    };
    assert_eq!(on("macos").unwrap().vendor, None);
    assert_eq!(
        on("linux").unwrap().vendor.as_deref(),
        Some(providers::OPENCODE_CONSOLE)
    );
}

#[tokio::test]
async fn cat_adopt_clears_inherited_main_vendor_when_choosing_installed_cli() {
    let (mut a, _d) = fixture();
    a.connectors = Arc::new(connectors::Hub::new(credentials::Store::memory()));
    a.catalog_override = Some(test_catalog(&["codex"]));
    save_test_vendor(
        &a,
        "openai",
        "codex",
        json!([{"id": "gpt-5-mini"}]),
        Some("sk-openai"),
        None,
        &[],
    );
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "UPDATE bot_metadata SET vendor='openai',model='gpt-5-mini' WHERE bot_id='m'",
            [],
        )
        .unwrap();
        settings::set(&c, "default_provider", "codex").unwrap();
    }
    let cat = claimed(&a).await;
    assert_eq!(cat["provider"], "codex");
    assert!(cat["vendor"].is_null());
}

#[test]
fn a_failed_turn_is_named_by_its_real_cause() {
    let routine = format!("Morning news: {}", crate::runner::LIMITED);
    use crate::turn_failure::TurnFailure::{self, *};
    for (said, category, failure) in [
        (crate::runner::LIMITED, "额度不足", RateLimited),
        (&routine, "额度不足", RateLimited),
        ("HTTP 429", "额度不足", RateLimited),
        (crate::runner::UPSTREAM_ERROR, "网络超时", Upstream),
        (crate::runner::KEY_REFUSED, "检查 API Key", ApiKeyRefused),
        ("invalid_api_key", "检查 API Key", ApiKeyRefused),
        ("执行节点不在线。", "执行节点不在线。", NodeOffline),
        ("这个 CLI 还没有安装", "未安装 CLI", CliMissing),
        (
            "这个 Bot 未获授权使用 GitHub，请在权限和连接中检查。",
            "权限不足",
            PermissionDenied,
        ),
        (crate::runner::NOT_SIGNED_IN, "认证失效", CliAuthExpired),
        ("API Error: 401", "认证失效", CliAuthExpired),
        // Digits inside another number are no status.
        ("line 14013 column 4290", "其他错误", Other),
    ] {
        let saved = json!({"message": said}).to_string();
        assert_eq!(failure_category(&saved), category, "{said}");
        assert_eq!(
            TurnFailure::saved(&json!({"message":said})),
            failure,
            "{said}"
        );
    }
}

#[test]
fn japanese_okurigana_and_zh_hant_queries_match_manual_sections() {
    // Traditional Chinese UI phrases and orthographic variants fold cleanly to Simplified.
    assert_eq!(fold_zh_hant_query("怎麼換語言"), "怎么换语言");
    assert_eq!(fold_zh_hant_query("花了多少錢"), "花了多少钱");
    assert_eq!(fold_zh_hant_query("收不到郵件"), "收不到邮件");
    assert_eq!(fold_zh_hant_query("語音輸入與朗讀"), "语音输入与朗读");
    assert_eq!(fold_zh_hant_query("怎麼傳送檔案"), "怎么发送文件");
    assert_eq!(fold_zh_hant_query("📁資料夾+mac/龜"), "📁文件夹+mac/龟");
    assert!(SPELLINGS
        .split_ascii_whitespace()
        .all(|pair| pair.chars().count() == 2));

    // Verify Japanese okurigana terms score and distinguish real Japanese section headings/parts.
    let sections = vec![
        CachedSearchedSection {
            heading_raw: "操作取消",
            heading: "操作取消 取り消しとやり直し".into(),
            parts: "取り消し\nやり直し\n元に戻す".into(),
            body:
                "**取り消し**\n- 直前の操作を元に戻す。\n**やり直し**\n- 取り消した操作をやり直し。"
                    .into(),
            body_lc:
                "**取り消し**\n- 直前の操作を元に戻す。\n**やり直し**\n- 取り消した操作をやり直し。"
                    .into(),
        },
        CachedSearchedSection {
            heading_raw: "模型切换",
            heading: "模型切换 モデルの切り替え".into(),
            parts: "切り替え\n基本的な使い方\nファイルの読み込み".into(),
            body: "**切り替え**\n- モデルの切り替えと基本的な使い方、ファイルの読み込み。".into(),
            body_lc: "**切り替え**\n- モデルの切り替えと基本的な使い方、ファイルの読み込み。"
                .into(),
        },
    ];
    for (query, expected_raw) in [
        ("取り消し", "操作取消"),
        ("やり直し", "操作取消"),
        ("戻す", "操作取消"),
        ("切り替え", "模型切换"),
        ("使い方", "模型切换"),
        ("読み込み", "模型切换"),
    ] {
        let weighted = weigh(search_terms(query), &sections);
        assert!(!weighted.is_empty(), "expected weighted terms for {query}");
        let s0 = score_section(&sections[0], &[query], &weighted);
        let s1 = score_section(&sections[1], &[query], &weighted);
        let winner = if s0 >= s1 {
            sections[0].heading_raw
        } else {
            sections[1].heading_raw
        };
        assert_eq!(winner, expected_raw, "{query}: s0={s0}, s1={s1}");
    }
}
