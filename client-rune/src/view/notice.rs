//! A notice: a short line of news on `--gm-tint`, inked by its tone.
use std::cell::Cell;

use rune::{El, row, text};
use rune_kit::Kit;

use crate::model::State;
use crate::theme::{font, tr};
use serde_json::Value;

pub(crate) mod repair;

thread_local! {
    static ASK_CAT: Cell<bool> = const { Cell::new(true) };
}

pub(super) struct AskCatGuard(bool);

impl Drop for AskCatGuard {
    fn drop(&mut self) {
        ASK_CAT.with(|flag| flag.set(self.0));
    }
}

pub(super) fn scope_ask_cat(allowed: bool) -> AskCatGuard {
    let prev = ASK_CAT.with(|flag| flag.replace(allowed));
    AskCatGuard(prev)
}

// Errors may be fresh server text or an already localized ending in a saved turn.
// Keep retries on the existing, explicitly retryable turn or the reconnect bar.
fn mentions(message: &str, causes: &[&str]) -> bool {
    let matches = |pattern: &str| crate::turn_failure::matches_notice(message, pattern);
    causes
        .iter()
        .any(|&key| matches(key) || matches(&genmubot_client_core::i18n::t_server(key)))
}

/// Claude Code refused a step by its own rules: nothing on the Bot's access page can change that.
const CLAUDE_DENIED: &str = "Claude Code 自己拦下了这一步，和这个 Bot 的权限无关。可能是 Claude Code 设置里的拒绝、询问规则或 hook，也可能是它对高危命令的保护。";
/// The step's card was not answered with a yes: no setting changes that either.
const NOT_ALLOWED: &str = "这一步没有获准，所以没有做。";
const TEAM_GITHUB: &[&str] = &[
    "请重新连接团队 GitHub，单独授权团队仓库",
    "GitHub 安装已不可用，请重新连接团队 GitHub。",
];
const PERSONAL_GITHUB: &[&str] = &["请重新连接个人 GitHub，单独授权个人仓库"];

pub(super) fn connector_auth_error(message: &str) -> bool {
    mentions(message, TEAM_GITHUB)
        || mentions(message, PERSONAL_GITHUB)
        || mentions(
            message,
            &[
                "连接授权已过期，请重新连接这个应用。",
                "应用权限不足，请重新连接并授予所需权限。",
                "授权已过期，请重新连接。",
            ],
        )
}

use crate::turn_failure::{MODEL_ACCESS_DENIED, TurnFailure};

fn failure_code(turn: Option<&Value>, message: &str) -> Option<TurnFailure> {
    turn.and_then(TurnFailure::read)
        .filter(|code| *code != TurnFailure::Other)
        .or_else(|| TurnFailure::from_notice(message, mentions))
}

fn provider_action(code: Option<TurnFailure>) -> Option<String> {
    use TurnFailure::*;
    Some(match code? {
        CliMissing => tr("安装 CLI"),
        CliAuthExpired => tr("检查 CLI 登录"),
        ApiKeyRefused => tr("检查 API Key"),
        ModelUnavailable => tr("配置模型供应商"),
        _ => return None,
    })
}

pub(super) fn manages_providers(s: &State) -> bool {
    s.team().is_none()
        || s.hooks
            .navigation()
            .company_stage()
            .is_some_and(|c| c.manages_providers(s))
}

fn source(setting: &Value) -> Option<&str> {
    setting["vendor"]
        .as_str()
        .filter(|id| !id.is_empty())
        .or_else(|| setting["provider"].as_str())
}

pub(super) fn open_bot_providers(s: &mut State, target: Option<(&str, &Value)>) {
    if !manages_providers(s) {
        return;
    }
    let Some(bot) = (match target {
        Some((id, _)) => s
            .bots
            .iter()
            .find(|bot| bot["id"].as_str() == Some(id))
            .filter(|bot| super::bot_details::can_manage_chat(bot))
            .cloned(),
        None => super::panels::extras::model_target(s, None),
    }) else {
        return;
    };
    // Older turns and the composer have no node snapshot. Only those follow the Bot's settings.
    let computer = target
        .and_then(|(_, run)| run["execution_node"].as_str())
        .or_else(|| bot["computer"].as_str())
        .filter(|id| *id != "server" && !id.is_empty())
        .map(str::to_owned);
    let provider = target
        .and_then(|(_, run)| source(run))
        .or_else(|| {
            super::panels::extras::portrait_model(s, &bot)
                .map(|(_, src)| src)
                .and_then(source)
        })
        .or_else(|| source(&bot))
        .map(str::to_owned);
    // A failed turn is newer than the previous settings snapshot. Wait for that
    // computer's listing without dropping other computers' choices.
    if target.is_some() {
        s.panel_cache
            .remove(&crate::model::providers_on(computer.as_deref()));
    }
    super::panels::providers::open_on(s, computer, provider.as_deref());
}

