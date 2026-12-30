use crate as rune_app;
use crate::model::{State, UpdateNotice};
use crate::view::{self, panels};
use rune::TextEdit;
use serde_json::{Value, json};

#[path = "../../client-rune-fixtures/src/shared.rs"]
mod shared;

pub use shared::{
    StateExt, chat, ed, loc, loc_lang, mail_inbox, mail_letter, mail_signin, member_team_github,
    member_team_github_pull, models, providers, team_boot, team_boot_me, usage_empty, vault_items,
    vault_items_for,
};
use shared::{add_member_team_github, env_parse};

fn gallery_index(len: usize) -> usize {
    env_parse::<usize>("GENMUBOT_SCENE_GALLERY")
        .unwrap_or(0)
        .min(len / 2 - 1)
}

fn setup_onboarding(s: &mut State, name: &str) {
    chat(s);
    s.onboarding = crate::onboarding::Onboarding::fixture(name);
}

fn plan_step(text: &str, status: &str, secs: u64, tools: &[&str]) -> crate::presentation::Step {
    (
        text.into(),
        status.into(),
        secs,
        tools.iter().map(|&t| t.into()).collect(),
    )
}

/// GENMUBOT_SCENE_PLAY=call|fan|plan|update|launch: a scene's work moves on by the clock, for a
/// `--strip` or `--video` of the marks in `view::working`. `call` has the first Bot at work
/// call one tool after another, `fan` has it hand out three subtasks, `plan` walks its plan
/// step by step with the chat's side panel open, `update` fills a download, and `launch`
/// finishes the startup update and reveals the workspace.
pub fn play(s: &mut State, time: f64, tx: &mut rune::Tx) -> bool {
    if s.fixture && s.boot["_desktop_bots"] == true {
        return view::island_dock::companions::poll(s, tx);
    }
    static MODE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let Some(mode) = MODE.get_or_init(|| std::env::var("GENMUBOT_SCENE_PLAY").ok()) else {
        return false;
    };
    if !s.fixture {
        return false;
    }
    if mode == "launch" && !s.startup_update {
        return false;
    }
    tx.wake_after(std::time::Duration::from_millis(50));
    let from = s.boot["_rune_fixture_play_from"].as_f64().unwrap_or(time);
    s.boot["_rune_fixture_play_from"] = from.into();
    let t = time - from;
    let beat = (t * 20.0) as i64;
    if s.boot["_rune_fixture_play_beat"] == beat {
        return false;
    }
    s.boot["_rune_fixture_play_beat"] = beat.into();
    let task = s.thinking.first().map(|(task, ..)| task.clone());
    match (mode.as_str(), task) {
        ("launch", _) => {
            s.update_percent = (t * 72.0).min(100.) as u8;
            if t >= 1.6 {
                s.startup_update = false;
                s.update_notice = None;
                s.onboarding = Default::default();
            }
        }
        ("call", Some(_)) => {
            const KINDS: [&str; 4] = ["search", "read", "command", "github"];
            let turn = (t / 2.0) as usize;
            s.thinking[0].2 = format!("{}:{turn}", KINDS[turn % KINDS.len()]);
        }
        ("fan", Some(task)) => {
            let status = |end: f64| if t >= end { "done" } else { "running" };
            let steps = json!([
                {"kind":"read","text":"src/money.rs","status":"done"},
                {"kind":"subtask","text":"Check the ledger export","status":status(2.6)},
                {"kind":"subtask","text":"Review the rounding tests","status":status(1.8)},
                {"kind":"subtask","text":"Read the tax rules","status":status(3.4)}
            ]);
            let mut messages = s.messages.clone();
            if let Some(reply) = messages
                .iter_mut()
                .find(|m| m["task_id"] == task.as_str() && m["role"] == "assistant")
            {
                reply["run_steps"] = steps;
            }
            crate::view::working::advance(s, &messages, tx);
            s.messages = messages;
            s.thinking[0].2 = "subtask:1".into();
        }
        ("plan", Some(task)) => {
            s.chat_side = true;
            let done = ((t - 0.6).max(0.0) / 1.4) as usize;
            let plan = ["Plan", "Search", "Check", "Write"]
                .iter()
                .enumerate()
                .map(|(i, name)| {
                    let status = match i.cmp(&done) {
                        std::cmp::Ordering::Less => "completed",
                        std::cmp::Ordering::Equal => "in_progress",
                        std::cmp::Ordering::Greater => "pending",
                    };
                    plan_step(name, status, 0, &[])
                })
                .collect();
            let mut plans = s.plans.clone();
            plans.insert(task, plan);
            crate::view::steps::advance(s, &plans, &[], tx);
            s.plans = plans;
        }
        ("update", _) => s.update_percent = (t * 20.0).min(100.0) as _,
        _ => return false,
    }
    true
}

pub fn signed_in_genmu(s: &mut State) {
    shared::signed_in_genmu_with(s, settings);
}

fn first_doc_text(s: &State, path: &str) -> String {
    s.documents
        .get(path)
        .and_then(|l| l.shared.lock().unwrap().replica.as_ref().map(|r| r.text()))
        .unwrap_or_default()
}

/// The Bot asking: a key to keep, then a pick with several options.
/// The Bot list in groups, one of them folded over a Bot with news.
pub fn groups(s: &mut State) {
    chat(s);
    s.groups = vec![
        json!({"id":"work","name":loc(s, "工作", "Work", "仕事")}),
        json!({"id":"home","name":loc(s, "生活", "Personal", "暮らし")}),
    ];
    s.bots[1]["group_id"] = json!("work");
    s.bots.extend([
        json!({"id":"fixture-sales","name":loc(s, "销售助手", "Sales Assistant", "営業アシスタント"),"avatar_emoji":"📈","provider":"codex","group_id":"work","last_preview":loc(s, "报价单已发", "Quote sent", "見積書を送りました")}),
        json!({"id":"fixture-cook","name":loc(s, "菜谱", "Recipes", "レシピ"),"avatar_emoji":"🍳","provider":"claude","group_id":"home","unread":true,"last_preview":loc(s, "今晚吃什么", "What's for dinner?", "今夜は何を作る？")}),
        json!({"id":"fixture-notes","name":loc(s, "随手记", "Quick Notes", "メモ帳"),"avatar_emoji":"📝","provider":"codex","last_preview":loc(s, "记下了", "Noted", "メモしました")}),
    ]);
    s.folded_groups.insert("home".into());
}

pub fn report(s: &mut State, form: bool) {
    chat(s);
    let prompt = loc(
        s,
        "汇总上周的营收、付费人数和退款，按渠道列出明细。",
        "Summarize last week's revenue, paying customers and refunds by channel.",
        "先週の売上、課金者数、返金をチャネル別にまとめて。",
    );
    let sales = loc(s, "营收明细", "Sales", "売上明細");
    let mut result = json!({"id":"2","entry":2,"role":"assistant","task_id":"week1","task_status":"completed","text":"## 经营周报\n\n| 指标 | 本周 |\n| --- | ---: |\n| 总营收 | ¥379,700 |\n| 付费人数 | 610 |\n| 退款金额 | ¥2,400 |\n| 在营门店 | 4 |"});
    if form {
        s.messages = vec![
            json!({"id":"1","entry":1,"role":"user","task_id":"week1","text":prompt,"mentions":{"widgets":[{"name":sales}]}}),
            result,
        ];
        view::timeline::report_fixture(s, 2);
    } else {
        result["routine_id"] = json!("weekly");
        s.messages = vec![
            result,
            json!({"id":"3","entry":3,"task_id":"week2","task_status":"completed","routine_id":"weekly","role":"assistant","text":"## 经营周报\n\n| 指标 | 本周 |\n| --- | ---: |\n| 总营收 | ¥426,800 |\n| 付费人数 | 675 |\n| 退款金额 | ¥3,200 |\n| 在营门店 | 4 |"}),
        ];
    }
}

pub fn review_queue(s: &mut State) {
    chat(s);
    let ask = |bot: &str, id: &str, q: &str, choices: [&str; 2]| json!({"id":id,"connector":"question","payload_hash":id,"bot_id":bot,"status":"pending","request":{"body":{"questions":[{"question":q,"options":choices,"multiple":false}]}}});
    s.waiting = vec![
        ask(
            "fixture-main",
            "week",
            "周报使用哪个统计口径？",
            ["按付款日期", "按到账日期"],
        ),
        ask(
            "fixture-work",
            "design",
            "封面用哪个版本？",
            ["松石青", "暖砂色"],
        ),
        ask(
            "fixture-work",
            "send",
            "邮件保存在哪里？",
            ["个人草稿", "团队草稿"],
        ),
    ];
    s.messages = vec![
        json!({"id":"1","entry":1,"role":"user","text":"准备周一例会要用的周报。"}),
        json!({"id":"2","entry":2,"role":"question","text":"","action":s.waiting[0]}),
    ];
    view::sidebar::review::start(s, &mut rune::Tx::default(), false);
}

pub fn repair_return(s: &mut State) {
    use view::notice::repair;
    chat(s);
    let mut request = crate::composition::SendSnapshot::capture(
        s.composition_scope().unwrap(),
        "整理本周例会记录。",
        &[],
        Default::default(),
        Default::default(),
    )
    .unwrap();
    request.source_entry = Some(1);
    s.retry_sources.insert("sync".into(), request);
    s.messages = vec![
        json!({"id":"1","entry":1,"role":"user","task_id":"sync","task_status":"failed","text":"整理本周例会记录。"}),
        json!({"id":"2","entry":2,"role":"assistant","task_id":"sync","failed":true,"retryable":true,"run":{"provider":"codex","execution_node":"server"},"text":"请检查 Codex 的登录状态。"}),
    ];
    s.panel = Some("providers".into());
    s.edits
        .insert("settings-mobile-reading".into(), TextEdit::new("on"));
    s.edits
        .insert("providers-open".into(), TextEdit::new("codex"));
    s.panel_cache.insert("/providers".into(), providers());
    s.repair = repair::capture(
        s,
        "sync",
        repair::Target::Provider {
            computer: None,
            source: "codex".into(),
        },
    );
}

pub fn questions(s: &mut State) {
    chat(s);
    let ask = |id: &str, questions: Value| {
        json!({"id":id,"role":"question","text":"","created_at":"2026-11-06T12:00:04Z",
            "action":{"id":id,"payload_hash":"shown","status":"pending","request":{"body":{"questions":questions}}}})
    };
    s.messages.push(ask(
        "q-key",
        json!([{"question":loc(
            s,
            "请提供 OpenWeather 的 API Key，我用它查天气。",
            "Please provide your OpenWeather API key so I can check the weather.",
            "天気を確認するために OpenWeather の API キーを教えてください。",
        ),"secret":true}]),
    ));
    s.messages.push(ask(
        "q-pick",
        json!([{"question":loc(s, "想看什么比赛？", "Which sport would you like to follow?", "どの試合を見たいですか？"),
            "options":[
                loc(s, "足球", "Soccer", "サッカー"),
                loc(s, "篮球", "Basketball", "バスケットボール"),
                loc(s, "网球", "Tennis", "テニス"),
            ],"multiple":false}]),
    ));
}

/// A new Bot's first turn: what it will do, then the service that needs connected.
pub fn connect_service(s: &mut State) {
    chat(s);
    s.boot["connectors"] = json!([
        {"id":"notion","name":"Notion","status":"disconnected","auth":"mcp","category":"效率"},
    ]);
    s.messages = vec![
        json!({"id":"hello","role":"assistant","created_at":"2026-11-06T12:00:02Z","text":loc(
            s,
            "你好，我负责把每周的会议记录整理成待办，写回 Notion。",
            "Hi, I turn each week's meeting notes into to-dos and write them back to Notion.",
            "こんにちは。毎週の議事録を ToDo にまとめ、Notion に書き戻します。",
        )}),
        json!({"id":"q-connect","role":"question","text":"","created_at":"2026-11-06T12:00:04Z",
            "action":{"id":"q-connect","payload_hash":"shown","status":"pending","request":{"body":{"questions":[{
                "question":loc(
                    s,
                    "要读会议记录，先连接你的 Notion。连好后我马上看一遍最近的记录。",
                    "To read the meeting notes, connect your Notion first. Then I'll go through the latest ones right away.",
                    "議事録を読むため、まず Notion を接続してください。接続できたらすぐ最近の記録を確認します。",
                ),"options":[],"connector":"notion"}]}}}}),
    ];
}

/// A question where several answers may be chosen.
pub fn question_multiple(s: &mut State) {
    chat(s);
    s.messages.push(json!({"id":"q-many","role":"question","text":"","created_at":"2026-11-06T12:00:04Z",
        "action":{"id":"q-many","payload_hash":"shown","status":"pending","request":{"body":{"questions":[{
            "question":loc(s, "想让我负责哪些事？", "Which of these should I look after?", "どれを任せますか？"),
            "options":[
                loc(s, "整理收件箱", "Sort the inbox", "受信トレイの整理"),
                loc(s, "安排日程", "Plan the calendar", "予定の調整"),
                loc(s, "起草回复", "Draft replies", "返信の下書き"),
                loc(s, "每周小结", "Weekly summary", "週次のまとめ"),
            ],"multiple":true}]}}}}));
}

pub fn terminal_handoff(s: &mut State) {
    chat(s);
    s.messages.push(json!({
        "id": "q-term-done",
        "role": "question",
        "text": "",
        "created_at": "2026-11-06T12:00:02Z",
        "action": {
            "id": "q-term-done",
            "payload_hash": "done-hash",
            "status": "answered",
            "request": {
                "body": {
                    "questions": [{
                        "question": loc(
                            s,
                            "需要管理员权限刷新本机 DNS 缓存。",
                            "Administrator privileges are needed to flush the local DNS cache.",
                            "ローカル DNS キャッシュをクリアするには管理者権限が必要です。",
                        ),
                        "options": [],
                        "command": "sudo dscacheutil -flushcache && sudo killall -HUP mDNSResponder",
                        "cwd": "/Users/demo/workspace/genmubot"
                    }]
                }
            }
        }
    }));
    s.messages.push(json!({
        "id": "q-term-pending",
        "role": "question",
        "text": "",
        "created_at": "2026-11-06T12:00:05Z",
        "action": {
            "id": "q-term-pending",
            "payload_hash": "pending-hash",
            "status": "pending",
            "request": {
                "body": {
                    "questions": [{
                        "question": loc(
                            s,
                            "需要在本机终端执行 sudo，将本地测试域名写入 /etc/hosts 并验证解析。",
                            "Run this command with sudo in your local Terminal to add the local test domain to /etc/hosts and verify resolution.",
                            "ローカル端末で sudo を実行して /etc/hosts にテストドメインを追加し、名前解決を確認してください。",
                        ),
                        "options": [],
                        "command": "echo '127.0.0.1 demo.local' | sudo tee -a /etc/hosts\nping -c 1 demo.local",
                        "cwd": "/Users/demo/workspace/genmubot"
                    }]
                }
            }
        }
    }));
}

/// A cached introduction beside the work Bot in either list layout.
pub fn bot_intro(s: &mut State) {
    chat(s);
    let intro = loc(
        s,
        "负责检查广告投放效果，最近在核对各渠道的转化数据。",
        "I review ad performance and compare conversions across channels.",
        "広告の配信状況を確認し、最近は各チャネルのコンバージョンを比較しています。",
    );
    let recent = [
        loc(
            s,
            "核对各渠道转化数据",
            "Checked conversions by channel",
            "各チャネルのコンバージョンを照合",
        ),
        loc(
            s,
            "整理本周广告投放报告",
            "Prepared the weekly ad report",
            "今週の広告レポートを作成",
        ),
        loc(
            s,
            "对比不同素材的点击率",
            "Compared creative click rates",
            "広告素材別のクリック率を比較",
        ),
    ];
    view::bot_intro::preload_profile(s, "fixture-work", &json!({"intro":intro,"recent":recent}));
}

