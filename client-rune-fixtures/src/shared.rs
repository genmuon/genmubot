use super::rune_app::fixture_support::{answer_connector, open_mail_card, open_pull, show_island};
use super::rune_app::mail_operations;
use super::rune_app::model::State;
use super::rune_app::theme::tr;
use super::rune_app::view::{self, panels};
use rune::TextEdit;
use serde_json::{Value, json};

const USAGE_TODAY: &str = "/bots/overview";

pub trait StateExt {
    fn put(&mut self, path: impl Into<String>, value: Value);
    fn puts(&mut self, entries: Value);
    fn ed_map(&mut self, entries: Value);
}

impl StateExt for State {
    fn put(&mut self, path: impl Into<String>, value: Value) {
        self.panel_cache.insert(path.into(), value);
    }

    fn puts(&mut self, entries: Value) {
        if let Value::Object(map) = entries {
            self.panel_cache.extend(map);
        }
    }

    fn ed_map(&mut self, entries: Value) {
        if let Value::Object(map) = entries {
            for (k, v) in map {
                self.edits
                    .insert(k, TextEdit::new(v.as_str().unwrap_or_default()));
            }
        }
    }
}

pub fn loc_lang<'a>(language: &str, zh: &'a str, en: &'a str, ja: &'a str) -> &'a str {
    match language {
        "" | "zh" | "zh-CN" | "zh-Hans" | "zh-TW" | "zh-Hant" => zh,
        "ja" => ja,
        _ => en,
    }
}

pub fn loc<'a>(s: &State, zh: &'a str, en: &'a str, ja: &'a str) -> &'a str {
    loc_lang(&s.language, zh, en, ja)
}

pub fn ed(s: &mut State, key: impl Into<String>, value: impl Into<String>) {
    s.edits.insert(key.into(), TextEdit::new(value));
}

pub fn env_parse<T: std::str::FromStr>(key: &str) -> Option<T> {
    std::env::var(key).ok().and_then(|v| v.parse().ok())
}

pub fn signed_in_genmu_with(s: &mut State, setup_settings: fn(&mut State)) {
    setup_settings(s);
    ed(s, "settings-mobile-reading", "on");
    s.put(
        "/genmu",
        json!({"configured":true,"account":{"genmu_id":"fixture-owner","email":"you@example.com"}}),
    );
}