fn execution_device(s: &State, bot: &Value, node: &str) -> String {
    let path = crate::model::computers_for(bot);
    if node == "server" || node.is_empty() {
        return super::primary_computer(s, &path);
    }
    s.work_computers(&path)
        .find(|(id, ..)| *id == node)
        .map_or_else(|| tr("执行节点"), |(_, name, _)| name.to_owned())
}

/// An inaccessible settings page must not be offered as the reader's next step.
pub(super) fn provider_handoff(
    s: &State,
    bot: Option<&Value>,
    turn: &Value,
    error: &str,
) -> Option<String> {
    let bot = bot?;
    if !crate::model::chat_only(bot) && manages_providers(s) {
        return None;
    }
    let action = provider_action(failure_code(Some(turn), error))?;
    let node = turn["run"]["execution_node"]
        .as_str()
        .or_else(|| bot["computer"].as_str())
        .unwrap_or("server");
    let device = execution_device(s, bot, node);
    Some(genmubot_client_core::i18n::t(
        "请管理员在「{0}」{1}。",
        &[&device, &action],
    ))
}

pub(super) fn recovery_button(
    s: &State,
    k: &Kit,
    message: &str,
    bot: Option<&Value>,
    turn: Option<&Value>,
) -> Option<El> {
    let bot = bot?;
    let id = bot["id"].as_str()?;
    let task = turn.map_or("toast", |m| m["task_id"].as_str().unwrap_or(""));
    let disabled = !s.ready || s.busy;
    if connector_auth_error(message) {
        use super::panels::connections;
        let team = bot["team"].is_object();
        let github = mentions(message, TEAM_GITHUB);
        let personal = mentions(message, PERSONAL_GITHUB);
        if s.selected.as_deref() != Some(id)
            || bot["members"].is_array()
            || (team && personal)
            || (!team && github)
            || !connections::can_reconnect(s, team)
        {
            return None;
        }
        let app = (github || personal).then_some("github");
        let back = repair::capture(s, task, repair::Target::Connector { team, app });
        return Some(super::compact_off(
            format!("open-connector-error-{task}"),
            tr("重新连接"),
            k,
            disabled,
            move |s| {
                connections::reconnect(s, team, app);
                s.repair = back.clone();
            },
        ));
    }
    let code = failure_code(turn, message);
    let setup = provider_action(code);
    let permission = code == Some(TurnFailure::PermissionDenied)
        || (turn.is_some_and(|m| m["execution_permission"] == true)
            && code.is_none()
            && !mentions(message, &[CLAUDE_DENIED, NOT_ALLOWED]));
    if permission || code == Some(TurnFailure::NodeOffline) {
        // Never switch away from a room or discard its draft to inspect a speaker.
        if s.selected.as_deref() != Some(id) {
            return None;
        }
        let reason = if permission { "access" } else { "node" };
        let key = format!("open-{reason}-error-{task}");
        if super::bot_details::has_side_settings(bot)
            && bot["special"].is_null()
            && (permission || s.can_move_bot(bot))
        {
            let id = id.to_owned();
            let back = repair::capture(s, task, repair::Target::Access);
            return Some(super::compact_off(
                key,
                tr("权限和连接"),
                k,
                disabled,
                move |s| {
                    if s.selected.as_deref() == Some(&id) {
                        let width = super::island_dock::window_width(s);
                        super::bot_details::open(s, &id, width);
                        if s.bot_details.bot.as_deref() == Some(&id)
                            && super::bot_details::showing(s)
                        {
                            super::bot_details::select_tab(s, super::bot_details::Tab::Access);
                            s.repair = back.clone();
                        }
                    }
                },
            ));
        }
        if permission || !s.developer {
            return None;
        }
        let path = crate::model::development_readiness_for(bot)?;
        return Some(super::compact_off(
            key,
            tr("检查开发环境"),
            k,
            disabled,
            move |s| {
                super::panels::open(s, super::conversation::READINESS_PANEL, None);
                super::bot_details::request_development_readiness(s, &path);
            },
        ));
    }
    // Compacting in place lets Retry start a fresh session. It runs the model again, so only
    // the latest failed turn offers it, and only until a compaction after it has finished: the
    // server then has nothing left to compact.
    if mentions(
        message,
        &[
            crate::presentation::CONTEXT_FULL,
            crate::presentation::REQUEST_TOO_LARGE,
        ],
    ) && s.selected.as_deref() == Some(id)
        && turn.is_some_and(|m| m["retryable"] == true)
        && s.can_compact_thread(id)
        && !s
            .messages
            .iter()
            .skip_while(|m| m["task_id"] != task)
            .any(|m| m["origin"] == "compact" && m["running"] != true)
    {
        return Some(super::compact_off(
            format!("compact-error-{task}"),
            tr("压缩上下文"),
            k,
            disabled || s.running || s.handoff_in_flight.is_some() || s.compact_running(),
            |s| {
                s.queue_handoff_thread();
            },
        ));
    }
    // A spent plan or balance: the usage page says when it resets, or another model runs now.
    let limit = matches!(code, Some(TurnFailure::RateLimited | TurnFailure::Quota))
        || (code.is_none()
            && mentions(
                message,
                &[
                    crate::presentation::LIMIT_UNKNOWN,
                    crate::presentation::SPEND_LIMIT,
                ],
            ));
    // The usage page leaves the conversation and its draft alone, so a room's member offers it too.
    let usage = limit.then(|| {
        super::compact_off(
            format!("open-usage-error-{task}"),
            tr("用量"),
            k,
            disabled,
            |s| {
                super::panels::close(s);
                super::island_dock::show(s, super::island_dock::USAGE);
            },
        )
    });
    if (limit
        || matches!(
            code,
            Some(TurnFailure::ModelUnavailable | TurnFailure::Upstream)
        )
        || (code.is_none()
            && mentions(
                message,
                &[
                    crate::composition::models::GEMINI_SOURCE_REQUIRED,
                    MODEL_ACCESS_DENIED,
                    "模型供应商无法处理这次请求，请检查所选模型和参数",
                    "模型供应商服务暂时异常，请稍后重试或切换其他模型",
                    "模型服务暂时异常，请稍后重试",
                ],
            )))
        && s.selected.as_deref() == Some(id)
        && !bot["team"].is_object()
        && bot["can_change_provider"] != false
        && super::panels::extras::model_target(s, Some(id)).is_some()
    {
        let id = id.to_owned();
        let choose = super::icon_key::keeps_typing(
            super::compact_off(
                format!("choose-model-error-{task}"),
                tr("选择模型"),
                k,
                disabled,
                move |s| {
                    if s.selected.as_deref() == Some(&id) {
                        super::panels::extras::open_model_picker(s, &id);
                    }
                },
            ),
            super::quota::PHONE,
        );
        return Some(match usage {
            Some(usage) => row()
                .center_y()
                .flex_wrap()
                .gap(8.0)
                .min_w(0.0)
                .max_w_full()
                .shrink()
                .child(choose)
                .child(usage),
            None => choose,
        });
    }
    if usage.is_some() {
        return usage;
    }
    let label = setup?;
    if !manages_providers(s) || !super::bot_details::can_manage_chat(bot) {
        return None;
    }
    let key = if task.is_empty() {
        "open-models-failed".to_owned()
    } else {
        format!("open-models-error-{task}")
    };
    let id = id.to_owned();
    let run = turn.map_or(Value::Null, |m| m["run"].clone());
    let device = run["execution_node"]
        .as_str()
        .map(|node| execution_device(s, bot, node));
    let task = task.to_owned();
    let setup = super::compact_off(key, label, k, disabled, move |s| {
        open_bot_providers(s, Some((&id, &run)));
        s.repair = repair::capture(
            s,
            &task,
            repair::Target::Provider {
                computer: s.providers_computer.clone(),
                source: s
                    .edits
                    .get("providers-open")
                    .map(|edit| edit.text.clone())
                    .unwrap_or_default(),
            },
        );
    });
    Some(if let Some(name) = device {
        row()
            .center_y()
            .flex_wrap()
            .gap(6.0)
            .min_w(0.0)
            .max_w_full()
            .shrink()
            .child(setup)
            .child(
                text(name.clone())
                    .label(name)
                    .font(font(k, 12.0, 400.0))
                    .color(k.c.text_muted)
                    .min_w(0.0)
                    .shrink()
                    .wrap_anywhere(),
            )
    } else {
        setup
    })
}