/// A real picker with a resolved CLI preference, recently used API and CLI
/// models, a duplicate display name across sources and unequal effort scales.
pub(crate) fn model_picker(s: &mut State) {
    use crate::{composition::models, model::ModelTarget};
    chat(s);
    let bot = &mut s.bots[0];
    bot["model"] = Value::Null;
    bot["effort"] = json!("high");
    let bot_id = bot["id"].as_str().unwrap().to_owned();
    let model = |id: &str, name: &str, efforts: &[&str], default: &str| json!({"id":id,"name":name,"efforts":efforts,"default_effort":default});
    let codex = model(
        "gpt-5.5",
        "GPT-5.5",
        &["low", "medium", "high", "xhigh"],
        "medium",
    );
    let opus = model(
        "opus",
        "Claude Opus 5.5",
        &["low", "medium", "high", "xhigh", "max"],
        "medium",
    );
    let gemini = model(
        "gemini-3.1-pro",
        "Gemini 3.1 Pro",
        &["low", "medium", "high"],
        "high",
    );
    let mut listing = providers();
    listing["providers"].as_array_mut().unwrap().truncate(2);
    listing["providers"][0]["models"] = json!([
        opus,
        model(
            "sonnet",
            "Claude Sonnet 4.6",
            &["low", "medium", "high", "max"],
            "high"
        )
    ]);
    listing["providers"][0]["preferred"] = json!("opus");
    listing["providers"][1]["models"][1] = codex.clone();
    listing["providers"][1]["preferred"] = json!("gpt-5.5");
    listing["vendors"] = json!([
        {"id":"openai","name":"OpenAI API","engine":"codex","models":[codex,{"id":"gpt-4o","name":"GPT-4o"}]},
        {"id":"deepseek","name":"DeepSeek","engine":"claude","models":[model("deepseek-v4-pro","DeepSeek V4 Pro",&["low","high","max"],"high")]},
        {"id":"google","name":"Google","engine":"gemini","models":[gemini,model("gemini-4-neon","Gemini 4 Neon",&["low","medium","high","xhigh"],"high")]}
    ]);
    let groups = models::groups(
        bot,
        listing["providers"].as_array().unwrap(),
        listing["vendors"].as_array().unwrap(),
    );
    for (source, id, level) in [
        ("google", "gemini-3.1-pro", "medium"),
        ("deepseek", "deepseek-v4-pro", "max"),
        ("claude", "opus", "xhigh"),
    ] {
        let group = groups.iter().find(|g| g["key"] == source).unwrap();
        let item = group["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| models::resolved_id(item) == Some(id))
            .unwrap();
        let target = ModelTarget {
            bot: bot_id.clone(),
            thread: None,
        };
        models::RecentModel::from_current(target, &json!({"effort":level}), group, item)
            .unwrap()
            .remember(&mut s.model_history);
    }
    s.put("/providers", listing);
    s.panel = Some("composer-model".into());
    s.model_menu.target = Some(bot_id);
}

pub(crate) fn model_switch(s: &mut State, status: crate::model::ModelChangeStatus) {
    use crate::model::{ModelChangeStatus, ModelTarget};
    models(s);
    let bot = s.selected.clone().expect("models fixture selects a bot");
    s.composer = TextEdit::new(loc(
        s,
        "顺着这个方案，先把第一步展开。",
        "Let's go with this plan and expand step one first.",
        "この方針で、まず最初のステップを詳しく進めましょう。",
    ));
    if matches!(status, ModelChangeStatus::Saving(_)) {
        s.panel = Some("composer-model".into());
        s.model_menu.target = Some(bot.clone());
    }
    s.model_changes
        .insert(ModelTarget { bot, thread: None }, status);
}

/// The chat with the server's settings, a signed-out Genmu account and the CLI list, for Settings.
pub fn settings(s: &mut State) {
    shared::settings_base(s);
    // GENMUBOT_SCENE_MATERIAL draws every Bot, and the new Bot's picker, in that style.
    if let Ok(material) = std::env::var("GENMUBOT_SCENE_MATERIAL") {
        for bot in &mut s.bots {
            bot["avatar_material"] = json!(material);
        }
        s.new_bot_look = view::bot_avatar::Look::from_bot(&json!({ "avatar_material": material }));
        s.new_bot_look.begin_edit();
    }
    // GENMUBOT_SCENE_BOT_MODEL=claude:opus selects the main Bot's model in the fixture.
    if let Ok(choice) = std::env::var("GENMUBOT_SCENE_BOT_MODEL")
        && let Some((provider, model)) = choice.split_once(':')
        && let Some(bot) = s.bots.first_mut()
    {
        let deepseek = provider == "deepseek";
        let engine = if deepseek { "claude" } else { provider };
        let vendor = deepseek.then_some(provider);
        bot["provider"] = json!(engine);
        bot["vendor"] = json!(vendor);
        bot["model"] = json!(model);
        if deepseek && let Some(data) = s.panel_cache.get_mut("/providers") {
            data["vendors"] = json!([{"id":"deepseek","name":"DeepSeek","engine":"claude",
                "enabled":true,"has_key":true,
                "models":[{"id":model,"name":"DeepSeek V4 Pro"}]}]);
        }
        if let Some(reply) = s.messages.iter_mut().find(|m| m["role"] == "assistant") {
            reply["run"] = json!({"provider":engine,"vendor":vendor,"model":model});
        }
    }
    // GENMUBOT_SCENE_ANIMATE=1: the faces move, for a --strip of their motion.
    if std::env::var("GENMUBOT_SCENE_ANIMATE").is_ok() {
        s.boot["_rune_fixture_animation"] = true.into();
    }
    // GENMUBOT_SCENE_OFFLINE=<reason>: the service and the chat lost, for the bar above the box.
    if let Ok(reason) = std::env::var("GENMUBOT_SCENE_OFFLINE") {
        s.ready = false;
        s.status = reason.clone();
        s.chat_read_error = Some(reason);
        s.error = Some(
            loc(
                s,
                "后台连接已结束。",
                "Background connection closed.",
                "バックグラウンド接続が終了しました。",
            )
            .into(),
        );
    }
    if std::env::var_os("GENMUBOT_SCENE_AVATAR").is_some() {
        s.panel = Some("bot-settings".into());
        s.bot_details.bot = Some("fixture-main".into());
        let bot = s.bots[0].clone();
        view::bot_details::edit_avatar(s, &bot);
    }
    // GENMUBOT_SCENE_PANEL=appearance|providers|account|mail|about, to open that page.
    if let Ok(panel) = std::env::var("GENMUBOT_SCENE_PANEL") {
        if panel == "providers" {
            seed_provider_edge_limits(s);
        }
        s.panel = Some(panel);
        // On a phone, the page rather than the settings list.
        ed(s, "settings-mobile-reading", "on");
    }
    // GENMUBOT_SCENE_EDGE=1: the desktop usage bar, which this scene's live window (no --snap)
    // then shows at the screen's edge, with sample limits and a report unless the page above
    // brought its own limits.
    if std::env::var_os("GENMUBOT_SCENE_EDGE").is_some() {
        if !s.panel_cache.contains_key(crate::model::USAGE_LIMITS) {
            sample_usage(s);
        }
        s.usage_edge = true;
    }
    // GENMUBOT_SCENE_PROVIDER=codex|openrouter|…, to show that provider's settings; on a
    // phone it also opens the page past the settings list, and an empty one shows its list.
    if let Ok(provider) = std::env::var("GENMUBOT_SCENE_PROVIDER") {
        seed_provider_edge_limits(s);
        ed(s, "providers-open", &provider);
        ed(s, "settings-mobile-reading", "on");
        // OpenAI with its key saved: its models, the effort levels and the fast mode.
        if let Some(cache) = s.panel_cache.get_mut("/providers") {
            cache["vendors"] = json!([{"id": "openai", "name": "OpenAI", "has_key": true, "preferred": null, "hidden": [], "added": ["6.2"], "efforts": ["low", "medium", "high", "xhigh"], "fast": false, "models": [{"id": "gpt-6.2-sol", "name": "gpt-6.2-sol"}, {"id": "gpt-6.2-astra", "name": "gpt-6.2-astra"}]}]);
            // Anthropic with its key saved and fourteen models: the list in two columns.
            let models: Vec<Value> = [
                "opus-5.5",
                "opus-5",
                "opus-4.6",
                "opus-4.5",
                "sonnet-5",
                "sonnet-4.6",
                "sonnet-4.5",
                "sonnet-4",
                "haiku-5",
                "haiku-4.5",
                "haiku-4",
                "fable-1",
                "fable-1-mini",
                "claude-3.7-sonnet",
            ]
            .iter()
            .map(|id| json!({"id": format!("claude-{id}"), "name": format!("Claude {id}")}))
            .collect();
            cache["vendors"].as_array_mut().unwrap().push(json!({"id": "anthropic", "name": "Anthropic", "engine": "claude", "has_key": true, "preferred": null, "hidden": ["claude-opus-4.5"], "added": [], "efforts": ["high"], "fast": false, "models": models}));
        }
    }
    // GENMUBOT_SCENE_NODES=primary|studio: a team admin on a Windows primary, whose Bots cannot
    // run Antigravity, beside a Mac work computer that signs in its own CLIs; that tab chosen.
    if let Ok(tab) = std::env::var("GENMUBOT_SCENE_NODES") {
        s.providers_computer = (tab == "studio").then_some(tab);
        s.boot["platform"] = "windows".into();
        s.boot["team"] = json!({"admin":true});
        let mut primary = providers();
        let mut studio = primary.clone();
        let bots_unavailable = loc(
            s,
            "这个 Windows 试用版不能在本设备上运行 CLI",
            "This Windows preview build cannot run CLIs on this device",
            "この Windows プレビュー版ではこの端末で CLI を実行できません",
        );
        for row in primary["providers"].as_array_mut().into_iter().flatten() {
            if matches!(row["id"].as_str(), Some("cursor" | "antigravity")) {
                row["enabled"] = false.into();
                row["bots_unavailable"] = bots_unavailable.into();
            }
        }
        if let Some(obj) = studio.as_object_mut() {
            obj.remove("default_provider");
        }
        studio["isolated_primary"] = true.into();
        studio["machine_cli_subscriptions"] = true.into();
        studio["node_vendors"] = true.into();
        s.put("/providers", primary);
        s.put("/providers?computer=studio", studio);
        s.put("/computers", json!({"computers":[{"id":"primary"},{"id":"studio","name":"Mac Studio","online":true}]}),
        );
    }
}

fn seed_provider_edge_limits(s: &mut State) {
    s.usage_edge = true;
    if s.panel_cache.contains_key(crate::model::USAGE_LIMITS) {
        return;
    }
    let five_hours = loc(s, "5 小时", "5 hours", "5 時間");
    let weekly = loc(s, "每周", "Weekly", "毎週");
    s.put(
        crate::model::USAGE_LIMITS,
        json!({"groups": [
            {"id": "claude", "name": "Claude", "provider": "claude", "color": "#D97757", "rows": [
                {"label": five_hours, "left": 90, "reset": loc(s, "4 小时后重置", "Resets in 4h", "4 時間後にリセット")},
                {"label": weekly, "left": 42, "reset": loc(s, "5 天后重置", "Resets in 5d", "5 日後にリセット")}
            ]},
            {"id": "codex", "name": "Codex", "provider": "codex", "color": "#10A37F", "rows": [
                {"label": five_hours, "left": 62, "reset": loc(s, "2 小时后重置", "Resets in 2h", "2 時間後にリセット")},
                {"label": weekly, "left": 18, "reset": loc(s, "3 天后重置", "Resets in 3d", "3 日後にリセット")}
            ]},
            {"id": "antigravity:0", "name": "Antigravity · Gemini", "provider": "antigravity", "color": "#4285F4", "rows": [
                {"label": five_hours, "left": 85, "reset": loc(s, "3 小时后重置", "Resets in 3h", "3 時間後にリセット")}
            ]},
            {"id": "antigravity:1", "name": "Antigravity · Claude", "provider": "antigravity", "color": "#D97757", "rows": [
                {"label": five_hours, "left": 74, "reset": loc(s, "3 小时后重置", "Resets in 3h", "3 時間後にリセット")}
            ]}
        ]}),
    );
}

/// A Gmail letter's source as the projection hands it to an approval card.
pub(crate) fn gmail_preview(source: &str) -> Value {
    use base64::Engine;
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(source);
    let entry = json!({"id":"a","task_id":"t","connector":"gmail","status":"pending",
        "payload_hash":"h","request":{"method":"POST","path":"/users/me/messages/send","body":{"raw":raw}}});
    crate::presentation::dialogue(&[entry])[0]["action"]["gmail_preview"].clone()
}

pub fn recent_cards(s: &mut State) {
    reply_cards(s);
    s.chat_side = true;
    let t = |zh, en, ja| loc(s, zh, en, ja);
    let at = |minutes| (chrono::Utc::now() - chrono::Duration::minutes(minutes)).to_rfc3339();
    let review = t("上线准备", "Launch planning", "公開準備");
    let campaign = t("推广复盘", "Campaign review", "広告の振り返り");
    let cards = json!({"cards":[
        {"entry_id":20,"ordinal":0,"thread":"","created_at":at(3),"title":t("广告预算试算","Ad budget estimate","広告費の試算")},
        {"entry_id":15,"ordinal":1,"thread":"launch","created_at":at(26),"title":t("上线检查清单","Launch checklist","公開前チェックリスト")},
        {"entry_id":15,"ordinal":0,"thread":"launch","created_at":at(26),"title":t("发布排期","Release schedule","リリース予定")},
        {"entry_id":4,"ordinal":0,"thread":"review","created_at":at(165),"title":t("各渠道转化率对比","Conversion rates by channel","チャネル別のコンバージョン率")},
        {"entry_id":3,"ordinal":0,"thread":"review","created_at":at(1550),"title":t("本月各地区的投放费用与获客成本明细","Monthly advertising and acquisition costs by region","今月の地域別の広告費と顧客獲得単価の内訳")}
    ]});
    s.messages[1]["entry"] = json!(20);
    s.messages[1]["created_at"] = json!(at(3));
    s.threads = vec![
        json!({"id":"launch","title":review}),
        json!({"id":"review","title":campaign}),
    ];
    let path = crate::model::recent_cards_path(s.selected.as_deref().unwrap());
    s.panel_cache.insert(path, cards);
}

/// Developer turns in the conversation overview: steps, changed files, a checklist and files.
pub fn chat_side_turns(s: &mut State) {
    chat_dev_corner(s);
    s.chat_side = true;
    if s.chat_side_tab == crate::model::ChatSideTab::Terminal {
        let bot = s.selected.clone().unwrap_or_default();
        panels::screen::show_bot_docked(s, &bot);
        shell(s);
    }
    let t = |zh, en, ja| loc(s, zh, en, ja);
    let steps = |n: usize| -> Vec<Value> {
        (0..n)
            .map(|i| json!({"kind":"command","text":format!("docker ps {i}"),"status":"done"}))
            .collect()
    };
    let file = |name: &str, added: i64, removed: i64| {
        json!({"path":name,"added":added,"removed":removed,
            "diff":"@@ -1 +1,2 @@\n-old\n+new\n+line\n"})
    };
    let plan: Vec<_> = (0..5)
        .map(|_| {
            json!([
                t("核对服务", "Check services", "サービスを確認"),
                "completed",
                6,
                []
            ])
        })
        .collect();
    let turn = |id: i64, ask: &str, reply: &str, secs: u64, ran: usize, files: Value| {
        let task = format!("turn-{id}");
        [
            json!({"id":id,"entry":id,"role":"user","text":ask,"task_id":task,"created_at":"2026-12-23T05:16:00Z"}),
            json!({"id":id+1,"entry":id+1,"role":"assistant","text":reply,"task_id":task,"created_at":"2026-12-23T05:17:00Z",
                "activity":{"elapsed_secs":secs,"finished":true},"run_steps":steps(ran)}),
            json!({"id":id+2,"role":"changes","task_id":task,"files":files}),
        ]
    };
    let mut messages = Vec::new();
    messages.extend(turn(
        1,
        t(
            "整理部署文档",
            "Tidy the deployment notes",
            "デプロイ手順を整理",
        ),
        t("整理好了。", "Done.", "整理しました。"),
        95,
        6,
        json!([file("docs/deploy.md", 12, 4)]),
    ));
    messages.extend(turn(
        11,
        t("收尾", "Wrap up", "仕上げ"),
        t("都收好了。", "All wrapped up.", "完了しました。"),
        168,
        12,
        json!([file("notes/status.md", 1, 0)]),
    ));
    messages[4]["steps"] = json!(plan);
    messages.extend(turn(
        21,
        t(
            "现在服务器里跑了多少容器",
            "How many containers are running on the server right now?",
            "今サーバーで動いているコンテナ数は？",
        ),
        t(
            "一共 21 个，都在正常运行。",
            "21, all healthy.",
            "21 個、すべて正常です。",
        ),
        34,
        2,
        json!([
            file("notes/status.md", 1, 0),
            file("notes/containers.md", 21, 3)
        ]),
    ));
    messages.extend(turn(
        31,
        t(
            "你好 现在还看得见服务器吗",
            "Can you still reach the server?",
            "サーバーにまだつながる？",
        ),
        t(
            "看得见，整体正常。",
            "Yes, everything looks normal.",
            "つながります。すべて正常です。",
        ),
        21,
        1,
        json!([file("notes/status.md", 1, 0)]),
    ));
    if std::env::var_os("GENMUBOT_SCENE_FULL").is_some() {
        messages.push(json!({"id":41,"entry":41,"role":"question","action":{"id":"ask","status":"pending","connector":"question",
            "request":{"body":{"questions":[{"question":t("先发给谁确认？","Who should confirm first?","先に誰に確認しますか？")}]}}}}));
        messages[11]["result"] = json!({
            "delivered":[{"id":"report","filename":"report.pdf"}],
            "pulls":[{"url":"https://github.com/genmuon/genmubot/pull/12"}],
            "checks":[{"command":"cargo test","passed":true,"exit_code":0},{"command":"cargo clippy","passed":false,"exit_code":101}]
        });
    }
    messages[9]["attachments"] = json!([
        {"id":"shot","filename":"image.png"},
        {"id":"hash","filename":"ebec4a2b670f955f76ec178ba1b6a0c4d2e19f73.png"},
        {"id":"report","filename":t("服务器巡检报告.pdf","Server report.pdf","サーバー点検.pdf")}
    ]);
    s.messages = messages;
    if std::env::var_os("GENMUBOT_SCENE_FULL").is_some() {
        let saved = loc(s, "都收好了。", "All wrapped up.", "完了しました。");
        let path = crate::model::bookmarks_path(s.selected.as_deref().unwrap_or_default());
        s.put(path, json!({"bookmarks":[{"entry_id":12,"preview":saved}]}));
    }
}

/// A page of the Bot's settings dialog open over the chat and its conversation sidebar.
pub fn chat_side(s: &mut State, tab: view::bot_details::Tab) {
    chat_gallery(s);
    let bot = s.selected.clone().unwrap_or_default();
    if tab == view::bot_details::Tab::Access
        && let Ok(scope) = std::env::var("GENMUBOT_SCENE_ACCESS")
    {
        let apps = json!([{"id":"github","name":"GitHub","status":"connected"},
            {"id":"notion","name":"Notion","status":"connected"}]);
        if let Some(entry) = s.bots.iter_mut().find(|entry| entry["id"] == bot) {
            entry["connectors"] = json!(["github"]);
            entry["approval_by_operation"] =
                json!({"files":"auto","connectors":"ask","ssh":"ask","github":"auto"});
            if matches!(scope.as_str(), "team" | "resources") {
                let apps = if scope == "resources" {
                    entry["resource_limits_supported"] = true.into();
                    entry["resource_formats"] =
                        json!(["https://docs.example.org/{project}?locale={locale}"]);
                    entry["delivery_supported"] = true.into();
                    entry["ad_platforms"] = json!(["google_ads", "meta_ads", "x_ads"]);
                    entry["connectors"] = entry["ad_platforms"].clone();
                    json!([{"id":"google_ads","name":"Google Ads","status":"connected"},{"id":"meta_ads","name":"Meta Ads","status":"connected"},{"id":"x_ads","name":"X Ads","status":"connected"}])
                } else {
                    apps
                };
                entry["team"] = json!({"role":"admin","department":"design","department_name":"Studio","private":scope=="resources"});
                s.boot["team"] = json!({"user":"owner","admin":true});
                s.put(
                    format!("/computers?bot={bot}"),
                    json!({"computers":[{"id":"primary"},{"id":"studio","name":"Studio","online":true}]}),
                );
                s.put(format!("/connectors?bot={bot}"), json!({"connectors":apps}));
                s.put(format!("/team/bots/{bot}/deployment"),json!({"ssh_enabled":true,"can_manage_ssh":true,"deployments":[{"name":"Demo"},{"name":"Staging"}]}));
            } else {
                s.boot["connectors"] = apps;
            }
        }
        for key in ["telegram", "slack", "discord", "feishu"] {
            s.put(format!("/bots/{bot}/{key}"), json!({key:null}));
        }
    }
    if tab == view::bot_details::Tab::Memory {
        s.put(
            view::market::sheet::bot_skills_path(&bot),
            json!({"bots":[{"id":bot,"name":"Genmubot"}],"skills":[{
                "bot":bot, "name":loc(s,"周报","Weekly report","週報"),
                "stem":"weekly","path":format!("bots/{bot}/skills/weekly.md"),"enabled":true
            }]}),
        );
    }
    if tab == view::bot_details::Tab::Channels {
        for key in ["telegram", "slack", "discord", "feishu"] {
            s.put(format!("/bots/{bot}/{key}"), json!({key:null}));
        }
    }
    s.chat_side = true;
    view::bot_details::open(s, &bot, 1180.0);
    view::bot_details::select_tab(s, tab);
    if tab == view::bot_details::Tab::Access
        && std::env::var("GENMUBOT_SCENE_ACCESS").as_deref() == Ok("resources")
    {
        let asset = json!({"path":"Campaign media","identity":"example"});
        let report = json!({"path":"Reports","identity":"report"});
        let client = json!({"customer_id":"1000000001","login_customer_id":"2000000002"});
        for (source, target, other) in [
            (
                "files",
                asset,
                json!({"path":"Studio production originals and archives","identity":"second"}),
            ),
            (
                "company",
                report,
                json!({"path":"Notes","identity":"third"}),
            ),
            (
                "delivery",
                json!({"path":"Deliverables","identity":"delivery"}),
                json!({"path":"Review","identity":"review"}),
            ),
            (
                "links",
                json!({"name":"Studio Wiki","address":"https://docs.example.org/studio?locale=ja"}),
                json!({}),
            ),
            ("google_ads", client, json!({"customer_id":"3000000003"})),
            (
                "meta_ads",
                json!({"customer_id":"4000000004"}),
                json!({"customer_id":"5000000005"}),
            ),
            (
                "x_ads",
                json!({"customer_id":"sample-a"}),
                json!({"customer_id":"sample-b"}),
            ),
        ] {
            s.put(
                format!("/bots/{bot}/resource-options?source={source}"),
                json!({"source":source,"revision":2,"available":true,"targets":[target],
                "options":[{"name":"Studio","target":target},{"name":"West","target":other}]}),
            );
        }
        if let Some(item) = s.bots.iter_mut().find(|b| b["id"] == bot) {
            item["team"]["private_members"] = json!(["lee"]);
        }
        s.put(crate::view::panels::TEAM_ORG, json!({"private_chat_members":[{"user":"lee","name":"Jordan Lee"},{"user":"sam","name":"Sam"},{"user":"alex","name":"Alexandra Stone"}],
                "departments":[{"id":"design","name":"Studio"}]}));
        let initial = std::env::var("GENMUBOT_SCENE_RESOURCE_OPEN");
        if matches!(initial.as_deref(), Ok("links" | "all")) {
            s.edits
                .entry(format!("bot-link-edit-{bot}-name"))
                .or_default();
        }
        let open = &mut s.bot_details.resources_open;
        match initial.as_deref() {
            Ok("links") => open.extend(["folders", "links"]),
            Ok("first-link") => {
                open.extend(["folders", "links"]);
                let path = format!("/bots/{bot}/resource-options?source=links");
                s.put(path, json!({"source":"links","revision":0,"available":true,"targets":[],"options":[]}));
            }
            Ok("closed") => {}
            Ok("delivery") => open.extend(["folders", "delivery"]),
            Ok("members") => open.extend(["private-members"]),
            Ok("ads") => open.extend(["meta_ads", "x_ads"]),
            Ok("all") => open.extend([
                "folders",
                "company",
                "files",
                "delivery",
                "google_ads",
                "meta_ads",
                "x_ads",
                "links",
                "private-members",
            ]),
            _ => open.extend(["folders", "files", "google_ads"]),
        }
    }
    s.bot_details.renaming = std::env::var_os("GENMUBOT_SCENE_RENAMING").is_some();
    // A Bot that is not the Main Bot: the switch off and Delete this Bot at the foot.
    if std::env::var_os("GENMUBOT_SCENE_NOT_MAIN").is_some()
        && let Some(found) = s.bots.iter_mut().find(|b| b["id"].as_str() == Some(&bot))
    {
        found["main"] = false.into();
    }
    let fixed = |part: &str, name: &str, kind: &str| json!({"path":format!("bots/{bot}/{part}"),"name":crate::theme::tr(name),"kind":kind,"fixed":true});
    view::space::scene_folder(
        s,
        &format!("bots/{bot}"),
        vec![
            fixed("outputs", "成果物", "folder"),
            fixed("persona", "人格", "page"),
            fixed("memory", "记忆", "page"),
            fixed("skills", "技能", "folder"),
        ],
    );
    s.put(format!("/bots/{bot}/attachments?status=sent"), json!({"attachments":[
            {"id":"scene-sent-1","filename":loc(s, "十一月账单汇总.xlsx", "november-expenses.xlsx", "11月経費まとめ.xlsx"),"status":"sent","from":"bot","bot_id":bot,"size_bytes":48213},
            {"id":"scene-sent-2","filename":loc(s, "发票.pdf", "invoice.pdf", "領収書.pdf"),"status":"sent","from":"user","bot_id":bot,"size_bytes":183004},
        ]}),
    );
    s.messages
        .push(json!({"id":"scene-doc","role":"assistant","text":loc(
            s,
            "汇总写进了 [周报](<genmubot-space:mine/周报/第47周.md>)。",
            "Saved the summary in [Weekly Report](<genmubot-space:mine/reports/week-47.md>).",
            "まとめを [週報](<genmubot-space:mine/週報/第47週.md>) に保存しました。",
        )}));
    s.put(format!("/bots/{bot}/routines"), json!({"routines":[
            {"id":"daily","bot_id":bot,"name":loc(s, "每日简报", "Daily briefing", "デイリーブリーフィング"),"schedule":"0 9 * * *","enabled":true,"quiet":false},
            {"id":"weekly","bot_id":bot,"name":loc(s, "周报", "Weekly report", "週報"),"schedule":"0 18 * * 5","enabled":false,"quiet":true,"failure_count":3,"last_error":loc(s, "连接超时", "Connection timed out", "接続がタイムアウトしました")},
        ]}),
    );
}

pub fn reply_chart(s: &mut State) {
    chat(s);
    s.messages[0]["text"] = json!(loc(
        s,
        "本周负载如何？",
        "How is this week's load?",
        "今週の負荷は？"
    ));
    let card = json!({"t":"card","p":{"title":loc(s,"过去 7 天","Last 7 days","過去 7 日間")},"c":[
        {"t":"line","p":{"labels":["Mon","Tue","Wed","Thu","Fri","Sat","Sun"],"values":[32,28,41,37,51,84,62]}},
        {"t":"pairs","p":{"items":[["CPU","62%"],["RAM","8.4 GB"],["SSD","215 GB"]]}}
    ]});
    s.messages[1]["text"] = json!(format!("```genmubot-card\n{card}\n```"));
}

/// Leave Wednesday blank or enter zero to compare the same observation across views.
pub fn reply_measurements(s: &mut State) {
    chat(s);
    s.messages[0]["text"] = json!(loc(
        s,
        "这三天完成了多少？",
        "How many did we finish each day?",
        "3日間の実績は？"
    ));
    let t = |zh, en, ja| loc(s, zh, en, ja);
    let count = json!({"field":"count"});
    let card = json!({"t":"card","p":{"title":t("每日完成量","Daily totals","日別の実績")},"c":[
        {"t":"input","p":{"key":"count","label":t("周三","Wednesday","水曜日"),"value":""}},
        {"t":"stat","p":{"label":t("已完成","Completed","完了"),"value":count}},
        {"t":"line","p":{"labels":[t("周二","Tue","火"),t("周三","Wed","水"),t("周四","Thu","木")],"values":[12,count,37]}},
        {"t":"progress","p":{"label":t("目标进度","Goal progress","目標達成率"),"value":count,"max":100}}
    ]});
    s.messages[1]["text"] = json!(format!("```genmubot-card\n{card}\n```"));
}

/// Totals, then the same figures of two things, each with its conversion in brackets.
pub fn reply_data(s: &mut State) {
    chat(s);
    let t = |zh, en, ja| loc(s, zh, en, ja);
    let spend = t("花费 / 日预算", "Spend / daily budget", "費用 / 1日の予算");
    let used = t("预算进度", "Budget used", "予算の消化率");
    let clicks = t(
        "展示 / 点击（点击率）",
        "Views / clicks (rate)",
        "表示 / クリック（率）",
    );
    let cost = t("单次转化成本", "Cost per install", "獲得単価");
    let heads = json!([
        t("指标", "Measure", "指標"),
        t("数值", "Value", "数値"),
        t("换算和说明", "Notes", "換算・補足"),
    ]);
    let card = json!({"t":"card","p":{"title":t("今日广告数据","Today’s ads","本日の広告"),"source":t("示例数据 · 截至 16:00","Sample data, as of 16:00","サンプルデータ 16:00時点")},"c":[
        {"t":"pairs","p":{"heads":heads,"items":[
            [t("总花费","Total spend","費用合計"),t("$156.69（约 25,305 日元）","$156.69 (about ¥25,305)","$156.69（約25,305円）")],
            [used,t("34.8%（预算 $450 / 约 72,675 日元）","34.8% (budget $450, about ¥72,675)","34.8%（予算$450、約72,675円）")],
            [t("总转化（安装）","Installs","インストール数"),t("53 次","53","53件")]
        ]}},
        {"t":"columns","c":[
            {"t":"pairs","p":{"title":t("安卓","Android","Android"),"heads":heads,"items":[
                [spend,t("$105.21（约 16,991 日元） / $300（约 48,450 日元）","$105.21 (about ¥16,991) / $300 (about ¥48,450)","$105.21（約16,991円） / $300（約48,450円）")],
                [used,"35.1%"],
                [clicks,"34,413 / 771（2.24%）"],
                [t("转化","Installs","獲得数"),t("52 次","52","52件")],
                [cost,t("$2.02（约 327 日元）","$2.02 (about ¥327)","$2.02（約327円）")]
            ]}},
            {"t":"pairs","p":{"title":t("苹果","iPhone","iPhone"),"heads":heads,"items":[
                [spend,t("$51.48（约 8,313 日元） / $150（约 24,225 日元）","$51.48 (about ¥8,313) / $150 (about ¥24,225)","$51.48（約8,313円） / $150（約24,225円）")],
                [used,"34.3%"],
                [clicks,"23,303 / 213（0.91%）"],
                [t("转化（实时）","Installs (live)","獲得数（速報）"),t("1 次（回传常有延迟）","1 (reports arrive late)","1件（反映に遅れあり）")],
                [cost,t("$51.48（约 8,313 日元）","$51.48 (about ¥8,313)","$51.48（約8,313円）")]
            ]}}
        ]}
    ]});
    let summary = t(
        "安卓平稳，**苹果花钱快、转化少**。",
        "Android is steady. **iPhone spends fast and converts little.**",
        "Android は安定、**iPhone は費用に対して獲得が少なめ**です。",
    );
    let question = t(
        "看一下今天的广告数据",
        "How are today’s ads doing?",
        "今日の広告の数字を見せて",
    );
    s.messages[0]["text"] = json!(question);
    s.messages[1]["text"] = json!(format!("{summary}\n\n```genmubot-card\n{card}\n```"));
    let ask = json!([{"question":loc(
        s,
        "苹果端重启后转化掉得很明显，你打算怎么处理？",
        "iPhone installs fell after the restart. What would you like to do?",
        "再開後に iPhone の獲得が大きく減りました。どうしますか？",
    ),"options":[
        loc(s, "查苹果端转化配置和近期变更记录", "Check the iPhone tracking setup and recent changes", "iPhone の計測設定と最近の変更を調べる"),
        loc(s, "把苹果日预算降到 $80（约 12,920 日元）并排查原因", "Cut the iPhone budget to $80 a day and look for the cause", "iPhone の予算を1日$80（約12,920円）に下げて原因を調べる"),
        loc(s, "明天此时回来复核苹果端归因是否补齐", "Check again this time tomorrow for late reports", "明日の同じ時間に反映を確認する"),
        loc(s, "先不动，继续观察", "Leave it and keep watching", "そのまま様子を見る"),
    ],"multiple":false}]);
    s.messages.push(json!({"id":"q-data","entry":12,"role":"question","text":"","created_at":"2026-11-06T12:00:04Z",
        "action":{"id":"q-data","payload_hash":"shown","status":"pending","request":{"body":{"questions":ask}}}}));
}

/// An editable invitation. Its only actions are local edits, copy and reset.
pub fn reply_form(s: &mut State) {
    chat(s);
    let t = |zh, en, ja| loc(s, zh, en, ja);
    let question = t(
        "帮我写一份下周三的设计评审邀请。",
        "Draft an invitation for next Wednesday’s design review.",
        "来週水曜日のデザインレビューの案内を作って。",
    );
    let summary = t(
        "邀请函已经拟好。你可以修改时间和地点，再复制给同事。",
        "You can edit the time and location before copying the invitation.",
        "日時と場所を編集してから、案内をコピーできます。",
    );
    let room = t("会议室", "In person", "会議室");
    let card = json!({"t":"card","p":{"title":t("设计评审邀请","Design review","デザインレビュー")},"c":[
        {"t":"filter","p":{"key":"venue","label":t("参加方式","Attendance","参加方法"),"items":[
            room,t("视频会议","Video call","オンライン"),t("线上及线下","Hybrid meeting","ハイブリッド")
        ]}},
        {"t":"columns","c":[
            {"t":"input","p":{"key":"time","label":t("时间","Time","日時"),"value":t("周三 15:00","Wednesday, 3 pm","水曜日 15:00")}},
            {"t":"input","p":{"key":"place","label":t("地点","Location","場所"),"value":t("三楼会议室","Room 302","3階会議室"),"when":{"field":"venue","eq":room}}}
        ]},
        {"t":"input","p":{"key":"body","label":t("正文","Message","本文"),"kind":"multiline","value":t(
            "请带上新版原型。我们会一起走一遍注册流程，确认上线前还需要修改的地方。",
            "Please bring the latest prototype. We’ll walk through sign-up and agree on the remaining changes.",
            "最新の試作品をお持ちください。登録の流れを確認し、公開前の修正点を決めます。"
        )}},
        {"t":"check","p":{"key":"notes","label":t("附上上次评审的会议记录","Include the notes from our last review","前回の議事録を添付する")}},
        {"t":"button","p":{"action":"copy"}}
    ]});
    s.messages[0]["text"] = json!(question);
    s.messages[1]["text"] = json!(format!("{summary}\n\n```genmubot-card\n{card}\n```"));
}

/// A reply that names files, app pages and an ordinary web page in its sentences.
pub fn reply_links(s: &mut State) {
    chat(s);
    let question = loc(
        s,
        "登录的问题修好了吗？",
        "Is the sign-in bug fixed?",
        "ログインの不具合は直った？",
    );
    let answer = loc(
        s,
        "修好了，改动在 [登录重试 #128](https://github.com/example/app/pull/128)，等你看。\n\n原因写在 [排查记录.md](outputs/排查记录.md)，受影响的账号在 [影响范围.xlsx](outputs/影响范围.xlsx)，设计稿是 [登录页](https://www.figma.com/file/example)。\n\n- 重试逻辑：[`retry.rs`](src/auth/retry.rs:42)\n- 完整复盘：[十一月第三周登录故障的时间线、影响范围和后续改进清单.md](outputs/retro.md)\n\n| 文件 | 用途 |\n|---|---|\n| [演示.mp4](outputs/demo.mp4) | 修复前后对比 |\n| [日志.zip](outputs/logs.zip) | 原始日志 |\n\n背景可以看 [这篇文章](https://example.com/retries)，或 https://github.com/example/app/issues/90 。",
        "Fixed. The change is in [Retry sign-in #128](https://github.com/example/app/pull/128), ready for you.\n\nThe cause is in [findings.md](outputs/findings.md), the accounts affected are in [impact.xlsx](outputs/impact.xlsx), and the design is [Sign-in page](https://www.figma.com/file/example).\n\n- Retry logic: [`retry.rs`](src/auth/retry.rs:42)\n- Full review: [Timeline, impact and follow-up list for the sign-in outage in the third week of November.md](outputs/retro.md)\n\n| File | For |\n|---|---|\n| [demo.mp4](outputs/demo.mp4) | Before and after |\n| [logs.zip](outputs/logs.zip) | Raw logs |\n\nFor background see [this article](https://example.com/retries) or https://github.com/example/app/issues/90.",
        "直りました。変更は [ログインの再試行 #128](https://github.com/example/app/pull/128) です。\n\n原因は [調査メモ.md](outputs/調査メモ.md)、影響したアカウントは [影響範囲.xlsx](outputs/影響範囲.xlsx)、デザインは [ログイン画面](https://www.figma.com/file/example) にあります。",
    );
    s.messages[0]["text"] = json!(question);
    s.messages[1]["text"] = json!(answer);
}

pub fn reply_tones(s: &mut State) {
    chat(s);
    let question = loc(
        s,
        "今天的广告怎么样？",
        "How are the ads today?",
        "今日の広告はどう？",
    );
    let answer = loc(
        s,
        "安卓 [涨了 12%](tone:success)，苹果 [掉了 40%](tone:danger)，先处理苹果。\n\n- 苹果花费 **[$51.48](tone:warning)**，只带来 **[1 次](tone:danger)** 转化\n- 建议今天把苹果预算降到 [**$80**](tone:accent)\n- [数据截至 16:00，回传常有延迟](tone:muted)\n\n| 渠道 | 转化 | 变化 |\n|---|---:|---:|\n| [安卓](tone:info) | 52 | [+12%](tone:success) |\n| 苹果 | 1 | [-40%](tone:danger) |\n\n写法是 `[词](tone:danger)`。",
        "Android is [up 12%](tone:success) and iPhone is [down 40%](tone:danger). Start with iPhone.\n\n- iPhone spent **[$51.48](tone:warning)** for **[1](tone:danger)** install\n- Cut its budget to [**$80**](tone:accent) today\n- [As of 16:00; reports often arrive late](tone:muted)\n\n| Channel | Installs | Change |\n|---|---:|---:|\n| [Android](tone:info) | 52 | [+12%](tone:success) |\n| iPhone | 1 | [-40%](tone:danger) |\n\nWritten as `[words](tone:danger)`.",
        "Android は [12%増](tone:success)、iPhone は [40%減](tone:danger) です。iPhone から対応しましょう。\n\n- iPhone の費用は **[$51.48](tone:warning)**、獲得は **[1件](tone:danger)** だけです\n- 今日の予算を [**$80**](tone:accent) に下げる案です\n- [16:00時点。反映に遅れがあります](tone:muted)",
    );
    s.messages[0]["text"] = json!(question);
    s.messages[1]["text"] = json!(answer);
}

pub fn reply_cards(s: &mut State) {
    chat(s);
    let t = |zh, en, ja| loc(s, zh, en, ja);
    let question = t(
        "每天多投 500 美元，30 天要多花多少？",
        "What would an extra $500 a day cost over 30 days?",
        "広告費を毎日500ドル増やすと、30日間でいくらかかる？",
    );
    let summary = t(
        "30 天会多花 **15,000 美元**。拖动滑块可以试算其他预算。",
        "That adds **$15,000** over 30 days. Drag the slider to try a different budget.",
        "30日間で **15,000ドル** 増えます。スライダーで他の金額も試せます。",
    );
    let card = json!({"t":"card","p":{"title":t("广告预算试算","Ad budget estimate","広告費の試算")},"c":[
        {"t":"slider","p":{"key":"daily","label":t("每日增额（美元）","Daily increase (USD)","1日あたりの増額（ドル）"),"min":0,"max":1000,"step":50,"value":500}},
        {"t":"columns","c":[
            {"t":"stat","p":{"label":t("7 天","7 days","7日間"),"value":{"field":"daily","mul":7,"suffix":" USD"}}},
            {"t":"stat","p":{"label":t("30 天","30 days","30日間"),"value":{"field":"daily","mul":30,"suffix":" USD"}}}
        ]},
        {"t":"details","p":{"key":"info","label":t("计算方式","How it works","計算方法")},"c":[
            t("每日增额 × 投放天数。试算不会修改广告。","Daily increase × days. This estimate leaves your ads unchanged.","1日あたりの増額 × 配信日数。広告の設定は変わりません。")
        ]}
    ]});
    s.messages[0]["text"] = json!(question);
    s.messages[1]["text"] = json!(format!("{summary}\n\n```genmubot-card\n{card}\n```"));
}

/// Everyday conversations, to judge the chat from pictures: GENMUBOT_SCENE_GALLERY picks
/// 0 a long written answer, 1 a run in progress, 2 the small things around a message,
/// 3 a conversation not yet begun, 4 a message being written during a run, 5 a group,
/// 6 approvals, 7 a message's menu, 8 a run's file changes, 9 a verified preview,
/// 10 a private preview, 11 the same turn opened by another team member, 12 live developer steps.
/// 13 a stopped reply. The named cases cover resource approvals, reports and a deployed site.
pub fn chat_gallery(s: &mut State) {
    let page = std::env::var("GENMUBOT_SCENE_GALLERY").ok();
    chat_gallery_page(s, page.as_deref());
}

pub(crate) fn chat_gallery_page(s: &mut State, page: Option<&str>) {
    chat(s);
    s.threads = vec![];
    let at = |d: u32, m: u32| format!("2026-11-{d:02}T03:{m:02}:00Z");
    let said = |e: i64, r: &str, t: &str, d: u32, m: u32| json!({"id":e.to_string(),"entry":e,"role":r,"text":t,"task_id":format!("t{e}"),"created_at":at(d, m)});
    let lang = s.language.clone();
    let t = |zh: &'static str, en: &'static str, ja: &'static str| loc_lang(&lang, zh, en, ja);
    let dinner_spots = t(
        "找到三家评分 4.5 以上的居酒屋，离公司都在十分钟以内。",
        "Found three spots rated 4.5+ within a 10-minute walk of the office.",
        "会社から徒歩 10 分以内で評価 4.5 以上の居酒屋を 3 軒見つけました。",
    );
    let dinner_ask = t(
        "周五聚餐帮我找个地方",
        "Find a place for Friday's team dinner",
        "金曜の懇親会のお店を探して",
    );
    s.messages = match page {
        Some("1") => {
            s.thinking = vec![("t4".into(), "fixture-main".into(), "command:1".into())];
            let read_bills = t(
                "读上个月的账单",
                "Read last month's statements",
                "先月の明細を読む",
            );
            s.plans.insert(
                "t4".into(),
                vec![
                    plan_step(read_bills, "completed", 12, &["read"]),
                    plan_step(
                        t(
                            "看仓库里的改动",
                            "Review repository changes",
                            "リポジトリの変更を確認する",
                        ),
                        "completed",
                        95,
                        &["command", "github"],
                    ),
                    plan_step(
                        t(
                            "按类别汇总进 Notion",
                            "Summarize by category in Notion",
                            "カテゴリ別に Notion へ集計する",
                        ),
                        "in_progress",
                        0,
                        &["command", "notion"],
                    ),
                    plan_step(
                        t(
                            "写成一页报告",
                            "Write a one-page report",
                            "1 ページのレポートにまとめる",
                        ),
                        "pending",
                        0,
                        &[],
                    ),
                ],
            );
            let mut partial = said(
                4,
                "assistant",
                t(
                    "上个月一共支出 **¥84,210**，比十月少 12%。最大的三项是：\n\n1. 餐饮 ¥32,100\n2. 订阅 ¥12,800",
                    "Total spending last month was **$842.10**, down 12% from October. Top categories:\n\n1. Dining $321.00\n2. Subscriptions $128.00",
                    "先月の合計支出は **¥84,210** で、10 月より 12% 減りました。上位の項目は次の通りです：\n\n1. 食費 ¥32,100\n2. サブスク ¥12,800",
                ),
                19,
                2,
            );
            partial["streaming"] = true.into();
            vec![
                said(
                    1,
                    "user",
                    t(
                        "帮我看看上个月花了多少钱",
                        "Check how much I spent last month",
                        "先月いくら使ったか確認して",
                    ),
                    19,
                    0,
                ),
                json!({"id":"plan:t2","role":"plan","task_id":"t2","created_at":at(19, 0),"steps":[[read_bills,"completed",12,["read"]],[t("按类别汇总", "Group by category", "カテゴリ別に集計する"),"completed",48,["command"]]]}),
                said(
                    2,
                    "assistant",
                    t(
                        "稍等，我先把账单读一遍。",
                        "One moment, reading through the statements first.",
                        "少々お待ちください。まず明細を確認します。",
                    ),
                    19,
                    1,
                ),
                said(
                    3,
                    "user",
                    t(
                        "顺便和十月比一下",
                        "Compare it with October too",
                        "ついでに 10 月とも比較して",
                    ),
                    19,
                    1,
                ),
                partial,
            ]
        }
        Some("2" | "7") => {
            s.reactions = vec![
                json!({"entry":2,"emoji":"👍","who":"user"}),
                json!({"entry":2,"emoji":"🎉","who":"bot"}),
                json!({"entry":3,"emoji":"👀","who":"bot"}),
            ];
            let mut reply = said(
                3,
                "user",
                t(
                    "就订这家，周五晚上七点，四个人",
                    "Book this one for Friday at 7 PM, table for four",
                    "ここを金曜 19 時、4 名で予約して",
                ),
                18,
                5,
            );
            reply["reply"] = json!({"entry":2,"from":"bot","text":dinner_spots,"name":"Genmubot"});
            // The note a run that stopped early leaves (presentation.rs).
            let failed = json!({"id":"ending:t5","task_id":"t5","role":"assistant","text":t(
                "执行没有完成：Codex 的额度用完了",
                "Run did not finish: Codex usage limit reached",
                "実行を完了できませんでした：Codex の利用上限に達しました",
            ),"failed":true,"notice":true,"retryable":true,"created_at":at(19, 1)});
            vec![
                said(1, "user", dinner_ask, 18, 0),
                said(2, "assistant", dinner_spots, 18, 1),
                reply,
                json!({"id":"f1","entry":4,"role":"file","text":"","file":{"id":"file-1","filename":t("周五聚餐安排.pdf", "friday-dinner-plan.pdf", "金曜懇親会プラン.pdf"),"size_bytes":284_112},"created_at":at(18, 6)}),
                json!({"id":"r1","role":"system","origin":"routine","text":t(
                    "每天 9:00 的定时任务：检查订位有没有变化。",
                    "Daily 9:00 routine: check whether the reservation changed.",
                    "毎日 9:00 の定期タスク：予約状況に変更がないか確認。",
                ),"created_at":at(19, 0)}),
                // A reply run on another model says so (presentation.rs `run`), by the
                // model menu's name.
                {
                    s.boot["providers"] = providers()["providers"].clone();
                    let mut said = said(
                        6,
                        "assistant",
                        t(
                            "订位没有变化。",
                            "No changes to the reservation.",
                            "予約内容に変更はありません。",
                        ),
                        19,
                        0,
                    );
                    said["run"] = json!({"provider":"claude","vendor":null,"model":"opus"});
                    said
                },
                said(
                    5,
                    "user",
                    t(
                        "把订位信息发到我邮箱\n抄送给小森",
                        "Email the reservation details to me\nCC Mika",
                        "予約情報を自分のメールに送って\n美香さんにも CC して",
                    ),
                    19,
                    1,
                ),
                failed,
                json!({"id":"m9","entry":9,"role":"user","text":t("看一下这封", "Take a look at this one", "これを見てください"),"attachments":[{"id":"mail-1","filename":t(
                    "Re: 【重要】关于第三季度销售汇总以及明年预算调整的几点说明和后续安排（请各部门负责人在周五前回复确认）FW: Quarterly sales summary and next year budget adjustments.md",
                    "Re: [Important] Notes and next steps on the Q3 sales summary and next year's budget adjustments (department leads please confirm by Friday) FW: Quarterly sales summary.md",
                    "Re: 【重要】第3四半期売上まとめおよび来期予算調整に関するご案内と今後の進め方（各部門責任者は金曜までにご確認ください）FW: Quarterly sales summary.md",
                ),"size_bytes":2841}],"created_at":at(19, 2)}),
                said(7, "user", t("好", "Sounds good", "了解"), 19, 2),
                said(8, "assistant", "👌", 19, 2),
            ]
        }
        Some("3") => vec![],
        Some("6") => {
            s.boot["connectors"] = json!([{"id":"notion","name":"Notion"},
                {"id":"gmail","name":"Gmail"},{"id":"mail","name":crate::theme::tr("邮箱")}]);
            let ask = |id: &str, status: &str, text: &str, m: u32, mut a: Value| {
                a["id"] = id.into();
                a["payload_hash"] = "shown".into();
                a["status"] = status.into();
                json!({"id":id,"role":"approval","text":text,"created_at":at(19, m),"action":a})
            };
            let mail_raw = t(
                "From: me@example.invalid\r\nTo: tanaka@example.invalid\r\nCc: sato@example.invalid\r\nSubject: Friday dinner\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n田中さん、金曜 19 時に八名で予約しました。\r\n",
                "From: me@example.invalid\r\nTo: tanaka@example.invalid\r\nCc: sato@example.invalid\r\nSubject: Friday dinner\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nHi Tanaka, booked a table for 8 this Friday at 7 PM.\r\n",
                "From: me@example.invalid\r\nTo: tanaka@example.invalid\r\nCc: sato@example.invalid\r\nSubject: 金曜の懇親会\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n田中さん、金曜 19 時に八名で予約しました。\r\n",
            );
            vec![
                said(
                    1,
                    "user",
                    t(
                        "把周五的安排存成文件，再把那两封订位邮件标成已读",
                        "Save Friday's plan to a file and mark those two reservation emails as read",
                        "金曜の予定をファイルに保存して、予約メール 2 通を既読にして",
                    ),
                    19,
                    0,
                ),
                ask(
                    "a1",
                    "approved",
                    t("修改文件", "Modify file", "ファイルを変更"),
                    1,
                    json!({"request":{"method":"POST","path":"/files","body":{"name":t("周五聚餐安排.txt", "friday-dinner-plan.txt", "金曜懇親会プラン.txt")}}}),
                ),
                ask(
                    "a2",
                    "pending",
                    &crate::theme::tr("修改邮件"),
                    2,
                    json!({"connector":"mail","request":{"method":"PATCH","path":"/box/messages/7,8","query":{"folder":"INBOX"},"body":{"seen":true}}}),
                ),
                ask(
                    "a3",
                    "pending",
                    &crate::theme::tr("新建页面"),
                    3,
                    json!({"connector":"notion","request":{"method":"TOOL","path":"/create_page","body":{
                    "parent":{"page_id":t("周五聚餐", "Friday Dinner", "金曜懇親会")},"title":t("订位记录", "Reservation Log", "予約記録"),"public":false,
                    "tags":[t("聚餐", "dinner", "懇親会"),t("十一月", "november", "11月")],
                    "children":[{"type":"paragraph","text":t("中央小酒馆，19:00，八位。", "Bistro Central, 19:00, party of 8.", "ビストロ中央、19:00、8 名。")}]}}}),
                ),
                ask(
                    "a4",
                    "pending",
                    &crate::theme::tr("发邮件"),
                    4,
                    json!({"connector":"gmail","gmail_preview":gmail_preview(mail_raw),
                    "request":{"method":"POST","path":"/users/me/messages/send","body":{"raw":"RnJvbTo"}}}),
                ),
            ]
        }
        Some("4") => {
            s.running = true;
            s.supplement_task = Some("t3".into());
            s.follow_up = Some(true);
            s.queued_messages = Some(vec![crate::model::QueuedMessage {
                receiving: false,
                task: "t4".into(),
                text: t(
                    "选好后整理成一张表",
                    "Put the final picks into a table",
                    "決まったら表にまとめて",
                )
                .into(),
                follow_up: None,
                has_attachments: false,
                held: false,
            }]);
            s.thinking = vec![("t3".into(), "fixture-main".into(), "search:1".into())];
            s.composer = TextEdit::new(t(
                "再加两条要求：\n1. 人均不超过五千日元\n2. 要有包间",
                "Add two more requirements:\n1. Under $40 per person\n2. Private room available",
                "条件を 2 つ追加：\n1. 1 人 5,000 円以内\n2. 個室あり",
            ));
            s.queue_reply(
                2,
                crate::composition::ReplyFrom::Bot,
                dinner_spots,
                Some("Genmubot".into()),
            );
            s.draft_attachments.insert(
                s.draft_key(),
                vec![
                    json!({"id":"file-2","filename":t("上次聚餐的账单.pdf", "last-dinner-receipt.pdf", "前回の懇親会領収書.pdf"),"size_bytes":184_112}),
                    json!({"id":"file-3","filename":t("座位图.png", "seating-map.png", "座席図.png"),"size_bytes":1_284_112}),
                ],
            );
            // GENMUBOT_SCENE_DRAFT=none: the same run with nothing typed, where send is stop.
            if let Ok(mode @ ("none" | "text")) = std::env::var("GENMUBOT_SCENE_DRAFT").as_deref() {
                if mode == "none" {
                    s.composer = TextEdit::default();
                }
                s.draft_attachments.clear();
                s.clear_reply();
            }
            let mut active = said(
                3,
                "user",
                t(
                    "看看哪家周五晚上还有位",
                    "Check which ones still have seats Friday evening",
                    "金曜の夜に空席があるか確認して",
                ),
                18,
                2,
            );
            active["activity"] = json!({"started_ms":chrono::Utc::now().timestamp_millis()-12000});
            vec![
                said(1, "user", dinner_ask, 18, 0),
                json!({"id":"plan:t2","role":"plan","task_id":"t2","created_at":at(18, 0),"steps":[
                    [t("搜附近的居酒屋", "Search nearby restaurants", "近くの居酒屋を検索"),"completed",12,["search"]],
                    [t("比较评分和距离", "Compare ratings and distance", "評価と距離を比較"),"completed",48,["read","command"]],
                    [t("挑出三家", "Pick top three options", "3 軒を厳選"),"completed",3,[]]
                ]}),
                said(2, "assistant", dinner_spots, 18, 1),
                active,
            ]
        }
        Some("5") => {
            working_room(s);
            let spoke = |e: i64, who: &str, text: &str, m: u32| {
                let mut row = said(e, "assistant", text, 19, m);
                row["speaker"] = who.into();
                row
            };
            s.thinking.truncate(2);
            vec![
                said(
                    1,
                    "user",
                    t(
                        "周五发版，各自还差什么？",
                        "For Friday's release, what's still left on everyone's side?",
                        "金曜のリリースに向けて、あと何が残っていますか？",
                    ),
                    19,
                    0,
                ),
                spoke(
                    2,
                    "fixture-wizard",
                    t(
                        "桌面端全量检查还没跑，今晚跑完。",
                        "Full desktop verification hasn't run yet—finishing it tonight.",
                        "デスクトップ版の全件チェックがまだです。今夜中に終わらせます。",
                    ),
                    1,
                ),
                spoke(
                    3,
                    "fixture-frog",
                    t(
                        "更新速报写了中文，日文和英文还差两条。",
                        "Release notes are done in Chinese; two items left for English and Japanese.",
                        "リリースノートは中国語版が完了。日本語版と英語版があと 2 項目です。",
                    ),
                    1,
                ),
                spoke(4, "fixture-fox", "👍", 2),
                said(
                    5,
                    "user",
                    t(
                        "好，速报明早给我看一眼",
                        "Great, send me the release notes tomorrow morning.",
                        "了解。明日の朝、リリースノートを見せてください。",
                    ),
                    19,
                    3,
                ),
                spoke(
                    6,
                    "fixture-frog",
                    t("没问题。", "Will do.", "承知しました。"),
                    3,
                ),
            ]
        }
        Some("8") => {
            // A run's changes and results open in the docked Changes tab, one file's diff open.
            s.developer = true;
            s.chat_side = true;
            s.chat_side_tab = crate::model::ChatSideTab::Changes;
            s.ed_map(json!({
                "side-changes-t2-src/money.rs": "",
                "plan-done-t2": ""
            }));
            let mut changes = said(3, "changes", "", 19, 2);
            changes["task_id"] = json!("t2");
            changes["files"] = json!([
                {"path":"src/money.rs","before":"a","after":"b","added":3,"removed":1,
                 "diff":"@@ -10,6 +10,8 @@\n fn format(amount: i64) -> String {\n-    format!(\"{amount}\")\n+    let yen = amount / 100;\n+    let sen = amount % 100;\n+    format!(\"{yen}.{sen:02}\")\n }\n"},
                {"path":"src/money_tests.rs","before":null,"after":"c","added":12,"removed":0,"diff":"@@ -0,0 +1,12 @@\n+#[test]\n"},
                {"path":"assets/logo.png","before":"d","after":"e","binary":true}
            ]);
            changes["result"] = json!({
                "delivered":[{"id":"fixture-money-csv","bot_id":"fixture-main","filename":"money.csv"}],
                "pulls":[{"url":"https://github.com/example/bookkeeping/pull/42"}],
                "checks":[{"command":"cargo test","passed":false,"exit_code":101}]
            });
            let mut reply = said(
                2,
                "assistant",
                t(
                    "**账目汇总已更新。** 账簿和导出的 CSV 都会显示两位小数。旧记录打开后也会使用同一种格式。\n\n- 核对了正数、负数和零金额。\n- 舍入测试发现一处边界值，已记到检查结果。\n\n[查看这轮的 PR](https://github.com/example/bookkeeping/pull/42)",
                    "**Ledger summary updated.** Both the ledger and exported CSV now format amounts to two decimal places, including older records.\n\n- Verified positive, negative, and zero amounts.\n- Flagged one rounding edge case in the check output.\n\n[View this run's PR](https://github.com/example/bookkeeping/pull/42)",
                    "**帳簿サマリーを更新しました。** 帳簿と出力 CSV のどちらも小数点以下 2 桁で表示され、既存の記録にも同じ形式が適用されます。\n\n- 正数・負数・ゼロの金額を確認しました。\n- 丸めテストで境界ケースを 1 件検出し、チェック結果に記録しました。\n\n[この実行の PR を表示](https://github.com/example/bookkeeping/pull/42)",
                ),
                19,
                2,
            );
            reply["task_id"] = json!("t2");
            reply["run_steps"] = json!([
                {
                    "kind": "edit",
                    "text": t(
                        "更新金额格式",
                        "Update currency formatting",
                        "金額フォーマットを更新"
                    ),
                    "status": "done"
                },
                {
                    "kind": "command",
                    "text": t("导出示例账目", "Export sample ledger", "サンプル帳簿を出力"),
                    "status": "done"
                },
                {
                    "kind": "command",
                    "text": t("核对舍入测试", "Verify rounding tests", "丸めテストを確認"),
                    "status": "done"
                }
            ]);
            reply["activity"] = json!({"elapsed_secs":72,"bots":[{"name":t("检查 Bot", "Check Bot", "チェック Bot"),"status":"completed"}]});
            vec![
                said(
                    1,
                    "user",
                    t(
                        "金额显示改成两位小数",
                        "Format all amounts with two decimal places",
                        "金額表示を小数点以下 2 桁に変更して",
                    ),
                    19,
                    0,
                ),
                reply,
                changes,
            ]
        }
        Some("12") => {
            s.developer = true;
            s.running = true;
            s.thinking = vec![("t2".into(), "fixture-main".into(), "command:1".into())];
            let mut reply = said(
                2,
                "assistant",
                t(
                    "正在验证舍入规则。",
                    "Checking the rounding rules.",
                    "丸め処理を確認しています。",
                ),
                19,
                1,
            );
            reply["streaming"] = true.into();
            reply["activity"] = json!({"started_ms":chrono::Utc::now().timestamp_millis()-12000});
            reply["run_steps"] = json!([
                {"kind":"read","text":"src/money.rs","status":"done"},
                {"kind":"command","text":"cargo test rounding","status":"failed","error":"1 failed"},
                {"kind":"edit","text":"src/money.rs +3/-1","status":"done"},
                {"kind":"command","text":"cargo test --package ledger --test rounding --all-features -- --nocapture","status":"running"}
            ]);
            vec![
                said(
                    1,
                    "user",
                    t(
                        "检查金额舍入",
                        "Check currency rounding",
                        "金額の丸め処理を確認して",
                    ),
                    19,
                    0,
                ),
                reply,
            ]
        }
        // A reply someone stopped: with nothing written, after changing a file, and mid-answer.
        Some("13") => {
            let word = crate::theme::tr("已停止");
            let ask = |e: i64, task: &str, m: u32| {
                let mut ask = said(e, "user", dinner_ask, 19, m);
                ask["task_id"] = json!(task);
                ask
            };
            let ended = |e: i64, task: &str, words: &str, m: u32| {
                json!({"id":e.to_string(),"entry":e,"role":"assistant",
                "task_id":task,"text":words,"end_note":word,"stopped":true,"retryable":true,"created_at":at(19, m)})
            };
            vec![
                ask(1, "s1", 0),
                json!({"id":"ending:s1","task_id":"s1","role":"assistant","text":word,"notice":true,
                    "retryable":true,"stopped":true,"created_at":at(19, 1)}),
                ask(2, "s2", 2),
                ended(3, "s2", "", 3),
                json!({"id":"c2","role":"changes","task_id":"s2","files":[
                    {"path":"notes/friday-dinner.md","added":1,"removed":0,"diff":"@@ -1 +1,2 @@\n old\n+new\n"}]}),
                ask(4, "s3", 4),
                ended(5, "s3", dinner_spots, 5),
            ]
        }
        Some(
            "ad-budget" | "wiki-publish" | "file-delivery" | "file-delivered" | "report-daily",
        ) => {
            s.developer = false;
            let delivered = page == Some("file-delivered");
            s.boot["team"] = json!({"me":if delivered{"lee"}else{"owner"}});
            if let Some(bot) = s.bots.iter_mut().find(|b| b["id"] == "fixture-main") {
                bot["main"] = false.into();
                bot["name"] = "Studio".into();
                bot["team"] = if delivered {
                    json!({"role":"member","private":true,"private_only":true})
                } else {
                    json!({"role":"admin","private":true})
                };
            }
            if delivered {
                s.private_thread = Some("u-lee-fixture-main".into());
            } else {
                s.thread = Some("u-lee-fixture-main".into());
                s.threads = vec![
                    json!({"id":"u-lee-fixture-main","owner":"Lee","title":crate::theme::tr("私密对话")}),
                ];
            }
            let (connector, method, path, body) = match page {
                Some("ad-budget") => (
                    "google_ads",
                    "AD_CHANGE",
                    "/campaign/budget",
                    json!({"name":"Spring launch","account":"Studio","customer_id":"1000000001","campaign_id":"4271","time_zone":"Asia/Tokyo","status":"ENABLED","proposed_status":"ENABLED","action":"budget","start":"2026-11-05 00:00:00","end":"2027-02-01 23:59:59","currency":"JPY","current_budget":"2500","proposed_budget":"3000"}),
                ),
                Some("wiki-publish") => (
                    "company-space",
                    "RESOURCE_CHANGE",
                    "/service/publish",
                    json!({"action":"publish","name":"Studio Wiki","title":"Festival","project":"studio","locale":"ja","id":27,"revision":4,"link":"https://docs.example.org/27","changes":[{"field":"title","before":"Event","after":"Festival"},{"field":"excerpt","before":"1 December","after":"8 December"}]}),
                ),
                Some("file-delivery" | "file-delivered") => (
                    "company-space",
                    "RESOURCE_CHANGE",
                    "/files/deliver",
                    json!({"name":"vertical-banner.png","action":"deliver","path":"studio/artwork/winter/vertical-banner.png","destination":"Studio/Deliverables/vertical-banner.png","size":412809}),
                ),
                _ => (
                    "company-space",
                    "RESOURCE_CHANGE",
                    "/reports/daily",
                    json!({"name":"Google Ads","customer_id":"1000000001","action":"daily","source":"google_ads","member":"Lee","time":"09:00"}),
                ),
            };
            s.boot["connectors"] =
                json!([{"id":"google_ads","name":"Google Ads","status":"connected"}]);
            let action = if delivered {
                json!({"id":"demo","bot_id":"fixture-main","status":"executed","approval_notice":"要管理员或部门负责人批准",
                    "receipt_link":"genmubot-space:company/Studio/Deliverables/vertical-banner.png"})
            } else {
                json!({"id":"demo","bot_id":"fixture-main","connector":connector,"status":"pending",
                    "can_decide":true,"can_keep_grant":false,"payload_hash":"shown",
                    "request":{"method":method,"path":path,"body":body}})
            };
            vec![json!({"id":"demo","role":"approval","created_at":at(19,3),"action":action})]
        }
        Some(
            "reports" | "report-single" | "report-detail" | "report-empty" | "report-error"
            | "report-incomplete",
        ) => {
            s.developer = false;
            s.boot["team"] = json!({"me":"lee"});
            let widget = "team-reports-shared";
            s.islands =
                vec![json!({"id":widget,"kind":"team-reports","name":"团队报表","read_only":true})];
            s.put("/team/connector-widgets/reports?single=true",json!({"reports":[
                {"bot_name":"Studio","name":"Google Ads","customer_id":"1000000001","id":"abc"},{"bot_name":"Winter","name":"Meta Ads","customer_id":"1000000002","id":"def"},{"bot_name":"Studio","name":"Campaigns","id":"fed","days":7}]}));
            if page == Some("report-empty") {
                s.put(
                    "/team/connector-widgets/reports?single=true",
                    json!({"reports":[]}),
                );
            } else if page == Some("report-error") {
                s.put(
                    "/team/connector-widgets/reports?single=true",
                    json!({"error":crate::theme::tr("报表不可用")}),
                );
            } else if page == Some("report-incomplete") {
                s.connector_widgets.report_id = Some("fed".into());
                s.put("/team/connector-widgets/reports?id=fed",json!({"id":"fed","report":{
                    "bot_name":"Studio","name":"Campaigns","source":"Analytics","days":7,"date":"2026-12-03",
                    "as_of_exclusive":"2026-12-10","time_zone":"Asia/Tokyo","status":"incomplete",
                    "notice":"广告花费尚未同步。","cost":null,"net_revenue":"101.25","net_roas":null,"currency":"USD","unattributed":18}}));
            } else if matches!(page, Some("report-detail" | "report-single")) {
                let feed = if page == Some("report-detail") {
                    s.connector_widgets.report_id = Some("abc".into());
                    "/team/connector-widgets/reports?id=abc"
                } else {
                    "/team/connector-widgets/reports?single=true"
                };
                s.put(feed,json!({"id":"abc","report":{"bot_name":"Studio","name":"Google Ads","customer_id":"1000000001","date":"2026-12-03","time_zone":"Asia/Tokyo","status":"available","cost":"2925","currency":"JPY","clicks":184,"impressions":8923}}));
            }
            s.selected = None;
            s.island_dock.layout.columns = vec![vec![widget.into()]];
            vec![]
        }
        Some("9" | "10" | "11" | "site-merged") => {
            const PULL: &str = "https://github.com/org/project/pull/10";
            const LINK: &str =
                "https://preview.example.com/builds/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/";
            let viewer = if page == Some("11") { "brian" } else { "alice" };
            s.boot["team"] = json!({"me":viewer});
            s.developer = page != Some("site-merged");
            ed(s, "changes-t2", "");
            let bot = s.selected.as_deref().unwrap();
            let pull = crate::composition::encode(PULL);
            let preview = if page == Some("10") {
                json!({"status":"private_repository"})
            } else {
                json!({"status":"ready","url":LINK})
            };
            s.put(
                format!("/bots/{bot}/turns/t2/github-ci?url={pull}{}",if s.developer{""}else{"&preview_only=true"}),
                if page==Some("site-merged"){json!({"state":"merged","release":{"deployment":"success","public_readback":true}})}else{json!({"preview":preview,"head_sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"})},
            );
            let mut request = said(
                1,
                "user",
                t(
                    "把本轮网页做成预览。",
                    "Build a preview for this round's web changes.",
                    "今回の Web 変更をプレビュー公開して。",
                ),
                19,
                0,
            );
            request["task_id"] = json!("t2");
            request["author"] = json!({"user":"alice","name":"Alice"});
            let mut changes = said(3, "changes", "", 19, 1);
            changes["task_id"] = json!("t2");
            changes["result"] = json!({"pulls":[{"url":PULL,"verified":true}]});
            vec![
                request,
                said(
                    2,
                    "assistant",
                    t(
                        "网页已更新，PR 已提交。",
                        "Site updated and PR submitted.",
                        "Web ページを更新し、PR を提出しました。",
                    ),
                    19,
                    1,
                ),
                changes,
            ]
        }
        _ => vec![
            said(
                1,
                "user",
                t(
                    "番茄工作法到底怎么用？我总是坚持不下来。\n给我一个能照着做的版本。",
                    "How do you actually stick with the Pomodoro Technique? I always drop off.\nGive me a practical version I can follow.",
                    "ポモドーロ・テクニックはどう使えば続きますか？いつも途中で挫折してしまいます。\nそのまま実践できる形を教えてください。",
                ),
                19,
                0,
            ),
            said(
                2,
                "assistant",
                t(
                    "# 番茄工作法\n\n## 先说结论\n\n番茄工作法的重点不是计时，而是**一次只做一件事**。坚持不下来通常是因为一上来就排满八个番茄。\n\n### 照着做的版本\n\n1. 早上只挑 **三件** 今天必须做完的事\n2. 每件事拆成 25 分钟能做完的小块\n   - 拆不动的，先写下「第一步是什么」\n   - 超过四块的，说明这件事太大\n3. 做完一块休息 5 分钟，四块之后休息 20 分钟\n\n> 被打断了不算失败，记一笔，回来接着做。\n\n| 时间 | 做什么 | 备注 |\n|---|---|---|\n| 9:00 | 写周报 | 2 个番茄 |\n| 10:00 | 回邮件 | 1 个番茄 |\n| 14:00 | 改方案 | 3 个番茄 |\n\n想自动记录的话，可以用 `pomo start 25` 这样的命令，或者看看 [番茄工作法的原始说明](https://example.com/pomodoro)。\n\n```bash\n# 开始一个 25 分钟的番茄，结束时发通知\npomo start 25 --notify \"休息一下\" && pomo log --today --format table --columns start,end,task,interrupted\n```\n\n需要的话我可以每天早上九点提醒你挑三件事。",
                    "# The Pomodoro Technique\n\n## Short answer\n\nThe point isn't the timer—it's **doing one thing at a time**. Most people burn out because they schedule eight Pomodoros on day one.\n\n### A practical version\n\n1. Pick only **three** must-finish tasks each morning\n2. Split each task into 25-minute chunks\n   - If it feels stuck, write down the very first step\n   - If it takes more than four chunks, the scope is too big\n3. Rest 5 minutes after each chunk, and 20 minutes after four\n\n> Interruptions aren't failures—jot them down and return to the task.\n\n| Time | Task | Notes |\n|---|---|---|\n| 9:00 | Weekly report | 2 Pomodoros |\n| 10:00 | Reply to emails | 1 Pomodoro |\n| 14:00 | Revise proposal | 3 Pomodoros |\n\nFor automatic logging, run `pomo start 25` or read the [original Pomodoro guide](https://example.com/pomodoro).\n\n```bash\n# Start a 25-minute Pomodoro and send a break notification\npomo start 25 --notify \"Take a break\" && pomo log --today --format table --columns start,end,task,interrupted\n```\n\nIf you'd like, I can remind you at 9:00 AM every day to pick your top three tasks.",
                    "# ポモドーロ・テクニック\n\n## 結論から\n\n大切なのはタイマーではなく、**一度にひとつの作業だけに集中すること**です。続かない原因の多くは、最初から 8 ポモドーロ詰め込んでしまうことにあります。\n\n### そのまま実践できる手順\n\n1. 朝のうちに今日必ず終えることを **3 つ** だけ選ぶ\n2. それぞれを 25 分で終わる小さな作業に分ける\n   - 分解しにくいときは「最初の一歩」を書き出す\n   - 4 ブロックを超えるならタスクが大きすぎます\n3. 1 ブロックごとに 5 分、4 ブロック終えたら 20 分休む\n\n> 割り込みが入っても失敗ではありません。メモして戻れば大丈夫です。\n\n| 時間 | やること | メモ |\n|---|---|---|\n| 9:00 | 週報を書く | 2 ポモドーロ |\n| 10:00 | メール返信 | 1 ポモドーロ |\n| 14:00 | 企画書を修正 | 3 ポモドーロ |\n\n自動で記録したい場合は `pomo start 25` のようなコマンドを使うか、[ポモドーロ・テクニックの公式解説](https://example.com/pomodoro)も参考になります。\n\n```bash\n# 25 分のポモドーロを開始し、終了時に通知する\npomo start 25 --notify \"少し休憩\" && pomo log --today --format table --columns start,end,task,interrupted\n```\n\n必要であれば、毎朝 9 時に 3 つのタスクを選ぶリマインダーを設定します。",
                ),
                19,
                1,
            ),
        ],
    };
    if page == Some("7")
        && let Some(scope) = s.composition_scope()
    {
        s.message_menu = Some(crate::model::MessageMenu {
            scope,
            entry: 2,
            confirm_delete: false,
            reactions_only: false,
            selected: None,
        });
        s.panel = Some("message-tools".into());
        s.menu_at = Some([640.0, 200.0]);
    }
}

pub fn long_chat(s: &mut State) {
    chat(s);
    let kind = loc(s, "zh", "en", "ja");
    s.messages = (0..10_000)
        .map(|i| {
            let text = match kind {
                "en" => format!(
                    "Synthetic message #{i}: long chats virtualize visible rows for smooth scrolling."
                ),
                "ja" => format!(
                    "{i} 件目のテストメッセージ：長いチャットは表示行のみ構築されます。"
                ),
                _ => format!("第 {i} 条合成消息：中文、かな、English，长聊天按可见行构建。"),
            };
            json!({"id":format!("fixture-{i}"),"role":if i%2==0 {"user"}else{"assistant"},"text":text,"task_id":format!("task-{}",i/2)})
        })
        .collect();
}

/// Real ambient motion, with the same no-IO boundary as the static fixtures.
pub fn animated_chat(s: &mut State) {
    chat(s);
    s.boot["_rune_fixture_animation"] = true.into();
}

/// Live, native auxiliary windows with synthetic data only.
pub fn desktop_bots(s: &mut State) {
    animated_chat(s);
    s.boot["_desktop_bots"] = true.into();
}

pub fn animated_long_chat(s: &mut State) {
    long_chat(s);
    s.boot["_rune_fixture_animation"] = true.into();
}

pub fn update_ready(s: &mut State) {
    chat(s);
    s.update_notice = Some(UpdateNotice::Ready("0.3.4".into()));
}

pub fn release_notes(s: &mut State) {
    chat(s);
    s.release_notes = view::release_history()
        .first()
        .map(|(version, _, lines)| (version.clone(), lines.clone()));
}

pub fn about_history(s: &mut State) {
    settings(s);
    s.panel = Some("about".into());
}

pub fn update_downloading(s: &mut State) {
    chat(s);
    s.update_notice = Some(UpdateNotice::Downloading("0.3.4".into()));
    s.update_percent = 40;
}

pub fn update_failed(s: &mut State) {
    chat(s);
    s.update_notice = Some(UpdateNotice::Failed(
        "Update server returned HTTP 503".into(),
    ));
}

/// First-run setup, one scene per step; synthetic, no service.
pub fn setup_login(s: &mut State) {
    setup_onboarding(s, "login");
}

/// The code just sent, waiting to be typed.
pub fn setup_verify(s: &mut State) {
    setup_onboarding(s, "verify");
}

/// A device's first run: the language before the sign-in card.
pub fn setup_language(s: &mut State) {
    setup_login(s);
    s.onboarding.language_first = true;
}

/// First run's server choice.
pub fn setup_servers(s: &mut State) {
    setup_onboarding(s, "servers");
}

/// The server choice while the primary is offline and the account owns two teams.
pub fn setup_servers_offline(s: &mut State) {
    setup_onboarding(s, "servers-offline");
}

pub fn setup_team(s: &mut State, step: &str) {
    setup_onboarding(s, &format!("team{step}"));
}

pub fn owned_teams(s: &mut State) {
    shared::owned_teams_with(s, settings);
}

pub fn owned_teams_new(s: &mut State) {
    owned_teams(s);
    ed(s, "team-card-editing", "new");
    ed(s, "team-card-name", "");
}

/// A card being renamed in place.
pub fn owned_teams_edit(s: &mut State) {
    owned_teams(s);
    ed(
        s,
        "team-card-editing",
        "f0fed413-14ab-472c-a5fb-201056637b0a",
    );
    let team_name = loc(s, "设计协作", "Design Studio", "デザインチーム");
    ed(s, "team-card-name", team_name);
}

/// A card's overflow menu open (showing disabled delete reason for a team with members).
pub fn owned_teams_menu(s: &mut State) {
    owned_teams(s);
    ed(
        s,
        "team-card-more-menu",
        "f0fed413-14ab-472c-a5fb-201056637b0a",
    );
}

pub fn new_bot(s: &mut State) {
    chat(s);
    s.panel = Some("new-bot".into());
}

/// A member chatting with a team Bot: a colleague's message with their name, its own without, and
/// no way into the Bot's settings.
pub fn team_shared_chat(s: &mut State) {
    chat(s);
    s.boot["team"] = team_boot_me("sato", false);
    let dept = loc(s, "营业部", "Sales", "営業部");
    s.bots = vec![
        json!({"id":"fixture-main","name":dept,"avatar_emoji":"🤝","pinned":true,"provider":"claude","project":"/m","last_preview":loc(s, "报价单模板", "Quote template", "見積書テンプレート"),
            "team":{"department":"sales","department_name":dept,"private":false,"role":"member"}}),
    ];
    s.messages = vec![
        json!({"id":"1","entry":1,"role":"user","text":loc(s, "把这周大阪客户的报价单汇总一下。", "Summarize this week's quotes for Osaka clients.", "今週の大阪クライアント向け見積書をまとめてください。"),"author":{"user":"tanaka","name":loc(s, "田中", "Tanaka", "田中")},"task_id":"t1","created_at":"2026-11-18T09:00:00Z"}),
        json!({"id":"2","entry":2,"role":"assistant","text":loc(s, "好的，本周大阪共有 3 份报价单，合计 128 万日元。", "Sure—there are 3 quotes for Osaka this week totaling ¥1.28M.", "承知しました。今週の大阪向け見積書は 3 件、合計 128 万円です。"),"task_id":"t1","created_at":"2026-11-18T09:00:05Z"}),
        json!({"id":"3","entry":3,"role":"user","text":loc(s, "东京那边的也加上。", "Include Tokyo as well.", "東京分も追加してください。"),"author":{"user":"sato","name":loc(s, "佐藤", "Sato", "佐藤")},"task_id":"t2","created_at":"2026-11-18T09:02:00Z"}),
    ];
}

pub fn setup_models(s: &mut State) {
    setup_onboarding(s, "models");
}

pub fn setup_models_choice(s: &mut State) {
    setup_onboarding(s, "models-choice");
}

pub fn setup_look(s: &mut State) {
    setup_onboarding(s, "look");
}

pub fn setup_bot(s: &mut State) {
    setup_onboarding(s, "bot");
}

pub fn setup_bot_look(s: &mut State) {
    setup_onboarding(s, "bot-look");
}

/// Exercises only the startup update tree; this scene cannot contact a service.
pub fn startup_update(s: &mut State) {
    chat(s);
    s.startup_update = true;
    s.onboarding = crate::onboarding::Onboarding::desktop();
    s.update_notice = Some(UpdateNotice::Checking);
}

pub fn startup_update_downloading(s: &mut State) {
    startup_update(s);
    s.update_notice = Some(UpdateNotice::Downloading("0.3.5".into()));
    s.update_percent = 55;
}

/// A signed-in launch still reconnecting: only the hopping Bots.
pub fn starting(s: &mut State) {
    chat(s);
    s.onboarding = crate::onboarding::Onboarding::desktop();
}

pub fn startup_update_failed(s: &mut State) {
    startup_update(s);
    s.update_notice = Some(UpdateNotice::Failed(
        "Update server returned HTTP 503".into(),
    ));
}

/// Connected sources on the same workbench, without a service or a live account.
pub fn shelf(s: &mut State) {
    use crate::mail_operations::{Page, Summary};
    mail_inbox(s);
    sample_usage(s);
    s.developer = true;
    s.island_dock.layout = Default::default();
    s.islands[0]["name"] = loc(s, "工作邮箱", "Work mail", "仕事用メール").into();
    for (id, avatar, name, preview) in [
        (
            "notes",
            "🪴",
            loc(s, "项目笔记", "Project notes", "プロジェクトノート"),
            loc(
                s,
                "整理了本周会议纪要",
                "Weekly meeting notes",
                "今週の議事録",
            ),
        ),
        (
            "design",
            "🎨",
            loc(s, "设计助理", "Design", "デザイン"),
            loc(s, "新版图标已更新", "Updated icons", "アイコンを更新"),
        ),
        (
            "release",
            "🍊",
            loc(s, "发布助手", "Releases", "リリース"),
            loc(s, "等待客户验收", "Waiting for approval", "検収待ち"),
        ),
        (
            "calendar",
            "🗓️",
            loc(s, "日程助手", "Schedule", "スケジュール"),
            loc(s, "明天的会议", "Tomorrow's meetings", "明日の会議"),
        ),
    ] {
        s.bots.push(
            json!({"id":format!("fixture-bot-{id}"),"name":name,"avatar_emoji":avatar,
            "provider":"codex","last_preview":preview}),
        );
    }
    s.islands.extend([
        json!({"id":"fixture-github","name":"GitHub","kind":"github"}),
        json!({"id":"fixture-calendar","name":loc(s,"日历","Calendar","カレンダー"),"kind":"calendar"}),
        json!({"id":"fixture-notion","name":"Notion","kind":"notion"})
    ]);
    let now = chrono::Local::now();
    let notes = [
        (
            "Mira",
            loc(
                s,
                "新版验收通过",
                "Sign-off received",
                "新バージョンの検収完了",
            ),
        ),
        (
            "Studio",
            loc(
                s,
                "发布说明已更新",
                "Release notes updated",
                "リリースノートを更新",
            ),
        ),
        (
            "Alex",
            loc(
                s,
                "明天的上线窗口",
                "Tomorrow's release window",
                "明日の公開予定",
            ),
        ),
    ];
    let list = notes
        .iter()
        .enumerate()
        .map(|(i, (from, subject))| Summary {
            id: format!("sample-{i}"),
            from: Some((*from).to_owned()),
            subject: Some((*subject).to_owned()),
            date: Some((now - chrono::Duration::minutes(15 + 20 * i as i64)).to_rfc3339()),
            seen: Some(i != 0),
            ..Default::default()
        })
        .collect();
    let b = s.mail.boxes.get_mut("fixture-mail").unwrap();
    b.pages.insert(b.key(), Page { list, more: false });
    let repo = "example/studio";
    s.repositories.chosen = vec![repo.into()];
    s.put("/project-updates/repositories", json!([{"name":repo}]));
    let updates = [
        (
            128,
            loc(
                s,
                "修复登录状态",
                "Restore sign-in state",
                "ログイン状態の修正",
            ),
            "待审阅",
        ),
        (
            126,
            loc(
                s,
                "更新发布说明",
                "Update release notes",
                "リリースノートの更新",
            ),
            "已合并",
        ),
        (
            125,
            loc(
                s,
                "优化对话切换",
                "Speed up chat switching",
                "チャット切り替えの改善",
            ),
            "已合并",
        ),
    ]
    .into_iter()
    .map(|(number, subject, label)| {
        json!({
            "number":number,"subject":subject,"updated_at":now.to_rfc3339(),
            "labels":[{"label":genmubot_client_core::i18n::t_server(label)}]
        })
    })
    .collect::<Vec<_>>();
    s.put(
        "/project-updates?repos=example%2Fstudio",
        json!({"projects":[{"repo":repo,"status":"ok","updates":updates}]}),
    );
    s.put("/connector-widgets/calendar",json!({"events":[{"id":"review",
        "title":loc(s,"发布评审","Release review","リリースレビュー"),
        "start":(now+chrono::Duration::minutes(8)).to_rfc3339(),"end":(now+chrono::Duration::minutes(38)).to_rfc3339()
    }]}));
    s.put("/connector-widgets/notion?q=",json!({"pages":[{"title":loc(s,"发布计划","Release plan","公開計画"),"url":"https://www.notion.so/page"}]}));
    view::space::scene_folder(
        s,
        "",
        vec![
            json!({"path":"mine","name":loc(s,"我的资料","My files","マイファイル"),"kind":"folder","fixed":true}),
        ],
    );
    s.messages[0]["text"] = loc(
        s,
        "明天下午能按时上线吗？",
        "Can we ship tomorrow afternoon?",
        "明日の午後に公開できますか？",
    )
    .into();
    s.messages[1]["text"] = loc(
        s,
        "客户验收已通过。等登录修复合并，就可以按计划上线。",
        "The customer signed off. We can ship once the sign-in fix lands.",
        "検収が完了しました。ログイン修正がマージされれば、予定通り公開できます。",
    )
    .into();
}
pub fn shelf_glance(s: &mut State) {
    shelf(s);
    view::island_dock::glance::fixture(s, "fixture-mail", false);
}
pub fn shelf_github(s: &mut State) {
    shelf(s);
    view::island_dock::glance::fixture(s, "fixture-github", false);
}
pub fn shelf_references(s: &mut State) {
    shelf(s);
    view::island_dock::glance::fixture(s, "fixture-github", true);
    if let Some(scope) = s.mail.scope_for("fixture-mail") {
        s.mail.recent_exports.push_front((
            crate::mail_operations::MailRef {
                island: scope.island,
                folder: scope.folder,
                id: "sample-0".into(),
            },
            scope.address,
            "sample".into(),
        ));
    }
    s.draft_attachments.insert(s.draft_key(),vec![json!({"id":"sample","filename":"sign-off.eml","mail":{"subject":loc(s,"新版验收通过","Sign-off received","新バージョンの検収完了"),"from":"Mira"}})]);
}

/// The GitHub widget docked: seven repositories, two chosen, their week of PRs.
pub fn github_widget(s: &mut State) {
    use genmubot_client_core::i18n::t_server;
    chat(s);
    s.developer = true;
    s.islands = vec![json!({"id":"fixture-github","name":"GitHub","kind":"github"})];
    let names = [
        "example/connectors",
        "example/docs",
        "example/themes",
        "example/widgets",
        "genmuon/genmubot",
    ];
    s.put(
        "/project-updates/repositories",
        names.iter().map(|n| json!({"name": n})).collect(),
    );
    s.repositories.chosen = vec!["genmuon/genmubot".into(), "example/widgets".into()];
    let at = "2026-11-24T10:00:00+09:00";
    // A reply's labels arrive in the owner's language, as these do.
    let pr = |n: u64, subject: &str, labels: &[&str]| {
        let labels: Vec<Value> = labels
            .iter()
            .map(|label| json!({"label": t_server(label)}))
            .collect();
        json!({"number": n, "subject": subject, "updated_at": at, "labels": labels})
    };
    let quiet = ["检查未报告", "审阅未报告"];
    let state = |state: &'static str| [&[state][..], &quiet[..]].concat();
    s.put("/project-updates?repos=genmuon%2Fgenmubot%2Cexample%2Fwidgets", json!({"projects": [
            {"repo": "genmuon/genmubot", "status": "ok", "more": true, "updates": [
                pr(30, "Tidy the example scripts and remove two helpers that nobody calls", &state("已合并")),
                pr(29, loc(
                    s,
                    "给设置页加上搜索框，输入时即时筛选选项，并记住最近搜过的几个关键词",
                    "Add a search box to the settings page that filters options as you type and keeps recent terms",
                    "設定ページに検索ボックスを追加し、入力に合わせて項目を絞り込み、最近の検索語も保持する",
                ), &["开放中", "检查失败", "要求修改", "有合并冲突"]),
                pr(28, "Fix a typo in README", &state("已合并")),
                pr(27, loc(
                    s,
                    "大图加载时先显示占位图，保持原来的滚动位置，加载失败时说明原因",
                    "Show a placeholder while large images load, keep the scroll position, explain failed loads",
                    "大きな画像の読み込み中は仮の画像を表示し、スクロール位置を保ち、失敗時は理由を表示",
                ), &["开放中", "检查通过", "待审阅", "分支落后"]),
                pr(26, loc(
                    s,
                    "重新打开后仍保留侧边栏的宽度",
                    "Keep the sidebar width from the last session",
                    "再起動後もサイドバーの幅が保持されるように修正しました",
                ), &state("草稿")),
                pr(25, loc(
                    s,
                    "尝试把首页改成双栏的布局",
                    "Try a two-column layout on the start page",
                    "ホーム画面を二段組みレイアウトにする案",
                ), &state("已关闭")),
                // More than a short widget holds: a tall one shows them, a short one scrolls.
                pr(24, loc(
                    s,
                    "新增切换标签页用的快捷键",
                    "Add keyboard shortcuts for switching tabs",
                    "タブを切り替えるためのショートカットを追加",
                ), &state("已合并")),
                pr(23, loc(
                    s,
                    "深色主题随系统设置切换并提高对比度",
                    "Let dark mode follow the system setting and raise text contrast",
                    "ダークテーマをシステム設定に連動させ視認性を改善",
                ), &state("已合并")),
                pr(22, loc(
                    s,
                    "把字号选项移到外观页的最上面",
                    "Move the font size setting to the top of the appearance tab",
                    "文字サイズ設定を外観ページの最上部へ移動",
                ), &state("已合并")),
                pr(21, loc(
                    s,
                    "日期按系统设定格式显示",
                    "Show dates in the system's own format",
                    "日付の表示形式をシステム設定に合わせる",
                ), &state("已合并"))]},
            {"repo": "example/widgets", "status": "ok", "updates": [
                pr(16, loc(
                    s,
                    "新增可改标题的倒计时挂件",
                    "Add a countdown widget with a title that can be edited",
                    "タイトルを変えられるカウントダウンウィジェットを追加",
                ), &state("已合并"))]}]}),
    );
    view::island_dock::fixture_show(s, "fixture-github");
}

pub fn github_bot_status(s: &mut State) {
    github_widget(s);
    let review_name = loc(s, "审阅", "Reviewer", "レビュー");
    let work_name = loc(s, "工作伙伴", "Work Buddy", "仕事パートナー");
    s.bots.push(
        json!({"id":"fixture-review","name":review_name,"avatar_emoji":"🔍","provider":"codex"}),
    );
    let pr = |n: u64| json!({"repo":"genmuon/genmubot","number":n,"url":format!("https://github.com/genmuon/genmubot/pull/{n}")});
    s.dev_overview[0].data = Some(json!({
        "bots": [
            {"bot_id":"fixture-work","name":work_name,"status":"running","branch":"feat/search-box",
             "pr": pr(29), "prs": [pr(29), pr(27)]},
            {"bot_id":"fixture-review","name":review_name,"status":"waiting_approval","pr": pr(26)},
            {"bot_id":"fixture-main","name":"Genmubot","status":"idle"}
        ],
        "summary": {"running":1,"waiting_approval":1,"failed":0,"idle":1}
    }));
    s.dev_overview[0].fetched_at = Some(std::time::Instant::now());
}

pub fn pull_card_bots(s: &mut State) {
    pull_card(s);
    view::connector_widget::pull::open_bot_menu(s, "pull-handoff-bot", false);
    // A scene is one frame, before the key's place is known: where it hangs in the app.
    s.menu_at = Some([1030.0, 108.0]);
}

pub fn member_team_github_coexists(s: &mut State) {
    github_widget(s);
    add_member_team_github(s);
}

/// The GitHub widget with its repository choices open.
pub fn github_repositories(s: &mut State) {
    github_widget(s);
    s.panel = Some(view::connector_widget::MENU.into());
    // A scene is one frame, before the header key's place is known: where it hangs in the app.
    s.menu_at = Some([455.0, 72.0]);
}

/// The GitHub widget before any repository is chosen.
pub fn github_widget_new(s: &mut State) {
    github_widget(s);
    s.repositories.chosen.clear();
}

/// A local week with a video call, an in-person meeting and an all-day event.
pub fn calendar_widget(s: &mut State) {
    chat(s);
    s.islands = vec![json!({"id":"fixture-calendar","kind":"calendar",
        "name":loc(s,"Google 日历","Google Calendar","Google カレンダー")})];
    let today = chrono::Local::now().date_naive();
    let time = |hour| {
        today
            .and_hms_opt(hour, 0, 0)
            .and_then(|at| at.and_local_timezone(chrono::Local).earliest())
            .map(|at| at.to_rfc3339())
    };
    let tomorrow = today + chrono::Duration::days(1);
    s.put("/connector-widgets/calendar", json!({
        "events": [
            {"id":"sync","title":loc(s,"产品周会","Product sync","プロダクト定例"),
             "start":time(10),"end":time(11),"meeting_url":"https://meet.example.org/sync"},
            {"id":"review","title":loc(s,"设计评审","Design review","デザインレビュー"),
             "start":time(14),"end":time(15),"place":loc(s,"会议室 A","Room A","会議室 A")},
            {"id":"launch","title":loc(s,"网站上线","Website launch","サイト公開"),
             "start":tomorrow.to_string(),"end":(tomorrow + chrono::Duration::days(1)).to_string(),"all_day":true}
        ]
    }));
    view::island_dock::fixture_show(s, "fixture-calendar");
}

/// The Notion widget docked: the pages the owner opened last.
pub fn notion_widget(s: &mut State) {
    chat(s);
    s.islands = vec![json!({"id":"fixture-notion","name":"Notion","kind":"notion"})];
    let page = |icon: &str, title: &str| json!({"title": title, "url": "https://www.notion.so/page", "icon": icon});
    let label = genmubot_client_core::i18n::t_server;
    s.put(
        "/connector-widgets/notion?q=",
        // A sidebar its owner arranged: favourites, one teamspace, then private.
        json!({"sections": [
            {"label": label("收藏"), "pages": [
                page("🧠", loc(s, "读书清单", "Reading list", "読書リスト")),
                page("📊", loc(s, "设计灵感", "Design ideas", "デザインのヒント")),
            ]},
            {"label": loc(s, "工作室", "Studio", "スタジオ"), "pages": [
                page("📋", loc(s, "任务", "Tasks", "タスク")),
                page("🗓️", loc(s, "会议", "Meetings", "ミーティング")),
                page("📚", loc(s, "文档", "Docs", "ドキュメント")),
            ]},
            {"label": label("私人"), "pages": [
                page("🗂️", loc(s, "场地备选", "Venue shortlist", "会場候補")),
                page("🚀", loc(s, "摄影计划", "Photo shoot", "撮影計画")),
                page("📅", loc(s, "展览周报", "Exhibition notes", "展示会の記録")),
                page("💰", loc(s, "印刷预算", "Print budget", "印刷予算")),
                page("📝", loc(s, "备忘录", "Notes", "メモ")),
            ]},
        ]}),
    );
    view::island_dock::fixture_show(s, "fixture-notion");
}

/// A Notion page open in its card over the Notion widget, as a row opens it.
pub fn notion_page(s: &mut State) {
    use view::connector_widget::{answer, notion};
    notion_widget(s);
    let url = "https://www.notion.so/page";
    notion::open(s, "fixture-notion", url);
    let read = "/connector-widgets/notion/page?id=https%3A%2F%2Fwww.notion.so%2Fpage";
    let title = loc(s, "展览周报", "Exhibition notes", "展示会の記録");
    let content = loc(
        s,
        "## 本周完成\n\n- 选出 **12 张照片**\n- 确认[场地](https://example.org/gallery)\n\n## 下周\n\n1. 校对图注\n2. 领取样张",
        "## This week\n\n- Selected **12 photographs**\n- Confirmed the [venue](https://example.org/gallery)\n\n## Next week\n\n1. Proofread captions\n2. Pick up the prints",
        "## 今週\n\n- **写真12点**を選定\n- [会場](https://example.org/gallery)を確認\n\n## 来週\n\n1. キャプションを校正\n2. 見本を受け取る",
    );
    answer(
        s,
        read.into(),
        Ok(json!({"title": title, "url": url, "editable": true, "content": content})),
    );
}

pub fn notion_page_delete(s: &mut State) {
    notion_page(s);
    s.connector_widgets.notion.deleting = true;
}

/// The same page being edited.
pub fn notion_page_edit(s: &mut State) {
    notion_page(s);
    view::connector_widget::notion::edit(s);
}

/// A PR's card open over the GitHub widget: its labels, facts, description and two comments.
pub fn pull_card(s: &mut State) {
    use genmubot_client_core::i18n::t_server;
    github_widget(s);
    let pull = json!({"repo": "genmuon/genmubot", "number": 29, "private": true});
    view::connector_widget::pull::open(s, "fixture-github", &pull);
    let subject = loc(
        s,
        "给设置页加上搜索框，输入时即时筛选选项，并记住最近搜过的几个关键词",
        "Add a search box to the settings page that filters options as you type and keeps recent terms",
        "設定ページに検索ボックスを追加し、入力に合わせて項目を絞り込み、最近の検索語も保持する",
    );
    let body = loc(
        s,
        "<!-- hidden -->\n## 概要\n\n- 设置页顶部新增搜索框，能搜到每一页的选项\n- 输入时即时筛选，记住最近五个关键词\n\n## 测试\n\n`cargo test` 全部通过。",
        "<!-- hidden -->\n## Summary\n\n- Add a search box at the top of the settings page that covers every tab\n- Filter the options as you type and remember the five most recent search terms\n\n## Testing\n\nThe full `cargo test` suite passes.",
        "<!-- hidden -->\n## 概要\n\n- 設定ページの上部に、すべてのタブの項目を探せる検索ボックスを追加\n- 入力に合わせて項目を絞り込み、最近の検索語を 5 件まで保持\n\n## テスト\n\n`cargo test` はすべて通過。",
    );
    let comment1 = loc(
        s,
        "窗口**很窄**时搜索框会盖住页面标题，建议让它换到标题下面一行。",
        "On a **narrow window** the search box overlaps the page title; let it wrap onto its own line below the title.",
        "ウィンドウの幅が**狭い**場合、検索ボックスがページのタイトルに重なってしまいます。タイトルの下の行へ折り返すのがよさそうです。",
    );
    let comment2 = loc(
        s,
        "已修：窗口很窄时搜索框换到标题下面一行。",
        "Fixed: the search box now wraps below the title on narrow windows.",
        "修正済み：幅が狭いときは、検索ボックスがタイトルの下の行へ折り返すようにしました。",
    );
    view::connector_widget::answer(
        s,
        "/project-updates/pull?repo=genmuon%2Fgenmubot&number=29".into(),
        Ok(json!({
            "number": 29, "subject": subject,
            "updated_at": "2026-11-24T10:00:00+09:00",
            "labels": [
                {"label": t_server("开放中")},
                {"label": t_server("检查通过")},
                {"label": t_server("待审阅")},
                {"label": t_server("分支落后")},
            ],
            "author": "alice", "head": "feat/search-box", "base": "main",
            "files": 14, "additions": 612, "deletions": 208,
            "body": body,
            "comments": [
                {"author": "review-bot", "at": "2026-11-24T10:20:00+09:00",
                 "body": comment1},
                {"author": "alice", "at": "2026-11-24T10:41:00+09:00",
                 "body": comment2}],
            "more_comments": true,
            // Two flat 8 × 8 pictures standing in for the faces GitHub would send.
            "avatars": {"alice": "iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAIAAABLbSncAAAAEUlEQVR42mOICTmBFTEMLQkAn+ReAfbkucoAAAAASUVORK5CYII=", "review-bot": "iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAIAAABLbSncAAAAEUlEQVR42mOQWFCBFTEMLQkAmntMAXuNXNEAAAAASUVORK5CYII="},
        })),
    );
}

/// The same card with its right-click menu open over it.
pub fn pull_card_menu(s: &mut State) {
    pull_card(s);
    s.menu_over = s.panel.take();
    s.panel = Some(view::context_menu::PANEL.into());
    s.menu_at = Some([620.0, 300.0]);
    s.context_menu = Some(view::context_menu::Target::Card {
        selected: Some(loc(s, "搜索框", "search box", "検索ボックス").into()),
        link: view::connector_widget::pull::link(s).zip(Some("在 GitHub 打开")),
    });
}

/// The mail widget on Outlook's form: an address, and the way to Microsoft.
pub fn mail_outlook(s: &mut State) {
    mail_signin(s);
    s.mail.login.provider = "outlook".into();
    s.mail.login.address = TextEdit::new("you@outlook.com");
}

/// The same sign-in, out in the browser.
pub fn mail_outlook_wait(s: &mut State) {
    mail_outlook(s);
    s.mail.microsoft = Some(crate::mail_operations::MicrosoftWait {
        scope: s.mail.scope().unwrap(),
        url: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize"
            .parse()
            .unwrap(),
        state: String::new(),
        address: "you@outlook.com".into(),
        next: std::time::Instant::now(),
    });
}

pub fn mail_folders(s: &mut State) {
    use crate::mail_operations::Folder;
    mail_inbox(s);
    let b = s.mail.boxes.get_mut("fixture-mail").unwrap();
    b.folders.push(Folder {
        name: "INBOX.sent-box".into(),
        label: "INBOX.sent-box".into(),
        role: None,
    });
    b.status.as_mut().unwrap().pins = vec!["INBOX.Notes".into()];
    s.panel = Some("mail-folders".into());
}

/// Settings, on the mailbox's page, with the table of who may use it unfolded.
pub fn mail_grants(s: &mut State) {
    settings(s);
    mail_inbox(s);
    let allowed = s.bots.first().and_then(|bot| bot["id"].as_str());
    let allowed = allowed.map(str::to_owned).into_iter().collect();
    let b = s.mail.boxes.get_mut("fixture-mail").unwrap();
    b.status.as_mut().unwrap().bots = Some(allowed);
    s.panel = Some("mail".into());
    s.mail.settings_page = true;
    s.mail.grants_open = true;
}

/// The card writing a reply.
pub fn mail_compose(s: &mut State) {
    mail_letter(s);
    s.mail.reply().ok();
    let file = loc(
        s,
        "季度报告.pdf",
        "quarterly-report.pdf",
        "四半期レポート.pdf",
    );
    if let Some(d) = s.mail.compose_mut() {
        d.files.push(crate::mail_operations::OutFile {
            path: crate::mail_operations::AttachmentPath::Device(format!("/fixture/{file}").into()),
            name: file.into(),
            size: 1_240_000,
        });
    }
}

/// The mail widget asking to make its assistant, in a dialog over the window.
pub fn mail_confirm(s: &mut State) {
    use crate::mail_operations::Confirmation;
    mail_inbox(s);
    let scope = s.mail.scope().unwrap();
    s.mail.confirmation = Some(Confirmation::MakeBot(scope));
}

/// A repository added with the + menu, shown as a chip above the text.
pub fn composer_repository(s: &mut State) {
    chat(s);
    s.developer = true;
    s.composer = TextEdit::new(loc(
        s,
        "看看这个仓库",
        "Check this repository",
        "このリポジトリを見てください",
    ));
    s.draft_repositories
        .insert(s.draft_key(), vec!["genmuon/genmubot".into()]);
}

pub fn selection_window(s: &mut State) {
    chat(s);
    let words = loc(
        s,
        "相場は15分ごとに更新します。高値・安値も現在取得できる為替レートから計算しています。",
        "Les cours sont mis à jour toutes les 15 minutes. Les plus hauts et les plus bas sont calculés à partir des taux de change disponibles.",
        "Quotes refresh every 15 minutes. Highs and lows are also calculated from the currently available exchange rates.",
    );
    let ask = loc(s, "翻译成中文", "Translate to English", "日本語に翻訳して");
    let reply = loc(
        s,
        "行情**每 15 分钟**更新一次。最高价和最低价也是根据当前能取到的汇率算出来的。",
        "Prices update **every 15 minutes**. Daily highs and lows are also calculated from the currently available exchange rates.",
        "相場は **15 分ごと**に更新されます。高値・安値も現在取得できる為替レートから計算しています。",
    );
    s.messages = vec![
        json!({"id":"1","entry":1,"role":"user","text":ask,"created_at":"2026-11-24T12:00:00Z",
            "task_id":"ask","reply":{"entry":0,"from":"selection","text":words}}),
        json!({"id":"2","entry":2,"role":"assistant","text":reply,"created_at":"2026-11-24T12:00:03Z"}),
    ];
    s.aside = Some(view::selection_bar::Aside {
        id: 0,
        bot: "fixture-main".into(),
        words: words.into(),
        task_id: Some("ask".into()),
        pending_key: None,
        outcome: None,
    });
}

pub fn selection_bar(s: &mut State) {
    selection_window(s);
    s.selection_bar = ["ask", "translate", "explain", "copy"]
        .map(String::from)
        .to_vec();
    if let Some(aside) = &mut s.aside {
        aside.task_id = None;
    }
}

/// GENMUBOT_SCENE_TAB=context|changes|terminal|browser: the side panel's tab.
fn side_tab() -> crate::model::ChatSideTab {
    match std::env::var("GENMUBOT_SCENE_TAB").as_deref() {
        Ok("context") => crate::model::ChatSideTab::Context,
        Ok("changes") => crate::model::ChatSideTab::Changes,
        Ok("terminal") => crate::model::ChatSideTab::Terminal,
        Ok("browser") => crate::model::ChatSideTab::Browser,
        _ => crate::model::ChatSideTab::Overview,
    }
}

/// A developer's toolbar in the window's corner: the PR, then the side panel's tabs
/// and the ⋯ key. GENMUBOT_SCENE_SIDE=1 opens the chat's side panel under it.
pub fn chat_dev_corner(s: &mut State) {
    chat(s);
    // GENMUBOT_SCENE_FULL: the context nearly full and the run location offline.
    let full = std::env::var_os("GENMUBOT_SCENE_FULL").is_some();
    // GENMUBOT_SCENE_PLAIN: someone outside developer mode, who has no code, terminal or PR.
    s.developer = std::env::var_os("GENMUBOT_SCENE_PLAIN").is_none();
    let bot = s.selected.clone().unwrap_or_default();
    let used = if full { 176_000 } else { 126_400 };
    let max_tok = 200_000;
    // GENMUBOT_SCENE_NO_LIMIT: a model whose context limit nobody knows.
    let known = std::env::var_os("GENMUBOT_SCENE_NO_LIMIT").is_none();
    let msg_tok = if full { 148_200 } else { 98_600 };
    let last_compacted_at = (chrono::Utc::now() - chrono::Duration::hours(3)).to_rfc3339();
    s.put(
        view::dev_context_path(&bot, s.thread.as_deref()),
        json!({"repo":"genmuon/genmubot","branch":"feature/sidebar","worktree":true,
        "pull":{"repo":"genmuon/genmubot","number":42,"following":true},
        "node":{"name":crate::theme::tr("主服务器"),"online":!full},
        "context":{
            "used_tokens": used,
            "max_tokens": known.then_some(max_tok),
            "free_tokens": known.then_some(max_tok - used),
            "turns": if full { 24 } else { 16 },
            "model": "claude-opus-5-5",
            "continuation": true,
            "last_compacted_at": last_compacted_at,
            "breakdown": [
                {"key": "messages", "tokens": msg_tok},
                {"key": "mcp_tools", "tokens": 9_400, "items": [
                    {"name": "GitHub", "tokens": 4_200},
                    {"name": "Notion", "tokens": 3_100},
                    {"name": "Linear", "tokens": 2_100}
                ]},
                {"key": "system_tools", "tokens": 6_800, "items": [
                    {"name": "island_save", "tokens": 1_240},
                    {"name": "connector_request", "tokens": 980},
                    {"name": "table_edit", "tokens": 860},
                    {"name": "space_write", "tokens": 640}
                ]},
                {"key": "system_prompt", "tokens": 5_200, "items": [
                    {"name": crate::theme::tr("Genmubot 运行指令"), "tokens": 3_400},
                    {"name": "AGENTS.md", "tokens": 1_800}
                ]},
                {"key": "skills", "tokens": 3_900, "items": [
                    {"name": "release-check", "tokens": 2_100, "shared": false},
                    {"name": "code-review", "tokens": 1_800, "shared": true}
                ]},
                {"key": "memory", "tokens": 2_500, "items": [
                    {"name": "MEMORY.md", "tokens": 1_650},
                    {"name": crate::theme::tr("共享记忆"), "tokens": 850}
                ]}
            ]
        }}),
    );
    if std::env::var_os("GENMUBOT_SCENE_CONTEXT_OPEN").is_some() {
        s.edits.insert(
            "chat-side-context-open-mcp-tools".into(),
            rune::TextEdit::default(),
        );
        s.edits.insert(
            "chat-side-context-open-memory".into(),
            rune::TextEdit::default(),
        );
    }
    s.chat_side = std::env::var_os("GENMUBOT_SCENE_SIDE").is_some();
    s.chat_side_tab = side_tab();
}

/// The composer's @ menu open on a Bot with models, a plugin and widgets.
pub fn composer_mentions(s: &mut State) {
    chat(s);
    s.boot["providers"] = json!([{"id":"codex","models":[
        {"id":"gpt-5","name":"GPT-5"},{"id":"gpt-5-mini","name":"GPT-5 mini"}]}]);
    s.islands = vec![
        json!({"id":"weather","name":loc(s, "天气", "Weather", "天気")}),
        json!({"id":"todo","name":loc(s, "本周待办", "Weekly tasks", "今週のタスク")}),
    ];
    s.composer = TextEdit::new(loc(
        s,
        "帮我看看 @",
        "Check this for me @",
        "これを確認して @",
    ));
    s.composer.focused = true;
}

/// GitHub's connected detail with the repositories its app can reach.
pub fn github_connector(s: &mut State) {
    chat(s);
    s.developer = true;
    s.boot["connectors"] = json!([{"id":"github","name":"GitHub","status":"connected",
        "account":"example-owner","verified_at":"2026-11-09T12:31:54Z",
        "repositories":"https://github.com/apps/genmubot/installations/new"}]);
    s.stage.market = view::market::sheet::APPS;
    s.stage.open = Some(view::stage::MARKET);
    s.put(
        panels::connections::REPOSITORIES,
        json!([{"name":"example/docs","private":false},
               {"name":"example/widgets","private":false},
               {"name":"genmuon/genmubot","private":false}]),
    );
    panels::connections::select(s, Some("github".into()));
}

/// App Store Connect before it is connected: the one app that takes a key file.
/// Apps listing a few of each category, so the tabs can be read in every language.
pub fn connections(s: &mut State) {
    use genmubot_client_core::i18n::t_server;
    chat(s);
    // `category` keeps the server's canonical key so `connections::categories` sorts dev tabs
    // consistently; the UI renders both `category` and `name` through `t_server`.
    let app = |id: &str, name: &str, category: &str| json!({"id":id,"name":t_server(name),"category":category,"auth":"mcp","status":"disconnected","fields":[]});
    let mut apps = vec![
        app("github", "GitHub", "代码"),
        app("gitlab", "GitLab", "代码"),
        app("cloudflare", "Cloudflare", "代码"),
        app("vercel", "Vercel", "代码"),
        app("supabase", "Supabase", "代码"),
        app("sentry", "Sentry", "代码"),
        app("netlify", "Netlify", "代码"),
        app("neon", "Neon", "代码"),
        app("railway", "Railway", "代码"),
        app("postman", "Postman", "代码"),
        app("notion", "Notion", "效率"),
        app("linear", "Linear", "效率"),
        app("feishu", "飞书", "效率"),
        app("drive", "Google 云端硬盘", "效率"),
        app("calendar", "Google 日历", "效率"),
        app("asana", "Asana", "效率"),
        app("airtable", "Airtable", "效率"),
        app("todoist", "Todoist", "效率"),
        app("clickup", "ClickUp", "效率"),
        app("gmail", "Gmail", "通信"),
        app("slack", "Slack", "通信"),
        app("discord", "Discord", "通信"),
        app("1password", "1Password", "密码管理器"),
        app("canva", "Canva", "设计"),
        app("figma", "Figma", "设计"),
        app("stripe", "Stripe", "商务"),
        app("posthog", "PostHog", "数据"),
        app("klaviyo", "Klaviyo", "营销"),
        app("mercury", "Mercury", "财务"),
        app("exa", "Exa", "搜索"),
        app("apple", "App Store Connect", "发布"),
    ];
    // A few already in, as an owner's list has them.
    for (at, account) in [(0, "demo1"), (10, ""), (19, "me@example.invalid"), (20, "")] {
        apps[at]["status"] = "connected".into();
        apps[at]["account"] = account.into();
    }
    s.boot["connectors"] = Value::Array(apps);
    s.stage.market = view::market::sheet::APPS;
    s.stage.open = Some(view::stage::MARKET);
}

pub fn connections_team(s: &mut State) {
    connections(s);
    s.boot["team"] = team_boot("tanaka", true);
}

pub fn apple_connector(s: &mut State) {
    use genmubot_client_core::i18n::t_server;
    chat(s);
    s.boot["connectors"] = json!([{"id":"apple","name":"App Store Connect","category":"效率",
        "auth":"apple","status":"disconnected","help":"https://appstoreconnect.apple.com/access/integrations/api",
        "fields":[{"key":"issuer_id","label":"Issuer ID"},{"key":"key_id","label":t_server("密钥 ID")},
                  {"key":"private_key","label":t_server(".p8 密钥文件"),"multiline":true}]}]);
    // GENMUBOT_SCENE_CONNECTED: once its keys are in.
    if std::env::var_os("GENMUBOT_SCENE_CONNECTED").is_some() {
        let apple = &mut s.boot["connectors"][0];
        apple["status"] = "connected".into();
        apple["account"] = "Example Studio".into();
        apple["verified_at"] = "2026-11-01T12:00:00Z".into();
        for field in apple["fields"].as_array_mut().unwrap() {
            field["filled"] = true.into();
        }
    }
    s.stage.market = view::market::sheet::APPS;
    s.stage.open = Some(view::stage::MARKET);
    panels::connections::select(s, Some("apple".into()));
}

/// The usage page with a month of Codex, Claude and OpenCode records.
pub fn usage(s: &mut State) {
    usage_empty(s);
    sample_usage(s);
}

fn sample_usage(s: &mut State) {
    s.usage.days = 30;
    let today = chrono::Local::now().date_naive();
    let daily: Vec<_> = (0..30u64)
        .flat_map(|i| {
            let day = (today - chrono::Days::new(i)).to_string();
            let (a, b, c) = (i * 7919 % 50, i * 104729 % 30, i * 31 % 20);
            [
                json!({"day":day,"provider":"codex","tokens":a * 4000,"cost":a as f64 * 0.04}),
                json!({"day":day,"provider":"claude","tokens":b * 3000,"cost":b as f64 * 0.05}),
                json!({"day":day,"provider":"opencode","tokens":c * 2000,"cost":null}),
            ]
        })
        .collect();
    s.usage.report = json!({"days":30,"priced":true,
        "totals":{"requests":450,"tokens":6_370_000,"input":3_640_000,"cached":2_200_000,"cache_write":310_000,"output":220_000,"cost":61.4,
                  "costs":{"input":15.5,"cache_read":4.4,"cache_write":7.75,"output":33.75},"saved":39.6},
        "api":{"requests":152,"tokens":2_130_000,"cost":23.2},
        "per_bot":[
            {"bot_id":"review","bot_name":loc(s,"审阅","Reviewer","レビュー"),"runs":84,"tokens":4_100_000},
            {"bot_id":"editor","bot_name":loc(s,"编辑","Editor","編集"),"runs":36,"tokens":2_270_000}
        ],
        "daily":daily,
        "models":[{"provider":"codex","model":"gpt-5.5","requests":260,"tokens":3_700_000,"cost":38.2},
                  {"provider":"claude","model":"claude-opus-5-5","api":true,"requests":152,"tokens":2_130_000,"cost":23.2},
                  {"provider":"opencode","model":"flint-40b-free","requests":38,"tokens":540_000,"cost":null}]});
    let five_hours = loc(s, "5 小时", "5 hours", "5 時間");
    let weekly = loc(s, "每周", "Weekly", "毎週");
    s.put(crate::model::USAGE_LIMITS, json!({"groups":[
        {"id":"codex","name":"Codex","provider":"codex","color":"#10A37F","rows":[
            {"label":five_hours,"left":62,"reset":loc(s, "2 小时后重置", "Resets in 2h", "2 時間後にリセット")},
            {"label":weekly,"left":18,"reset":loc(s, "3 天后重置", "Resets in 3d", "3 日後にリセット")},
        ]},
        {"id":"claude","name":"Claude","provider":"claude","color":"#D97757","rows":[
            {"label":five_hours,"left":90,"reset":loc(s, "4 小时后重置", "Resets in 4h", "4 時間後にリセット")},
        ]}]}),
    );
    // A long state, which has to end inside its own column.
    s.put(crate::model::USAGE_TODAY, json!({"bots":[
        {"id":"review","name":loc(s, "审阅", "Reviewer", "レビュー"),"doing":loc(
            s,
            "（已经把 GITHUB_TOKEN 存进 .genmubot/secrets.env。用之前先 source，不要打印它。）",
            "(Saved GITHUB_TOKEN to .genmubot/secrets.env. Source it before use and never print it.)",
            "（GITHUB_TOKEN を .genmubot/secrets.env に保存済み。使用前に source し、出力しないこと。）",
        ),"runs":28,"tokens":1_100_000},
        {"id":"editor","name":loc(s, "编辑", "Editor", "編集"),"runs":0,"tokens":0}]}),
    );
}

/// The usage page at its wider desktop size.
pub fn usage_wide(s: &mut State) {
    usage(s);
    s.usage.wide = true;
}

pub fn usage_storage(s: &mut State) {
    usage(s);
    s.usage.storage = true;
    const GB: u64 = 1 << 30;
    s.put(
        crate::model::USAGE_STORAGE,
        json!({"kinds":[
        {"id":"bots","bytes":6 * GB + 300 * (1 << 20)},
        {"id":"space","bytes":2 * GB + 100 * (1 << 20)},
        {"id":"chats","bytes":840 * (1 << 20)},
        {"id":"usage","bytes":96 * (1 << 20)},
        {"id":"backups","bytes":3 * GB + 400 * (1 << 20)},
        {"id":"other","bytes":12 * (1 << 20)}],
        "free":25 * GB}),
    );
}

/// The market sheet opened on its official starter Bot templates page.
pub fn market(s: &mut State) {
    chat(s);
    view::market::sheet::open(s, view::market::sheet::ASSISTANTS);
    s.actions.clear();
}

pub fn skills(s: &mut State, at: &str) {
    chat(s);
    let skill = |bot: &str, bot_name: &str, file: &str, name: &str, description: &str| {
        json!({"bot":bot,"bot_name":bot_name,"name":name,"description":description,
               "path":format!("bots/{bot}/skills/{file}")})
    };
    s.put(
        view::market::sheet::PATH,
        json!({
            "skills": [
                skill(
                    "alpha",
                    "Alpha",
                    "weekly.md",
                    loc(s, "周报", "Weekly report", "週報"),
                    loc(
                        s,
                        "每周五汇总本周进展，发到群里。",
                        "Summarizes weekly progress every Friday and posts it to the team.",
                        "毎週金曜に今週の進捗をまとめ、グループへ共有します。",
                    ),
                ),
                skill(
                    "alpha",
                    "Alpha",
                    "pdf.md",
                    "pdf",
                    loc(
                        s,
                        "Read, fill and merge PDF forms.",
                        "Read, fill and merge PDF forms.",
                        "PDF フォームの読み取り・入力・結合を行います。",
                    ),
                ),
                skill(
                    "beta",
                    "Beta",
                    "review.md",
                    loc(s, "代码审阅", "Code review", "コードレビュー"),
                    loc(
                        s,
                        "按仓库规则逐个文件看改动，写出要改的地方。",
                        "Walks through changed files against repo rules and lists concrete fixes.",
                        "リポジトリ規約に沿って変更ファイルを順に確認し、修正点をまとめます。",
                    ),
                ),
            ],
            "bots": [{"id":"alpha","name":"Alpha"},{"id":"beta","name":"Beta"}],
        }),
    );
    view::market::sheet::open(s, view::market::sheet::SKILLS);
    s.actions.clear();
    if at == "github" {
        ed(
            s,
            "skill-search",
            "https://github.com/acme/kit/tree/main/skills/docx",
        );
    }
}

pub fn space(s: &mut State, at: &str) {
    chat(s);
    view::space::scenes::fixture(s, at);
}

pub fn plans(s: &mut State) {
    chat(s);
    s.bots.push(json!({"id":"fixture-asleep","name":loc(s, "旧助手", "Old Assistant", "旧アシスタント"),"avatar_emoji":"🦊","provider":"claude","project":"/a"}));
    s.islands = vec![
        json!({"id":"fixture-ice","name":loc(s, "天气", "Weather", "天気"),"emoji":"⛅","version":"v1"}),
    ];
    view::island_dock::fixture_show(s, "fixture-ice");
}

/// Remote screen from this Mac, short of a permission, with the iMac in the owner's hands: its
/// picture, the handback key and the typing row.
pub fn screen(s: &mut State) {
    settings(s);
    s.panel = Some(panels::screen::PAGE.into());
    ed(s, "settings-mobile-reading", "on");
    // A desktop with one window on it.
    let (w, h) = (320u32, 200u32);
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let window = (60..260).contains(&x) && (40..160).contains(&y);
            rgba.extend(if window {
                [245, 245, 247, 255]
            } else {
                [70, 110 + (y / 4) as u8, 180, 255]
            });
        }
    }
    let pixels = rune::Pixels::new();
    pixels.set(w, h, rgba);
    panels::screen::preload(
        s,
        json!({"here":"mac","computers":[{"id":"mac","name":"Mac Studio","os":"macos","installed":true,"online":true,
            "screen":true,"control":"bot","permissions":{"accessibility":false,"screen_recording":true}},
            {"id":"mac-0123456789ab","name":"iMac","os":"macos","installed":true,"online":true,"screen":true,
                "owner_only":true,"control":"human","permissions":{"accessibility":true,"screen_recording":true}},
            {"id":"STUDY-PC","name":"STUDY-PC","os":"windows","installed":true,"online":true,"screen":true,"control":"bot"},
            {"id":"OFFICE-PC","name":"OFFICE-PC","os":"windows","installed":true,"online":false,"screen":true,"control":"bot"},
            {"id":"LAPTOP","name":"LAPTOP","os":"windows","installed":true,"online":true,"control":"bot"}]}),
        Some((pixels, w as f32 / h as f32)),
    );
}