/// Synthetic content only. Headless scenes never start a backend or make a request.
pub fn chat(s: &mut State) {
    s.fixture = true;
    // Scenes draw the same new-Bot look every run, not the random one a real sheet starts on.
    s.new_bot_look = view::bot_avatar::Look::from_bot(&Value::Null);
    // Scenes read the dictionary key (Chinese) unless a snapshot asks for another language:
    // GENMUBOT_SCENE_LANGUAGE=en, ja, fr…, to check how the longer strings fit.
    if let Ok(language) = std::env::var("GENMUBOT_SCENE_LANGUAGE") {
        s.language = genmubot_client_core::i18n::language(&language).into();
    }
    if !s.language.is_empty() {
        genmubot_client_core::i18n::set_language(&s.language);
    }
    if let Some(size) = env_parse("GENMUBOT_SCENE_UI_SIZE") {
        s.ui_size = size;
    }
    if let Some(size) = env_parse("GENMUBOT_SCENE_FONT_SIZE") {
        s.font_size = size;
    }
    // GENMUBOT_SCENE_THEME=light|dark; otherwise a scene follows the system.
    if let Ok(theme) = std::env::var("GENMUBOT_SCENE_THEME") {
        s.theme_mode = theme;
    }
    // GENMUBOT_SCENE_COLOUR=ocean|#7a26d9: a theme by its id, or one made from a colour.
    if let Ok(theme) = std::env::var("GENMUBOT_SCENE_COLOUR") {
        s.colour_theme = theme;
    }
    // GENMUBOT_SCENE_TEXTURE=flow|solid|clay.
    if let Ok(texture) = std::env::var("GENMUBOT_SCENE_TEXTURE") {
        s.glass_mode = texture;
    }
    // GENMUBOT_SCENE_GLASS=0..100: the glass opacity setting.
    if let Some(tint) = env_parse("GENMUBOT_SCENE_GLASS") {
        s.glass_tint = tint;
    }
    s.developer = std::env::var_os("GENMUBOT_SCENE_DEVELOPER").is_some();
    s.ready = true;
    s.status = genmubot_client_core::i18n::t_server("已连接");
    s.bots_loaded = true;
    let work_buddy = loc(s, "工作伙伴", "Work Buddy", "仕事パートナー");
    let chat_anytime = loc(s, "随时聊聊", "Chat anytime", "いつでも話しかけてください");
    let weekly_plan = loc(s, "本周计划", "Weekly plan", "今週の予定");
    s.bots = vec![
        json!({"id":"fixture-main","name":"Genmubot","avatar_emoji":"🤖","main":true,"pinned":true,"provider":"codex","project":"/m","last_preview":chat_anytime}),
        json!({"id":"fixture-work","name":work_buddy,"avatar_emoji":"🐱","provider":"claude","project":"/w","last_preview":weekly_plan}),
    ];
    s.selected = Some("fixture-main".into());
    // GENMUBOT_SCENE_BACKGROUND=1: a chat background with hard edges, to see what glass shows of it.
    if std::env::var_os("GENMUBOT_SCENE_BACKGROUND").is_some() {
        let (w, h) = (590u32, 400u32);
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let band =
                    [[236, 112, 99], [245, 203, 92], [72, 149, 239]][((x + y) / 48 % 3) as usize];
                let line = x % 59 < 2 || y % 50 < 2;
                rgba.extend(if line {
                    [30, 30, 40, 255]
                } else {
                    [band[0], band[1], band[2], 255]
                });
            }
        }
        super::rune_app::fixture_support::chat_background(s, w, h, rgba);
    }
    s.threads = vec![json!({"id":"fixture-thread","title":weekly_plan})];
    s.messages = vec![
        json!({"id":"1","entry":1,"role":"user","text":loc(
            s,
            "帮我把本周的计划整理一下。中文输入和长段落都要自然显示。",
            "Help me organize this week's plan. Make sure long paragraphs and mixed formatting read naturally.",
            "今週の予定を整理してください。日本語入力や長い段落も自然に表示されるようにしたいです。",
        ),"task_id":"fixture-task","created_at":"2026-11-06T12:00:00Z"}),
        json!({"id":"2","entry":2,"role":"assistant","text":loc(
            s,
            "当然。我们先从三件事开始：\n\n- 完成客户端的原生聊天体验\n- 核对审批、附件和多对话\n- 在每个目标设备上验证\n\n```rust\nlet message = \"你好，Genmubot\";\n```",
            "Sure. Let's start with three things:\n\n- Polish the native chat experience\n- Verify approvals, attachments, and multi-thread flows\n- Test across every target device\n\n```rust\nlet message = \"Hello, Genmubot\";\n```",
            "もちろんです。まず次の 3 つから始めましょう：\n\n- ネイティブクライアントのチャット体験を仕上げる\n- 承認・添付ファイル・複数スレッドを確認する\n- 各ターゲット端末で動作検証する\n\n```rust\nlet message = \"こんにちは、Genmubot\";\n```",
        ),"task_id":"fixture-task","created_at":"2026-11-06T12:00:02Z"}),
    ];
}

/// The chat with every CLI listed and a model that has strength and speed, for the model menu.
pub fn models(s: &mut State) {
    chat(s);
    s.bots[0]["model"] = "gpt-5.5".into();
    s.bots[0]["effort"] = "medium".into();
    s.put("/providers", providers());
}

pub fn settings_base(s: &mut State) {
    models(s);
    let soul_text = loc(
        s,
        "## 说话方式\n- 简洁、友好，先给结论\n",
        "## Style\n- Concise, friendly, conclusion first\n",
        "## 話し方\n- 簡潔で親切に、結論から伝える\n",
    );
    let memory_text = loc(
        s,
        "## 最新\n- 用户喜欢紧凑的界面\n- 周五前完成客户端\n",
        "## Recent\n- Prefers a compact interface\n- Ship client release by Friday\n",
        "## 最新\n- コンパクトな UI を好む\n- 金曜までにクライアントを仕上げる\n",
    );
    s.puts(json!({
        "/settings": {"version":"0.9.0","os":"macos","data_dir":"/Users/you/.genmubot","keep_awake":false,"currency":"USD"},
        "/genmu": {"configured":true,"account":null},
        // The main Bot's own pages, for its settings card.
        "/bots/fixture-main/soul": {"text": soul_text},
        "/bots/fixture-main/memory": {"text": memory_text},
        "/bots/fixture-main/attachments?status=sent": {"attachments": []},
        "/bots/fixture-main/files?path=": {"entries": [
            {"name": "docs", "path": "docs", "directory": true, "size_bytes": null, "modified_at": null},
            {"name": "plan.md", "path": "plan.md", "directory": false, "size_bytes": 1840, "modified_at": 1762430400}]},
        "/bots/fixture-main/routines": {"routines": []},
        "/bots/fixture-main/telegram": {"telegram": null},
        "/bots/fixture-main/slack": {"slack": null},
        "/bots/fixture-main/discord": {"discord": null},
        "/bots/fixture-main/feishu": {"feishu": null},
        "/bots/fixture-main/mailboxes": [],
        "/bots/fixture-main/processes": {"processes": []},
        "/computers": {"computers": []},
    }));
}

