//! Whitelisted clickable guide pills emitted by the Cat assistant (`genmubot-cat-actions`).
use super::*;

/// Fenced code block language tag rendered as guide pills inside a Bot reply.
pub(super) const FENCE: &str = "genmubot-cat-actions";

const MAX_ACTIONS: usize = 3;
const MAX_LABEL_CHARS: usize = 60;
const MAX_PROMPT_CHARS: usize = 400;

/// Strict allowlist of in-app destinations a Cat guide pill may open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CatTarget {
    Models,
    Connectors,
    General,
    Appearance,
    Mail,
    Screen,
    Space,
    Market,
    NewWidget,
    NewBot,
    NewGroup,
    Account,
    DeveloperMode,
}

impl CatTarget {
    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "models" => Some(Self::Models),
            "connectors" => Some(Self::Connectors),
            "general" => Some(Self::General),
            "appearance" => Some(Self::Appearance),
            "mail" => Some(Self::Mail),
            "screen" => Some(Self::Screen),
            "space" => Some(Self::Space),
            "market" => Some(Self::Market),
            "new_widget" => Some(Self::NewWidget),
            "new_bot" => Some(Self::NewBot),
            "new_group" => Some(Self::NewGroup),
            "account" => Some(Self::Account),
            "developer_mode" => Some(Self::DeveloperMode),
            _ => None,
        }
    }

    fn icon(self) -> &'static rune::Icon {
        match self {
            Self::Models => &super::panels::icons::BOXES,
            Self::Connectors => &super::icons::GRID2_X2,
            Self::General => &super::icons::SLIDERS_HORIZONTAL,
            Self::Appearance => &super::panels::icons::PALETTE,
            Self::Mail => &super::panels::icons::MAIL,
            Self::Screen => &super::action_card::MONITOR,
            Self::Space => &super::panels::icons::FOLDER,
            Self::Market => &super::icons::STORE,
            Self::NewWidget => &super::icons::LAYOUT_DASHBOARD,
            Self::NewBot => &super::panels::icons::BOT,
            Self::NewGroup => &super::icons::USERS,
            Self::Account => &super::icons::CARD,
            Self::DeveloperMode => &super::icons::TERMINAL,
        }
    }
}

/// Safe, whitelisted actions a Cat guide pill can perform.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CatAction {
    Open { target: CatTarget, label: String },
    TryMain { prompt: String },
}

fn valid_label(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > MAX_LABEL_CHARS
        || trimmed.chars().any(char::is_control)
    {
        return None;
    }
    Some(trimmed.to_owned())
}

fn valid_prompt(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    let hidden = |c: char| {
        (c.is_control() && c != '\n')
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
    };
    if trimmed.is_empty()
        || trimmed.chars().count() > MAX_PROMPT_CHARS
        || trimmed.chars().any(hidden)
        || crate::composition::protected_chat_text(trimmed)
    {
        return None;
    }
    Some(trimmed.to_owned())
}

fn parse_one(item: &Value) -> Option<CatAction> {
    let obj = item.as_object()?;
    let kind = obj
        .get("type")
        .or_else(|| obj.get("action"))
        .or_else(|| obj.get("kind"))
        .and_then(Value::as_str)?;
    match kind {
        "open" => {
            let target = CatTarget::parse(obj.get("target").and_then(Value::as_str)?)?;
            let label = valid_label(obj.get("label").and_then(Value::as_str))?;
            Some(CatAction::Open { target, label })
        }
        "try_main" => {
            let prompt = valid_prompt(obj.get("prompt").and_then(Value::as_str))?;
            Some(CatAction::TryMain { prompt })
        }
        _ => None,
    }
}

/// Parses a `genmubot-cat-actions` JSON array into at most 3 valid whitelisted actions.
/// Invalid JSON or unrecognized/malformed entries are silently dropped.
pub(super) fn parse_cat_actions(raw: &str) -> Vec<CatAction> {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(parse_one)
        .take(MAX_ACTIONS)
        .collect()
}

fn main_bot_id(s: &State) -> Option<String> {
    let visible_non_cat = |bot: &&Value| {
        bot["hidden"] != true
            && bot["special"] != "cat"
            && !bot["members"].is_array()
            && !bot["team"].is_object()
            && bot["id"].as_str().is_some_and(|id| !id.is_empty())
    };
    s.bots
        .iter()
        .find(|bot| visible_non_cat(bot) && bot["main"] == true)
        .or_else(|| s.bots.iter().find(visible_non_cat))
        .and_then(|bot| bot["id"].as_str())
        .map(str::to_owned)
}