/// A shell with some output on another computer.
fn shell(s: &mut State) {
    let prompt = "\x1b[1;32mdemo@server\x1b[0m:\x1b[1;34m~\x1b[0m$ ";
    let log1 = loc(
        s,
        "调整深色主题下的文字对比度",
        "Raise text contrast in the dark theme",
        "ダークテーマの文字コントラストを調整",
    );
    let log2 = loc(
        s,
        "补充安装步骤的说明",
        "Clarify the install guide",
        "インストール手順の説明を補足",
    );
    let said = [
        format!("{prompt}uname -sr\r\nLinux 6.0.0-0-generic\r\n"),
        format!("{prompt}ls\r\n\x1b[1;34mdata\x1b[0m  \x1b[1;34mdocs\x1b[0m  \x1b[1;34mgenmubot\x1b[0m  readme.md  \x1b[1;32msetup.sh\x1b[0m\r\n"),
        format!("{prompt}df -h /\r\nFilesystem      Size  Used Avail Use% Mounted on\r\n/dev/sda1       500G  200G  300G  40% /\r\n"),
        format!("{prompt}systemctl is-active genmubot\r\n\x1b[32mactive\x1b[0m\r\n"),
        format!("{prompt}git -C genmubot log --oneline -3\r\n\x1b[33ma1b2c3d4\x1b[0m Fix a typo in README\r\n\x1b[33me5f60718\x1b[0m {log1}\r\n\x1b[33m90a1b2c3\x1b[0m {log2}\r\n"),
        prompt.to_owned(),
    ]
    .concat();
    panels::screen::preload_terminal(
        s,
        json!({"here":"mac","computers":[{"id":"mac","name":"Mac Studio","os":"macos","installed":true,"online":true,
            "screen":true,"control":"bot","permissions":{"accessibility":true,"screen_recording":true}},
            {"id":"mac-abcdef012345","name":"server","os":"linux","installed":true,"online":true,"terminal":true,
                "owner_only":true,"control":"bot"},
            {"id":"STUDY-PC","name":"STUDY-PC","os":"windows","installed":true,"online":true,"screen":true,"control":"bot"}]}),
        96,
        said.as_bytes(),
    );
}