fn notice_banner(
    k: &Kit,
    role: &'static str,
    glyph: &'static rune::Icon,
    ink: rune::Color,
    words: impl rune::el::IntoTextStr,
) -> El {
    // The icon keeps to the first line; a key added after the words stands level with them.
    let said = row()
        .grow(1.0)
        .min_w(0.0)
        .gap(6.0)
        .child(rune::icon(glyph, 16.0).color(ink).mt(2.0).a11y_hidden())
        .child(
            text(words)
                .font(font(k, 12.0, 400.0))
                .color(ink)
                .wrap_anywhere()
                .grow(1.0)
                .min_w(0.0),
        );
    row()
        .w_full()
        .gap(8.0)
        .center_y()
        .px(10.0)
        .py(6.0)
        .radius(crate::theme::radius::MD)
        .fill(crate::theme::tint(k))
        .role(role)
        .child(said)
}

/// Plain `danger` notice without the Ask Kitty button: used for pure local form validation errors
/// and whenever the cat cannot be opened.
pub(super) fn validation(k: &Kit, msg: impl Into<String>) -> El {
    notice_banner(
        k,
        "alert",
        &super::icons::CIRCLE_ALERT,
        crate::theme::danger(k),
        genmubot_client_core::i18n::t_server(&msg.into()),
    )
}