fn visible(s: &State, action: &CatAction) -> bool {
    match action {
        CatAction::Open { target, .. } => match target {
            CatTarget::Screen => s.team().is_none() && crate::capabilities::node_remote_screen(s),
            CatTarget::Account => super::sidebar::has_entry(s, "account"),
            CatTarget::Models => super::notice::manages_providers(s),
            CatTarget::NewGroup => super::room::can_create(s),
            CatTarget::Connectors
            | CatTarget::General
            | CatTarget::Appearance
            | CatTarget::Mail
            | CatTarget::Space
            | CatTarget::Market
            | CatTarget::NewWidget
            | CatTarget::NewBot
            | CatTarget::DeveloperMode => true,
        },
        CatAction::TryMain { .. } => main_bot_id(s).is_some(),
    }
}

fn execute(s: &mut State, action: &CatAction) {
    match action {
        CatAction::Open { target, .. } => match target {
            CatTarget::Models => {
                if visible(s, action) {
                    super::open_panel(s, "providers", Some("/providers"));
                }
            }
            CatTarget::Connectors => {
                super::market::sheet::open(s, super::market::sheet::APPS);
            }
            CatTarget::General => {
                super::panels::open(s, "settings", Some("/settings"));
            }
            CatTarget::Appearance => {
                super::panels::open(s, "appearance", None);
            }
            CatTarget::Mail => {
                super::panels::open(s, "mail", None);
            }
            CatTarget::Screen => {
                if s.team().is_none() && crate::capabilities::node_remote_screen(s) {
                    super::panels::screen::show(s);
                }
            }
            CatTarget::Space => {
                super::panels::close(s);
                super::island_dock::show_space(s);
            }
            CatTarget::Market => {
                let page = if s.team().is_none() {
                    super::market::sheet::ASSISTANTS
                } else {
                    super::market::sheet::TEMPLATES
                };
                super::market::sheet::open(s, page);
            }
            CatTarget::NewWidget => {
                super::panels::close(s);
                super::island_dock::open_new_widget(s);
            }
            CatTarget::NewBot => {
                super::sidebar::open_new_bot(s);
            }
            CatTarget::NewGroup => {
                if super::room::can_create(s) {
                    super::room::open(s, None);
                }
            }
            CatTarget::Account => {
                if visible(s, action) {
                    super::panels::open_account(s);
                }
            }
            CatTarget::DeveloperMode => {
                if !s.developer {
                    s.developer = true;
                } else {
                    super::panels::open(s, "settings", Some("/settings"));
                }
            }
        },
        CatAction::TryMain { prompt, .. } => {
            let Some(id) = main_bot_id(s) else {
                return;
            };
            if s.panel.is_some() {
                super::panels::close(s);
            }
            s.select_main(id.clone());
            if s.selected.as_ref() == Some(&id) && s.thread.is_none() {
                super::quick_action::ask(s, prompt, None);
            }
        }
    }
}