pub fn terminal(s: &mut State) {
    settings(s);
    s.panel = Some(panels::screen::PAGE.into());
    ed(s, "settings-mobile-reading", "on");
    shell(s);
}

pub fn team_subscribe(s: &mut State) {
    let offer = |interval: &str, cents: i64| {
        json!({"product_code":format!("genmubot_team_{interval}"),"plans":["team"],
            "interval":interval,"price":{"currency":"USD","amount_minor":cents},
            "additional_prices":{"JPY":cents * 160 / 100,"CNY":cents * 6},"change":false})
    };
    team_plan(
        s,
        true,
        json!([offer("month", 2200), offer("year", 21600)]),
        json!([]),
    );
}

pub fn team_subscription(s: &mut State) {
    team_plan(
        s,
        false,
        json!([]),
        json!([{"plans":["team"],"interval":"year","quantity":5,"status":"active","auto_renew":true,"currency":"JPY","period_end":"2027-11-29T00:00:00Z"}]),
    );
}

fn team_plan(s: &mut State, checkout_available: bool, offers: Value, subscriptions: Value) {
    signed_in_genmu(s);
    let _ = (checkout_available, offers, subscriptions);
}

/// Billing of a signed-in account: renewals, a plan bought with an add-on, and a refunded
/// one-time payment in yen.
pub fn billing(s: &mut State) {
    signed_in_genmu(s);
    s.panel = Some(panels::BILLING_PAGE.into());
    s.put("/genmu/payments", json!({"genmu_id":"fixture-owner","payments":[
            {"id":"11111111-1111-4111-8111-111111111111","kind":"invoice","product_code":"genmubot_pro_month",
             "quantity":1,"amount_minor":2000,"currency":"USD","paid_at":1763510400,"renewal":true,"refunded":false},
            {"id":"22222222-2222-4222-8222-222222222222","kind":"invoice","product_code":"genmubot_pro_month",
             "quantity":1,"amount_minor":2000,"currency":"USD","paid_at":1760918400,"renewal":false,"refunded":false},
            {"id":"33333333-3333-4333-8333-333333333333","kind":"receipt","product_code":"genmubot_appearance_month",
             "quantity":1,"amount_minor":300,"currency":"JPY","paid_at":1758326400,"renewal":false,"refunded":true}
        ]}),
    );
}