/// `danger` news: a failure to read or save, in the reader's language. Read out at once
/// (`role="alert"`). When the cat can be opened, it ends with a way to ask the cat about it,
/// sending just this report on press.
pub fn danger(k: &Kit, words: impl Into<String>) -> El {
    if ASK_CAT.with(Cell::get) {
        let ask =
            |s: &mut crate::model::State, question| super::sidebar::ask_cat(s, Some(question));
        danger_in(k, words, super::quota::PHONE, ask)
    } else {
        validation(k, words)
    }
}

/// The same danger notice for a host whose state is not [`crate::model::State`]. Without
/// `takes_focus` the key leaves the keyboard in the message being typed.
pub(super) fn danger_in<S: 'static>(
    k: &Kit,
    words: impl Into<String>,
    takes_focus: bool,
    on_ask_cat: impl Fn(&mut S, String) + 'static,
) -> El {
    let words = genmubot_client_core::i18n::t_server(&words.into());
    let question =
        genmubot_client_core::i18n::bundled_t("遇到这个报错，该怎么办？\n\n{0}", &[&words]);
    notice_banner(
        k,
        "alert",
        &super::icons::CIRCLE_ALERT,
        crate::theme::danger(k),
        words,
    )
    .child(
        super::icon_key::keeps_typing(
            crate::theme::Button::new(crate::theme::tr("问小猫"))
                .variant(rune_kit::ButtonVariant::Ghost)
                .control_size(rune_kit::ControlSize::Mini)
                .build(k),
            takes_focus,
        )
        .key("notice-ask-cat")
        .press_scale(0.96)
        .on_press(move |s: &mut S| on_ask_cat(s, question.clone())),
    )
}

/// `caution`: something to keep in mind before acting, such as figures nobody has checked yet;
/// it stays, so it does not rise and fade like `success`.
pub fn caution(k: &Kit, words: impl rune::el::IntoTextStr) -> El {
    notice_banner(
        k,
        "status",
        &super::icons::CIRCLE_ALERT,
        k.c.warning.fg,
        words,
    )
}