/// Renders a wrapping horizontal row of theme-styled guide pill buttons for a `genmubot-cat-actions`
/// block, or `None` when no valid visible actions remain.
pub(super) fn render(s: &State, k: &Kit, segment_index: usize, raw: &str) -> Option<El> {
    let actions: Vec<CatAction> = parse_cat_actions(raw)
        .into_iter()
        .filter(|action| visible(s, action))
        .collect();
    if actions.is_empty() {
        return None;
    }
    let mut strip = row()
        .key(format!("cat-actions-{segment_index}"))
        .flex_wrap()
        .gap(6.0)
        .pt(2.0);
    for (i, action) in actions.into_iter().enumerate() {
        // A model-generated label must never hide the request the click will send.
        let (glyph, label, displayed_target) = match &action {
            CatAction::Open {
                target: CatTarget::DeveloperMode,
                ..
            } => (
                CatTarget::DeveloperMode.icon(),
                tr(if s.developer {
                    "设置"
                } else {
                    "开启开发者模式"
                }),
                None,
            ),
            CatAction::Open { target, label } => (target.icon(), label.clone(), None),
            CatAction::TryMain { prompt } => {
                let target = main_bot_id(s)?;
                let name = s
                    .bots
                    .iter()
                    .find(|b| b["id"] == target)?
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| tr("主 Bot"));
                let send = genmubot_client_core::i18n::t("交给 {0}", &[&name]);
                (
                    &super::panels::icons::BOT,
                    format!("{send}\u{2003}{prompt}"),
                    Some(target),
                )
            }
        };
        let accent = displayed_target.is_some();
        let ink = if accent {
            k.c.text_accent
        } else {
            k.c.text_base
        };
        let glyph_ink = if accent {
            k.c.text_accent
        } else {
            k.c.icon_base
        };
        let radius = if accent {
            crate::theme::radius::MD
        } else {
            crate::theme::radius::PILL
        };
        let pill = super::conversation::goes_on_typing(s, row())
            .key(format!("cat-action-{segment_index}-{i}"))
            .role("button")
            .label(label.clone())
            .focusable(true)
            .focus_halo(k, radius)
            .min_h(28.0)
            .min_w(0.0)
            .py(5.0)
            .px(10.0)
            .gap(5.0)
            .center_y()
            .radius(radius)
            .fill(if accent {
                crate::theme::accent_wash(k, crate::theme::face_fill(k))
            } else {
                crate::theme::face_fill(k)
            })
            .border(
                0.5,
                if accent {
                    crate::theme::control_line(k, k.c.bg_accent.alpha(0.35))
                } else {
                    k.c.border_base
                },
            )
            .hover(crate::theme::key_hover(k))
            .press(k.c.pressed)
            .press_scale(0.96)
            .child(rune::icon(glyph, 13.0).color(glyph_ink).a11y_hidden())
            .child(
                text(label)
                    .font(font(k, 12.0, 500.0))
                    .color(ink)
                    .min_w(0.0)
                    .shrink()
                    .wrap_anywhere(),
            )
            .on_press(move |s: &mut State| {
                if displayed_target.is_some() && displayed_target != main_bot_id(s) {
                    s.error = Some(tr("找不到这个 Bot，请刷新后再试。"));
                    return;
                }
                execute(s, &action);
            });
        strip = strip.child(pill);
    }
    Some(strip)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};
    use serde_json::json;

    #[test]
    fn parse_cat_actions_parses_valid_caps_at_three_and_drops_invalid() {
        let raw = r#"[
            {"type": "open", "target": "models", "label": "打开模型设置"},
            {"type": "open", "target": "evil_shell", "label": "不要执行"},
            {"type": "exec", "cmd": "rm -rf /", "label": "坏动作"},
            {"type": "try_main", "label": "让主 Bot 试试", "prompt": "帮我做个天气挂件\n支持北京和东京"},
            {"type": "try_main", "label": "带控制字符", "prompt": "hello\u0000world"},
            {"type": "try_main", "label": "超长", "prompt": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},
            {"type": "open", "target": "new_widget", "label": "新建挂件"},
            {"type": "open", "target": "general", "label": "第四个会被截断"}
        ]"#;
        let parsed = parse_cat_actions(raw);
        assert_eq!(
            parsed,
            vec![
                CatAction::Open {
                    target: CatTarget::Models,
                    label: "打开模型设置".into(),
                },
                CatAction::TryMain {
                    prompt: "帮我做个天气挂件\n支持北京和东京".into(),
                },
                CatAction::Open {
                    target: CatTarget::NewWidget,
                    label: "新建挂件".into(),
                },
            ]
        );

        // Malformed JSON or non-array safely returns empty without panicking.
        assert!(parse_cat_actions("{not json").is_empty());
        assert!(parse_cat_actions(r#"{"type":"open","target":"models","label":"x"}"#).is_empty());
        assert!(parse_cat_actions("[]").is_empty());
    }

    #[test]
    fn try_main_shows_the_actual_request_and_sends_only_on_press() {
        let s = State {
            ready: true,
            backend_session: Some(1),
            bots: vec![
                json!({"id": "cat", "name": "小猫", "special": "cat"}),
                json!({"id": "helper", "name": "助手"}),
                json!({"id": "main-1", "name": "主助手", "main": true}),
            ],
            selected: Some("cat".into()),
            ..State::default()
        };
        const RAW: &str =
            r#"[{"type": "try_main", "label": "让主 Bot 试试", "prompt": "帮我写个日报挂件"}]"#;
        let mut rt = Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                render(s, &k, 0, RAW).unwrap_or_else(el)
            },
            (480.0, 120.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.elements().iter().any(|e| {
            e.label
                .as_deref()
                .is_some_and(|label| label.contains("帮我写个日报挂件") && label.contains("主助手"))
        }));
        assert!(
            !rt.state
                .actions
                .iter()
                .any(|a| matches!(a, Action::Send { .. }))
        );
        let (x, y) = rt
            .find("cat-action-0-0")
            .expect("try_main pill should render");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);

        assert_eq!(rt.state.selected.as_deref(), Some("main-1"));
        assert!(rt.state.composer.text.is_empty());
        assert!(rt.state.actions.iter().any(|a| matches!(
            a, Action::Send { bot, thread: None, sent, .. }
                if bot == "main-1" && sent == "帮我写个日报挂件"
        )));
    }

    #[test]
    fn developer_action_names_its_effect() {
        const RAW: &str = r#"[{"type":"open","target":"developer_mode","label":"Read more"}]"#;
        let mut rt = Runtime::new(
            State {
                developer: false,
                ..State::default()
            },
            |s, _| render(s, &crate::theme::kit(false), 0, RAW).unwrap(),
            (480.0, 120.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        for label in [tr("开启开发者模式"), tr("设置")] {
            assert!(rt.elements().iter().any(|e| {
                e.key.as_deref() == Some("cat-action-0-0")
                    && e.label.as_deref() == Some(label.as_str())
            }));
            let (x, y) = rt.find("cat-action-0-0").unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.0);
            assert!(rt.state.developer);
        }
        assert_eq!(rt.state.panel.as_deref(), Some("settings"));
    }

    #[test]
    fn open_target_opens_panel_and_hides_screen_in_team_mode() {
        const RAW: &str = r#"[
            {"type": "open", "target": "general", "label": "通用设置"},
            {"type": "open", "target": "screen", "label": "远程屏幕"}
        ]"#;

        // Personal mode: both pills render; clicking general opens settings, clicking screen opens screen.
        let personal = State {
            ready: true,
            ..State::default()
        };
        let mut rt = Runtime::new(
            personal,
            |s, _| {
                let k = crate::theme::kit(false);
                render(s, &k, 0, RAW).unwrap_or_else(el)
            },
            (480.0, 120.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let (gx, gy) = rt.find("cat-action-0-0").expect("general pill");
        assert!(
            rt.find("cat-action-0-1").is_some(),
            "screen pill visible in personal mode"
        );
        rt.pointer_down(gx, gy);
        rt.pointer_up(gx, gy);
        rt.frame(0.0);
        assert_eq!(rt.state.panel.as_deref(), Some("settings"));

        let (sx, sy) = rt.find("cat-action-0-1").expect("screen pill");
        rt.pointer_down(sx, sy);
        rt.pointer_up(sx, sy);
        rt.frame(0.0);
        assert_eq!(rt.state.panel.as_deref(), Some(super::panels::screen::PAGE));

        // Team mode: screen pill is hidden/skipped.
        let team = State {
            ready: true,
            boot: json!({"team": {"company": "acm12345678", "admin": false}}),
            ..State::default()
        };
        let mut team_rt = Runtime::new(
            team,
            |s, _| {
                let k = crate::theme::kit(false);
                render(s, &k, 0, RAW).unwrap_or_else(el)
            },
            (480.0, 120.0),
            Env::new(false, 1.0),
        );
        team_rt.frame(0.0);
        assert!(team_rt.find("cat-action-0-0").is_some());
        assert!(
            team_rt.find("cat-action-0-1").is_none(),
            "screen pill must be hidden in team mode"
        );
    }

    #[test]
    fn the_models_target_opens_the_main_computers_page_and_asks_for_the_others_once() {
        let mut s = State {
            ready: true,
            providers_computer: Some("studio".into()),
            ..State::default()
        };
        let models = CatAction::Open {
            target: CatTarget::Models,
            label: "模型".into(),
        };
        execute(&mut s, &models);
        assert_eq!(s.panel.as_deref(), Some("providers"));
        assert_eq!(s.providers_computer, None);
        let computers = |a: &&Action| matches!(a, Action::ReadPanel(p) if p == "/computers");
        assert_eq!(s.actions.iter().filter(computers).count(), 1);
    }

    #[test]
    fn try_main_excludes_shared_team_bots_and_new_group_requires_two_choosable_bots() {
        let mut s = State {
            ready: true,
            bots: vec![
                json!({"id": "cat", "name": "小猫", "special": "cat"}),
                json!({"id": "team-1", "name": "公司公共 Bot", "team": {"role": "member"}}),
            ],
            ..State::default()
        };
        assert_eq!(
            main_bot_id(&s),
            None,
            "try_main fallback must never pick a shared Team Bot"
        );
        let try_main = CatAction::TryMain {
            prompt: "私人问题".into(),
        };
        assert!(!visible(&s, &try_main));

        let new_group = CatAction::Open {
            target: CatTarget::NewGroup,
            label: "新建协作".into(),
        };
        assert!(
            !visible(&s, &new_group),
            "new_group must be hidden with fewer than 2 choosable bots"
        );
        execute(&mut s, &new_group);
        assert_eq!(
            s.panel, None,
            "new_group execute must no-op when can_create is false"
        );

        s.bots.push(json!({"id": "personal-1", "name": "助手 A"}));
        assert_eq!(main_bot_id(&s).as_deref(), Some("personal-1"));
        assert!(visible(&s, &try_main));
        assert!(!visible(&s, &new_group));
        s.bots.push(json!({"id":"personal-2","name":"B"}));
        assert!(
            visible(&s, &new_group),
            "new_group becomes visible once at least 2 choosable bots exist"
        );
        execute(&mut s, &new_group);
        assert_eq!(s.panel.as_deref(), Some("room"));
    }
}