pub fn providers() -> Value {
    let cli = |id: &str, name: &str, models: Value| json!({"id":id,"name":name,"binary":id,"enabled":true,"installed":true,"signed_in":true,"account":"you@example.com","preferred":null,"hidden":[],"added":[],"models":models});
    let default = json!({"id":null,"name":tr("默认"),"description":"","efforts":[],"speeds":[]});
    let mut providers = json!({"providers":[
        cli("claude", "Claude Code", json!([default, {"id":"opus","name":"Opus","description":"","efforts":["low","medium","high"],"speeds":[]}])),
        cli("codex", "Codex", json!([default, {"id":"gpt-5.5","name":"GPT-5.5","description":"","efforts":["low","medium","high","xhigh"],"speeds":[{"id":"fast","name":"Fast"},{"id":"ultrafast","name":"Ultrafast"}]}, {"id":"gpt-5.5-mini","name":"GPT-5.5 mini","description":"","efforts":["low","medium","high"],"speeds":[]}])),
        cli("cursor", "Grok Build", json!([default])),
        cli("antigravity", "Antigravity", json!([default])),
        cli("opencode", "OpenCode", json!([default])),
    ],"vendors":[],"presets":[],"default_provider":"codex"});
    // The vendors that take only a key, as the backend lists them (`server/src/providers/vendors.rs`).
    let preset = |(id, name): (&str, &str)| json!({"id":id,"name":name,"engine":"claude","keys_page":"https://example.invalid/keys"});
    providers["presets"] = [
        ("anthropic", "Anthropic"),
        ("openai", "OpenAI"),
        ("openrouter", "OpenRouter"),
        ("deepseek", "DeepSeek"),
        ("moonshot", "Kimi"),
        ("zhipu", "Z.ai"),
        ("dashscope", "Qwen"),
        ("ark", "Doubao"),
        ("minimax", "MiniMax"),
        ("siliconflow", "SiliconFlow"),
        ("xai", "xAI Grok"),
    ]
    .map(preset)
    .into();
    // OpenCode on its free models, with no account signed in.
    providers["providers"][4]["free"] = true.into();
    providers["providers"][4]["account"] = Value::Null;
    providers
}

pub fn owned_teams_with(s: &mut State, setup_settings: fn(&mut State)) {
    setup_settings(s);
    s.panel = Some(panels::OWNED_TEAMS_PAGE.into());
    s.put(
        panels::OWNED_TEAMS,
        json!({
            "current": null,
            "personal": true,
            "seats": {"total": 20, "used": 15},
            "teams": [
                {"id":"f0fed413-14ab-472c-a5fb-201056637b0a","name":loc(s, "设计协作", "Design Studio", "デザインチーム"),"members":12,"logo":null,"host":{"id":"d804e3a4-ae01-4d71-a3f6-67d4817eefde","name":"Office","online":true}},
                {"id":"962930eb-395e-497f-9410-6fd799a0567c","name":loc(s, "周末开发项目", "Weekend Side Project", "週末開発プロジェクト"),"members":0,"logo":null,"host":null},
                {"id":"9946af01-0433-4dca-ac43-8113330c7dff","name":loc(s, "制作团队", "Production Team", "制作チーム"),"members":3,"logo":null,"host":{"id":"f986666a-e81a-4f0c-bb75-4ec356790efa","name":"Studio NAS","online":false}}
            ]
        }),
    );
}

pub fn owned_teams_servers_with(s: &mut State, setup_owned_teams: fn(&mut State)) {
    setup_owned_teams(s);
    let team = "f0fed413-14ab-472c-a5fb-201056637b0a";
    let hooks = std::sync::Arc::clone(&s.hooks);
    hooks
        .navigation()
        .set_owned_team_settings(s, Some(team.into()));
    s.put(
        panels::owned_team_nodes_path(team),
        json!({
            "nodes": [
                {"id":"server","kind":"server","bot_count":2,"deletable":false},
                {"id":"desktop","kind":"desktop","name":"Work Mac","bot_count":1,"online":true,"deletable":false,"can_set_team_runs":true,"team_runs":false},
                {"id":"cloud","kind":"cloud","name":"Tokyo Cloud","bot_count":0,"online":true,"deletable":true}
            ],
            "current": "desktop",
            "can_add": false
        }),
    );
}