/// The account page signed in, with a Pro subscription and the Stripe sandbox offers: each
/// other way to tick the price list changes that one plan in place.
pub fn plan_account(s: &mut State) {
    signed_in_genmu(s);
    s.boot = json!({"entitlements":{"unlimited":true}});
    s.panel = Some("account".into());
    s.put("/genmu/plan", json!({
            "genmu_id":"fixture-owner","plan":"pro","unlimited":true,"appearance":true,
            "checkout_available":true,
            "subscription_change_available":true,
            "change_from":{"subscription_id":"sub_fixture","product_code":"genmubot_pro_month"},
            "subscriptions":[{"plan":"pro","plans":["pro"],"interval":"month","status":"active","period_end":"2026-12-08T00:00:00Z","auto_renew":true}],
            "change_offers":[
                {"plan":"pro","plans":["pro"],"interval":"year","product_code":"genmubot_pro_year","price":{"currency":"USD","amount_minor":19200},"change":true},
                {"plan":"max","plans":["max"],"interval":"month","product_code":"genmubot_max_month","price":{"currency":"USD","amount_minor":5000},"change":true},
                {"plan":"max","plans":["max"],"interval":"year","product_code":"genmubot_max_year","price":{"currency":"USD","amount_minor":48000},"change":true},
                {"plan":"ultra","plans":["ultra"],"interval":"year","product_code":"genmubot_ultra_year","price":{"currency":"USD","amount_minor":96000},"change":true}]
        }),
    );
}

pub fn plan_change(s: &mut State) {
    plan_account(s);
    ed(s, "account-plans-server", "max");
    // GENMUBOT_SCENE_CURRENCY=USD|JPY|CNY and GENMUBOT_SCENE_CYCLE=month|year, to check
    // that each part's price adds up to the total in every currency and cycle.
    if let Ok(currency) = std::env::var("GENMUBOT_SCENE_CURRENCY") {
        s.boot["currency"] = json!(currency);
    }
    let cycle = std::env::var("GENMUBOT_SCENE_CYCLE").unwrap_or_else(|_| "year".into());
    ed(s, "account-plans-cycle", cycle);
    ed(s, "account-plans-appearance", "on");
}

/// That change paid for on the pay page: the result in place of the page.
pub fn pay_paid(s: &mut State) {
    plan_change(s);
    // A few more Bots with their own portraits, for the ones floating round the seal.
    for (id, name, shape) in [
        (
            "fixture-coder",
            loc(s, "代码伙伴", "Code Buddy", "コード相棒"),
            "shape_08",
        ),
        (
            "fixture-wizard",
            loc(s, "魔法师", "Wizard", "魔法使い"),
            "shape_02",
        ),
        ("fixture-frog", loc(s, "青蛙", "Frog", "カエル"), "shape_22"),
    ] {
        s.bots.push(json!({"id":id,"name":name,"avatar_shape":shape,"avatar_emoji":"🤖","provider":"claude","project":"/w"}));
    }
}

/// Paid on the pay page, and the plan never showed it.
pub fn pay_unconfirmed(s: &mut State) {
    plan_change(s);
}

/// Every widget part in one native pane, from a real widget script and synthetic source data.
pub const WIDGET_DEMO: &str = r##"
let n = 0, on = true, pick = "week", level = 40, done = false, note = "";
widget({
  sources: { prs: { connector: "github", get: "/search/issues?q=is:open", every: 300 } },
  view: ({ data, kept, width }) => [
    card({ source: "GitHub", icon: "inbox", title: "等你看的 PR", hero: String((data.prs?.items.length ?? 0) + n + (kept?.n ?? 0)) },
      rows(...(data.prs?.items ?? []).map((pr) => row({ title: pr.title, meta: pr.meta, value: pr.value, open: pr.url }))),
      spread(badge("进行中", "iris"), badge("通过", "success"), badge("注意", "warning"), badge("失败", "danger")),
      columns(button("加一", () => { n += 1; keep({ n: n + (kept?.n ?? 0) }); }, { variant: "primary" }),
        button("删除", () => {}, { tone: "danger" }), spacer()),
      link("全部 PR", "https://github.com/pulls")),
    card({ source: "今日", icon: "calendar" },
      grid({ min: 80 }, stat({ label: "步数", value: "8,204" }), stat({ label: "睡眠", value: "7h" }), stat({ label: "心率", value: "62" })),
      pairs([["城市", "东京"], ["温度", "18°C"]])),
    card({ source: "快递" },
      steps(["下单", "发货", "送达"], 1),
      text("预计明天送到", { tone: "muted" })),
    card({ source: "自选" },
      rows(row({ title: "英伟达", meta: "NVDA", value: "142.62" }, text("+2.31%", { tone: "success" })),
        row({ title: "苹果", meta: "AAPL", value: "228.02" }, text("-0.48%", { tone: "danger" })))),
    card({ source: "走势" },
      bars([3, 5, 2, 8, 6, 9], ["周一", "周六"]),
      line([1, 4, 3, 6, 5, 8, 7], ["1日", "7日"])),
    card({ source: "本月" },
      ring({ value: 72, max: 100, label: "本月目标" }),
      progress({ value: 84210, max: 120000, label: "本月预算", tone: "warning" })),
    card({ source: "画布" },
      draw({ width: 200, height: 100, press: () => {}, shapes: [
        { rect: [0, 0, 200, 100], fill: "#1d2b53" },
        { circle: [150, 30, 18], fill: "#ffd166" },
        { arc: [150, 30, 26, 200, 340], stroke: "#ffd166", width: 2 },
        { polygon: [[0, 100], [60, 40], [110, 100]], fill: "#06d6a0" },
        { polygon: [[70, 100], [140, 50], [200, 100]], fill: "#118ab2" },
        { line: [[10, 20], [50, 10], [90, 25]], stroke: "accent", width: 2 },
        { rect: [12, 70, 40, 18], radius: 6, fill: "surface", stroke: "text" },
        { label: [32, 79, "夜晚"], fill: "#1d2b53", size: 12 },
      ] })),
    card({ source: "设置", icon: "sliders" },
      tabs({ value: pick, options: [{ value: "day", label: "按天" }, { value: "week", label: "按周" }], change: (v) => { pick = v; } }),
      select({ value: pick, options: [{ value: "day", label: "按天" }, { value: "week", label: "按周" }], change: (v) => { pick = v; } }),
      rows(row({ title: "每日提醒", meta: "9:00", icon: "calendar-clock" }, toggle({ label: "每日提醒", value: on, change: (v) => { on = v; } }))),
      check({ label: "已完成", value: done, change: (v) => { done = v; } }),
      slider({ value: level, min: 0, max: 100, step: 10, change: (v) => { level = v; } }),
      input({ value: note, placeholder: "写点什么", change: (v) => { note = v; } })),
    card({ source: "图标和图片" },
      spread(icon("star", { tone: "warning" }), icon("zap", { size: "large", tone: "iris" }), icon("check", { size: "small", tone: "success" }), icon("trash", { tone: "muted" })),
      image("data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAgAAAAECAIAAAA8r+mnAAAASUlEQVR4nA3JMQEAQQgDwYhBDAZwsO2JwQYCEIOZ/E87EgqU6KFGiw4ZSVRQST2qqaWOMvXHBJPMY5pZ5hgzfzhw4ocbLz5s/AEVYyxVWjjuHwAAAABJRU5ErkJggg==", { alt: "色块" })),
    empty("这里还没有东西"),
  ],
});
"##;

const WIDGET_DEMO_EN: &str = r##"
let n = 0, on = true, pick = "week", level = 40, done = false, note = "";
widget({
  sources: { prs: { connector: "github", get: "/search/issues?q=is:open", every: 300 } },
  view: ({ data, kept, width }) => [
    card({ source: "GitHub", icon: "inbox", title: "PRs waiting for you", hero: String((data.prs?.items.length ?? 0) + n + (kept?.n ?? 0)) },
      rows(...(data.prs?.items ?? []).map((pr) => row({ title: pr.title, meta: pr.meta, value: pr.value, open: pr.url }))),
      spread(badge("In progress", "iris"), badge("Passed", "success"), badge("Warning", "warning"), badge("Failed", "danger")),
      columns(button("+1", () => { n += 1; keep({ n: n + (kept?.n ?? 0) }); }, { variant: "primary" }),
        button("Delete", () => {}, { tone: "danger" }), spacer()),
      link("All PRs", "https://github.com/pulls")),
    card({ source: "Today", icon: "calendar" },
      grid({ min: 80 }, stat({ label: "Steps", value: "8,204" }), stat({ label: "Sleep", value: "7h" }), stat({ label: "Heart rate", value: "62" })),
      pairs([["City", "Tokyo"], ["Temp", "18°C"]])),
    card({ source: "Parcel" },
      steps(["Ordered", "Shipped", "Delivered"], 1),
      text("Arrives tomorrow", { tone: "muted" })),
    card({ source: "Watchlist" },
      rows(row({ title: "NVIDIA", meta: "NVDA", value: "142.62" }, text("+2.31%", { tone: "success" })),
        row({ title: "Apple", meta: "AAPL", value: "228.02" }, text("-0.48%", { tone: "danger" })))),
    card({ source: "Trends" },
      bars([3, 5, 2, 8, 6, 9], ["Mon", "Sat"]),
      line([1, 4, 3, 6, 5, 8, 7], ["Day 1", "Day 7"])),
    card({ source: "This month" },
      ring({ value: 72, max: 100, label: "Monthly goal" }),
      progress({ value: 84210, max: 120000, label: "Monthly budget", tone: "warning" })),
    card({ source: "Canvas" },
      draw({ width: 200, height: 100, press: () => {}, shapes: [
        { rect: [0, 0, 200, 100], fill: "#1d2b53" },
        { circle: [150, 30, 18], fill: "#ffd166" },
        { arc: [150, 30, 26, 200, 340], stroke: "#ffd166", width: 2 },
        { polygon: [[0, 100], [60, 40], [110, 100]], fill: "#06d6a0" },
        { polygon: [[70, 100], [140, 50], [200, 100]], fill: "#118ab2" },
        { line: [[10, 20], [50, 10], [90, 25]], stroke: "accent", width: 2 },
        { rect: [12, 70, 40, 18], radius: 6, fill: "surface", stroke: "text" },
        { label: [32, 79, "Night"], fill: "#1d2b53", size: 12 },
      ] })),
    card({ source: "Settings", icon: "sliders" },
      tabs({ value: pick, options: [{ value: "day", label: "Daily" }, { value: "week", label: "Weekly" }], change: (v) => { pick = v; } }),
      select({ value: pick, options: [{ value: "day", label: "Daily" }, { value: "week", label: "Weekly" }], change: (v) => { pick = v; } }),
      rows(row({ title: "Daily reminder", meta: "9:00", icon: "calendar-clock" }, toggle({ label: "Daily reminder", value: on, change: (v) => { on = v; } }))),
      check({ label: "Completed", value: done, change: (v) => { done = v; } }),
      slider({ value: level, min: 0, max: 100, step: 10, change: (v) => { level = v; } }),
      input({ value: note, placeholder: "Write something", change: (v) => { note = v; } })),
    card({ source: "Icons and images" },
      spread(icon("star", { tone: "warning" }), icon("zap", { size: "large", tone: "iris" }), icon("check", { size: "small", tone: "success" }), icon("trash", { tone: "muted" })),
      image("data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAgAAAAECAIAAAA8r+mnAAAASUlEQVR4nA3JMQEAQQgDwYhBDAZwsO2JwQYCEIOZ/E87EgqU6KFGiw4ZSVRQST2qqaWOMvXHBJPMY5pZ5hgzfzhw4ocbLz5s/AEVYyxVWjjuHwAAAABJRU5ErkJggg==", { alt: "Swatch" })),
    empty("Nothing here yet"),
  ],
});
"##;

const WIDGET_DEMO_JA: &str = r##"
let n = 0, on = true, pick = "week", level = 40, done = false, note = "";
widget({
  sources: { prs: { connector: "github", get: "/search/issues?q=is:open", every: 300 } },
  view: ({ data, kept, width }) => [
    card({ source: "GitHub", icon: "inbox", title: "確認待ちの PR", hero: String((data.prs?.items.length ?? 0) + n + (kept?.n ?? 0)) },
      rows(...(data.prs?.items ?? []).map((pr) => row({ title: pr.title, meta: pr.meta, value: pr.value, open: pr.url }))),
      spread(badge("進行中", "iris"), badge("通過", "success"), badge("注意", "warning"), badge("失敗", "danger")),
      columns(button("+1", () => { n += 1; keep({ n: n + (kept?.n ?? 0) }); }, { variant: "primary" }),
        button("削除", () => {}, { tone: "danger" }), spacer()),
      link("すべての PR", "https://github.com/pulls")),
    card({ source: "今日", icon: "calendar" },
      grid({ min: 80 }, stat({ label: "歩数", value: "8,204" }), stat({ label: "睡眠", value: "7h" }), stat({ label: "心拍数", value: "62" })),
      pairs([["都市", "東京"], ["気温", "18°C"]])),
    card({ source: "荷物" },
      steps(["注文", "発送", "配達済み"], 1),
      text("明日お届け予定", { tone: "muted" })),
    card({ source: "ウォッチリスト" },
      rows(row({ title: "エヌビディア", meta: "NVDA", value: "142.62" }, text("+2.31%", { tone: "success" })),
        row({ title: "アップル", meta: "AAPL", value: "228.02" }, text("-0.48%", { tone: "danger" })))),
    card({ source: "推移" },
      bars([3, 5, 2, 8, 6, 9], ["月", "土"]),
      line([1, 4, 3, 6, 5, 8, 7], ["1日", "7日"])),
    card({ source: "今月" },
      ring({ value: 72, max: 100, label: "今月の目標" }),
      progress({ value: 84210, max: 120000, label: "今月の予算", tone: "warning" })),
    card({ source: "キャンバス" },
      draw({ width: 200, height: 100, press: () => {}, shapes: [
        { rect: [0, 0, 200, 100], fill: "#1d2b53" },
        { circle: [150, 30, 18], fill: "#ffd166" },
        { arc: [150, 30, 26, 200, 340], stroke: "#ffd166", width: 2 },
        { polygon: [[0, 100], [60, 40], [110, 100]], fill: "#06d6a0" },
        { polygon: [[70, 100], [140, 50], [200, 100]], fill: "#118ab2" },
        { line: [[10, 20], [50, 10], [90, 25]], stroke: "accent", width: 2 },
        { rect: [12, 70, 40, 18], radius: 6, fill: "surface", stroke: "text" },
        { label: [32, 79, "夜"], fill: "#1d2b53", size: 12 },
      ] })),
    card({ source: "設定", icon: "sliders" },
      tabs({ value: pick, options: [{ value: "day", label: "日別" }, { value: "week", label: "週別" }], change: (v) => { pick = v; } }),
      select({ value: pick, options: [{ value: "day", label: "日別" }, { value: "week", label: "週別" }], change: (v) => { pick = v; } }),
      rows(row({ title: "毎日リマインダー", meta: "9:00", icon: "calendar-clock" }, toggle({ label: "毎日リマインダー", value: on, change: (v) => { on = v; } }))),
      check({ label: "完了", value: done, change: (v) => { done = v; } }),
      slider({ value: level, min: 0, max: 100, step: 10, change: (v) => { level = v; } }),
      input({ value: note, placeholder: "何か入力", change: (v) => { note = v; } })),
    card({ source: "アイコンと画像" },
      spread(icon("star", { tone: "warning" }), icon("zap", { size: "large", tone: "iris" }), icon("check", { size: "small", tone: "success" }), icon("trash", { tone: "muted" })),
      image("data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAgAAAAECAIAAAA8r+mnAAAASUlEQVR4nA3JMQEAQQgDwYhBDAZwsO2JwQYCEIOZ/E87EgqU6KFGiw4ZSVRQST2qqaWOMvXHBJPMY5pZ5hgzfzhw4ocbLz5s/AEVYyxVWjjuHwAAAABJRU5ErkJggg==", { alt: "色見本" })),
    empty("まだ何もありません"),
  ],
});
"##;

pub fn widget_demo(language: &str) -> &'static str {
    loc_lang(language, WIDGET_DEMO, WIDGET_DEMO_EN, WIDGET_DEMO_JA)
}

pub fn widgets(s: &mut State) {
    chat(s);
    s.islands = vec![
        json!({"id":"fixture-widget","name":loc(s, "全部零件", "All Components", "全パーツ一覧"),"emoji":"▦","version":"v1","bot_id":"fixture-main"}),
        json!({"id":"fixture-mail","name":"info@example.com","kind":"mail","version":"v1"}),
    ];
    let code = widget_demo(&s.language);
    let pr1_title = loc(
        s,
        "修登录过期",
        "Fix expired login session",
        "ログイン期限切れを修正",
    );
    let pr1_meta = loc(s, "3 分钟前", "3m ago", "3 分前");
    let pr2_title = loc(
        s,
        "挂件改成原生绘制",
        "Render widgets natively",
        "ウィジェットをネイティブ描画へ移行",
    );
    let pr2_meta = loc(s, "1 小时前", "1h ago", "1 時間前");
    view::widget::fixture_load(
        s,
        "fixture-widget",
        code,
        json!({"prs":{"items":[
            {"title":pr1_title,"meta":pr1_meta,"value":"+12","url":"https://github.com/o/r/pull/1"},
            {"title":pr2_title,"meta":pr2_meta,"value":"+840","url":"https://github.com/o/r/pull/2"}]}}),
    );
    view::widget::fixture_docked(s);
}

/// The Bot list by itself, as a phone opens: one Bot waiting on the owner, one at work, one
/// with news, a room, and two widgets behind the Widgets tab.
pub fn bot_list(s: &mut State) {
    widgets(s);
    let bot = |id: &str, name: &str, shape: &str, preview: &str| json!({"id":id,"name":name,"avatar_shape":shape,"avatar_emoji":"🤖","provider":"claude","project":"/w","last_preview":preview});
    let mut waiting = bot(
        "fixture-coder",
        loc(s, "代码伙伴", "Code Buddy", "コード相棒"),
        "shape_08",
        loc(
            s,
            "要运行命令",
            "Needs approval to run command",
            "コマンド実行の承認待ち",
        ),
    );
    waiting["pending_actions"] = json!(1);
    let mut working = bot(
        "fixture-wizard",
        loc(s, "魔法师", "Wizard", "魔法使い"),
        "shape_02",
        loc(
            s,
            "正在整理上周的数据",
            "Summarizing last week's metrics",
            "先週のデータを集計中",
        ),
    );
    working["can_change_provider"] = json!(false);
    let mut news = bot(
        "fixture-frog",
        loc(s, "青蛙", "Frog", "カエル"),
        "shape_22",
        loc(
            s,
            "落地页第二屏改短了。",
            "Shortened the second section on the landing page.",
            "ランディングページ第 2 セクションを簡潔にしました。",
        ),
    );
    news["unread"] = json!(true);
    // Runs on another computer: the screen on its top-left.
    news["computer"] = json!("mac-studio");
    s.bots = vec![
        json!({"id":"fixture-main","name":"Genmubot","avatar_emoji":"🤖","main":true,"provider":"codex","project":"/m","last_preview":loc(
            s,
            "周报草稿好了，共 14 个 PR。",
            "Weekly report draft is ready (14 PRs).",
            "週報の下書きができました（PR 14 件）。",
        )}),
        waiting,
        working,
        news,
        json!({"id":"fixture-room","name":loc(s, "发布小组", "Release Team", "リリース班"),"provider":"room","members":["fixture-wizard","fixture-frog","fixture-coder"],"last_preview":loc(
            s,
            "青蛙：标题我给了三个备选",
            "Frog: Added three headline options",
            "カエル：見出し案を 3 つ用意しました",
        )}),
    ];
    // On a phone the approval is inline. On the desktop it links to its conversation.
    s.waiting = crate::presentation::waiting(&json!([{
        "id":"fixture-waiting","payload_hash":"fixture-hash","bot_id":"fixture-coder","home":"fixture-coder",
        "task_id":"fixture-task","connector":"github","status":"pending","created_at":1_800_000_000_i64,
        "expires_at":1_900_000_000_i64,
        "request":{"connector":"github","method":"POST","path":"/repos/genmubot/site/pulls/42/merge","query":{},"body":{"merge_method":"squash"}},
    }]));
    s.selected = None;
    s.island_dock.layout = Default::default();
}

pub fn phone_widgets(s: &mut State) {
    bot_list(s);
    s.island_dock.layout.columns = vec![vec!["fixture-widget".into()]];
}

/// The phone shows the space in place of the chat, so no Bot is open.
pub fn phone_space(s: &mut State, at: &str) {
    bot_list(s);
    view::space::scenes::fixture(s, at);
}

pub fn phone_me(s: &mut State) {
    settings(s);
    bot_list(s);
    s.panel = Some("settings".into());
}