/// `success` news, such as a letter saved to drafts; read out politely (`role="status"`).
pub fn success(k: &Kit, words: impl rune::el::IntoTextStr) -> El {
    // A confirmation goes on its own after a few seconds: it rises and fades out.
    notice_banner(k, "status", &super::icons::CHECK, k.c.text_accent, words)
        .transition(rune::Transition::opacity().combined(rune::Transition::offset(0.0, -6.0)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Action;
    use rune::{Env, Runtime, TextEdit};
    use serde_json::json;

    fn failed_turn(s: &State, _: &mut rune::Cx<State>) -> El {
        super::super::timeline::message_row(s, 0, &crate::theme::kit(false), 640.0)
    }

    fn check_model_switch(provider: &str, cause: &str, width: f32) {
        let state = State {
            ready: true,
            selected: Some("helper".into()),
            bots: vec![json!({"id":"helper","provider":provider})],
            composer: TextEdit::new("unsent draft"),
            messages: vec![json!({
                "role":"assistant","task_id":"job","failed":true,"retryable":true,
                "run":{"provider":provider},"text":tr(cause)
            })],
            ..Default::default()
        };
        let mut rt = Runtime::new(state, failed_turn, (width, 500.0), Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(rt.find("retry-job").is_some());
        let (x, y) = rt.find("choose-model-error-job").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(rt.state.panel.as_deref(), Some("composer-model"));
        assert_eq!(rt.state.model_menu.target.as_deref(), Some("helper"));
        assert_eq!(rt.state.composer.text, "unsent draft");
        assert!(rt.state.actions.iter().all(|action| !action.is_mutation()));
    }

    #[test]
    fn gemini_recovery_opens_the_model_picker_and_never_replays_a_turn() {
        check_model_switch(
            "gemini",
            crate::composition::models::GEMINI_SOURCE_REQUIRED,
            640.0,
        );
    }

    #[test]
    fn unavailable_models_offer_a_switch_without_replaying_the_turn() {
        for cause in [
            MODEL_ACCESS_DENIED,
            "模型供应商无法处理这次请求，请检查所选模型和参数",
            "模型供应商服务暂时异常，请稍后重试或切换其他模型",
            "模型服务暂时异常，请稍后重试",
        ] {
            check_model_switch("codex", cause, 365.0);
        }
    }

    #[test]
    fn failed_turns_offer_compact_model_usage_and_access_actions() {
        use crate::presentation::{
            CONTEXT_FULL as FULL, LIMIT_UNKNOWN as LIMIT, REQUEST_TOO_LARGE as LARGE,
            SPEND_LIMIT as SPEND,
        };
        const GROK: &str = "Grok Build 只能用「完全」文件权限运行，所以这次没有启动。";
        const CAP: &str = "今天的用量到上限了，明天自动恢复，也可以在 Bot 设置里调高上限";
        const TEAM_CAP: &str =
            "今天的用量到上限了，明天自动恢复，也可以请管理员在 公司 → 用量 里调高上限";
        let personal = json!({"id":"helper","provider":"claude"});
        let team = json!({"id":"helper","provider":"claude","team":{"role":"admin"}});
        let cat = json!({"id":"helper","provider":"claude","special":"cat"});
        let room = json!({"id":"helper","members":["mate"]});
        let (compact, model, usage, access) = (
            "compact-error-t",
            "choose-model-error-t",
            "open-usage-error-t",
            "open-access-error-t",
        );
        let all = [compact, model, usage, access];
        let render = |bot: &Value, cause: &str| {
            let state = State {
                ready: true,
                selected: Some("helper".into()),
                bots: vec![bot.clone(), json!({"id":"mate"})],
                composer: TextEdit::new("draft"),
                messages: vec![json!({
                    "role":"assistant","task_id":"t","failed":true,"retryable":true,
                    "text":tr(cause)
                })],
                ..Default::default()
            };
            let mut rt = Runtime::new(state, failed_turn, (640.0, 400.0), Env::new(false, 1.0));
            rt.frame(0.0);
            rt
        };
        for (bot, cause, shown) in [
            (&personal, FULL, &[compact][..]),
            (&personal, LARGE, &[compact]),
            (&team, FULL, &[compact]),
            (&cat, FULL, &[]),
            (&room, FULL, &[]),
            (&personal, LIMIT, &[model, usage]),
            (&personal, SPEND, &[model, usage]),
            (&team, LIMIT, &[usage]),
            (&personal, CAP, &[access]),
            (&personal, GROK, &[access]),
            (&team, TEAM_CAP, &[]),
        ] {
            let rt = render(bot, cause);
            // Retry stays beside every fix: the run start checks the cause again.
            assert!(rt.find("retry-t").is_some(), "{bot} {cause}");
            for key in all {
                assert_eq!(
                    rt.find(key).is_some(),
                    shown.contains(&key),
                    "{bot} {cause} {key}"
                );
            }
        }
        // Only the latest failed turn compacts.
        let mut rt = render(&personal, FULL);
        rt.update(|s, _| s.messages[0]["retryable"] = json!(false));
        rt.frame(0.0);
        assert!(rt.find(compact).is_none());
        // A room's member never compacts or reroutes the room it speaks in, but the usage page
        // opens without leaving the room.
        let mut rt = render(&personal, FULL);
        rt.update(|s, _| {
            s.bots = vec![json!({"id":"room","members":["helper"]}), personal.clone()];
            s.selected = Some("room".into());
            s.messages[0]["speaker"] = json!("helper");
            s.messages[0]["text"] = json!(tr(LIMIT));
        });
        rt.frame(0.0);
        assert!(rt.find("retry-t").is_some());
        for key in all {
            assert_eq!(rt.find(key).is_some(), key == usage, "{key}");
        }
        let (x, y) = rt.find(usage).unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.state.usage_shown());
        assert_eq!(rt.state.selected.as_deref(), Some("room"));
        assert_eq!(rt.state.composer.text, "draft");

        // Compacting keeps the draft and runs once, never while a compaction is under way. A
        // scene gives the conversation the scope a backend session would.
        let mut rt = render(&personal, FULL);
        rt.update(|s, _| s.fixture = true);
        let (x, y) = rt.find(compact).unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        let handoffs = |rt: &Runtime<State>| {
            rt.state
                .actions
                .iter()
                .filter(|action| matches!(action, Action::HandoffThread { .. }))
                .count()
        };
        assert_eq!(handoffs(&rt), 1);
        assert_eq!(rt.state.composer.text, "draft");
        let off = |rt: &Runtime<State>| {
            rt.elements()
                .iter()
                .find(|e| e.key.as_deref() == Some(compact))
                .is_some_and(|e| e.disabled)
        };
        assert!(off(&rt));
        // Nor while a fork is under way.
        rt.update(|s, _| s.handoff_is_fork = true);
        rt.frame(0.0);
        assert!(off(&rt));
        rt.update(|s, _| {
            s.handoff_in_flight = None;
            s.handoff_is_fork = false;
            s.messages
                .push(json!({"role":"assistant","origin":"compact","running":true}));
        });
        rt.frame(0.0);
        assert!(off(&rt));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(handoffs(&rt), 1);
        // Once it has finished the server has nothing left to compact: only Retry is left.
        rt.update(|s, _| s.messages[1]["running"] = json!(false));
        rt.frame(0.0);
        assert!(rt.find(compact).is_none());
        assert!(rt.find("retry-t").is_some());
        // A reply under way disables it as well.
        let mut rt = render(&personal, FULL);
        rt.update(|s, _| s.running = true);
        rt.frame(0.0);
        assert!(off(&rt));

        // Usage and the Bot's access settings open without touching the run or the draft.
        let mut rt = render(&personal, LIMIT);
        let (x, y) = rt.find(usage).unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.state.usage_shown());
        let mut rt2 = render(&personal, CAP);
        let (x, y) = rt2.find(access).unwrap();
        rt2.pointer_down(x, y);
        rt2.pointer_up(x, y);
        rt2.frame(0.0);
        assert_eq!(
            rt2.state.bot_details.tab,
            Some(super::super::bot_details::Tab::Access)
        );
        for rt in [&rt, &rt2] {
            assert_eq!(rt.state.composer.text, "draft");
            assert!(rt.state.actions.iter().all(|action| !action.is_mutation()));
        }
    }

    #[test]
    fn recovery_opens_the_actual_provider_on_the_right_node_without_replaying() {
        let state = State {
            ready: true,
            selected: Some("helper".into()),
            bots: vec![json!({"id":"helper","provider":"codex","computer":"studio"})],
            composer: TextEdit::new("unsent draft"),
            messages: vec![
                json!({
                    "role":"assistant","task_id":"job","failed":true,"retryable":false,
                    "run":{"provider":"claude","vendor":"relay"},
                    "text":tr("模型供应商拒绝了这次请求，到设置的模型供应商页检查 API Key 和模型")
                }),
                json!({"role":"approval","id":"pending"}),
            ],
            ..Default::default()
        };
        let mut rt = Runtime::new(state, failed_turn, (640.0, 400.0), Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(rt.find("retry-job").is_none());
        let (x, y) = rt.find("open-models-error-job").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        let s = &rt.state;
        assert_eq!(s.panel.as_deref(), Some("providers"));
        assert_eq!(s.providers_computer.as_deref(), Some("studio"));
        assert_eq!(s.edits["providers-open"].text, "relay");
        assert_eq!(s.composer.text, "unsent draft");
        assert_eq!(s.messages[1]["id"], "pending");
        assert!(s.actions.iter().all(|action| !action.is_mutation()));
        assert!(s.actions.iter().any(|action| matches!(action, Action::ReadPanel(path) if path == "/providers?computer=studio")));
    }

    #[test]
    fn members_get_the_recorded_machine_and_an_admin_handoff_for_provider_errors() {
        let failure = "执行设备上的 CLI 未通过身份验证，请在「模型供应商」检查该设备的登录状态";
        for end in [false, true] {
            let mut message = json!({"id":"1","role":"assistant","task_id":"test","failed":true,
                "retryable":true,"run":{"execution_node":"server"}});
            message[if end { "end_note" } else { "text" }] = json!(failure);
            let s = State {
                selected: Some("helper".into()),
                ready: true,
                bots: vec![json!({"id":"helper","team":{"role":"member"},"computer":"other"})],
                messages: vec![message],
                ..Default::default()
            };
            let device = execution_device(&s, &s.bots[0], "server");
            let expected = genmubot_client_core::i18n::t(
                "请管理员在「{0}」{1}。",
                &[&device, &tr("检查 CLI 登录")],
            );
            let mut rt = Runtime::new(s, failed_turn, (390., 660.), Env::new(false, 1.));
            rt.frame(0.);
            assert!(rt.find("open-models-error-test").is_none());
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| e.text.as_deref() == Some(&expected))
            );
            assert!(
                provider_handoff(
                    &rt.state,
                    rt.state.bots.first(),
                    &rt.state.messages[0],
                    "Timeout"
                )
                .is_none()
            );
        }
    }

    #[test]
    fn the_admin_handoff_follows_the_recorded_failure_over_stale_cli_text() {
        let s = State::default();
        let bot = json!({"id":"helper","team":{"role":"member"},"computer":"other"});
        let mut turn = json!({"failure_code":"api_key_refused","run":{"execution_node":"server"}});
        let stale = "Cannot launch codex; install the official CLI";
        let device = execution_device(&s, &bot, "server");
        assert_eq!(
            provider_handoff(&s, Some(&bot), &turn, stale),
            Some(genmubot_client_core::i18n::t(
                "请管理员在「{0}」{1}。",
                &[&device, &tr("检查 API Key")],
            ))
        );
        turn["failure_code"] = json!("rate_limited");
        assert!(provider_handoff(&s, Some(&bot), &turn, stale).is_none());
    }

    #[test]
    fn recovery_keeps_the_device_and_action_inside_a_narrow_reply() {
        let name = "MacStudio-Operations-Second-Floor";
        let mut s = State {
            ready: true,
            bots_loaded: true,
            selected: Some("helper".into()),
            bots: vec![json!({"id":"helper","provider":"codex"})],
            messages: vec![json!({
                "role":"assistant","task_id":"mobile","failed":true,"retryable":true,
                "run":{"provider":"codex","execution_node":"studio"},
                "text":tr("执行设备上的 CLI 未通过身份验证，请在「模型供应商」检查该设备的登录状态")
            })],
            ..Default::default()
        };
        s.panel_cache.insert(
            "/computers".into(),
            json!({"computers":[{"id":null},{"id":"studio","name":name}]}),
        );
        s.widgets.reply_room.set(160.);
        let mut rt = Runtime::new(s, failed_turn, (218.0, 700.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let [bx, by, bw, bh] = rt.presented("message-bubble").unwrap().0;
        for key in [
            "retry-mobile",
            "open-models-error-mobile",
            "ask-cat-error-mobile",
        ] {
            let [x, y, w, h] = rt.presented(key).unwrap().0;
            assert!(x >= bx && x + w <= bx + bw + 1., "{key}");
            assert!(y >= by && y + h <= by + bh + 1., "{key}");
        }
        let all = rt.elements();
        let device = all
            .iter()
            .find(|e| e.text.as_deref() == Some(name))
            .unwrap();
        assert_eq!(device.label.as_deref(), Some(name));
        assert!(device.help.is_none());
        let [left, _, width, height] = device.rect;
        assert!(left >= bx && left + width <= bx + bw + 1. && height > 22.0);
    }

    #[test]
    fn provider_recovery_respects_the_recorded_device_after_a_move() {
        for (recorded, current, expected, label) in [
            ("studio", None, Some("studio"), "Mac Studio".into()),
            ("server", Some("studio"), None, tr("当前工作台")),
        ] {
            let mut s = State {
                ready: true,
                selected: Some("helper".into()),
                bots: vec![json!({"id":"helper","provider":"codex","computer":current})],
                messages: vec![json!({
                    "role":"assistant", "task_id":"moved", "failed":true,
                    "run":{"provider":"claude","execution_node":recorded},
                    "text":tr("执行设备上的 CLI 未通过身份验证，请在「模型供应商」检查该设备的登录状态")
                })],
                ..Default::default()
            };
            s.panel_cache.insert(
                "/computers".into(),
                json!({"computers":[{"id":null},{"id":"studio","name":"Mac Studio"}]}),
            );
            for node in [None, Some("studio")] {
                s.panel_cache.insert(
                    crate::model::providers_on(node),
                    json!({
                        "providers":[{"id":"claude","signed_in":true}]
                    }),
                );
            }
            let mut rt = Runtime::new(s, failed_turn, (365.0, 450.0), Env::new(false, 1.0));
            rt.frame(0.0);
            let (x, y) = rt.find("open-models-error-moved").unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.0);
            assert_eq!(rt.state.providers_computer.as_deref(), expected);
            assert!(rt.state.providers_data().is_null());
            assert!(
                rt.state
                    .panel_cache
                    .contains_key(&crate::model::providers_on(current))
            );
            assert_eq!(rt.state.edits["providers-open"].text, "claude");
            assert_eq!(rt.state.bots[0]["computer"], json!(current));
            assert!(rt.state.actions.iter().all(|a| !a.is_mutation()));
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| e.label.as_deref().is_some_and(|v| v.contains(&label)))
            );
        }
    }

    #[test]
    fn offline_node_opens_access_without_moving_the_bot_or_replaying_the_turn() {
        let state = State {
            ready: true,
            selected: Some("helper".into()),
            bots: vec![json!({"id":"helper","computer":"studio"})],
            composer: TextEdit::new("draft"),
            messages: vec![json!({
                "role":"assistant","task_id":"offline","failed":true,"retryable":true,
                "text":genmubot_client_core::i18n::t_server("选的电脑不在线，这段运行没有开始。")
            })],
            ..Default::default()
        };
        let mut rt = Runtime::new(state, failed_turn, (640.0, 400.0), Env::new(false, 1.0));
        rt.frame(0.0);
        let (x, y) = rt.find("open-node-error-offline").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(
            rt.state.bot_details.tab,
            Some(super::super::bot_details::Tab::Access)
        );
        assert_eq!(rt.state.composer.text, "draft");
        assert!(rt.state.actions.iter().all(|action| !action.is_mutation()));
    }

    #[test]
    fn permission_notice_keeps_the_reason_and_only_opens_access_for_an_editor() {
        let state = State {
            ready: true,
            selected: Some("helper".into()),
            bots: vec![json!({"id":"helper","team":{"role":"member"}})],
            composer: TextEdit::new("draft"),
            messages: vec![json!({
                "role":"system","task_id":"limited","notice":true,
                "execution_permission":true,"text":"Write denied"
            })],
            ..Default::default()
        };
        let mut rt = Runtime::new(state, failed_turn, (640.0, 400.0), Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(rt.find("system-notice").is_some());
        assert!(rt.find("open-access-error-limited").is_none());
        rt.update(|s, _| s.bots[0]["team"]["role"] = json!("admin"));
        rt.frame(0.0);
        let (x, y) = rt.find("open-access-error-limited").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(
            rt.state.bot_details.tab,
            Some(super::super::bot_details::Tab::Access)
        );
        assert_eq!(rt.state.composer.text, "draft");
        assert!(rt.state.actions.iter().all(|action| !action.is_mutation()));
    }

    #[test]
    fn a_long_refusal_wraps_inside_its_card_and_claudes_own_rules_offer_no_access_page() {
        const TIER: &str = "引擎拒绝了这一步。只读的 Bot 要在 Bot 设置里把「文件」调高才能改文件、跑命令；服务器数据、密钥和别人的文件一直受保护，调高也不行；卡片上没允许的一步也会这样。";
        for (message, access) in [
            (TIER, true),
            ("当前文件权限不允许这一步，所以没有做。", true),
            (super::CLAUDE_DENIED, false),
            (super::NOT_ALLOWED, false),
        ] {
            for width in [320.0, 640.0, 1000.0] {
                let state = State {
                    ready: true,
                    selected: Some("helper".into()),
                    bots: vec![json!({"id":"helper","team":{"role":"admin"}})],
                    messages: vec![json!({
                        "role":"system","task_id":"t","notice":true,"execution_permission":true,
                        "text":format!("Bash\u{2003}{}", genmubot_client_core::i18n::t_server(message))
                    })],
                    ..Default::default()
                };
                let mut rt = Runtime::new(state, failed_turn, (width, 400.0), Env::new(false, 1.0));
                rt.frame(0.0);
                assert_eq!(
                    rt.find("open-access-error-t").is_some(),
                    access,
                    "{message}"
                );
                let elements = rt.elements();
                let words = elements
                    .iter()
                    .find(|el| el.key.as_deref() == Some("system-notice"))
                    .unwrap()
                    .rect;
                assert!(
                    words[0] + words[2] <= width.min(640.0),
                    "{width}: {words:?}"
                );
            }
        }
    }

    #[test]
    fn failure_codes_win_over_stale_wording_and_unknown_codes_are_compatible() {
        let saved = |code: &str| serde_json::json!({"failure_code":code});
        let old = "这个模型还没有登录，或登录已经失效";
        assert_eq!(
            provider_action(failure_code(Some(&saved("api_key_refused")), old)),
            Some(tr("检查 API Key"))
        );
        assert_eq!(
            provider_action(failure_code(Some(&saved("cli_missing")), old)),
            Some(tr("安装 CLI"))
        );
        assert_eq!(
            provider_action(failure_code(Some(&saved("rate_limited")), old)),
            None
        );
        assert_eq!(
            provider_action(failure_code(Some(&saved("future_code")), old)),
            Some(tr("检查 CLI 登录"))
        );
    }

    #[test]
    fn recovery_keeps_transient_errors_and_member_permissions_separate_from_setup() {
        for (cause, label) in [
            ("Cannot launch codex; install the official CLI", "安装 CLI"),
            ("这个模型的程序还没装好", "安装 CLI"),
            (
                "模型供应商拒绝了这次请求，可能是 API Key 失效，或不能用这个模型",
                "检查 API Key",
            ),
            ("这个模型还没有登录，或登录已经失效", "检查 CLI 登录"),
            (
                "还没给 DeepSeek 填 API Key，到设置的模型供应商页填上再发消息",
                "检查 API Key",
            ),
            (
                "执行设备上的 CLI 未通过身份验证，请在「模型供应商」检查该设备的登录状态",
                "检查 CLI 登录",
            ),
            ("无法确认这台 Mac 的 Codex 订阅登录。", "检查 CLI 登录"),
        ] {
            assert_eq!(provider_action(failure_code(None, cause)), Some(tr(label)));
            assert_eq!(
                provider_action(failure_code(
                    None,
                    &genmubot_client_core::i18n::t_server(cause)
                )),
                Some(tr(label))
            );
        }
        for cause in [
            "模型的额度用完了或请求太频繁，过一会儿再试",
            "连不上模型服务，检查网络后重试",
            "模型供应商服务暂时异常，请稍后重试或切换其他模型",
        ] {
            assert!(provider_action(failure_code(None, &tr(cause))).is_none());
        }
        let mut s = State {
            ready: true,
            boot: json!({"team":{"admin":false}}),
            selected: Some("helper".into()),
            bots: vec![json!({"id":"helper","provider":"codex","team":{"role":"member"}})],
            ..Default::default()
        };
        assert!(
            recovery_button(
                &s,
                &crate::theme::kit(false),
                "Cannot launch codex",
                s.bots.first(),
                None
            )
            .is_none()
        );
        for cause in [
            "连接授权已过期，请重新连接这个应用。",
            TEAM_GITHUB[0],
            PERSONAL_GITHUB[0],
        ] {
            assert!(
                recovery_button(&s, &crate::theme::kit(false), cause, s.bots.first(), None)
                    .is_none()
            );
        }
        open_bot_providers(&mut s, None);
        assert!(s.panel.is_none() && s.actions.is_empty());
    }
}