pub fn team_boot(user: &str, admin: bool) -> Value {
    json!({"company":"gen12345678","user":user,"admin":admin})
}

pub fn team_boot_me(user: &str, admin: bool) -> Value {
    json!({"company":"gen12345678","user":user,"me":user,"admin":admin})
}

pub fn add_member_team_github(s: &mut State) {
    s.boot["team"] = json!({"user":"tanaka","admin":false});
    s.islands.push(json!({
        "id":"team-github-shared", "name":"GitHub", "kind":"team-github", "read_only":true
    }));
    s.put(
        "/team/project-updates",
        json!({"projects":[
            {"repo":"team/wiki","status":"ok","updates":[
                {"number":21,"subject":loc(s, "补充站点预览说明", "Document site preview workflow", "サイトプレビュー手順を追記"),"updated_at":"2026-11-24T10:00:00+09:00","labels":[]}
            ]},
            {"repo":"team/website","status":"ok","updates":[
                {"number":12,"subject":loc(s, "整理官网新闻页", "Organize website news page", "公式サイトのお知らせページを整理"),"updated_at":"2026-11-24T10:00:00+09:00","labels":[]}
            ]}
        ]}),
    );
    show_island(s, "team-github-shared");
}

/// The team feed seen by a member without a personal GitHub connection or developer mode.
pub fn member_team_github(s: &mut State) {
    chat(s);
    s.developer = false;
    add_member_team_github(s);
}

pub fn member_team_github_pull(s: &mut State) {
    use genmubot_client_core::i18n::t_server;
    member_team_github(s);
    let pull = json!({"repo":"team/wiki","number":21,"private":true});
    open_pull(s, "team-github-shared", &pull);
    let subject = loc(
        s,
        "补充站点预览说明",
        "Document site preview workflow",
        "サイトプレビュー手順を追記",
    );
    let body = loc(
        s,
        "补充预览环境的打开方式。",
        "Added instructions for opening preview environments.",
        "プレビュー環境の開き方を追記しました。",
    );
    answer_connector(
        s,
        "/team/project-updates/pull?repo=team%2Fwiki&number=21".into(),
        Ok(json!({
            "number":21, "subject":subject,
            "updated_at":"2026-11-24T10:00:00+09:00", "author":"maintainer",
            "head":"docs/preview", "base":"main",
            "body":body,
            "labels":[{"label":t_server("开放中")}]
        })),
    );
}

/// The mail widget docked and signed out: the service list.
pub fn mail_signin(s: &mut State) {
    use mail_operations::{MailStatus, Mailbox};
    chat(s);
    s.islands = vec![json!({"id":"fixture-mail","name":tr("邮箱"),"kind":"mail","version":"v1"})];
    s.mail.session = Some(0);
    s.mail.activate(Some("fixture-mail".into()));
    s.mail.boxes.insert(
        "fixture-mail".into(),
        Mailbox {
            status: Some(MailStatus::default()),
            ..Default::default()
        },
    );
    show_island(s, "fixture-mail");
    // Nothing answers a fixture's reads; showing the pane queued one.
    s.mail.actions.clear();
    s.mail.busy = false;
}