/// Chess and xiangqi a few moves in, each from the code a bot would write. A third pane would
/// push the first out, so gomoku is left to the tests.
pub fn board_games(s: &mut State) {
    chat(s);
    // A few moves into each game; GENMUBOT_SCENE_GALLERY=0..4 picks which pair is on screen.
    let pick =
        "for (let i = 0; i < N; i++) { const l = g.moves(); g.play(l[(i * 7) % l.length]); }";
    let games = [
        ("fixture-chess", loc(s, "国际象棋", "Chess", "チェス"), "chess()", "for (const [f, t] of [[[6,4],[4,4]],[[1,4],[3,4]],[[7,6],[5,5]],[[0,1],[2,2]]]) g.play(f, t);".to_owned()),
        ("fixture-xiangqi", loc(s, "象棋", "Xiangqi", "シャンチー"), "xiangqi()", "for (const [f, t] of [[[7,1],[7,4]],[[0,7],[2,6]]]) g.play(f, t);".to_owned()),
        ("fixture-shogi", loc(s, "将棋", "Shogi", "将棋"), "shogi()", "for (const m of [{from:[6,2],to:[5,2]},{from:[2,6],to:[3,6]},{from:[7,1],to:[1,7],promo:true},{from:[0,6],to:[1,7]},{from:[6,6],to:[5,6]}]) g.play(m);".to_owned()),
        ("fixture-go", loc(s, "围棋", "Go", "囲碁"), "go(9)", "for (const to of [[2,6],[6,2],[2,2],[6,6],[4,4],[4,6],[3,5],[5,5],[4,2]]) g.play({ to });".to_owned()),
        ("fixture-gomoku", loc(s, "五子棋", "Gomoku", "五目並べ"), "gomoku()", "for (const to of [[7,7],[7,8],[8,8],[6,6],[8,6],[9,5],[8,7],[8,9]]) g.play({ to });".to_owned()),
        ("fixture-reversi", loc(s, "黑白棋", "Reversi", "リバーシ"), "reversi()", pick.replace('N', "9")),
        ("fixture-checkers", loc(s, "国际跳棋", "Checkers", "チェッカー"), "checkers()", pick.replace('N', "8")),
        ("fixture-connect4", loc(s, "四子棋", "Connect Four", "四目並べ"), "connect4()", pick.replace('N', "9")),
        ("fixture-tictactoe", loc(s, "井字棋", "Tic-Tac-Toe", "三目並べ"), "tictactoe()", "for (const to of [[0,0],[1,1],[0,2],[0,1],[2,1]]) g.play({ to });".to_owned()),
        ("fixture-shogi-gote", loc(s, "将棋（执后手）", "Shogi (Gote)", "将棋（後手）"), "shogi()", "for (const m of [{from:[6,6],to:[5,6]},{from:[2,2],to:[3,2]},{from:[6,0],to:[5,0]}]) g.play(m);".to_owned()),
    ];
    let at = gallery_index(games.len());
    let pair = &games[at * 2..at * 2 + 2];
    let undo_label = loc(s, "悔棋", "Undo", "待った");
    let new_label = loc(s, "新局", "New game", "新規対局");
    s.islands = pair
        .iter()
        .map(|(id, name, ..)| json!({"id": id, "name": name, "version": "v1", "bot_id": "fixture-main"}))
        .collect();
    for (id, _, make, setup) in pair {
        let you = if id.ends_with("gote") {
            "you: 'g', "
        } else {
            ""
        };
        let code = format!(
            "{}\nlet g = {make};
{setup}
widget({{ view: () => card({{ title: g.status().text }}, g.view({{ {you}move: () => {{}} }}),
  columns(button(\"{undo_label}\", () => g.undo()), button(\"{new_label}\", () => {{}}))) }});",
            include_str!("../../examples/widgets/board-games.js")
        );
        view::widget::fixture_load(s, id, &code, json!({}));
    }
    view::widget::fixture_docked(s);
}

/// Widgets as a Bot writes them for everyday asks, two panes at a time.
pub fn widget_gallery(s: &mut State) {
    let at = gallery_index(12);
    widget_gallery_pair(s, at);
    view::widget::fixture_docked(s);
}

pub(crate) fn widget_gallery_pair(s: &mut State, at: usize) {
    chat(s);
    let all: [(&str, &str, &str); 12] = match loc(s, "zh", "en", "ja") {
        "en" => [
            (
                "g-todo",
                "To-Do",
                r##"
let items = [{ t: "Reply to quote email", d: true }, { t: "Book Friday conference room", d: false }, { t: "Send weekly report to Mika", d: false }, { t: "Renew domain", d: false }], draft = "";
widget({ view: () => card({ source: "To-Do · Today", icon: "list-checks", title: `${items.filter((i) => !i.d).length} left` },
  ...items.map((i) => check({ label: i.t, value: i.d, change: (v) => { i.d = v; } })),
  columns(input({ value: draft, placeholder: "Add a task", change: (v) => { draft = v; } }), button("Add", () => {}))) });"##,
            ),
            (
                "g-stock",
                "Markets",
                r##"
let range = "Today";
const list = [["NVDA", "NVIDIA", 142.62, 2.31], ["AAPL", "Apple", 228.02, -0.48], ["7203", "Toyota", 2714, 1.12], ["9984", "SoftBank", 9120, -2.05]];
widget({ view: () => [
  card({ source: "Watchlist · Close", icon: "trending-up", hero: "+1.24%", title: "Up across the board" }, tabs({ value: range, options: ["Today", "Week", "Month"], change: (v) => { range = v; } }), line([3, 4, 3.5, 5, 4.6, 6, 5.8, 7.2], ["9:30", "11:30", "13:00", "16:00"])),
  card({ source: "Watchlist" }, rows(...list.map(([code, name, price, chg]) => row({ title: name, meta: code, value: number(price, 2) }, text(`${chg > 0 ? "+" : ""}${chg}%`, { tone: chg > 0 ? "success" : "danger" }))))),
] });"##,
            ),
            (
                "g-weather",
                "Weather",
                r##"
widget({ view: () => [
  card({ source: "Tokyo · Now", hero: "18°", title: "Cloudy, evening rain" },
    pairs([["Feels like", "17°"], ["Humidity", "64%"], ["Wind", "NE 3 m/s"]])),
  card({ source: "Next 5 days" }, grid({ min: 56 }, ...[["Thu", "19°"], ["Fri", "21°"], ["Sat", "16°"], ["Sun", "15°"], ["Mon", "18°"]].map(([d, t]) => stat({ label: d, value: t })))),
] });"##,
            ),
            (
                "g-habit",
                "Habits",
                r##"
const habits = [["Wake early", 5, 7], ["Read 30 min", 3, 7], ["Run", 3, 3]];
widget({ view: () => [
  card({ source: "Habits · This week", icon: "repeat", title: "10 completed" }, bars([2, 1, 2, 0, 3, 1, 1], ["M", "T", "W", "T", "F", "S", "S"])),
  card({ source: "Progress" }, rows(...habits.map(([name, done, goal]) => row({ title: name, meta: `${done} / ${goal}` }, check({ label: name, value: done >= goal, change: () => {} }))))),
] });"##,
            ),
            (
                "g-timer",
                "Pomodoro",
                r##"
let left = 1500, on = false;
widget({ view: () => card({ source: "Pomodoro · #2", hero: duration(left), title: "Focusing" },
  ring({ value: 1500 - left + 420, max: 1500, label: "Session progress" }),
  steps(["Focus", "Break", "Focus", "Long break"], 2),
  columns(button(on ? "Pause" : "Start", () => { on = !on; }, { variant: "primary" }), button("Reset", () => { left = 1500; }))) });"##,
            ),
            (
                "g-agenda",
                "Agenda",
                r##"
const ev = [["10:00", "Weekly sync", "Room A · 30 min"], ["13:30", "Budget review", "Online · 1 hr"], ["16:00", "Interview: Designer", "Room B"], ["19:00", "Gym", ""]];
widget({ view: () => [
  card({ source: "Agenda · Thu Nov 19", icon: "calendar", title: "Next: 13:30 Budget" }, rows(...ev.map(([t, n, m], i) => row({ title: n, meta: m, value: t }, ...(i === 1 ? [badge("Next", "iris")] : []))))),
  card({ source: "Tomorrow" }, empty("Nothing scheduled")),
] });"##,
            ),
            (
                "g-match",
                "Matches",
                r##"
const m = [["T1", "GEN", "3 : 1", "Final"], ["BLG", "HLE", "2 : 3", "Final"], ["T1", "HLE", "20:00", "Tonight"]];
widget({ view: () => [
  card({ source: "Worlds · Semifinal", icon: "trophy", title: "T1 vs GEN" }, text("3 : 1", { size: "hero", align: "center" }), text("T1 wins · 2h 41m", { tone: "muted", align: "center" })),
  card({ source: "Schedule" }, rows(...m.map(([a, b, s2, st]) => row({ title: `${a} vs ${b}`, meta: st, value: s2 })))),
] });"##,
            ),
            (
                "g-money",
                "Spending",
                r##"
let amount = "", kind = "Dining";
widget({ view: (ctx) => [
  card({ source: "This month", icon: "credit-card", hero: money(84210), title: "Down 12% vs last month" }, bars([12, 8, 15, 6, 9, 21, 13], ["Wk 1", "Now"]),
    progress({ value: 84210, max: 120000, label: "Monthly budget", tone: "warning" })),
  card({ source: "Where it went" }, columns(spacer(), draw({ width: 100, height: 100, shapes: [
      { arc: [50, 50, 38, 0, 360], stroke: ctx.dark ? "#3a3a46" : "#e6e4f2", width: 12 },
      { arc: [50, 50, 38, 0, 217], stroke: "accent", width: 12 }, { arc: [50, 50, 38, 217, 303], stroke: "success", width: 12 }, { arc: [50, 50, 38, 303, 360], stroke: "warning", width: 12 },
      { label: [50, 50, "60%"], size: 16, fill: "text" }] }), spacer()),
    pairs([["Dining", money(32100), "accent"], ["Subscriptions", money(12800), "success"], ["Transit", money(8400), "warning"]])),
  card({ source: "Log expense" }, columns(input({ value: amount, placeholder: "Amount", kind: "number", change: (v) => { amount = v; } }), select({ value: kind, options: ["Dining", "Transit", "Subscriptions"], change: (v) => { kind = v; } })), button("Save", () => {}, { variant: "primary" })),
] });"##,
            ),
            (
                "g-note",
                "Notes",
                r##"
let note = "Friday dinner: Bistro Central, 19:00\nRemember to bring Mika's gift";
widget({ view: () => card({ source: "Notes", icon: "pencil", title: "Scratchpad" },
  input({ kind: "multiline", value: note, placeholder: "Write something", change: (v) => { note = v; } }),
  spread(text(`${note.length} chars`, { tone: "muted", size: "small" }), button("Save", () => keep({ note }), { variant: "primary" }))) });"##,
            ),
            (
                "g-sleep",
                "Sleep",
                r##"
widget({ view: () => card({ source: "Sleep · This week", icon: "chart", hero: "7.2 hrs", title: "40 min more than last week" },
  line([[6.5, 7, 7.5, 6.8, 7.4, 8.1, 7.3], [6.2, 6.4, 6.9, 6.1, 6.6, 7.2, 6.8]], ["M", "T", "W", "T", "F", "S", "S"]),
  pairs([["This week", "7.2 hrs", "accent"], ["Last week", "6.6 hrs", "success"]])) });"##,
            ),
            (
                "g-news",
                "News",
                r##"
const P = [$PICS];
widget({ view: () => stack(
  card({ cover: P[0], source: "Travel · Top Story", title: "Last autumn ferry to the Seto Inland islands" },
    text("Two weekends left at the island inns before winter schedules begin.", { tone: "muted", clamp: 2 })),
  card({ source: "More" }, rows(
    row({ image: P[1], title: "Kyoto autumn leaves forecast: a week later than usual", meta: "Weather · 2h ago" }),
    row({ image: P[2], title: "First snow in Hokkaido opens ski slopes early", meta: "Outdoors · 5h ago" }),
    row({ image: P[3], title: "Okinawa beaches stay warm enough for swimming into November", meta: "Islands · Yesterday" })))) });"##,
            ),
            (
                "g-trip",
                "Trip",
                r##"
const P = [$PICS];
widget({ view: () => stack(
  card({ source: "Next stop", icon: "calendar" },
    columns(image(P[1], { size: "medium", alt: "Kyoto" }),
      stack(text("Kyoto · Arashiyama", { tone: "strong" }), text("Departs Nov 22 · 3 days, 2 nights", { tone: "muted", size: "small" }), badge("Booked", "success")))),
  card({ source: "Photos" },
    grid({ min: 64 }, image(P[0], { ratio: "square", caption: "Ferry pier" }), image(P[2], { ratio: "square", caption: "Niseko" }), image(P[3], { ratio: "square", caption: "Kouri Island" }))),
  card({ source: "Travelers" }, rows(
    row({ image: P[4], round: true, title: "Tanaka", meta: "Flight confirmed" }, badge("Confirmed", "success")),
    row({ image: P[5], round: true, title: "Mika", meta: "Hotel pending" }, badge("Pending", "warning"))))) });"##,
            ),
        ],
        "ja" => [
            (
                "g-todo",
                "タスク",
                r##"
let items = [{ t: "見積メールに返信", d: true }, { t: "金曜の会議室を予約", d: false }, { t: "美香さんに週報を送る", d: false }, { t: "ドメインを更新", d: false }], draft = "";
widget({ view: () => card({ source: "タスク · 今日", icon: "list-checks", title: `残り ${items.filter((i) => !i.d).length} 件` },
  ...items.map((i) => check({ label: i.t, value: i.d, change: (v) => { i.d = v; } })),
  columns(input({ value: draft, placeholder: "タスクを追加", change: (v) => { draft = v; } }), button("追加", () => {}))) });"##,
            ),
            (
                "g-stock",
                "相場",
                r##"
let range = "今日";
const list = [["NVDA", "エヌビディア", 142.62, 2.31], ["AAPL", "アップル", 228.02, -0.48], ["7203", "トヨタ", 2714, 1.12], ["9984", "ソフトバンク", 9120, -2.05]];
widget({ view: () => [
  card({ source: "ウォッチ · 終値", icon: "trending-up", hero: "+1.24%", title: "本日は全般的に上昇" }, tabs({ value: range, options: ["今日", "今週", "今月"], change: (v) => { range = v; } }), line([3, 4, 3.5, 5, 4.6, 6, 5.8, 7.2], ["9:30", "11:30", "13:00", "16:00"])),
  card({ source: "注目銘柄" }, rows(...list.map(([code, name, price, chg]) => row({ title: name, meta: code, value: number(price, 2) }, text(`${chg > 0 ? "+" : ""}${chg}%`, { tone: chg > 0 ? "success" : "danger" }))))),
] });"##,
            ),
            (
                "g-weather",
                "天気",
                r##"
widget({ view: () => [
  card({ source: "東京 · 現在", hero: "18°", title: "くもり、夕方から雨" },
    pairs([["体感", "17°"], ["湿度", "64%"], ["風", "北東 3 m/s"]])),
  card({ source: "5 日間予報" }, grid({ min: 56 }, ...[["木", "19°"], ["金", "21°"], ["土", "16°"], ["日", "15°"], ["月", "18°"]].map(([d, t]) => stat({ label: d, value: t })))),
] });"##,
            ),
            (
                "g-habit",
                "習慣",
                r##"
const habits = [["早起き", 5, 7], ["読書 30 分", 3, 7], ["ランニング", 3, 3]];
widget({ view: () => [
  card({ source: "習慣 · 今週", icon: "repeat", title: "10 回達成" }, bars([2, 1, 2, 0, 3, 1, 1], ["月", "火", "水", "木", "金", "土", "日"])),
  card({ source: "進捗" }, rows(...habits.map(([name, done, goal]) => row({ title: name, meta: `${done} / ${goal} 回` }, check({ label: name, value: done >= goal, change: () => {} }))))),
] });"##,
            ),
            (
                "g-timer",
                "ポモドーロ",
                r##"
let left = 1500, on = false;
widget({ view: () => card({ source: "ポモドーロ · 2 回目", hero: duration(left), title: "集中中" },
  ring({ value: 1500 - left + 420, max: 1500, label: "今回の進捗" }),
  steps(["集中", "休憩", "集中", "長い休憩"], 2),
  columns(button(on ? "一時停止" : "開始", () => { on = !on; }, { variant: "primary" }), button("リセット", () => { left = 1500; }))) });"##,
            ),
            (
                "g-agenda",
                "予定",
                r##"
const ev = [["10:00", "週次ミーティング", "会議室 A · 30 分"], ["13:30", "予算レビュー", "オンライン · 1 時間"], ["16:00", "面接：デザイナー", "会議室 B"], ["19:00", "ジム", ""]];
widget({ view: () => [
  card({ source: "予定 · 11月19日（木）", icon: "calendar", title: "次：13:30 予算確認" }, rows(...ev.map(([t, n, m], i) => row({ title: n, meta: m, value: t }, ...(i === 1 ? [badge("次", "iris")] : []))))),
  card({ source: "明日" }, empty("予定はありません")),
] });"##,
            ),
            (
                "g-match",
                "試合",
                r##"
const m = [["T1", "GEN", "3 : 1", "終了"], ["BLG", "HLE", "2 : 3", "終了"], ["T1", "HLE", "20:00", "今夜"]];
widget({ view: () => [
  card({ source: "Worlds · 準決勝", icon: "trophy", title: "T1 vs GEN" }, text("3 : 1", { size: "hero", align: "center" }), text("T1 勝利 · 2 時間 41 分", { tone: "muted", align: "center" })),
  card({ source: "日程" }, rows(...m.map(([a, b, s2, st]) => row({ title: `${a} vs ${b}`, meta: st, value: s2 })))),
] });"##,
            ),
            (
                "g-money",
                "家計簿",
                r##"
let amount = "", kind = "食費";
widget({ view: (ctx) => [
  card({ source: "今月の支出", icon: "credit-card", hero: money(84210), title: "先月より 12% 減少" }, bars([12, 8, 15, 6, 9, 21, 13], ["1 週", "今週"]),
    progress({ value: 84210, max: 120000, label: "今月の予算", tone: "warning" })),
  card({ source: "内訳" }, columns(spacer(), draw({ width: 100, height: 100, shapes: [
      { arc: [50, 50, 38, 0, 360], stroke: ctx.dark ? "#3a3a46" : "#e6e4f2", width: 12 },
      { arc: [50, 50, 38, 0, 217], stroke: "accent", width: 12 }, { arc: [50, 50, 38, 217, 303], stroke: "success", width: 12 }, { arc: [50, 50, 38, 303, 360], stroke: "warning", width: 12 },
      { label: [50, 50, "60%"], size: 16, fill: "text" }] }), spacer()),
    pairs([["食費", money(32100), "accent"], ["サブスク", money(12800), "success"], ["交通費", money(8400), "warning"]])),
  card({ source: "支出を記録" }, columns(input({ value: amount, placeholder: "金額", kind: "number", change: (v) => { amount = v; } }), select({ value: kind, options: ["食費", "交通費", "サブスク"], change: (v) => { kind = v; } })), button("保存", () => {}, { variant: "primary" })),
] });"##,
            ),
            (
                "g-note",
                "付箋",
                r##"
let note = "金曜の懇親会：ビストロ中央 19:00\n美香さんへのお土産を忘れない";
widget({ view: () => card({ source: "付箋", icon: "pencil", title: "クイックメモ" },
  input({ kind: "multiline", value: note, placeholder: "メモを入力", change: (v) => { note = v; } }),
  spread(text(`${note.length} 文字`, { tone: "muted", size: "small" }), button("保存", () => keep({ note }), { variant: "primary" }))) });"##,
            ),
            (
                "g-sleep",
                "睡眠",
                r##"
widget({ view: () => card({ source: "睡眠 · 今週", icon: "chart", hero: "7.2 時間", title: "先週より 40 分増加" },
  line([[6.5, 7, 7.5, 6.8, 7.4, 8.1, 7.3], [6.2, 6.4, 6.9, 6.1, 6.6, 7.2, 6.8]], ["月", "火", "水", "木", "金", "土", "日"]),
  pairs([["今週", "7.2 時間", "accent"], ["先週", "6.6 時間", "success"]])) });"##,
            ),
            (
                "g-news",
                "ニュース",
                r##"
const P = [$PICS];
widget({ view: () => stack(
  card({ cover: P[0], source: "旅 · トップ", title: "瀬戸内海の小さな島へ、秋最後のフェリー" },
    text("10 月末の運休前、島の宿は残り 2 週末のみとなりました。", { tone: "muted", clamp: 2 })),
  card({ source: "もっと見る" }, rows(
    row({ image: P[1], title: "京都の紅葉予想：例年より 1 週間遅れ", meta: "天気 · 2 時間前" }),
    row({ image: P[2], title: "北海道で初雪、スキー場が前倒しオープン", meta: "アウトドア · 5 時間前" }),
    row({ image: P[3], title: "沖縄の海は 11 月まで海水浴が可能", meta: "離島 · 昨日" })))) });"##,
            ),
            (
                "g-trip",
                "旅行",
                r##"
const P = [$PICS];
widget({ view: () => stack(
  card({ source: "次の目的地", icon: "calendar" },
    columns(image(P[1], { size: "medium", alt: "京都" }),
      stack(text("京都 · 嵐山", { tone: "strong" }), text("11 月 22 日出発、2 泊 3 日", { tone: "muted", size: "small" }), badge("予約済み", "success")))),
  card({ source: "アルバム" },
    grid({ min: 64 }, image(P[0], { ratio: "square", caption: "フェリー乗り場" }), image(P[2], { ratio: "square", caption: "ニセコ" }), image(P[3], { ratio: "square", caption: "古宇利島" }))),
  card({ source: "同行者" }, rows(
    row({ image: P[4], round: true, title: "田中", meta: "航空券発券済み" }, badge("確定", "success")),
    row({ image: P[5], round: true, title: "美香", meta: "ホテル未予約" }, badge("調整中", "warning"))))) });"##,
            ),
        ],
        _ => [
            (
                "g-todo",
                "待办",
                r##"
let items = [{ t: "回复报价邮件", d: true }, { t: "订周五的会议室", d: false }, { t: "给小森写周报", d: false }, { t: "续费域名", d: false }], draft = "";
widget({ view: () => card({ source: "待办 · 今天", icon: "list-checks", title: `还有 ${items.filter((i) => !i.d).length} 件` },
  ...items.map((i) => check({ label: i.t, value: i.d, change: (v) => { i.d = v; } })),
  columns(input({ value: draft, placeholder: "加一件事", change: (v) => { draft = v; } }), button("添加", () => {}))) });"##,
            ),
            (
                "g-stock",
                "行情",
                r##"
let range = "今日";
const list = [["NVDA", "英伟达", 142.62, 2.31], ["AAPL", "苹果", 228.02, -0.48], ["7203", "丰田", 2714, 1.12], ["9984", "软银", 9120, -2.05]];
widget({ view: () => [
  card({ source: "自选 · 收盘", icon: "trending-up", hero: "+1.24%", title: "今天整体上涨" }, tabs({ value: range, options: ["今日", "本周", "本月"], change: (v) => { range = v; } }), line([3, 4, 3.5, 5, 4.6, 6, 5.8, 7.2], ["9:30", "11:30", "13:00", "16:00"])),
  card({ source: "自选股" }, rows(...list.map(([code, name, price, chg]) => row({ title: name, meta: code, value: number(price, 2) }, text(`${chg > 0 ? "+" : ""}${chg}%`, { tone: chg > 0 ? "success" : "danger" }))))),
] });"##,
            ),
            (
                "g-weather",
                "天气",
                r##"
widget({ view: () => [
  card({ source: "东京 · 现在", hero: "18°", title: "多云，傍晚有雨" },
    pairs([["体感", "17°"], ["湿度", "64%"], ["风", "东北 3 m/s"]])),
  card({ source: "未来五天" }, grid({ min: 56 }, ...[["周四", "19°"], ["周五", "21°"], ["周六", "16°"], ["周日", "15°"], ["周一", "18°"]].map(([d, t]) => stat({ label: d, value: t })))),
] });"##,
            ),
            (
                "g-habit",
                "习惯",
                r##"
const habits = [["早起", 5, 7], ["读书 30 分钟", 3, 7], ["跑步", 3, 3]];
widget({ view: () => [
  card({ source: "习惯 · 本周", icon: "repeat", title: "已完成 10 次" }, bars([2, 1, 2, 0, 3, 1, 1], ["一", "二", "三", "四", "五", "六", "日"])),
  card({ source: "各项进度" }, rows(...habits.map(([name, done, goal]) => row({ title: name, meta: `${done} / ${goal} 次` }, check({ label: name, value: done >= goal, change: () => {} }))))),
] });"##,
            ),
            (
                "g-timer",
                "番茄钟",
                r##"
let left = 1500, on = false;
widget({ view: () => card({ source: "番茄钟 · 第 2 个", hero: duration(left), title: "专注中" },
  ring({ value: 1500 - left + 420, max: 1500, label: "本轮进度" }),
  steps(["专注", "休息", "专注", "长休息"], 2),
  columns(button(on ? "暂停" : "开始", () => { on = !on; }, { variant: "primary" }), button("重置", () => { left = 1500; }))) });"##,
            ),
            (
                "g-agenda",
                "日程",
                r##"
const ev = [["10:00", "周会", "会议室 A · 30 分钟"], ["13:30", "预算评审会", "线上 · 1 小时"], ["16:00", "面试：设计师", "会议室 B"], ["19:00", "健身", ""]];
widget({ view: () => [
  card({ source: "日程 · 11月19日 周四", icon: "calendar", title: "下一个：13:30 预算" }, rows(...ev.map(([t, n, m], i) => row({ title: n, meta: m, value: t }, ...(i === 1 ? [badge("下一个", "iris")] : []))))),
  card({ source: "明天" }, empty("没有安排")),
] });"##,
            ),
            (
                "g-match",
                "比赛",
                r##"
const m = [["T1", "GEN", "3 : 1", "已结束"], ["BLG", "HLE", "2 : 3", "已结束"], ["T1", "HLE", "20:00", "今晚"]];
widget({ view: () => [
  card({ source: "S 赛 · 半决赛", icon: "trophy", title: "T1 vs GEN" }, text("3 : 1", { size: "hero", align: "center" }), text("T1 胜 · 用时 2 小时 41 分", { tone: "muted", align: "center" })),
  card({ source: "赛程" }, rows(...m.map(([a, b, s2, st]) => row({ title: `${a} vs ${b}`, meta: st, value: s2 })))),
] });"##,
            ),
            (
                "g-money",
                "记账",
                r##"
let amount = "", kind = "餐饮";
widget({ view: (ctx) => [
  card({ source: "本月支出", icon: "credit-card", hero: money(84210), title: "比上月少 12%" }, bars([12, 8, 15, 6, 9, 21, 13], ["1 周", "本周"]),
    progress({ value: 84210, max: 120000, label: "本月预算", tone: "warning" })),
  card({ source: "花在哪里" }, columns(spacer(), draw({ width: 100, height: 100, shapes: [
      { arc: [50, 50, 38, 0, 360], stroke: ctx.dark ? "#3a3a46" : "#e6e4f2", width: 12 },
      { arc: [50, 50, 38, 0, 217], stroke: "accent", width: 12 }, { arc: [50, 50, 38, 217, 303], stroke: "success", width: 12 }, { arc: [50, 50, 38, 303, 360], stroke: "warning", width: 12 },
      { label: [50, 50, "60%"], size: 16, fill: "text" }] }), spacer()),
    pairs([["餐饮", money(32100), "accent"], ["订阅", money(12800), "success"], ["交通", money(8400), "warning"]])),
  card({ source: "记一笔" }, columns(input({ value: amount, placeholder: "金额", kind: "number", change: (v) => { amount = v; } }), select({ value: kind, options: ["餐饮", "交通", "订阅"], change: (v) => { kind = v; } })), button("保存", () => {}, { variant: "primary" })),
] });"##,
            ),
            (
                "g-note",
                "便签",
                r##"
let note = "周五聚餐：中央小酒馆，19:00\n记得带上给小森的伴手礼";
widget({ view: () => card({ source: "便签", icon: "pencil", title: "随手记" },
  input({ kind: "multiline", value: note, placeholder: "写点什么", change: (v) => { note = v; } }),
  spread(text(`${note.length} 字`, { tone: "muted", size: "small" }), button("保存", () => keep({ note }), { variant: "primary" }))) });"##,
            ),
            (
                "g-sleep",
                "睡眠",
                r##"
widget({ view: () => card({ source: "睡眠 · 本周", icon: "chart", hero: "7.2 小时", title: "比上周多睡 40 分钟" },
  line([[6.5, 7, 7.5, 6.8, 7.4, 8.1, 7.3], [6.2, 6.4, 6.9, 6.1, 6.6, 7.2, 6.8]], ["一", "二", "三", "四", "五", "六", "日"]),
  pairs([["本周", "7.2 小时", "accent"], ["上周", "6.6 小时", "success"]])) });"##,
            ),
            (
                "g-news",
                "资讯",
                r##"
const P = [$PICS];
widget({ view: () => stack(
  card({ cover: P[0], source: "旅行 · 头条", title: "濑户内海的小岛，秋天最后一班渡轮" },
    text("十月底停航之前，岛上的民宿还剩最后两个周末。", { tone: "muted", clamp: 2 })),
  card({ source: "更多" }, rows(
    row({ image: P[1], title: "京都红叶预测：比往年晚一周", meta: "天气 · 2 小时前" }),
    row({ image: P[2], title: "北海道初雪，滑雪场提前开放", meta: "户外 · 5 小时前" }),
    row({ image: P[3], title: "冲绳的海还能下水到十一月", meta: "海岛 · 昨天" })))) });"##,
            ),
            (
                "g-trip",
                "旅行",
                r##"
const P = [$PICS];
widget({ view: () => stack(
  card({ source: "下一站", icon: "calendar" },
    columns(image(P[1], { size: "medium", alt: "京都" }),
      stack(text("京都 · 岚山", { tone: "strong" }), text("11 月 22 日出发，三天两晚", { tone: "muted", size: "small" }), badge("已订好", "success")))),
  card({ source: "相册" },
    grid({ min: 64 }, image(P[0], { ratio: "square", caption: "渡轮码头" }), image(P[2], { ratio: "square", caption: "二世谷" }), image(P[3], { ratio: "square", caption: "古宇利岛" }))),
  card({ source: "同行" }, rows(
    row({ image: P[4], round: true, title: "田中", meta: "机票已出" }, badge("确认", "success")),
    row({ image: P[5], round: true, title: "小森", meta: "还没订酒店" }, badge("待定", "warning"))))) });"##,
            ),
        ],
    };
    // Painted here so the scene needs no network: four views and two faces.
    let pics = [
        scene(
            [[86, 148, 214], [249, 205, 160]],
            [255, 240, 200],
            [[58, 110, 140], [34, 70, 96]],
        ),
        scene(
            [[250, 176, 120], [252, 226, 180]],
            [255, 246, 220],
            [[190, 74, 50], [120, 44, 40]],
        ),
        scene(
            [[150, 180, 220], [232, 240, 250]],
            [255, 255, 255],
            [[236, 242, 250], [180, 200, 226]],
        ),
        scene(
            [[64, 170, 220], [190, 236, 240]],
            [255, 250, 210],
            [[40, 150, 170], [240, 222, 180]],
        ),
        face([208, 222, 250], [244, 206, 178], [70, 96, 170]),
        face([252, 226, 208], [236, 190, 160], [200, 90, 80]),
    ]
    .map(|address| format!("\"{address}\""))
    .join(", ");
    let at = at.min(all.len() / 2 - 1);
    let pair = &all[at * 2..at * 2 + 2];
    s.islands = pair.iter().map(|(id, name, _)| json!({"id": id, "name": name, "version": "v1", "bot_id": "fixture-main"})).collect();
    for (id, _, code) in pair {
        view::widget::fixture_load(s, id, &code.replace("$PICS", &pics), json!({}));
    }
}

fn address(picture: image::RgbImage) -> String {
    use base64::Engine;
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 88)
        .encode_image(&picture)
        .expect("a painted picture encodes");
    format!(
        "data:image/jpeg;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

/// A view for the picture examples: a sky from top to horizon, a sun, a far and a near ridge.
fn scene(sky: [[u8; 3]; 2], sun: [u8; 3], ridges: [[u8; 3]; 2]) -> String {
    let (w, h) = (640.0, 360.0);
    address(image::RgbImage::from_fn(w as u32, h as u32, |x, y| {
        let (x, y) = (x as f32 / w, y as f32 / h);
        let ridge = |base: f32, wave: f32, shift: f32| base + 0.07 * (x * wave + shift).sin();
        image::Rgb(if y > ridge(0.8, 9.0, 1.0) {
            ridges[1]
        } else if y > ridge(0.64, 5.0, 0.0) {
            ridges[0]
        } else if ((x - 0.7) * w / h).hypot(y - 0.3) < 0.12 {
            sun
        } else {
            let t = (y / 0.7).min(1.0);
            [0, 1, 2].map(|c| (sky[0][c] as f32 * (1.0 - t) + sky[1][c] as f32 * t) as u8)
        })
    }))
}

/// A face for the picture examples: a head and shoulders on a plain ground.
fn face(ground: [u8; 3], skin: [u8; 3], shirt: [u8; 3]) -> String {
    let side = 240.0;
    address(image::RgbImage::from_fn(
        side as u32,
        side as u32,
        |x, y| {
            let (x, y) = (x as f32 / side - 0.5, y as f32 / side);
            image::Rgb(if x.hypot(y - 0.4) < 0.19 {
                skin
            } else if (x / 0.36).hypot((y - 1.02) / 0.42) < 1.0 {
                shirt
            } else {
                ground
            })
        },
    ))
}

/// What a widget asks before it runs: approval, a missing secret, a request to confirm, and
/// a render error, each in its own pane.
pub fn widget_checks(s: &mut State) {
    chat(s);
    let ask1 = loc(
        s,
        "读取你的 GitHub",
        "Read your GitHub",
        "GitHub を読み取る",
    );
    let ask2 = loc(
        s,
        "访问 api.example.com",
        "Access api.example.com",
        "api.example.com にアクセス",
    );
    s.islands = vec![
        json!({"id":"fixture-approve","name":loc(s, "天气", "Weather", "天気"),"version":"v1",
            "approval":{"needed":true,"granted":false,"asks":[ask1, ask2]}}),
        json!({"id":"fixture-secret","name":loc(s, "积分", "Rewards", "ポイント"),"version":"v1","secrets":{"rewards":false}}),
        json!({"id":"fixture-broken","name":loc(s, "汇率", "Exchange Rates", "為替レート"),"version":"v1"}),
    ];
    let waiting_text = loc(s, "等你允许", "Waiting for approval", "許可を待っています");
    let checkin_label = loc(s, "签到", "Check in", "チェックイン");
    view::widget::fixture_load(
        s,
        "fixture-approve",
        &format!(
            "widget({{ sources: {{ w: {{ connector: \"github\", get: \"/user\" }} }}, view: () => text(\"{waiting_text}\") }})"
        ),
        json!({}),
    );
    view::widget::fixture_load(
        s,
        "fixture-secret",
        &format!(
            "widget({{ needs: [\"secret:rewards\"], sources: {{ k: {{ get: \"https://api.example.com\", headers: {{ token: \"{{secret:rewards}}\" }} }} }}, view: () => button(\"{checkin_label}\", () => request({{ connector: \"github\", method: \"POST\", path: \"/repos/o/r/issues\", body: {{ title: \"x\" }} }})) }})"
        ),
        json!({}),
    );
    s.island_dock.layout.columns = vec![
        vec!["fixture-approve".into(), "fixture-secret".into()],
        vec!["fixture-broken".into()],
    ];
    // Opened by its bookmark, the third pane would push the first out of the dock.
    view::widget::fixture_load(
        s,
        "fixture-broken",
        "widget({ view: () => text(rates.usd) })",
        json!({}),
    );
    view::widget::fixture_press_first(s, "fixture-secret");
}

/// A real execution event and a safe tool permission notice, without a live server.
pub fn tool_permission_notice(s: &mut State) {
    chat(s);
    s.boot["team"] = json!({"user":"owner","admin":true});
    s.bots[0]["team"] = json!({"role":"admin"});
    let event = |id, kind, data| {
        json!({"id":id,"task_id":"fixture-permission","kind":"task_event",
            "event":{"kind":kind,"data":data}})
    };
    let (mut rows, models) = crate::presentation::dialogue_with_models(&[
        json!({"id":1,"task_id":"fixture-permission","kind":"user_message",
        "origin":"user","content":loc(
            s,
            "你能读到官网的仓库吗？",
            "Can you read the website repository?",
            "公式サイトのリポジトリは読めますか？",
        )}),
        event(2, "running", json!({"provider":"claude"})),
        event(
            3,
            "execution",
            json!({
                "node":{"kind":"sandbox"},"access":"workspace","workspace_read_only":true,
                "network":"proxy","sudo":false
            }),
        ),
        event(
            4,
            "output",
            json!({"type":"assistant","message":{"id":"reply","content":[
                {"type":"text","text":loc(
                    s,
                    "我会用已授权的 GitHub 连接器检查官网仓库。",
                    "I'll inspect the website repository using the authorized GitHub connector.",
                    "認可済みの GitHub コネクタで公式サイトのリポジトリを確認します。",
                )}
            ]}}),
        ),
        event(
            9,
            "runner_notice",
            json!({
                "reason":"execution_permission","tool":"Bash",
                "message":loc(
                    s,
                    "当前文件权限不允许这一步，所以没有做。",
                    "The current file access doesn't allow this step, so it wasn't done.",
                    "現在のファイルの権限ではこの操作ができないため、実行しませんでした。",
                )
            }),
        ),
        event(10, "completed", json!({})),
    ]);
    for row in &mut rows {
        row["entry"] = row["id"].clone();
    }
    s.messages = crate::presentation::reply_bubbles(rows, &[], &models);
}

/// A room at work: each member's playful line follows its hat, an emoji face gets the
/// default lines, and a GitHub call gets GitHub's.
pub fn working_room(s: &mut State) {
    chat(s);
    let member = |id: &str, name: &str, shape: &str, emoji: &str| json!({"id":id,"name":name,"avatar_shape":shape,"avatar_emoji":emoji,"provider":"claude","project":"/w"});
    s.bots = vec![
        json!({"id":"fixture-main","name":"Genmubot","avatar_emoji":"🤖","main":true,"pinned":true,"provider":"codex","project":"/m"}),
        member(
            "fixture-wizard",
            loc(s, "魔法师", "Wizard", "魔法使い"),
            "shape_02",
            "🤖",
        ),
        member(
            "fixture-frog",
            loc(s, "青蛙", "Frog", "カエル"),
            "shape_22",
            "🤖",
        ),
        member(
            "fixture-cat",
            loc(s, "编辑", "Editor", "編集"),
            "shape_13",
            "🤖",
        ),
        member(
            "fixture-fox",
            loc(s, "狐狸", "Fox", "キツネ"),
            "shape_05",
            "🦊",
        ),
        member(
            "fixture-coder",
            loc(s, "代码伙伴", "Code Buddy", "コード相棒"),
            "shape_08",
            "🤖",
        ),
        json!({"id":"fixture-room","name":loc(s, "发布小组", "Release Team", "リリース班"),"provider":"room","members":["fixture-wizard","fixture-frog","fixture-cat","fixture-fox","fixture-coder"]}),
    ];
    s.selected = Some("fixture-room".into());
    s.threads = vec![];
    s.messages = vec![
        json!({"id":"1","entry":1,"role":"user","text":loc(
            s,
            "周五发版，各自还差什么？",
            "For Friday's release, what's still left on everyone's side?",
            "金曜のリリースに向けて、あと何が残っていますか？",
        ),"task_id":"fixture-task","created_at":"2026-11-06T12:00:00Z"}),
        json!({"id":"plan:fixture-task","role":"plan","task_id":"fixture-task","created_at":"2026-11-06T12:00:00Z","steps":[
            [loc(s, "读发版清单", "Read release checklist", "リリースチェックリストを確認"),"completed",12,["read"]],
            [loc(s, "对一遍各自的分支", "Check each branch", "各ブランチを確認"),"completed",95,["github","command","search"]],
            [loc(s, "汇总还差的事", "Summarize remaining items", "残タスクを整理"),"completed",8,["edit"]],
        ]}),
        json!({"id":"2","entry":2,"role":"assistant","text":loc(
            s,
            "清单对过了：还差桌面端全量检查和更新速报。",
            "Checked the list: full desktop verification and release notes are still left.",
            "リストを確認しました。残りはデスクトップ版の全件チェックとリリースノートです。",
        ),"task_id":"fixture-task","created_at":"2026-11-06T12:02:00Z"}),
    ];
    let step =
        |task: &str, bot: &str, step: &str| (task.to_owned(), bot.to_owned(), step.to_owned());
    s.thinking = vec![
        step("task-wizard", "fixture-wizard", "command:1"),
        step("task-frog", "fixture-frog", "read:1"),
        step("task-cat", "fixture-cat", "edit:2"),
        step("task-fox", "fixture-fox", "search:1"),
        step("task-coder", "fixture-coder", "github:1"),
    ];
    let p1 = loc(
        s,
        "核对发版清单里还没合并的改动",
        "Review unmerged changes on the release checklist",
        "リリースリストの未マージ変更を確認",
    );
    let p2 = loc(
        s,
        "跑一遍桌面端的全量检查",
        "Run full desktop verification suite",
        "デスクトップ版の全件チェックを実行",
    );
    let p3 = loc(
        s,
        "写更新速报的三种语言",
        "Draft release notes in all three languages",
        "リリースノートを 3 言語で作成",
    );
    let p4 = loc(
        s,
        "通知大家试装",
        "Ask everyone to test the build",
        "全員にテスト版の確認を依頼",
    );
    s.plans.insert(
        "task-wizard".into(),
        vec![
            plan_step(p1, "completed", 74, &["github", "read"]),
            plan_step(p2, "in_progress", 0, &["command", "read"]),
            plan_step(p3, "pending", 0, &[]),
            plan_step(p4, "pending", 0, &[]),
        ],
    );
}

fn space_report_path(s: &State) -> &'static str {
    loc(s, "mine/周报.md", "mine/weekly-report.md", "mine/週報.md")
}

fn space_report_name(s: &State) -> &'static str {
    loc(s, "周报.md", "weekly-report.md", "週報.md")
}

fn space_table_path(s: &State) -> &'static str {
    loc(
        s,
        "mine/进货.table",
        "mine/inventory.table",
        "mine/仕入れ.table",
    )
}

fn space_table_name(s: &State) -> &'static str {
    loc(s, "进货.table", "inventory.table", "仕入れ.table")
}

/// A page in the space with two other people typing in it; `memory` is a Bot's memory that
/// grew past its limit.
pub fn space_page(s: &mut State, memory: bool) {
    chat(s);
    let (text, peers): (&str, [view::space::page::ScenePeer; 2]) = match loc(s, "zh", "en", "ja") {
        "en" => (
            "# Week 47 report\n\n## Done\n\n- Sign-in page redesign shipped\n- Mail widget: folders and read state\n\n## Next\n\n- Space: several people typing at once\n- Tables: filters and sorting\n",
            [
                ("scene-mika", "Mika", &["- Mail widget", ": folders"]),
                ("scene-ken", "Ken", &["several people"]),
            ],
        ),
        "ja" => (
            "# 第 47 週 週報\n\n## 完了\n\n- ログイン画面のリニューアルを公開\n- メールウィジェット：フォルダと既読\n\n## 次週\n\n- 資料スペース：複数人の同時編集\n- 表：絞り込みと並べ替え\n",
            [
                (
                    "scene-mika",
                    "美香",
                    &["- メールウィジェット", "：フォルダ"],
                ),
                ("scene-ken", "健", &["複数人の"]),
            ],
        ),
        _ => (
            "# 第 47 周周报\n\n## 已完成\n\n- 登录页改版上线\n- 邮箱挂件：文件夹和已读\n\n## 下周\n\n- 资料空间：多人同时编辑\n- 多维表格：筛选和排序\n",
            [
                ("scene-mika", "小森", &["- 邮箱挂件", "：文件夹"]),
                ("scene-ken", "阿健", &["多人"]),
            ],
        ),
    };
    let path = if memory {
        "bots/fixture-main/memory"
    } else {
        space_report_path(s)
    };
    view::space::page::scene(s, path, text, &peers);
    if memory {
        let link = &s.documents[path];
        link.shared.lock().unwrap().error = Some(
            loc(
                s,
                "太长了，最多 64 KB",
                "Too long — maximum 64 KB",
                "長すぎます（最大 64 KB）",
            )
            .into(),
        );
    }
}

pub fn space_page_ai(s: &mut State, ask: bool) {
    space_page(s, false);
    let path = space_report_path(s);
    let text = first_doc_text(s, path);
    let line = text
        .lines()
        .find(|line| line.starts_with("- "))
        .unwrap_or_default()
        .to_owned();
    if ask {
        let more = loc(
            s,
            "，转化率提高 12%",
            ", conversion up 12%",
            "、コンバージョン率 12% 向上",
        );
        let said = format!("{line}{more}");
        view::space::page::scene_ask(s, path, &line, &said);
    } else {
        let earlier = text.replacen(&format!("{line}\n"), "", 1);
        let assistant = loc(s, "小助手", "Assistant", "アシスタント");
        view::space::page::scene_changed(s, path, &[assistant, "iPhone"], &earlier);
    }
}

pub fn space_page_notes(s: &mut State) {
    space_page(s, false);
    let mine = space_report_path(s);
    let text = first_doc_text(s, mine);
    s.documents.remove(mine);
    s.pages.remove(mine);
    let path = loc(
        s,
        "company/销售部/周报.md",
        "company/Sales/weekly-report.md",
        "company/営業部/週報.md",
    );
    view::space::page::scene(s, path, &text, &[]);
    let line = text
        .lines()
        .find(|line| line.starts_with("- "))
        .unwrap_or_default()
        .to_owned();
    let (people, first, second, done, typed): (&[&str], &str, &str, &str, &str) =
        match loc(s, "zh", "en", "ja") {
            "en" => (
                &["Mika", "Ken"],
                "Which page went out, and when?",
                "@Mika Thursday, with the new sign-in flow.",
                "Typo fixed.",
                "@",
            ),
            "ja" => (
                &["美香", "健"],
                "公開した日付も書いておきましょう。",
                "@美香 木曜です、新しいログイン手順と一緒に。",
                "誤字を直しました。",
                "@",
            ),
            _ => (
                &["小森", "阿健"],
                "上线日期也写上吧。",
                "@小森 周四，和新的登录流程一起上的。",
                "错字改好了。",
                "@",
            ),
        };
    let comments = vec![
        json!({"id": "n1", "at": 1789003600, "who": people[0], "text": first, "quote": line, "done": false, "mine": false}),
        json!({"id": "n2", "at": 1789004200, "who": people[1], "text": second, "quote": "", "done": false, "mine": false}),
        json!({"id": "n3", "at": 1788990000, "who": people[0], "text": done, "quote": "", "done": true, "mine": false}),
    ];
    view::space::page::notes::scene(s, path, comments, people, &line, typed);
}

/// The scenes' window: the `space-table` scenes show their table alone, as the space pane will
/// hold it; every other scene gets the workbench. Phones take no scenes.
#[cfg_attr(any(target_os = "ios", target_os = "android"), allow(dead_code))]
pub fn window(s: &State, cx: &mut rune::Cx<State>) -> rune::El {
    use view::selection_bar;
    crate::theme::observe(s, cx);
    if let Some(aside) = &s.aside {
        let k = crate::theme::with_system(s, cx.system_dark());
        // Not asked yet: the bar itself, in a window the size of its own.
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if aside.task_id.is_none() {
            return crate::desktop::anywhere::scene(s, &k).fill(k.c.page);
        }
        let answer = selection_bar::answer(s).unwrap_or_default();
        let w = selection_bar::Window {
            bot: &aside.bot,
            words: &aside.words,
            quick_ask: aside.words.is_empty(),
            answer: &answer,
            sent: true,
            asking: false,
            edit: &s.composer,
            size: [392.0, 312.0],
            notice: None,
        };
        return rune::col()
            .w_full()
            .h_full()
            .fill(k.c.page)
            .padding(16.0)
            .child(selection_bar::window(
                s,
                &k,
                w,
                |s: &mut State| &mut s.composer,
                |_, _| {},
            ));
    }
    let Some(path) = s.grid.alone.clone() else {
        return view::view(s, cx);
    };
    let k = crate::theme::with_system(s, cx.system_dark());
    rune::col()
        .key("window")
        .w_full()
        .h_full()
        .fill(k.c.page)
        .padding(16.0)
        .child(view::space::grid::view(s, &k, &path, 28.0).0)
}

#[allow(clippy::type_complexity)] // a fixture's rows, written out once
pub fn space_table(s: &mut State) {
    use base64::Engine;
    // The scene language, theme and size the other scenes take.
    chat(s);
    use genmubot_client_core::collab;
    let path = space_table_path(s);
    let table_name = space_table_name(s);
    let supplier_name = loc(s, "供应商.table", "suppliers.table", "仕入先.table");
    let supplier_path = loc(
        s,
        "mine/供应商.table",
        "mine/suppliers.table",
        "mine/仕入先.table",
    );
    let quote_file = loc(s, "报价单.pdf", "quote.pdf", "見積書.pdf");
    let quote_path = loc(s, "mine/报价单.pdf", "mine/quote.pdf", "mine/見積書.pdf");
    let photo_file = loc(s, "门店照片.jpg", "store-photo.jpg", "店舗写真.jpg");
    let photo_path = loc(
        s,
        "mine/门店照片.jpg",
        "mine/store-photo.jpg",
        "mine/店舗写真.jpg",
    );
    let todo = loc(s, "待办", "To do", "未着手");
    let doing = loc(s, "进行中", "In progress", "進行中");
    let done = loc(s, "完成", "Done", "完了");
    let fruit = loc(s, "水果", "Fruit", "果物");
    let imported = loc(s, "进口", "Imported", "輸入");
    let chilled = loc(s, "冷藏", "Chilled", "冷蔵");
    let mut rows = Vec::new();
    let items: [(&str, u32, &str, Vec<&str>, &str, bool); 8] = [
        (
            loc(s, "苹果", "Apples", "りんご"),
            12,
            done,
            vec![fruit],
            "2026-11-18",
            true,
        ),
        (
            loc(s, "香蕉", "Bananas", "バナナ"),
            30,
            doing,
            vec![fruit, imported],
            "2026-11-20",
            false,
        ),
        (
            loc(s, "牛奶", "Milk", "牛乳"),
            24,
            todo,
            vec![chilled],
            "2026-11-22",
            false,
        ),
        (
            loc(s, "咖啡豆", "Coffee beans", "コーヒー豆"),
            5,
            done,
            vec![imported],
            "2026-11-15",
            true,
        ),
        (
            loc(s, "鸡蛋", "Eggs", "卵"),
            60,
            doing,
            vec![chilled],
            "2026-11-21",
            false,
        ),
        (
            loc(s, "橙子", "Oranges", "オレンジ"),
            18,
            todo,
            vec![fruit, imported],
            "2026-11-25",
            false,
        ),
        (
            loc(s, "酸奶", "Yogurt", "ヨーグルト"),
            16,
            todo,
            vec![chilled],
            "2026-11-23",
            false,
        ),
        (
            loc(s, "面包", "Bread", "パン"),
            10,
            done,
            vec![],
            "2026-11-19",
            true,
        ),
    ];
    let p_a = loc(s, "小林", "Ken", "小林");
    let p_b = loc(s, "王芳", "Alex", "佐藤");
    let people = [p_a, "Maria", p_a, "", p_b, "Maria", "", p_b];
    for (i, (name, count, state, tags, date, paid)) in items.into_iter().enumerate() {
        let mut cells = json!({"id": format!("r{}", i + 1), "f1": name, "f2": count,
            "f3": state, "f4": tags, "f5": date, "f9": [format!("s{}", i % 3 + 1)]});
        if paid {
            cells["f6"] = json!(true);
        }
        if !people[i].is_empty() {
            cells["f7"] = json!([people[i]]);
        }
        if i % 3 == 0 {
            cells["f8"] = json!([quote_file]);
        }
        rows.push(cells);
    }
    let text = json!({
        "fields": [
            {"id": "f1", "name": loc(s, "名称", "Item", "品目"), "type": "text"},
            {"id": "f2", "name": loc(s, "数量", "Quantity", "数量"), "type": "number"},
            {"id": "f3", "name": loc(s, "状态", "Status", "状態"), "type": "select", "options": [todo, doing, done]},
            {"id": "f4", "name": loc(s, "标签", "Tags", "タグ"), "type": "multi", "options": [fruit, imported, chilled]},
            {"id": "f5", "name": loc(s, "到货", "Arrival", "入荷日"), "type": "date"},
            {"id": "f6", "name": loc(s, "已付", "Paid", "支払済"), "type": "check"},
            {"id": "f7", "name": loc(s, "负责人", "Owner", "担当"), "type": "person"},
            {"id": "f8", "name": loc(s, "附件", "Files", "添付"), "type": "file"},
            {"id": "f9", "name": loc(s, "供应商", "Supplier", "仕入先"), "type": "link", "options": [supplier_name]},
        ],
        "rows": rows,
    });
    let add_table = |s: &mut State, p: &str, data: Value, peers: Value| {
        let doc = collab::load(collab::Kind::Table, &data.to_string()).expect("a table");
        let state = base64::engine::general_purpose::STANDARD.encode(collab::state(&doc));
        let reply = json!({"generation":"scene","kind":"table","writable":true,"seq":0,"state":state,"peers":peers});
        let link =
            view::space::Link::detached(p, collab::live::Replica::join(&reply).expect("a replica"));
        s.documents.insert(p.into(), std::sync::Arc::new(link));
    };
    add_table(
        s,
        path,
        text,
        json!([
            {"client": "c-kobayashi", "name": p_a, "cursor": {"row": "r2", "field": "f2"}},
            {"client": "c-maria", "name": "Maria", "cursor": {"row": "r5", "field": "f4"}},
        ]),
    );
    add_table(
        s,
        supplier_path,
        json!({
            "fields": [{"id": "f1", "name": loc(s, "名称", "Name", "名称"), "type": "text"}],
            "rows": [
                {"id": "s1", "f1": loc(s, "青果农场", "Green Valley Farms", "青果ファーム")},
                {"id": "s2", "f1": loc(s, "北海乳业", "North Bay Dairy", "北海乳業")},
                {"id": "s3", "f1": loc(s, "南山贸易", "South Hill Trading", "南山トレーディング")},
            ],
        }),
        json!([]),
    );
    view::space::scenes::folder(
        s,
        "mine",
        json!([
            {"path": path, "name": table_name, "kind": "table"},
            {"path": supplier_path, "name": supplier_name, "kind": "table"},
            {"path": quote_path, "name": quote_file, "kind": "pdf"},
            {"path": photo_path, "name": photo_file, "kind": "image"},
        ]),
    );
    s.grid.at = Some(("r3".into(), "f3".into()));
    s.grid.alone = Some(path.into());
}

pub fn space_table_view(s: &mut State) {
    space_table(s);
    table_view(s, |v| {
        v.sort = Some(genmubot_client_core::collab::table::Sort {
            field: "f2".into(),
            desc: true,
        });
        v.filters = vec![genmubot_client_core::collab::table::Filter {
            field: "f6".into(),
            value: "false".into(),
        }];
        v.group = Some("f3".into());
    });
    s.grid.at = None;
}

pub fn space_table_board(s: &mut State) {
    space_table(s);
    table_view(s, |v| {
        v.group = Some("f3".into());
        v.board = true;
    });
    s.grid.at = None;
}

pub fn space_table_link(s: &mut State) {
    space_table(s);
    s.grid.at = Some(("r3".into(), "f9".into()));
    s.grid.menu = Some(view::space::grid::Open::Pick {
        row: "r3".into(),
        field: "f9".into(),
    });
}

pub fn space_table_person(s: &mut State) {
    space_table(s);
    s.grid.at = Some(("r3".into(), "f7".into()));
    s.grid.menu = Some(view::space::grid::Open::Pick {
        row: "r3".into(),
        field: "f7".into(),
    });
}

fn table_view(s: &mut State, f: impl FnOnce(&mut genmubot_client_core::collab::table::View)) {
    use genmubot_client_core::collab::table;
    let link = &s.documents[space_table_path(s)];
    let mut shared = link.shared.lock().unwrap();
    let replica = shared.replica.as_mut().expect("a replica");
    let mut view = table::read(&replica.doc).view;
    f(&mut view);
    replica.edit(&[table::Edit::View(view)]);
}

pub fn space_card_table(s: &mut State, board: bool) {
    space_table(s);
    if board {
        table_view(s, |v| {
            v.group = Some("f3".into());
            v.board = true;
        });
    }
    s.grid.alone = None;
    s.grid.at = None;
    let path = space_table_path(s);
    let name = space_table_name(s);
    view::space::scenes::fixture_card(s, json!({"path": path, "name": name, "kind": "table"}));
}

pub fn space_card_empty(s: &mut State) {
    chat(s);
    let path = loc(s, "mine/未命名.md", "mine/untitled.md", "mine/無題.md");
    let name = loc(s, "未命名.md", "untitled.md", "無題.md");
    view::space::page::scene(s, path, "", &[]);
    view::space::scenes::fixture_card(s, json!({"path": path, "name": name, "kind": "page"}));
}

/// A settings file being typed into.
pub fn space_card_text(s: &mut State) {
    chat(s);
    let path = "mine/config.json";
    let words = "{\n  \"name\": \"genmubot\",\n  \"port\": 8787,\n  \"languages\": [\n    \"zh\",\n    \"en\",\n    \"ja\"\n  ],\n  \"log\": {\n    \"level\": \"info\",\n    \"keep_days\": 30\n  }\n}\n";
    view::space::page::scene(s, path, words, &[]);
    view::space::scenes::fixture_card(
        s,
        json!({"path": path, "name": "config.json", "kind": "text"}),
    );
}

/// A picture open in the card: it runs the card's width (the reading layout's bleed).
pub fn space_card_image(s: &mut State) {
    chat(s);
    let path = loc(
        s,
        "mine/门店照片.png",
        "mine/store-photo.png",
        "mine/店舗写真.png",
    );
    let name = loc(s, "门店照片.png", "store-photo.png", "店舗写真.png");
    view::space::scenes::fixture_card(s, json!({"path": path, "name": name, "kind": "image"}));
    let cache = s
        .images
        .get_or_insert_with(|| rune::ImageCache::new(std::sync::Arc::new(|| {})));
    let image = cache.load(include_bytes!("../assets/dmg-background@2x.png").to_vec());
    let _ = image.wait();
    s.space.image = Some((path.into(), Ok(image)));
}

pub fn space_card_preview(s: &mut State) {
    space_page(s, false);
    let path = space_report_path(s);
    let name = space_report_name(s);
    let needle = loc(s, "多维表格", "Tables", "表");
    view::space::page::scene_typing(s, path, needle);
    view::space::scenes::fixture_card(s, json!({"path": path, "name": name, "kind": "page"}));
}

pub fn space_table_menu(s: &mut State) {
    space_table(s);
    s.grid.menu = Some(view::space::grid::Open::Pick {
        row: "r3".into(),
        field: "f3".into(),
    });
}

pub fn personal_vault(s: &mut State) {
    use crate::view::vault;
    settings(s);
    s.panel = Some(vault::PERSONAL_PAGE.into());
    ed(s, "settings-mobile-reading", "on");
    s.put(vault::PERSONAL_PATH, json!({"items": vault_items_for(s), "bots": [
            {"id":"fixture-main","name":"Genmubot","items":[
                {"id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","kind":"key","title":"MAIN_WORKSPACE_KEY","subtitle":""}
            ]},
            {"id":"fixture-work","name":loc(s, "工作伙伴", "Work Buddy", "仕事パートナー"),"items":[
                {"id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","kind":"key","title":"WORK_PARTNER_KEY","subtitle":""}
            ]},
        ]}),
    );
}

#[cfg(test)]
#[allow(clippy::type_complexity)] // tables of scenes, written out once
mod localization_tests {
    use super::*;
    use crate::model::ModelChangeStatus;
    use crate::view::bot_details::Tab;
    use rune::{Env, Runtime};

    struct LanguageGuard;
    impl Drop for LanguageGuard {
        fn drop(&mut self) {
            genmubot_client_core::i18n::set_language("zh");
        }
    }

    #[test]
    #[ignore = "changes the process language; run localization_tests serially"]
    fn narrow_labels_leave_room_for_the_value_and_keep_their_words() {
        let _guard = LanguageGuard;
        let providers = |s: &mut State| {
            settings(s);
            s.panel = Some("providers".into());
            ed(s, "settings-mobile-reading", "on");
        };
        let approvals = |s: &mut State| {
            chat_side(s, Tab::Access);
            s.bots[0]["approval_by_operation"] = json!({"connectors":"ask"});
            s.ui_size = 130.;
            s.font_size = 18.;
        };
        for (lang, root, setup) in [
            ("de", "usage-storage-chats", usage_storage as fn(&mut State)),
            ("fr", "team-approval-connectors-trigger/value", approvals),
            ("pl", "team-approval-connectors-trigger/value", approvals),
            ("ru", "team-approval-connectors-trigger/value", approvals),
            ("fr", "approval-payload", bot_list),
            ("fr", "onboarding-host-nas", setup_servers),
            ("ru", "onboarding-host-home", setup_servers_offline),
            ("it", "provider-toggle-claude", providers),
            ("ru", "provider-toggle-opencode", providers),
            ("ru", "main-bot-starter-", connect_service),
        ] {
            genmubot_client_core::i18n::set_language(lang);
            let mut s = State {
                language: lang.into(),
                ..State::default()
            };
            setup(&mut s);
            let mut rt = Runtime::new(s, window, (320.0, 800.0), Env::new(false, 1.0));
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let mut labels = 0;
            for el in rt.elements() {
                if el.path.contains(root)
                    && let Some([width, _]) = el.text_size
                {
                    assert!(
                        !el.text_cut && (el.wrap || width <= el.rect[2] + 1.0),
                        "{lang} {root} {:?}",
                        el.text
                    );
                    labels += 1;
                }
            }
            assert!(labels > 0, "{lang} {root}");
        }
    }

    #[test]
    #[ignore = "changes the process language; run localization_tests serially"]
    fn desktop_navigation_fits_translated_labels() {
        let _guard = LanguageGuard;
        type Navigation = (&'static str, f32, fn(&mut State));
        let cases: [Navigation; 4] = [
            ("bot-details-nav", 196.0, |s| chat_side(s, Tab::Access)),
            ("settings-navigation", 176.0, |s| {
                settings(s);
                s.panel = Some("settings".into());
            }),
            ("market-nav", 176.0, connections),
            ("market-nav", 176.0, connections_team),
        ];
        for &(lang, _) in &genmubot_client_core::i18n::LANGUAGES {
            for (root, minimum, setup) in cases {
                let mut state = State {
                    language: lang.into(),
                    ..State::default()
                };
                setup(&mut state);
                state.language = lang.into();
                genmubot_client_core::i18n::set_language(lang);
                let mut rt = Runtime::new(state, window, (1180.0, 800.0), Env::new(false, 1.0));
                rt.frame(0.0);
                rt.settle_all();
                rt.frame(0.0);
                let [_, _, width, _] = rt.presented(root).expect(root).0;
                assert!(width <= 220.0);
                if lang == "zh" {
                    assert_eq!(width, minimum);
                }
                let elements = rt.elements();
                for el in elements.iter().filter(|e| e.text_cut) {
                    let mut parents = std::iter::successors(el.parent, |&i| elements[i].parent);
                    assert!(
                        !parents.any(|i| elements[i].key.as_deref() == Some(root)),
                        "{lang} {root} {:?}",
                        el.text,
                    );
                }
            }
        }
    }

    #[test]
    #[ignore = "changes the process language; run localization_tests serially"]
    fn mailbox_actions_fit_the_dialog_at_maximum_text_size() {
        use crate::mail_operations::Confirmation;
        let _guard = LanguageGuard;
        for &(lang, _) in &genmubot_client_core::i18n::LANGUAGES {
            genmubot_client_core::i18n::set_language(lang);
            let mut s = State {
                language: lang.into(),
                ..Default::default()
            };
            mail_inbox(&mut s);
            s.ui_size = 80.;
            s.font_size = 18.;
            s.mail.confirmation = Some(Confirmation::DiscardDraft("fixture-mail".into()));
            let mut rt = Runtime::new(s, window, (320., 720.), Env::new(false, 1.));
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            let [left, top, width, height] = rt.presented("mail-confirmation").expect(lang).0;
            for key in ["mail-confirm-cancel", "mail-confirm-accept"] {
                let [x, y, w, h] = rt.presented(key).expect(key).0;
                assert!(
                    x >= left
                        && y >= top
                        && x + w <= left + width + 1.
                        && y + h <= top + height + 1.,
                    "{lang} {key} [{x}, {y}, {w}, {h}] in [{left}, {top}, {width}, {height}]"
                );
            }
        }
    }

    #[test]
    #[ignore = "changes the process language; run localization_tests serially"]
    fn the_new_mark_fits_its_bookmark_in_every_language_at_the_largest_text_scale() {
        let _guard = LanguageGuard;
        for &(lang, _) in &genmubot_client_core::i18n::LANGUAGES {
            genmubot_client_core::i18n::set_language(lang);
            for size in [(320.0, 680.0), (761.0, 600.0)] {
                let mut s = State {
                    language: lang.into(),
                    ..Default::default()
                };
                phone_widgets(&mut s);
                s.ui_size = 80.0;
                s.font_size = 18.0;
                s.islands
                    .insert(0, json!({"id":"tides","name":"Tides","version":"v1"}));
                s.island_dock.fresh.insert("tides".into());
                let mut rt = Runtime::new(s, window, size, Env::new(false, 1.0));
                rt.frame(0.0);
                rt.settle_all();
                rt.frame(0.0);
                let [x, _, w, _] = rt.presented("island-bookmark-tides").unwrap().0;
                let start = if size.0 > 760.0 { x + w / 2.0 } else { x };
                let [left, _, width, _] = rt.presented("island-badge-tides").unwrap().0;
                assert!(left >= start && left + width <= x + w, "{lang} {size:?}");
                for part in rt.elements() {
                    let mark = part.path.contains("/island-badge-tides");
                    assert!(!(mark && part.text_cut), "{lang} {size:?}");
                }
            }
        }
    }

    #[test]
    #[ignore = "changes the process language; run localization_tests serially"]
    fn bookmark_titles_fit_in_every_language_at_the_largest_text_scale() {
        let _guard = LanguageGuard;
        for &(lang, _) in &genmubot_client_core::i18n::LANGUAGES {
            for mobile in [true, false] {
                let mut s = State {
                    language: lang.into(),
                    ..Default::default()
                };
                if mobile {
                    phone_widgets(&mut s);
                } else {
                    chat(&mut s);
                }
                s.ui_size = 80.0;
                s.font_size = 18.0;
                s.islands
                    .push(json!({"id":"agenda", "kind":"team-calendar", "name":"Google 日历"}));
                s.owner_bar = ["usage", "screen", "cat", "market", "settings"]
                    .map(str::to_owned)
                    .to_vec();
                let size = if mobile {
                    (320.0, 680.0)
                } else {
                    (761.0, 600.0)
                };
                let mut rt = Runtime::new(s, window, size, Env::new(false, 1.0));
                rt.frame(0.0);
                rt.settle_all();
                rt.frame(0.0);
                let buttons = rt.elements();
                let mut checked = 0;
                for el in buttons
                    .iter()
                    .filter(|e| e.role == "button" && e.path.contains("/island-shelf/"))
                {
                    let Some(key) = el.key.as_deref() else {
                        continue;
                    };
                    if mobile {
                        if !key.starts_with("island-bookmark-") {
                            continue;
                        }
                        // A crowded phone strip keeps both built-ins as labelled icons.
                        use genmubot_client_core::i18n::t;
                        let label = match key {
                            "island-bookmark-collaboration" => Some(t("协作列表", &[])),
                            "island-bookmark-space" => Some(t("资料空间", &[])),
                            _ => None,
                        };
                        if let Some(label) = label {
                            assert_eq!(el.label.as_deref(), Some(label.as_str()), "{lang} {key}");
                            checked += 1;
                            continue;
                        }
                    } else {
                        let (x, y) = rt.find(key).unwrap();
                        rt.pointer_move(x, y);
                        rt.frame(0.0);
                        rt.frame(0.15);
                        rt.frame(0.0);
                        rt.settle_all();
                        rt.frame(0.0);
                    }
                    let path = if mobile {
                        format!("{key}/")
                    } else {
                        format!("{key}/face/caption/")
                    };
                    let title = rt
                        .elements()
                        .into_iter()
                        .find(|e| e.path.contains(&path) && e.text.is_some() && !e.exiting)
                        .unwrap_or_else(|| panic!("{lang} {key}"));
                    assert!(!title.text_cut, "{lang} {key}: {:?}", title.text);
                    checked += 1;
                }
                assert!(checked >= if mobile { 3 } else { 8 }, "{lang}: {checked}");

                if !mobile {
                    let (x, y) = rt.find("island-bookmark-agenda").unwrap();
                    rt.window_secondary_down(x, y);
                    rt.window_secondary_up(x, y);
                    rt.frame(0.0);
                    rt.settle_all();
                    rt.frame(0.0);
                    assert!(rt.find("menu-list").is_some(), "{lang}");
                    for item in rt
                        .elements()
                        .iter()
                        .filter(|e| e.path.contains("/menu-list/"))
                    {
                        assert!(!item.text_cut, "{lang}: {:?}", item.text);
                    }
                }
            }
        }
    }

    #[test]
    #[ignore = "changes the process language; run localization_tests serially"]
    fn glance_controls_and_mixed_sources_fit_all_locales() {
        let _guard = LanguageGuard;
        for &(lang, _) in &genmubot_client_core::i18n::LANGUAGES {
            for (w, h, scale) in [
                (320., 568., 100.),
                (320., 568., 130.),
                (390., 844., 130.),
                (1180., 780., 100.),
            ] {
                let mut s = State {
                    language: lang.into(),
                    fixture: true,
                    ..Default::default()
                };
                shelf_references(&mut s);
                s.ui_size = scale;
                s.font_size = 18.;
                s.islands[0]["name"] =
                    Value::String("International communications and customer support".repeat(3));
                let mut rt = Runtime::new(s, window, (w, h), Env::new(false, 1.));
                for front in ["github", "mail"] {
                    rt.update(|s, _| {
                        view::island_dock::glance::fixture(s, &format!("fixture-{front}"), false)
                    });
                    rt.frame(0.);
                    rt.settle_all();
                    rt.frame(0.);
                    let pos = |key: &str| {
                        rt.presented(key)
                            .unwrap_or_else(|| panic!("{lang} {w}: missing {key}"))
                            .0
                    };
                    let [x, y, width, height] = pos(&format!("glance-card-fixture-{front}"));
                    let [left, _, total, _] = pos("widget-glance");
                    let [_, c, _, _] = pos("composer");
                    assert!(
                        (x - left).abs() < 0.5
                            && (x + width - left - total).abs() < 0.5
                            && (w > 600. || y + height <= c + 0.5),
                        "{lang} {w} at {scale}%: preview {x},{y} {width}x{height}, composer {c}"
                    );
                    for key in [
                        &format!("glance-expand-fixture-{front}"),
                        &format!("glance-open-fixture-{front}"),
                        &format!("glance-close-fixture-{front}"),
                        &format!("glance-add-fixture-{front}-0"),
                        "composer-reply",
                        "attachment-sample",
                    ] {
                        let [l, t, a, b] = pos(key);
                        assert!(
                            l >= -0.5
                                && t >= -0.5
                                && a >= 24.
                                && b >= 24.
                                && l + a <= w + 0.5
                                && t + b <= h + 0.5,
                            "{lang} {w}: {key} {l} {t} {a} {b}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    #[ignore = "changes the process language; run localization_tests serially"]
    fn the_stack_footer_keeps_both_actions_inside_the_narrowest_phone() {
        let _guard = LanguageGuard;
        for &(lang, _) in &genmubot_client_core::i18n::LANGUAGES {
            let mut s = State {
                language: lang.into(),
                fixture: true,
                ..Default::default()
            };
            phone_widgets(&mut s);
            s.ui_size = 130.;
            s.font_size = 18.;
            s.islands = vec![
                json!({"id":"first","kind":"mail","name":"Inbox","pinned":true}),
                json!({"id":"second","kind":"mail","name":"Other"}),
            ];
            view::island_dock::fixture_show(&mut s, "first");
            s.island_dock.glance.restore(&json!({"stacks":["mail"]}));
            let mut rt = Runtime::new(s, window, (320., 568.), Env::new(false, 1.));
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            let (x, y) = rt.find("island-bookmark-first").unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            let rect = |key: &str| {
                rt.presented(key)
                    .unwrap_or_else(|| panic!("{lang}: {key}"))
                    .0
            };
            let [l, _, w, _] = rect("glance-chooser");
            let [a, _, b, _] = rect("glance-unstack");
            let [x, _, y, _] = rect("glance-dismiss-stack");
            assert!(
                a >= l && a + b <= x && x + y <= l + w + 0.5 && y >= 24.,
                "{lang} {l} {w}: {a} {b} {x} {y}"
            );
            for label in rt
                .elements()
                .iter()
                .filter(|e| e.path.contains("/glance-unstack/") && e.text.is_some())
            {
                assert!(!label.text_cut, "{lang}: {:?}", label.text);
            }
        }
    }

    #[test]
    #[ignore = "changes the process language; run localization_tests serially"]
    fn long_widget_labels_clear_the_rounded_phone_tab_in_every_language() {
        let _guard = LanguageGuard;
        for &(lang, _) in &genmubot_client_core::i18n::LANGUAGES {
            let mut s = State {
                language: lang.into(),
                ..State::default()
            };
            phone_widgets(&mut s);
            s.ui_size = 130.0;
            s.font_size = 18.0;
            let mut rt = Runtime::new(s, window, (320.0, 670.0), Env::new(false, 1.0));
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let [left, _, width, _] = rt.presented("tab-widgets").unwrap().0;
            let label = rt
                .elements()
                .into_iter()
                .find(|el| el.path.contains("/tab-widgets/") && el.text.is_some())
                .unwrap();
            let [x, _, w, _] = label.rect;
            assert!(
                !label.text_cut && x >= left + 9.0 && x + w <= left + width - 9.0,
                "{lang}"
            );
        }
    }

    #[test]
    #[ignore = "changes the process language; run localization_tests serially"]
    fn the_full_effort_value_fits_beside_the_heading_in_every_language() {
        let _guard = LanguageGuard;
        let style = crate::theme::font(&crate::theme::kit(false), 13.0, 600.0);
        for &(lang, _) in &genmubot_client_core::i18n::LANGUAGES {
            genmubot_client_core::i18n::set_language(lang);
            let mut s = State {
                language: lang.into(),
                ..State::default()
            };
            model_picker(&mut s);
            let mut rt = Runtime::new(s, window, (320.0, 568.0), Env::new(false, 1.0));
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let (x, y) = rt.find("model-effort").unwrap();
            rt.pointer_down(x, y);
            rt.pointer_move(x + 125.0, y);
            rt.frame(0.0);
            let elements = rt.elements();
            for key in ["model-effort-title", "model-effort-value"] {
                let label = elements
                    .iter()
                    .find(|el| el.key.as_deref() == Some(key))
                    .unwrap();
                let words = label.text.as_deref().unwrap();
                if key == "model-effort-value" {
                    assert_eq!(words, genmubot_client_core::i18n::t("超高", &[]), "{lang}");
                }
                let needed = rune::text::measure(words, &[], style, None).0;
                assert!(
                    needed <= label.rect[2] + 0.5,
                    "{lang} {words}: {needed} > {}",
                    label.rect[2]
                );
            }
        }
    }

    #[test]
    #[ignore = "changes the process language; run localization_tests serially"]
    fn conversation_selection_stays_in_the_right_panel_in_every_language() {
        let _guard = LanguageGuard;
        for &(lang, _) in &genmubot_client_core::i18n::LANGUAGES {
            for (width, collapsed) in [
                (320.0, false),
                (800.0, false),
                (1060.0, true),
                (1240.0, true),
            ] {
                let mut s = State {
                    language: lang.into(),
                    ..State::default()
                };
                chat(&mut s);
                if width != 1240.0 {
                    s.thread = Some("fixture-thread".into());
                    s.threads[0]["title"] =
                        "A long conversation name that must leave room for every button on the right"
                            .into();
                    s.main_pending_approvals = 12;
                } else {
                    s.threads[0]["pending_approvals"] = 12.into();
                }
                let mut rt = Runtime::new(s, window, (width, 760.0), Env::new(false, 1.0));
                rt.frame(0.0);
                rt.settle_all();
                rt.frame(0.0);
                if collapsed {
                    let (x, y) = rt.find("sidebar-minimize").expect("Bot list");
                    rt.pointer_down(x, y);
                    rt.pointer_up(x, y);
                    rt.frame(0.0);
                    rt.settle_all();
                    rt.frame(0.0);
                }
                let press = |rt: &mut Runtime<State>, key: &str| {
                    let (x, y) = rt
                        .find(key)
                        .unwrap_or_else(|| panic!("missing {key} at {width} in {lang}"));
                    rt.pointer_down(x, y);
                    rt.pointer_up(x, y);
                    rt.frame(0.0);
                    rt.settle_all();
                    rt.frame(0.0);
                };
                let bounds = |rt: &Runtime<State>, key: &str| {
                    let elements = rt.elements();
                    let mut matches = elements.iter().filter(|el| el.key.as_deref() == Some(key));
                    let first = matches
                        .next()
                        .unwrap_or_else(|| panic!("missing {key} at {width} in {lang}"));
                    assert!(matches.next().is_none(), "duplicate {key}");
                    first.rect
                };
                assert!(rt.find("chat-thread-picker").is_none());
                let avatar = bounds(&rt, "chat-bot-avatar");
                let toggle = bounds(&rt, "chat-side-toggle");
                let more = bounds(&rt, "chat-more");
                let badge = bounds(&rt, "thread-pending-badge");
                // A wide window's key holds the face and the count; a phone has them apart.
                let apart = if toggle[2] > 40.0 {
                    toggle[0] <= avatar[0]
                        && avatar[0] + avatar[2] <= badge[0] + 0.5
                        && badge[0] + badge[2] <= toggle[0] + toggle[2]
                } else {
                    badge[0] + badge[2] <= avatar[0] + 0.5
                        && avatar[0] + avatar[2] <= toggle[0] + 0.5
                };
                assert!(
                    apart
                        && toggle[0] + toggle[2] <= more[0] + 0.5
                        && more[0] + more[2] <= width + 0.5,
                    "{lang} {width}: {badge:?} {avatar:?} {toggle:?} {more:?}"
                );
                press(&mut rt, "chat-side-toggle");
                let side = bounds(&rt, "chat-side");
                assert!(
                    side[0] + side[2] <= width + 0.5 && side[0] + side[2] >= width - 12.0,
                    "{lang} {width}: {side:?}"
                );
                if width > 320.0 {
                    let picker = bounds(&rt, "chat-thread-picker");
                    let title = bounds(&rt, "chat-heading");
                    let badge = bounds(&rt, "thread-picker-badge");
                    let name = bounds(&rt, "bot-name-edit");
                    assert!(
                        picker[0] >= side[0]
                            && picker[0] + picker[2] <= side[0] + side[2] + 0.5
                            && picker[1] >= name[1] + name[3]
                            && title[2] > 0.0
                            && title[0] >= picker[0] - 0.5
                            && title[0] + title[2] <= badge[0] + 0.5,
                        "{lang} {width}: {picker:?} {title:?} {badge:?} {name:?}"
                    );
                    press(&mut rt, "chat-thread-picker");
                } else {
                    assert!(rt.find("chat-thread-picker").is_none());
                }
                assert!(rt.find("thread-main").is_some(), "{lang} {width}");
            }
        }
    }

    fn has_han(text: &str) -> bool {
        text.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
    }

    fn has_kana(text: &str) -> bool {
        text.chars().any(|c| ('\u{3040}'..='\u{30FF}').contains(&c))
    }

    fn collect_json(
        prefix: &str,
        value: &Value,
        skip_key: &dyn Fn(&str) -> bool,
        out: &mut Vec<(String, String)>,
    ) {
        match value {
            Value::String(s) => out.push((prefix.to_owned(), s.clone())),
            Value::Array(items) => {
                for (i, item) in items.iter().enumerate() {
                    collect_json(&format!("{prefix}[{i}]"), item, skip_key, out);
                }
            }
            Value::Object(map) => {
                for (k, v) in map {
                    if skip_key(k) {
                        continue;
                    }
                    collect_json(&format!("{prefix}.{k}"), v, skip_key, out);
                }
            }
            _ => {}
        }
    }

    fn collect_state_strings(s: &mut State) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let no_skip = |_: &str| false;
        out.push(("status".into(), s.status.clone()));
        if let Some(error) = &s.error {
            out.push(("error".into(), error.clone()));
        }
        out.push(("composer".into(), s.composer.text.clone()));
        for (i, bot) in s.bots.iter().enumerate() {
            collect_json(&format!("bots[{i}]"), bot, &no_skip, &mut out);
        }
        for (i, thread) in s.threads.iter().enumerate() {
            collect_json(&format!("threads[{i}]"), thread, &no_skip, &mut out);
        }
        for (i, msg) in s.messages.iter().enumerate() {
            collect_json(&format!("messages[{i}]"), msg, &no_skip, &mut out);
        }
        for (i, island) in s.islands.iter().enumerate() {
            collect_json(&format!("islands[{i}]"), island, &no_skip, &mut out);
        }
        for (i, group) in s.groups.iter().enumerate() {
            collect_json(&format!("groups[{i}]"), group, &no_skip, &mut out);
        }
        for (k, v) in &s.edits {
            out.push((format!("edits.{k}"), v.text.clone()));
        }
        for (task, steps) in &s.plans {
            for (i, (text, ..)) in steps.iter().enumerate() {
                out.push((format!("plans.{task}[{i}]"), text.clone()));
            }
        }
        for (i, cache) in s.dev_overview.iter().enumerate() {
            if let Some(data) = &cache.data {
                collect_json(&format!("dev_overview[{i}].data"), data, &no_skip, &mut out);
            }
            if let Some(err) = &cache.error {
                out.push((format!("dev_overview[{i}].error"), err.clone()));
            }
        }
        if let Some(queued) = &s.queued_messages {
            for (i, msg) in queued.iter().enumerate() {
                out.push((format!("queued_messages[{i}]"), msg.text.clone()));
            }
        }
        for (k, files) in &s.draft_attachments {
            for (i, file) in files.iter().enumerate() {
                collect_json(
                    &format!("draft_attachments.{k}[{i}]"),
                    file,
                    &no_skip,
                    &mut out,
                );
            }
        }
        if let Some(aside) = &s.aside {
            out.push(("aside.words".into(), aside.words.clone()));
        }
        for (id, mailbox) in &s.mail.boxes {
            for (i, folder) in mailbox.folders.iter().enumerate() {
                out.push((
                    format!("mail.{id}.folders[{i}].label"),
                    folder.label.clone(),
                ));
            }
            for (k, page) in &mailbox.pages {
                for (i, item) in page.list.iter().enumerate() {
                    if let Some(subject) = &item.subject {
                        out.push((format!("mail.{id}.pages.{k}[{i}].subject"), subject.clone()));
                    }
                }
            }
            if let Some(letter) = &mailbox.letter {
                if let Some(subject) = &letter.subject {
                    out.push((format!("mail.{id}.letter.subject"), subject.clone()));
                }
                out.push((format!("mail.{id}.letter.text"), letter.text.clone()));
                for (i, part) in letter.attachments.iter().enumerate() {
                    out.push((
                        format!("mail.{id}.letter.attachments[{i}]"),
                        part.name.clone(),
                    ));
                }
            }
        }
        if let Some(compose) = s.mail.compose_mut() {
            for (i, file) in compose.files.iter().enumerate() {
                out.push((format!("mail.compose.files[{i}].name"), file.name.clone()));
            }
        }
        // Check connector display names and field labels (category is a canonical server key
        // translated via `t_server` at render time in `connections::view`).
        if let Some(connectors) = s.boot.get("connectors") {
            let skip_category = |k: &str| k == "category";
            collect_json("boot.connectors", connectors, &skip_category, &mut out);
        }
        s.panel_cache.retain(|k, v| {
            collect_json(&format!("panel_cache.{k}"), v, &no_skip, &mut out);
            true
        });
        for (path, link) in &s.documents {
            out.push((format!("documents.key({path})"), path.clone()));
            let shared = link.shared.lock().unwrap();
            if let Some(error) = &shared.error {
                out.push((format!("documents.{path}.error"), error.clone()));
            }
            if let Some(replica) = &shared.replica {
                out.push((format!("documents.{path}.text"), replica.text()));
                for (client, peer) in &replica.peers {
                    out.push((format!("documents.{path}.peer.{client}"), peer.name.clone()));
                }
            }
        }
        out
    }

    fn run_scene(
        language: &str,
        build: impl FnOnce(&mut State),
    ) -> (Vec<(String, String)>, Vec<(String, String)>) {
        genmubot_client_core::i18n::set_language(language);
        let mut s = State {
            language: language.into(),
            ..State::default()
        };
        build(&mut s);
        let state_strings = collect_state_strings(&mut s);
        let mut rt = Runtime::new(s, window, (1280.0, 860.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let mut ui_strings = Vec::new();
        for (i, el) in rt.elements().into_iter().enumerate() {
            let tag = el.key.unwrap_or_else(|| format!("el#{i}"));
            if let Some(text) = el.text {
                ui_strings.push((format!("ui.{tag}.text"), text));
            }
            if let Some(label) = el.label {
                ui_strings.push((format!("ui.{tag}.label"), label));
            }
        }
        (state_strings, ui_strings)
    }

    #[test]
    #[ignore = "switches the process language; run with localization_tests in isolation"]
    fn mailbox_titles_follow_the_locale_only_for_the_server_default() {
        let _guard = LanguageGuard;
        for &(lang, _) in &genmubot_client_core::i18n::LANGUAGES {
            let (_, ui) = run_scene(lang, |s| {
                mail_signin(s);
                // The server returns the same name on creation and sign-out in every locale.
                s.islands[0]["name"] = json!("邮箱");
            });
            let expected = crate::theme::tr("邮箱");
            let header = ui
                .iter()
                .find(|(key, _)| key == "ui.mail-widget-header.label");
            assert_eq!(header.map(|(_, title)| title), Some(&expected), "{lang}");
            for (kind, raw, shown) in [
                ("mail", "邮箱", expected.as_str()),
                ("mail", "Inbox A", "Inbox A"),
                ("mail", "owner@example.invalid", "owner@example.invalid"),
                ("mail", "日历", "日历"),
                ("custom", "邮箱", "邮箱"),
            ] {
                let item = json!({"kind":kind, "name":raw});
                assert_eq!(
                    view::connector_widget::name(&item).as_deref(),
                    Some(shown),
                    "{lang} {item}"
                );
            }
        }
    }

    #[test]
    #[ignore = "switches the whole process's language; run alone: cargo test --lib localization_tests -- --ignored --test-threads=1"]
    fn english_scenes_have_zero_han_leaks() {
        let _guard = LanguageGuard;
        let mut scenes: Vec<(&str, Box<dyn Fn(&mut State)>)> = vec![
            ("chat", Box::new(chat)),
            ("groups", Box::new(groups)),
            ("questions", Box::new(questions)),
            ("terminal-handoff", Box::new(terminal_handoff)),
            ("connect-service", Box::new(connect_service)),
            (
                "bot-exchange-chat",
                Box::new(view::bot_exchange::fixture::chat),
            ),
            (
                "bot-exchange",
                Box::new(view::bot_exchange::fixture::window),
            ),
            ("bot-intro", Box::new(bot_intro)),
            ("models", Box::new(models)),
            (
                "model-switch-saving",
                Box::new(|s| model_switch(s, ModelChangeStatus::Saving(1))),
            ),
            (
                "model-switch-failed",
                Box::new(|s| model_switch(s, ModelChangeStatus::Failed)),
            ),
            ("settings", Box::new(settings)),
            (
                "chat-side-profile",
                Box::new(|s| chat_side(s, Tab::Profile)),
            ),
            ("chat-side-memory", Box::new(|s| chat_side(s, Tab::Memory))),
            (
                "chat-side-library",
                Box::new(|s| chat_side(s, Tab::Library)),
            ),
            ("chat-side-access", Box::new(|s| chat_side(s, Tab::Access))),
            (
                "chat-side-channels",
                Box::new(|s| chat_side(s, Tab::Channels)),
            ),
            (
                "chat-side-routines",
                Box::new(|s| chat_side(s, Tab::Routines)),
            ),
            ("long-chat", Box::new(long_chat)),
            ("owned-teams", Box::new(owned_teams)),
            ("owned-teams-new", Box::new(owned_teams_new)),
            ("owned-teams-edit", Box::new(owned_teams_edit)),
            ("owned-teams-menu", Box::new(owned_teams_menu)),
            ("team-shared-chat", Box::new(team_shared_chat)),
            ("new-bot", Box::new(new_bot)),
            ("github-widget", Box::new(github_widget)),
            ("github-bot-status", Box::new(github_bot_status)),
            ("member-team-github", Box::new(member_team_github)),
            (
                "member-team-github-coexists",
                Box::new(member_team_github_coexists),
            ),
            ("member-team-github-pull", Box::new(member_team_github_pull)),
            ("pull-card", Box::new(pull_card)),
            ("pull-card-menu", Box::new(pull_card_menu)),
            ("pull-card-bots", Box::new(pull_card_bots)),
            ("github-repositories", Box::new(github_repositories)),
            ("github-widget-new", Box::new(github_widget_new)),
            ("calendar-widget", Box::new(calendar_widget)),
            ("notion-widget", Box::new(notion_widget)),
            ("notion-page", Box::new(notion_page)),
            ("notion-page-edit", Box::new(notion_page_edit)),
            ("notion-page-delete", Box::new(notion_page_delete)),
            ("mail-signin", Box::new(mail_signin)),
            ("mail-inbox", Box::new(mail_inbox)),
            ("mail-folders", Box::new(mail_folders)),
            ("mail-grants", Box::new(mail_grants)),
            ("mail-letter", Box::new(mail_letter)),
            ("mail-compose", Box::new(mail_compose)),
            ("mail-confirm", Box::new(mail_confirm)),
            ("composer-repository", Box::new(composer_repository)),
            ("composer-mentions", Box::new(composer_mentions)),
            ("selection-window", Box::new(selection_window)),
            ("selection-bar", Box::new(selection_bar)),
            ("chat-dev-corner", Box::new(chat_dev_corner)),
            ("connections", Box::new(connections)),
            ("connections-team", Box::new(connections_team)),
            ("apple-connector", Box::new(apple_connector)),
            ("usage-empty", Box::new(usage_empty)),
            ("usage", Box::new(usage)),
            ("usage-storage", Box::new(usage_storage)),
            ("market", Box::new(market)),
            ("skills", Box::new(|s| skills(s, ""))),
            ("skills-github", Box::new(|s| skills(s, "github"))),
            ("space", Box::new(|s| space(s, ""))),
            ("space-mine", Box::new(|s| space(s, "mine"))),
            ("space-select", Box::new(|s| space(s, "select"))),
            ("space-select-move", Box::new(|s| space(s, "select-move"))),
            (
                "space-select-delete",
                Box::new(|s| space(s, "select-delete")),
            ),
            ("phone-space-mine", Box::new(|s| phone_space(s, "mine"))),
            ("phone-space-select", Box::new(|s| phone_space(s, "select"))),
            ("space-deep", Box::new(|s| space(s, "deep"))),
            ("space-deep-long", Box::new(|s| space(s, "deep-long"))),
            ("space-bot", Box::new(|s| space(s, "bot"))),
            ("space-trash", Box::new(|s| space(s, "trash"))),
            ("space-history", Box::new(|s| space(s, "history"))),
            ("space-search", Box::new(|s| space(s, "search"))),
            ("space-page", Box::new(|s| space_page(s, false))),
            ("space-page-memory", Box::new(|s| space_page(s, true))),
            ("space-page-ask", Box::new(|s| space_page_ai(s, true))),
            ("space-page-changed", Box::new(|s| space_page_ai(s, false))),
            ("space-page-notes", Box::new(space_page_notes)),
            ("space-table", Box::new(space_table)),
            ("space-table-menu", Box::new(space_table_menu)),
            ("space-table-view", Box::new(space_table_view)),
            ("space-table-board", Box::new(space_table_board)),
            ("space-table-link", Box::new(space_table_link)),
            ("space-table-person", Box::new(space_table_person)),
            ("space-card-table", Box::new(|s| space_card_table(s, false))),
            ("space-card-board", Box::new(|s| space_card_table(s, true))),
            ("space-card-empty", Box::new(space_card_empty)),
            ("space-card-preview", Box::new(space_card_preview)),
            ("space-card-image", Box::new(space_card_image)),
            ("space-card-sheet", Box::new(view::space::sheet::scene)),
            ("space-card-text", Box::new(space_card_text)),
            ("image-region", Box::new(view::content::image_region::scene)),
            ("widgets", Box::new(widgets)),
            ("bot-list", Box::new(bot_list)),
            ("plans", Box::new(plans)),
            ("pay-paid", Box::new(pay_paid)),
            ("board-games", Box::new(board_games)),
            ("widget-checks", Box::new(widget_checks)),
            ("tool-permission-notice", Box::new(tool_permission_notice)),
            ("working-room", Box::new(working_room)),
            ("personal-vault", Box::new(personal_vault)),
            ("terminal", Box::new(terminal)),
            ("setup-servers-offline", Box::new(setup_servers_offline)),
        ];
        for page in [
            "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13",
        ] {
            scenes.push((
                Box::leak(format!("chat-gallery-{page}").into_boxed_str()),
                Box::new(move |s| chat_gallery_page(s, Some(page))),
            ));
        }
        for pair in 0..6 {
            scenes.push((
                Box::leak(format!("widget-gallery-{pair}").into_boxed_str()),
                Box::new(move |s| widget_gallery_pair(s, pair)),
            ));
        }

        // Intentional game-piece exception: Xiangqi (Chinese chess) draws traditional Han piece
        // faces and the Chu-Han river inscription in every locale. Widget titles, turn status,
        // and buttons ("Undo" / "New game") are still strictly checked.
        let is_xiangqi_piece = |text: &str| {
            matches!(
                text,
                "楚 河"
                    | "汉 界"
                    | "车"
                    | "马"
                    | "象"
                    | "相"
                    | "士"
                    | "仕"
                    | "将"
                    | "帅"
                    | "炮"
                    | "卒"
                    | "兵"
            )
        };

        let mut leaks = Vec::new();
        for (name, build) in scenes {
            let (state_strings, ui_strings) = run_scene("en", |s| build(s));
            for (path, text) in state_strings.into_iter().chain(ui_strings) {
                if has_han(&text) && !(name == "board-games" && is_xiangqi_piece(&text)) {
                    leaks.push(format!("[{name}] {path} = {text:?}"));
                }
            }
        }
        assert!(
            leaks.is_empty(),
            "Found {} Chinese/Han leaks in English fixture scenes:\n{}",
            leaks.len(),
            leaks.join("\n")
        );
    }

    #[test]
    #[ignore = "switches the whole process's language; run alone: cargo test --lib localization_tests -- --ignored --test-threads=1"]
    fn japanese_scenes_use_japanese_and_differ_from_chinese() {
        let _guard = LanguageGuard;
        let scenes: [(&str, fn(&mut State)); 11] = [
            ("chat", chat),
            ("github-widget", github_widget),
            ("pull-card", pull_card),
            ("mail-inbox", mail_inbox),
            ("notion-widget", notion_widget),
            ("widgets", widgets),
            ("market", market),
            ("space-mine", |s| space(s, "mine")),
            ("space-table", space_table),
            ("personal-vault", personal_vault),
            ("setup-servers-offline", setup_servers_offline),
        ];
        for (name, build) in scenes {
            let (ja_state, ja_ui) = run_scene("ja", build);
            let (zh_state, zh_ui) = run_scene("zh", build);
            let ja_all: Vec<&str> = ja_state
                .iter()
                .chain(ja_ui.iter())
                .map(|(_, t)| t.as_str())
                .collect();
            let zh_all: Vec<&str> = zh_state
                .iter()
                .chain(zh_ui.iter())
                .map(|(_, t)| t.as_str())
                .collect();
            assert!(
                ja_all.iter().any(|t| has_kana(t)),
                "[{name}] expected Japanese kana in ja scene"
            );
            assert_ne!(
                ja_all, zh_all,
                "[{name}] ja scene output should differ from zh"
            );
        }
    }

    #[test]
    #[ignore = "switches the whole process's language; run alone: cargo test --lib localization_tests -- --ignored --test-threads=1"]
    fn default_chinese_fixtures_stay_unchanged() {
        let _guard = LanguageGuard;
        genmubot_client_core::i18n::set_language("zh");
        let mut s = State::default();
        chat(&mut s);
        assert_eq!(s.status, "已连接");
        assert_eq!(s.bots[1]["name"], "工作伙伴");
        assert_eq!(s.threads[0]["title"], "本周计划");

        let mut gh = State::default();
        github_widget(&mut gh);
        let pr29 = &gh
            .panel_cache
            .get("/project-updates?repos=genmuon%2Fgenmubot%2Cexample%2Fwidgets")
            .unwrap()["projects"][0]["updates"][1]["subject"];
        assert_eq!(
            pr29,
            "给设置页加上搜索框，输入时即时筛选选项，并记住最近搜过的几个关键词"
        );

        let mut tbl = State::default();
        space_table(&mut tbl);
        assert!(tbl.documents.contains_key("mine/进货.table"));
        assert!(tbl.documents.contains_key("mine/供应商.table"));
    }

    #[test]
    #[ignore = "switches the whole process's language; run alone: cargo test --lib localization_tests -- --ignored --test-threads=1"]
    fn collaboration_member_heading_stays_on_one_line_on_a_small_phone() {
        let _guard = LanguageGuard;
        for &(lang, _) in &genmubot_client_core::i18n::LANGUAGES {
            genmubot_client_core::i18n::set_language(lang);
            let mut s = State {
                language: lang.into(),
                ..State::default()
            };
            bot_list(&mut s);
            s.panel = Some("room".into());
            let mut rt = Runtime::new(s, window, (320., 680.), Env::new(false, 1.));
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            let label = genmubot_client_core::i18n::t("协作成员", &[]);
            let el = rt
                .elements()
                .into_iter()
                .find(|e| e.path.contains("/room-dialog/") && e.text.as_deref() == Some(&label))
                .unwrap_or_else(|| panic!("{lang}: missing {label}"));
            assert!(
                !el.text_cut && el.rect[3] < 28. && el.rect[0] + el.rect[2] < 320.,
                "{lang}: {label} {:?}",
                el.rect
            );
        }
    }

    #[test]
    #[ignore = "changes the process language; run localization_tests serially"]
    fn a_narrow_legacy_room_shows_the_full_choose_commander_action() {
        let _guard = LanguageGuard;
        for &(lang, _) in &genmubot_client_core::i18n::LANGUAGES {
            genmubot_client_core::i18n::set_language(lang);
            let mut s = State {
                language: lang.into(),
                ..State::default()
            };
            working_room(&mut s);
            let mut rt = Runtime::new(s, window, (390.0, 844.0), Env::new(false, 1.0));
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let name = genmubot_client_core::i18n::t("指定指挥官", &[]);
            let action = rt
                .elements()
                .into_iter()
                .find(|e| e.text.as_deref() == Some(name.as_str()))
                .unwrap_or_else(|| panic!("{lang}: no {name:?}"));
            assert!(
                !action.text_cut && action.rect[0] + action.rect[2] <= 390.,
                "{lang}: {name:?} is cut at {:?}",
                action.rect
            );
        }
    }

    #[test]
    #[ignore = "changes the process language; run localization_tests serially"]
    fn reply_actions_keep_their_labels_inside_on_a_narrow_phone() {
        let _guard = LanguageGuard;
        let scenes: [fn(&mut State); 5] = [
            questions,
            connect_service,
            terminal_handoff,
            reply_form,
            |s| chat_gallery_page(s, Some("6")),
        ];
        for &(lang, _) in &genmubot_client_core::i18n::LANGUAGES {
            genmubot_client_core::i18n::set_language(lang);
            for build in scenes {
                let mut s = State {
                    language: lang.into(),
                    ..State::default()
                };
                build(&mut s);
                s.ui_size = 130.;
                s.font_size = 18.;
                let mut rt = Runtime::new(s, window, (320., 1600.), Env::new(false, 1.));
                rt.frame(0.);
                rt.settle_all();
                rt.frame(0.);
                let elements = rt.elements();
                let mut checked = 0;
                for b in elements.iter().filter(|b| {
                    b.role == "button"
                        && (b.path.contains("/action-") || b.path.contains("/widget-button-reply-"))
                }) {
                    let path = format!("{}/", b.path);
                    let [x, y, w, h] = b.rect;
                    // Copy and Reset are glyphs, with no words inside to check.
                    checked += 1;
                    assert!(
                        x >= -0.5 && x + w <= 320.5,
                        "{lang} {} leaves the window: {:?}",
                        b.path,
                        b.rect
                    );
                    for el in elements
                        .iter()
                        .filter(|el| el.path.starts_with(&path) && el.text.is_some())
                    {
                        checked += 1;
                        let [l, t, tw, th] = el.rect;
                        assert!(
                            !el.text_cut
                                && l >= x - 0.5
                                && l + tw <= x + w + 0.5
                                && t >= y - 0.5
                                && t + th <= y + h + 0.5,
                            "{lang} {:?} at {:?} in {} {:?}",
                            el.text,
                            el.rect,
                            b.path,
                            b.rect
                        );
                    }
                }
                assert!(checked > 0, "{lang} missing actions");
            }
        }
    }

    #[test]
    #[ignore = "mutates process-wide language; run alone with --ignored --test-threads=1"]
    fn all_languages_keep_keyed_controls_within_window_bounds() {
        type SceneSetup = (&'static str, fn(&mut State));
        let _guard = LanguageGuard;
        let scenes: [SceneSetup; 11] = [
            ("chat", chat),
            ("reply-cards", reply_cards),
            ("reply-data", reply_data),
            ("reply-form", reply_form),
            ("chat-side-access", |s| chat_side(s, Tab::Access)),
            ("github-widget", github_widget),
            ("pull-card", pull_card),
            ("notion-widget", notion_widget),
            ("mail-inbox", mail_inbox),
            ("personal-vault", personal_vault),
            ("connections", connections),
        ];
        let mut overflows = Vec::new();
        for (scene_name, build) in scenes {
            for &(lang, _) in &genmubot_client_core::i18n::LANGUAGES {
                genmubot_client_core::i18n::set_language(lang);
                let mut s = State {
                    language: lang.into(),
                    ..State::default()
                };
                build(&mut s);
                let size = (1280.0, 860.0);
                let mut rt = Runtime::new(s, window, size, Env::new(false, 1.0));
                rt.frame(0.0);
                rt.settle_all();
                rt.frame(0.0);
                for el in rt.elements() {
                    let Some(key) = el.key.as_deref() else {
                        continue;
                    };
                    if key.starts_with("aurora-") {
                        continue;
                    }
                    let [x, _y, w, h] = el.rect;
                    if w <= 0.0 || h <= 0.0 {
                        continue;
                    }
                    if x + w > size.0 + 4.0 && x < size.0 {
                        overflows.push(format!(
                            "[{scene_name}/{lang}] {key} right={:.1} > {:.1}",
                            x + w,
                            size.0
                        ));
                    }
                }
            }
        }
        assert!(
            overflows.is_empty(),
            "Found {} right-edge overflows across 15 languages:\n{}",
            overflows.len(),
            overflows.join("\n")
        );
    }
}