/// The mail widget docked on an inbox page.
pub fn mail_inbox(s: &mut State) {
    use mail_operations::{Folder, MailStatus, Page, Summary};
    mail_signin(s);
    let apple_subject = loc(
        s,
        "已为你的 Apple 账户生成 App 专用密码",
        "An app-specific password was generated for your Apple Account",
        "Apple Account のアプリ用パスワードが生成されました",
    );
    let b = s.mail.boxes.get_mut("fixture-mail").unwrap();
    b.status = Some(MailStatus {
        address: Some("hello@example.com".into()),
        bot: None,
        rich_text: true,
        attachments: true,
        ..Default::default()
    });
    b.folders = [
        ("INBOX", tr("收件箱"), "inbox"),
        ("Sent", tr("已发送"), "sent"),
        ("Junk", tr("垃圾邮件"), "junk"),
        ("Archive", tr("归档"), "archive"),
        ("INBOX.Notes", "INBOX.Notes".into(), ""),
        ("Trash", tr("垃圾箱"), "trash"),
    ]
    .into_iter()
    .map(|(name, label, role)| Folder {
        name: name.into(),
        label,
        role: Some(role.into()).filter(|role: &String| !role.is_empty()),
    })
    .collect();
    b.folder = "INBOX".into();
    let list = [
        ("Apple <noreply@email.apple.com>", apple_subject, false),
        (
            "App Store Connect <no_reply@email.apple.com>",
            "Welcome to App Store Connect.",
            true,
        ),
        (
            "GitHub <noreply@github.com>",
            "[ACTION REQUIRED] Your GitHub account needs attention",
            true,
        ),
        (
            "Maintainer <noreply@github.com>",
            "Maintainer invited you to genmuon/genmubot",
            true,
        ),
    ]
    .iter()
    .enumerate()
    .map(|(i, (from, subject, seen))| Summary {
        id: i.to_string(),
        from: Some((*from).into()),
        subject: Some((*subject).into()),
        date: Some(format!("2026-11-0{}T07:12:00Z", 9 - i)),
        seen: Some(*seen),
        ..Default::default()
    })
    .collect();
    let key = b.key();
    b.pages.insert(key, Page { list, more: false });
}

/// One letter, open in its card over the mail widget.
pub fn mail_letter(s: &mut State) {
    use mail_operations::{Letter, Part};
    mail_inbox(s);
    let subject = loc(
        s,
        "已为你的 Apple 账户生成 App 专用密码",
        "An app-specific password was generated for your Apple Account",
        "Apple Account のアプリ用パスワードが生成されました",
    );
    let body = loc(
        s,
        "你好：\n\n你的 Apple 账户刚刚生成了一个 App 专用密码，可在 https://account.apple.com/account/manage 查看。\n\n> 这是一封自动发送的邮件。",
        "Hello,\n\nAn app-specific password was just generated for your Apple Account. You can review it at https://account.apple.com/account/manage.\n\n> This is an automated message.",
        "こんにちは。\n\nお使いの Apple Account でアプリ用パスワードが生成されました。https://account.apple.com/account/manage で確認できます。\n\n> このメールは自動送信されています。",
    );
    let attachment = loc(s, "说明.pdf", "guide.pdf", "案内.pdf");
    let b = s.mail.boxes.get_mut("fixture-mail").unwrap();
    b.letter = Some(Letter {
        id: "0".into(),
        from: Some("Apple <noreply@email.apple.com>".into()),
        to: vec!["hello@example.com".into()],
        subject: Some(subject.into()),
        date: Some("2026-11-09T07:12:00Z".into()),
        text: body.into(),
        attachments: vec![Part {
            name: attachment.into(),
            size: 182_000,
        }],
        ..Default::default()
    });
    open_mail_card(s);
}

/// The usage page with today's Bots and no transcript records in range.
pub fn usage_empty(s: &mut State) {
    chat(s);
    s.panel = Some("usage".into());
    s.usage.days = 0;
    s.usage.report =
        json!({"days":0,"priced":false,"totals":{"requests":0,"tokens":0},"daily":[],"models":[]});
    s.put(
        USAGE_TODAY,
        json!({"bots":[
        {"id":"fixture-main","name":"genmubot","runs":7,"tokens":122300},
        {"id":"fixture-cat","name":loc(s, "小猫", "Kitten", "こねこ"),"runs":0,"tokens":0}]}),
    );
}

/// The personal and team vaults both get only safe metadata, even in previews.
fn vault_items_lang(language: &str) -> Value {
    json!([
        {"id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","kind":"login","title":loc_lang(language, "工作邮箱", "Work email", "仕事用メール"),"subtitle":"m•••@example.test"},
        {"id":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","kind":"card","title":loc_lang(language, "员工差旅卡", "Corporate travel card", "法人出張カード"),"subtitle":"•••• 4242"},
        {"id":"cccccccccccccccccccccccccccccccc","kind":"contact","title":loc_lang(language, "供应商联系人", "Supplier contact", "仕入先担当者"),"subtitle":"•••• 0018"},
        {"id":"dddddddddddddddddddddddddddddddd","kind":"key","title":"DEPLOY_KEY"},
    ])
}

pub fn vault_items() -> Value {
    vault_items_lang(genmubot_client_core::i18n::current())
}

pub fn vault_items_for(s: &State) -> Value {
    vault_items_lang(&s.language)
}
