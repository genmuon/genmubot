mod effort;
mod picker;

use super::super::menu::Menu;
use super::{line_action, note, tr};
use crate::composition::models;
use crate::model::{
    Action, CatalogueRead, JsonExt, ModelChangeStatus, ModelTarget, NODE_API_UPGRADE, State,
    node_catalogue_needs_api_upgrade,
};
use crate::theme::FocusHalo as _;
use rune::{Color, El, col, el, icon, row, text};
use rune_kit::Kit;
use serde_json::{Value, json};

pub(super) fn about(s: &State, k: &Kit) -> El {
    let machine = s.panel_cache.get("/settings").unwrap_or(&Value::Null);
    let backend = machine["version"].as_str().unwrap_or_default();
    let server_version = backend
        .split_once(" (")
        .map_or(backend, |(version, _)| version);
    let version = option_env!("GENMUBOT_DESKTOP_VERSION")
        .or((!server_version.is_empty()).then_some(server_version))
        .unwrap_or("—");
    let value = |line: &str| {
        text(line.to_owned())
            .font(crate::theme::font(k, 13.0, 400.0))
            .color(k.c.text_muted)
    };
    let mut rows = vec![super::settings_row("版本号", value(version), k)];
    // The client and its primary server update apart, so name the server's version too; an
    // admin's team server has its own page in Company.
    let server = machine["build"]["version"].as_str().filter(|_| {
        option_env!("GENMUBOT_DESKTOP_VERSION").is_some() && !s.hooks.session().is_team_admin(s)
    });
    rows.extend(server.map(|server| super::settings_row("主服务器", value(server), k)));
    rows.push(super::settings_row(
        "开源协议",
        crate::theme::Button::new("GNU AGPL-3.0")
            .compact()
            .variant(rune_kit::ButtonVariant::Ghost)
            .on_press(|s: &mut State| {
                s.dispatch(Action::OpenUrl(
                    "https://github.com/genmuon/genmubot/blob/main/LICENSE".into(),
                ));
            })
            .build(k)
            .key("about-license")
            .role("link"),
        k,
    ));
    col()
        .w_full()
        .gap(16.0)
        .child(super::list(k, rows))
        .child(history(s, k))
}

fn history(s: &State, k: &Kit) -> El {
    let language = genmubot_client_core::i18n::current();
    let Some((latest, older)) = crate::view::release_history().split_first() else {
        return el();
    };
    let version_card = |(version, day, lines): &crate::view::Release| {
        let head = row()
            .w_full()
            .gap(8.0)
            .child(
                text(version.clone())
                    .role("heading")
                    .font(crate::theme::font(k, 13.0, 500.0))
                    .color(k.c.text_base)
                    .grow(1.0),
            )
            .child(
                text(
                    chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d")
                        .map_or_else(|_| day.clone(), |day| crate::view::day(s, day)),
                )
                .font(crate::theme::font(k, 12.0, 400.0))
                .color(k.c.text_muted),
            );
        let block = col().w_full().px(10.0).py(8.0).gap(4.0).child(head);
        block.children(crate::view::update::release_history_rows(
            k, lines, language,
        ))
    };
    let section = col().w_full().gap(8.0).child(
        super::section(k, "更新历史", None, [version_card(latest)]).key("about-history-list"),
    );
    if older.is_empty() {
        return section;
    }
    let open = s.edits.contains_key(OLDER);
    section.child(crate::view::disclosure(
        k,
        "about-history-older",
        text(tr("更早的版本"))
            .font(crate::theme::font(k, 13.0, 500.0))
            .color(k.c.text_base),
        None,
        open,
        |s| {
            s.toggle_edit_flag(OLDER);
        },
        move || {
            let mut list = col().w_full().gap(4.0);
            for (index, version) in older.iter().enumerate() {
                if index > 0 {
                    list = list.child(crate::theme::hairline(k));
                }
                list = list.child(version_card(version).px(0.0));
            }
            list
        },
    ))
}

const OLDER: &str = "about-history-older";

#[derive(Default)]
pub(crate) struct ModelMenuState {
    pub(crate) target: Option<String>,
    /// None opens the current provider on entry. An empty key closes every group.
    expanded: Option<String>,
    effort_preview: Option<f32>,
    /// A Bot-wide model choice waiting for confirmation: its name and the change.
    pub(crate) asked: Option<(String, Value)>,
    /// The level last let go at, written and not yet back on the Bot.
    effort_pending: Option<String>,
}

impl ModelMenuState {
    pub(crate) fn model_saved(&mut self) {
        self.effort_pending = None;
    }
}

/// The chip the open model menu hangs from, named by the chip's own key: a lone Bot's chip stays
/// one element across Bots and reports where it is drawn only when that moves.
pub(in crate::view) fn model_anchor(s: &State) -> Option<String> {
    s.model_menu
        .target
        .as_ref()
        .map(|_| "composer-model".to_owned())
}

struct NamedModel {
    bot_id: String,
    provider: Option<String>,
    vendor: Option<String>,
    model: Option<String>,
    label: Option<(String, String)>,
}

/// The working Bot's model and its source mark. Until a run is known, follow the
/// same conversation selection as the animated portrait.
pub(in crate::view) fn reply_model(
    s: &State,
    bot: &Value,
    run: Option<&Value>,
) -> Option<(String, String)> {
    if bot["members"].is_array() {
        return None;
    }
    let (setting, source) = match run {
        Some(run) => (run, run),
        None => portrait_model(s, bot)?,
    };
    let bot_id = bot["id"].as_str().unwrap_or_default();
    let provider = source["provider"].as_str();
    let vendor = source["vendor"].as_str();
    let model = setting["model"].as_str();
    let known = NAMED.with_borrow(|named| {
        let known = named.iter().find(|n| {
            n.bot_id == bot_id
                && n.provider.as_deref() == provider
                && n.vendor.as_deref() == vendor
                && n.model.as_deref() == model
        });
        known.map(|n| n.label.clone())
    });
    if let Some(label) = known {
        return label;
    }
    let label = named(s, bot, setting, source);
    let entry = NamedModel {
        bot_id: bot_id.to_owned(),
        provider: provider.map(str::to_owned),
        vendor: vendor.map(str::to_owned),
        model: model.map(str::to_owned),
        label: label.clone(),
    };
    NAMED.with_borrow_mut(|named| named.push(entry));
    label
}

thread_local! {
    /// Model labels shared by active tasks and room members in the current view.
    static NAMED: std::cell::RefCell<Vec<NamedModel>> = std::cell::RefCell::default();
}

/// Before a view: the Bot's setting or the model lists may have changed since the last.
pub(in crate::view) fn begin() {
    NAMED.with(|named| named.borrow_mut().clear());
}

fn named(s: &State, bot: &Value, setting: &Value, origin: &Value) -> Option<(String, String)> {
    let provider = origin["provider"].as_str().unwrap_or("codex");
    let source = origin["vendor"].as_str().unwrap_or(provider).to_owned();
    let mut chosen = bot.clone();
    chosen["provider"] = origin["provider"].clone();
    chosen["vendor"] = origin["vendor"].clone();
    chosen["model"] = setting["model"].clone();
    let groups = catalogue(s, &chosen, s.catalogue(bot["id"].as_str()));
    let current = models::current(&chosen, &groups);
    let name = current["name"].as_str().unwrap_or("");
    let name = if name.is_empty() || name == tr("默认") {
        groups
            .iter()
            .find(|group| group["key"] == source.as_str())
            .and_then(|group| group["name"].as_str())
            .unwrap_or(match source.as_str() {
                "codex" => "Codex",
                "claude" => "Claude",
                "cursor" => "Grok Build",
                "antigravity" => "Antigravity",
                "opencode" => "OpenCode",
                "gemini" => "Gemini",
                "google" => "Google",
                "vertex" => "Google Vertex AI",
                other => other,
            })
            .to_owned()
    } else {
        short_model(name).to_owned()
    };
    Some((source, name))
}

/// A model's name up to its version, like the model menu shows it: no release date
/// (deepseek4.1flash-1017, gpt-4o-2024-08-06) and no tag after it (-preview, -latest);
/// a leading Claude goes, its mark says it.
fn short_model(name: &str) -> &str {
    let mut name = name
        .strip_prefix("Claude ")
        .or_else(|| name.strip_prefix("claude-"))
        .unwrap_or(name);
    let mut dated = false;
    loop {
        let Some(at) = name.rfind(['-', '_', '@', ' ']) else {
            return name;
        };
        let tail = &name[at + 1..];
        let tag = ["preview", "latest", "exp", "experimental", "beta", "alpha"]
            .iter()
            .any(|word| tail.eq_ignore_ascii_case(word));
        // A month or day: two digits after more digits, or after a day already taken off.
        let date_part = tail.len() == 2
            && (dated
                || name[..at].rsplit(['-', '_']).next().is_some_and(|p| {
                    p.len() <= 4 && !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())
                }));
        dated = date_part;
        let stamp = tail.bytes().all(|b| b.is_ascii_digit()) && (tail.len() >= 4 || date_part);
        if at == 0 || !(tag || stamp) {
            return name;
        }
        name = &name[..at];
    }
}

#[test]
fn a_model_shows_up_to_its_version() {
    for (full, short) in [
        ("deepseek4.1flash-1017", "deepseek4.1flash"),
        ("gpt-4o-2024-08-06", "gpt-4o"),
        ("claude-opus-5-5", "opus-5-5"),
        ("Claude Opus 5.5", "Opus 5.5"),
        ("claude-sonnet-4-5-20250929", "sonnet-4-5"),
        ("gpt 6.2sol", "gpt 6.2sol"),
        ("qwen3-235b", "qwen3-235b"),
        ("gemini-2.5-pro-preview-05-06", "gemini-2.5-pro"),
        ("gemini-3-flash-preview", "gemini-3-flash"),
        ("gpt-5-latest", "gpt-5"),
        ("Gemini 2.0 Flash Exp", "Gemini 2.0 Flash"),
    ] {
        assert_eq!(short_model(full), short, "{full}");
    }
}

/// A team member's or team Bot's list is the company's ([`models::company_groups`]); anyone
/// else's is their own engines and keys.
fn catalogue(s: &State, bot: &Value, data: &Value) -> Vec<Value> {
    let vendors = if bot["computer"].is_string() && node_catalogue_needs_api_upgrade(data) {
        &[][..]
    } else {
        data["vendors"].as_array().map_or(&[][..], Vec::as_slice)
    };
    if data["company"] == true {
        return models::company_groups(vendors);
    }
    if !s.moves_bots() {
        return Vec::new();
    }
    let providers = data["providers"].as_array().or_else(|| data.as_array());
    let providers = providers.map_or(&[][..], Vec::as_slice);
    if crate::model::machine_cli_subscriptions(data) {
        models::machine_groups(bot, providers, vendors)
    } else if data["isolated_primary"] == true {
        models::node_api_groups(bot, providers, vendors)
    } else {
        models::groups(bot, providers, vendors)
    }
}

fn missing_gemini_source(bot: &Value, data: &Value) -> bool {
    data["company"] != true
        && bot["provider"] == "gemini"
        && (!bot["vendor"].is_string()
            || data["vendors"].as_array().is_some_and(|vendors| {
                !vendors
                    .iter()
                    .any(|v| v["id"] == bot["vendor"] && models::vendor_has_credentials(v))
            }))
}

fn missing_node_model(bot: &Value, data: &Value, groups: &[Value]) -> bool {
    bot["computer"].is_string()
        && data["providers"].is_array()
        && (bot["vendor"].is_string() || data["isolated_primary"] == true)
        && !groups
            .iter()
            .any(|group| group["vendor"] == bot["vendor"] && group["provider"] == bot["provider"])
}

pub(super) fn effort_name(level: Option<&str>) -> String {
    tr(match level {
        None => "默认",
        Some("none") => "关",
        Some("minimal") => "最低",
        Some("low") => "低",
        Some("medium") => "中",
        Some("high") => "高",
        Some("xhigh") => "超高",
        Some("max") => "最高",
        Some("ultra") => "极限",
        Some(other) => other,
    })
}

fn open_bot(s: &State) -> Option<&Value> {
    s.bots
        .iter()
        .find(|bot| bot["id"].as_str() == s.selected.as_deref())
}

pub(in crate::view) fn model_target(s: &State, target: Option<&str>) -> Option<Value> {
    let selected = open_bot(s).filter(|bot| !crate::model::chat_only(bot))?;
    let bot = if selected["members"].is_array() {
        crate::view::room::commander(s, selected).filter(|lead| !crate::model::chat_only(lead))?
    } else {
        selected
    };
    target
        .is_none_or(|id| bot["id"] == id)
        .then(|| with_tab_model(s, bot))
}

/// A tab other than the main conversation, in a bot's own chat, runs on the model it picked.
fn tab_of(s: &State, bot: &Value) -> Option<String> {
    s.thread.clone().filter(|thread| {
        !thread.is_empty()
            && bot["id"].as_str() == s.selected.as_deref()
            && bot["members"].is_null()
            && bot["team"].is_null()
    })
}

fn company_choice<'a>(s: &'a State, bot: &'a Value) -> Option<&'a Value> {
    let conversation = &s.company_conversation_model;
    let matches = conversation.is_object()
        && conversation["bot"].as_str() == s.selected.as_deref()
        && conversation["bot"] == bot["id"]
        && (bot["team"].is_object()
            || conversation["thread"].as_str() == Some(s.thread.as_deref().unwrap_or_default()));
    let chosen = if matches {
        conversation
    } else {
        &bot["company_model"]
    };
    chosen.is_object().then_some(chosen)
}

fn tab_choice<'a>(s: &'a State, bot: &Value) -> Option<&'a Value> {
    let thread = tab_of(s, bot)?;
    s.threads
        .iter()
        .find(|tab| tab["id"] == thread.as_str())
        .map(|tab| &tab["model"])
        .filter(|model| model.is_object())
}

/// The model and its source. A personal tab only overrides the model within the Bot's source.
pub(crate) fn portrait_model<'a>(s: &'a State, bot: &'a Value) -> Option<(&'a Value, &'a Value)> {
    if let Some(chosen) = company_choice(s, bot) {
        return (chosen["available"] == true).then_some((chosen, chosen));
    }
    let selected = s.selected.as_deref().is_some_and(|id| bot["id"] == id);
    let model = selected
        .then(|| tab_choice(s, bot))
        .flatten()
        .unwrap_or(bot);
    Some((model, bot))
}

fn with_tab_model(s: &State, bot: &Value) -> Value {
    let mut display = bot.clone();
    if let Some(chosen) = company_choice(s, bot) {
        if chosen["available"] == true {
            for field in ["provider", "vendor", "model", "effort", "speed"] {
                display[field] = chosen[field].clone();
            }
        }
        display["shown_company_model"] = chosen.clone();
    } else if let Some(picked) = tab_choice(s, bot) {
        for key in ["model", "effort", "speed"] {
            display[key] = picked[key].clone();
        }
    }
    if !s.pending_composer_speeds.is_empty()
        && let Some((target, _)) =
            s.model_operation(&model_action(s, &display, &json!({"speed":null})))
        && let Some(speed) = s.pending_composer_speeds.get(&target)
    {
        display["speed"] = json!(speed);
    }
    display
}

pub(in crate::view) fn model_chips(s: &State, k: &Kit, narrow: bool) -> El {
    // A catalogue refresh can fill in the model name and effort while typing.
    // Keep the same label slot when the editor moves above the toolbar.
    let show_label =
        !narrow || s.composer_options_open || crate::view::island_dock::window_width(s) >= 400.0;
    let fit = |chip: El| {
        if show_label {
            chip.w(crate::theme::line(k, 146.0).min(164.0))
        } else {
            chip
        }
    };
    const NARROW_MODEL_CHIP: f32 = 40.0;
    let chip_h = if narrow {
        NARROW_MODEL_CHIP
    } else {
        MODEL_CHIP
    };
    let Some(selected) = open_bot(s) else {
        return el();
    };
    if crate::model::chat_only(selected) {
        let bot = with_tab_model(s, selected);
        let caption = if bot["shown_company_model"]["available"] == false {
            "模型已不可用"
        } else {
            bot["model"].as_str().map_or("默认模型", short_model)
        };
        let provider = bot["provider"].as_str().unwrap_or("codex");
        let source = bot["vendor"].as_str().unwrap_or(provider);
        // The interactive chip's geometry, so the label keeps its distance from the placeholder.
        return fit(row()
            .h(chip_h)
            .px(10.0)
            .gap(4.0)
            .center_y()
            .child(super::providers::brands::mark(source, k))
            .child(
                note(caption, k)
                    .key("team-model-read-only")
                    .min_w(0.)
                    .shrink()
                    .truncate(),
            ));
    }
    let Some(target) = model_target(s, None) else {
        return el();
    };
    let bot = &target;
    let Some(id) = bot["id"].as_str() else {
        return el();
    };
    let chips = row()
        .key("composer-models")
        .gap(2.0)
        .center_y()
        .flex_wrap()
        .min_w(0.0);
    let provider = bot["provider"].as_str().unwrap_or("codex");
    let source = bot["vendor"].as_str().unwrap_or(provider);
    let data = s.catalogue(Some(id));
    let groups = catalogue(s, bot, data);
    let current = models::current(bot, &groups);
    let name = current["name"].as_str().unwrap_or("");
    let direct_api_vendor = bot["vendor"].as_str().is_some_and(|v| !v.is_empty())
        && models::direct_api_engine(provider);
    let missing = !direct_api_vendor
        && data["providers"].as_array().is_some_and(|providers| {
            providers
                .iter()
                .any(|cli| cli["id"] == provider && cli["installed"] == false)
        });
    let company = &bot["shown_company_model"];
    let source_unavailable = company["available"] == false
        || s.node_model_unavailable(id)
        || missing_gemini_source(bot, data)
        || missing_node_model(bot, data, &groups);
    let unavailable = source_unavailable || current["unavailable"] == true;
    let mut caption = if data["isolated_primary"] == true && s.node_model_unavailable(id) {
        let name = if name.is_empty() || name == tr("默认") {
            tr("默认模型")
        } else {
            name.to_owned()
        };
        genmubot_client_core::i18n::t("{0}（不可用）", &[&name])
    } else if source_unavailable {
        tr("模型已不可用")
    } else if missing {
        tr("未安装")
    } else if current["unavailable"] == true {
        genmubot_client_core::i18n::t("{0}（不可用）", &[name])
    } else if name == tr("默认") || name.is_empty() {
        tr("默认模型")
    } else {
        name.to_owned()
    };
    let (explicit, default) = effort::selection(s, bot, &current);
    if !missing
        && !unavailable
        && let Some(effort) = explicit.or(default)
    {
        caption.push('\u{2003}');
        caption.push_str(&effort_name(Some(effort)));
    }
    let open =
        s.panel.as_deref() == Some("composer-model") && s.model_menu.target.as_deref() == Some(id);
    let mut chip = row()
        .key("composer-model")
        .role("button")
        .label(tr("模型和思考强度"))
        .expanded(open)
        .fill(if open {
            k.c.text_base.alpha(0.07)
        } else {
            Color::TRANSPARENT
        })
        .focusable(true)
        .focus_halo(k, crate::theme::radius::PILL)
        // The model chip: a 34px pill (40px on narrow viewports), 10px sides, 12/600 ink-2, 16px glyphs.
        .h(chip_h)
        .px(10.0)
        .gap(4.0)
        .radius(crate::theme::radius::PILL)
        .center_y()
        .hover(crate::theme::hover_fill(k));
    chip = chip.child(super::providers::brands::mark(source, k));
    // Clay: a ghost key takes the clay ink.
    let ink = if crate::theme::is_clay(k) {
        k.c.text_accent
    } else {
        k.c.text_weak
    };
    // Beside the other keys a phone has room for the mark only; the menu names the model.
    if show_label {
        chip = chip.help(caption.clone()).child(
            text(caption)
                .key("composer-model-caption")
                .grow(1.0)
                .font(crate::theme::font(k, 12.0, 600.0))
                .color(ink)
                .truncate()
                .min_w(0.0)
                .shrink(),
        );
    }
    if !narrow {
        chip = chip.child(crate::view::menu_chevron(open, 16.0).color(k.c.icon_base));
    }
    chip = fit(chip)
        .min_w(0.0)
        .shrink()
        .max_w(if narrow { 160.0 } else { 280.0 });
    s.motion.mark_mounted_anchor("composer-model");
    chip = chip.on_drawn_layout_tx(move |s: &mut State, rect, tx| {
        s.motion.record_anchor("composer-model", rect);
        tx.live_only();
    });
    let id = id.to_owned();
    chips.child(chip.on_press(move |s: &mut State| {
        open_model_picker(s, &id);
    }))
}

pub(in crate::view) fn open_model_picker(s: &mut State, id: &str) {
    s.model_menu = ModelMenuState {
        target: Some(id.to_owned()),
        ..Default::default()
    };
    super::super::open_panel(s, "composer-model", None);
    let path = s.providers_path(Some(id));
    s.read_chat_models(path, true);
}

fn write_model(s: &mut State, id: &str, body: &Value) {
    let Some(bot) = model_target(s, s.model_menu.target.as_deref())
        .filter(|bot| s.ready && bot["id"] == id && !s.stale_chat_models(id))
    else {
        return;
    };
    let action = model_action(s, &bot, body);
    // Remember only the confirmed selection we are leaving, never an attempted
    // destination. Failed requests and cancelled confirmations cannot add models.
    if let Some((target, true)) = s.model_operation(&action)
        && !body.get("thread").is_some_and(Value::is_null)
    {
        let groups = catalogue(s, &bot, s.catalogue(Some(id)));
        let current = models::current(&bot, &groups);
        if let Some(group) = groups.iter().find(|g| models::same_source(&bot, g))
            && let Some(previous) = models::RecentModel::from_current(target, &bot, group, &current)
        {
            previous.remember(&mut s.model_history);
        }
    }
    // Another model has its own levels: a kept slider position no longer applies.
    s.model_menu.effort_preview = None;
    s.model_menu.effort_pending = body["effort"]
        .as_str()
        .filter(|_| body.get("model").is_none() && body.get("provider").is_none())
        .map(str::to_owned);
    s.dispatch(action);
}

fn model_action(s: &State, bot: &Value, body: &Value) -> Action {
    let id = bot["id"].as_str().unwrap_or_default();
    if s.catalogue(Some(id))["company"] == true {
        let mut request = body.clone();
        if request.get("thread").is_none() {
            request["thread"] = if bot["team"].is_object() {
                // Older servers also recognize the shared main choice.
                json!("")
            } else {
                json!(company_thread(s, bot))
            };
        }
        return Action::ChooseCompanyModel {
            id: id.to_owned(),
            body: request,
        };
    }
    if let Some(thread) = tab_of(s, bot) {
        // The server merges only this pick into the tab's latest settings.
        let mut picked = serde_json::json!({});
        for key in ["model", "effort", "speed"] {
            if let Some(value) = body.get(key) {
                picked[key] = value.clone();
            }
        }
        Action::ChooseTabModel {
            id: id.to_owned(),
            thread,
            body: picked,
        }
    } else {
        Action::ChooseModel {
            id: id.to_owned(),
            body: body.clone(),
        }
    }
}

pub(crate) fn chat_model_node_changed(s: &mut State, bot: &str) {
    s.invalidate_dev_context(bot);
    if s.selected.as_deref() == Some(bot) {
        s.company_conversation_model = Value::Null;
        if s.bots
            .iter()
            .any(|b| b["id"] == bot && b["vendor"].is_null())
        {
            // The assignment can arrive before the updated conversation list.
            for tab in &mut s.threads {
                if tab["model"]["model"].is_string() {
                    tab["model"] = Value::Null;
                }
            }
            s.chat_ui_fingerprint = None;
        }
    }
    s.model_changes.retain(|target, _| target.bot != bot);
    s.pending_composer_speeds
        .retain(|target, _| target.bot != bot);
    if s.model_menu.target.as_deref() == Some(bot) {
        s.model_menu = ModelMenuState {
            target: Some(bot.to_owned()),
            ..Default::default()
        };
    }
    if s.bots
        .iter()
        .find(|row| row["id"] == bot)
        .is_some_and(crate::model::chat_only)
    {
        return;
    }
    let path = s.providers_path(Some(bot));
    s.panel_cache.remove(&path);
    s.chat_model_reads.remove(&path);
    if s.model_menu.target.as_deref() == Some(bot) {
        s.read_chat_models(path, true);
    }
}

/// The toolbar needs the same listings as the picker, before anyone opens the picker.
pub(crate) fn composer_catalogue_paths(s: &State) -> Vec<String> {
    let Some(bot) = open_bot(s) else {
        return Vec::new();
    };
    if bot["members"].is_array() {
        return crate::view::room::commander(s, bot)
            .filter(|lead| !crate::model::chat_only(lead))
            .and_then(|lead| lead["id"].as_str())
            .map(|id| vec![s.providers_path(Some(id))])
            .unwrap_or_default();
    }
    vec![s.providers_path(bot["id"].as_str())]
}

fn speed_tier_label_and_rank<'a>(value: &'a str, raw_name: Option<&'a str>) -> (u8, &'a str) {
    let lower_id = value.to_ascii_lowercase();
    let lower_name = raw_name.unwrap_or(value).to_ascii_lowercase();
    match lower_id.as_str() {
        "fast" | "priority" | "performance" | "nitro" => (1, "快速"),
        "ultrafast" | "ultra_fast" | "ultra-fast" | "fastest" | "turbo" | "instant" => (2, "极速"),
        "extreme" | "ultra" => (3, "极限"),
        _ => match lower_name.as_str() {
            "fast" | "priority" | "performance" | "nitro" => (1, "快速"),
            "ultrafast" | "ultra fast" | "ultra-fast" | "fastest" | "turbo" | "instant" => {
                (2, "极速")
            }
            "extreme" | "ultra" => (3, "极限"),
            _ => (4, raw_name.unwrap_or(value)),
        },
    }
}

/// A single step in the cycle, including where it will be saved.
fn speed_step(s: &State, id: &str) -> Option<(usize, String, ModelTarget, Action)> {
    let bot = model_target(s, Some(id))?;
    if bot["shown_company_model"]["available"] == false || s.stale_chat_models(id) {
        return None;
    }
    let groups = catalogue(s, &bot, s.catalogue(Some(id)));
    let current = models::current(&bot, &groups);
    let mut speeds: Vec<(Option<&str>, &str, u8, usize)> = vec![(None, "标准", 0, 0)];
    for (order, tier) in current.list("speeds").iter().enumerate() {
        let Some(value) = tier["id"].as_str() else {
            continue;
        };
        if !matches!(value.to_ascii_lowercase().as_str(), "default" | "standard")
            && !speeds.iter().any(|(id, ..)| *id == Some(value))
        {
            let (rank, label) = speed_tier_label_and_rank(value, tier["name"].as_str());
            speeds.push((Some(value), label, rank, order + 1));
        }
    }
    if speeds.len() == 1 {
        return None;
    }
    // Some Codex replies list Ultrafast before priority; keep slower-to-faster progression.
    speeds.sort_by_key(|(_, _, rank, order)| (*rank, *order));
    let (target, _) = s.model_operation(&model_action(s, &bot, &json!({"speed":null})))?;
    let active = bot["speed"].as_str();
    let index = speeds
        .iter()
        .position(|(id, ..)| *id == active)
        .unwrap_or(0);
    let next = speeds[(index + 1) % speeds.len()].0;
    let body = models::speed(&bot, &groups, next).ok()?;
    Some((
        index,
        tr(speeds[index].1),
        target,
        model_action(s, &bot, &body),
    ))
}

fn cycle_speed(s: &mut State, id: &str) {
    if !s.ready || s.model_change_status(id).is_some() {
        return;
    }
    let Some((_, _, target, action)) = speed_step(s, id) else {
        return;
    };
    let (Action::ChooseModel { body, .. }
    | Action::ChooseTabModel { body, .. }
    | Action::ChooseCompanyModel { body, .. }) = &action
    else {
        return;
    };
    s.pending_composer_speeds
        .insert(target, body["speed"].as_str().map(str::to_owned));
    s.dispatch(action);
}

fn loading_catalogue_reserves_speed_slot(s: &State, target: &Value, id: &str) -> bool {
    if !s.catalogue(Some(id)).is_null() || s.stale_chat_models(id) {
        return false;
    }
    let bot = model_target(s, Some(id)).unwrap_or_else(|| target.clone());
    let vendor = bot["vendor"].as_str().filter(|v| !v.is_empty());
    let provider = bot["provider"].as_str().unwrap_or("codex");
    match vendor {
        None => provider == "codex",
        Some("openai" | "openrouter") => true,
        Some(_) => false,
    }
}

pub(in crate::view) fn composer_speed(s: &State, k: &Kit, key: f32) -> Option<El> {
    let bot = open_bot(s)?;
    let target = if bot["members"].is_array() {
        crate::view::room::commander(s, bot)?
    } else {
        bot
    };
    if crate::model::chat_only(target) {
        return None;
    }
    let id = target["id"].as_str()?;
    let step = speed_step(s, id);
    if step.is_none() && !loading_catalogue_reserves_speed_slot(s, target, id) {
        return None;
    }
    let enabled = s.ready && step.is_some() && s.model_change_status(id).is_none();
    let index = step.as_ref().map_or(0, |(index, ..)| *index);
    let shown = step.as_ref().map_or_else(
        || tr("速度"),
        |(_, label, ..)| format!("{}, {label}", tr("速度")),
    );
    let help = if !s.ready {
        tr("后台尚未连接")
    } else {
        shown.clone()
    };
    let ink = if !enabled {
        k.c.text_faint
    } else if index > 0 {
        k.c.text_accent
    } else {
        k.c.icon_base
    };
    let hover_ink = if enabled {
        super::super::icons::action_hover_ink(k, ink)
    } else {
        ink
    };
    let mut bolts = row().center_y().gap(-7.0).a11y_hidden();
    for i in 0..index.clamp(1, 3) {
        bolts = bolts.child(
            icon(&super::super::icons::ZAP, 16.0)
                .key(format!("composer-speed-bolt-{i}"))
                .transition(crate::view::motion::mark_enter())
                .color(ink)
                .group_color(hover_ink),
        );
    }
    let button = row()
        .key("composer-speed")
        .role("button")
        .label(shown)
        .help(help)
        .focusable(enabled)
        .disabled(!enabled)
        .size(key, key)
        .center()
        .radius(crate::theme::radius::PILL)
        .fill(Color::TRANSPARENT)
        .focus_halo(k, crate::theme::radius::PILL)
        .child(bolts);
    if !enabled {
        return Some(button);
    }
    let id = id.to_owned();
    Some(
        button
            .hover_group()
            .hover(crate::theme::hover_fill(k))
            .press(k.c.pressed)
            .on_press(move |s: &mut State| cycle_speed(s, &id)),
    )
}

fn company_thread(s: &State, bot: &Value) -> Option<String> {
    (bot["team"].is_null() && bot["id"].as_str() == s.selected.as_deref())
        .then(|| s.thread.clone().unwrap_or_default())
}

/// SectionHeading: the caption, a hairline, and what it is set to.
pub fn heading(k: &Kit, title: &str, value: Option<String>) -> El {
    let ink = k.c.text_weak;
    heading_with(
        k,
        title,
        value.map(|value| {
            text(value)
                .font(crate::theme::font(k, 12.0, 500.0))
                .color(ink)
        }),
    )
}

/// SectionHeading: the words, a hairline to the action, then the action.
pub fn heading_with(k: &Kit, title: &str, action: Option<El>) -> El {
    heading_line(
        k,
        row().flex_wrap(),
        text(tr(title)).truncate(),
        action.map(El::shrink),
    )
}

/// User-authored headings never pass through the application dictionary.
pub(in crate::view) fn heading_text(k: &Kit, title: String, action: Option<El>) -> El {
    heading_line(k, row(), text(title).wrap_anywhere(), action)
}

fn heading_line(k: &Kit, line: El, words: El, action: Option<El>) -> El {
    let ink = k.c.text_weak;
    let mut line = line
        .w_full()
        .min_w(0.0)
        .min_h(24.0)
        .gap(8.0)
        .center_y()
        .child(
            words
                .role("heading")
                .font(crate::theme::font(k, 12.0, 500.0))
                .color(ink)
                .min_w(0.0)
                .shrink(),
        )
        .child(
            el().h(1.0)
                .grow(1.0)
                .min_w(8.0)
                .fill(crate::theme::separator(k)),
        );
    if let Some(action) = action {
        line = line.child(action.min_w(0.0));
    }
    line
}

/// The model chip stands as tall as the composer's keys beside it.
const MODEL_CHIP: f32 = 34.0;

fn select_model(s: &mut State, id: &str, body: &Value, ask: Option<&str>) {
    if s.stale_chat_models(id) {
        return;
    }
    if let Some(name) = ask {
        s.model_menu.asked = Some((name.to_owned(), body.clone()));
    } else {
        write_model(s, id, body);
    }
}

/// The model menu hangs over its composer chip. Only the provider list scrolls.
pub(in crate::view) fn model_menu(s: &State, k: &Kit, height: f32) -> Menu {
    // The smallest phones at the largest text have less than its full width.
    let window = crate::view::island_dock::window_width(s);
    let wide = if window > 0.0 {
        (window - 16.0).min(296.0)
    } else {
        296.0
    };
    let mut menu = Menu::new(wide).gap(4.0);
    let Some(bot) = model_target(s, s.model_menu.target.as_deref()) else {
        return menu.raw(note("先选择一个 Bot。", k).padding(8.0), wide - 8.0, 36.0);
    };
    let id = bot["id"].as_str().unwrap_or("");
    let data = s.catalogue(Some(id));
    let path = s.providers_path(Some(id));
    let read = s.chat_model_reads.get(&path);
    let stale = read.is_some_and(CatalogueRead::stale);
    let pending = matches!(read, Some(CatalogueRead::Pending { .. }));
    let company = data["company"] == true;
    let shared = bot["team"].is_object();
    let chosen = &bot["shown_company_model"];
    let status = s.model_change_status(id);
    let in_tab = !company && tab_of(s, &bot).is_some();
    // Older Bots can retain the native Gemini engine without its API source.
    // A tab-only model patch cannot restore the missing vendor.
    let missing_gemini = missing_gemini_source(&bot, data);
    let recover = in_tab && (s.node_model_unavailable(id) || missing_gemini);
    let blocked = stale
        || !s.ready
        || s.computer_move_pending(id)
        || (in_tab && s.bot_model_save_pending(id))
        || (company && matches!(status, Some(ModelChangeStatus::Saving(_))));
    if let Some((name, body)) = s.model_menu.asked.clone().filter(|_| shared || recover) {
        let title = genmubot_client_core::i18n::t("换成 {0}？", &[&name]);
        let (details, cancel_key, confirm_key) = if shared {
            (
                if body.get("effort").is_some()
                    && body.get("provider").is_none()
                    && !body["model"].is_object()
                {
                    "这个团队 Bot 的所有对话都会使用新的思考强度。"
                } else {
                    "这是团队 Bot，所有人和它的对话都会一起换成这个模型。"
                },
                "model-team-cancel",
                "model-team-confirm",
            )
        } else {
            (
                "这会更换 Bot 的默认模型，所有对话都会改用新的模型来源。",
                "model-recover-cancel",
                "model-recover-confirm",
            )
        };
        let details = tr(details);
        let height = crate::view::confirm_dialog::height(s, k, &title, &details, wide);
        let id = id.to_owned();
        let dialog = crate::view::confirm_dialog::Confirm::ask(
            k,
            (&title, &details, &tr("切换")),
            (cancel_key, confirm_key),
            (false, false, blocked),
        )
        .build(
            s,
            k,
            |s| s.model_menu.asked = None,
            move |s| {
                s.model_menu.asked = None;
                if recover {
                    s.dispatch(Action::ChooseModel {
                        id: id.clone(),
                        body: body.clone(),
                    });
                } else {
                    write_model(s, &id, &body);
                }
            },
        );
        return menu.raw(dialog, wide, height);
    }

    // Personal tabs normally choose within the Bot's source. If that vendor is missing
    // on this node, an explicit Bot-wide choice can make the active tab usable again.
    let groups: Vec<Value> = catalogue(s, &bot, data)
        .into_iter()
        .filter(|group| {
            if recover {
                group["vendor"].is_null()
                    || data.list("vendors").iter().any(|vendor| {
                        vendor["id"] == group["vendor"] && models::vendor_has_credentials(vendor)
                    })
            } else {
                !in_tab
                    || (group["provider"] == bot["provider"] && group["vendor"] == bot["vendor"])
            }
        })
        .collect();
    let current = models::current(&bot, &groups);
    let mut fixed = 8.0;
    if let Some(status) = status {
        let failed = matches!(status, ModelChangeStatus::Failed);
        let style = crate::theme::font(k, 12.0, 400.0).lh(crate::theme::line(k, 16.8));
        let failed_message = tr(ModelChangeStatus::Failed.message());
        let (_, line_height) = rune::text::measure(&failed_message, &[], style, Some(wide - 24.0));
        let height = (16.0 + line_height).max(36.0);
        let words = text(tr(status.message()))
            .key("model-picker-status")
            .role(if failed { "alert" } else { "status" })
            .w_full()
            .font(style)
            .color(if failed {
                crate::theme::danger(k)
            } else {
                k.c.text_muted
            })
            .wrap_anywhere()
            .padding(8.0);
        menu = menu.raw(words, wide - 8.0, height);
        fixed += height + 4.0;
    }
    if bot["computer"].is_string() && node_catalogue_needs_api_upgrade(data) {
        let style = crate::theme::font(k, 12.0, 400.0).lh(crate::theme::line(k, 16.8));
        let (_, words) = rune::text::measure(&tr(NODE_API_UPGRADE), &[], style, Some(wide - 24.0));
        let height = (16.0 + words).max(36.0);
        menu = menu.raw(
            note(NODE_API_UPGRADE, k)
                .key("model-node-api-upgrade")
                .role("status")
                .padding(8.0),
            wide - 8.0,
            height,
        );
        fixed += height + 4.0;
    }
    if !(stale || company && groups.is_empty())
        && (recover
            || missing_gemini
            || current["unavailable"] == true
            || chosen["available"] == false
            || missing_node_model(&bot, data, &groups))
    {
        let words = if recover && !groups.is_empty() {
            "为 Bot 选择新的默认模型"
        } else {
            "模型已不可用，请重新选择。"
        };
        let style = crate::theme::font(k, 12.0, 400.0).lh(crate::theme::line(k, 16.8));
        let (_, measured) = rune::text::measure(&tr(words), &[], style, Some(wide - 24.0));
        let height = (16.0 + measured).max(36.0);
        menu = menu.raw(note(words, k).padding(8.0), wide - 8.0, height);
        fixed += height + 4.0;
    }
    if !company
        && bot["can_change_provider"] == false
        && let Some(reason) = bot["provider_change_blocked_reason"].as_str()
    {
        let style = crate::theme::font(k, 12.0, 400.0).lh(crate::theme::line(k, 16.8));
        let (_, measured) = rune::text::measure(&tr(reason), &[], style, Some(wide - 24.0));
        let height = (16.0 + measured).max(36.0);
        menu = menu.raw(note(reason, k).padding(8.0), wide - 8.0, height);
        fixed += height + 4.0;
    }
    if stale || groups.is_empty() {
        let retry = line_action(
            k,
            "load-models",
            if pending {
                "正在读取模型供应商…"
            } else if stale {
                "重试"
            } else if company {
                "刷新模型"
            } else {
                "读取模型"
            },
            !s.ready || s.busy || pending,
            |s| {
                let path = s.providers_path(s.model_menu.target.as_deref());
                s.read_chat_models(path, true);
            },
        );
        let mut controls = row().w_full().center_y().gap(8.0).px(8.0);
        if let Some(CatalogueRead::Failed(error)) = read {
            controls = controls.child(
                note("刷新失败", k)
                    .color(crate::theme::danger(k))
                    .role("alert")
                    .help(error.clone())
                    .key("model-node-read-error")
                    .grow(1.0)
                    .min_w(0.0),
            );
        } else if company && !pending {
            controls = controls.child(
                note("团队暂无可用模型", k)
                    .role("status")
                    .key("model-company-empty")
                    .grow(1.0)
                    .min_w(0.0),
            );
        }
        menu = menu.raw(controls.child(retry), wide - 8.0, 44.0);
        fixed += 48.0;
        // A finger cannot hover for the tooltip.
        if let Some(CatalogueRead::Failed(error)) = read
            && (crate::view::quota::PHONE || crate::view::island_dock::narrow(s))
        {
            let style = crate::theme::font(k, 12.0, 400.0).lh(crate::theme::line(k, 16.8));
            let wrap = rune::text::RichLayoutOptions::new().wrap_anywhere();
            let (_, words) =
                rune::text::measure_with(&tr(error), &[], style, Some(wide - 24.0), wrap);
            let height = words + 8.0;
            menu = menu.raw(
                note(error, k).key("model-node-read-reason").px(8.0).pb(8.0),
                wide - 8.0,
                height,
            );
            fixed += height + 4.0;
        }
    }
    let target = ModelTarget {
        bot: id.to_owned(),
        thread: if company {
            company_thread(s, &bot)
        } else {
            tab_of(s, &bot)
        },
    };
    let recent: Vec<_> = s
        .model_history
        .iter()
        .filter(|entry| entry.in_scope(&target, &bot))
        .collect();
    let height = (height - 88.0).clamp(180.0, 480.0);
    let show_scope = !recover && !groups.is_empty() && (shared || target.thread.is_some());
    let choice_base = if recover {
        s.bots.iter().find(|row| row["id"] == id).unwrap_or(&bot)
    } else {
        &bot
    };
    let (list, list_height) = picker::list(
        s,
        k,
        &bot,
        &groups,
        &current,
        wide - 8.0,
        |group, item, name, direct| {
            let here = models::same_source(&bot, group);
            let picked = here
                && current["unavailable"] != true
                && chosen["available"] != false
                && current["id"] == item["id"];
            let level = if picked {
                bot["effort"]
                    .as_str()
                    .filter(|level| models::supports(item, level))
            } else {
                recent
                    .iter()
                    .find(|entry| entry.matches(group, item))
                    .and_then(|entry| entry.level(item))
            };
            let body = if company {
                let mut body = json!({"model":{"vendor":group["vendor"],"model":item["id"]}});
                if level.is_some() {
                    body["effort"] = json!(level);
                }
                if let Some(speed) = bot["speed"].as_str().filter(|speed| {
                    item.list("speeds")
                        .iter()
                        .any(|tier| tier["id"].as_str() == Some(*speed))
                }) {
                    body["speed"] = json!(speed);
                }
                Some(body)
            } else {
                models::pick_listed(choice_base, group, item)
                    .ok()
                    .map(|mut body| {
                        if in_tab && !recover {
                            let mut tab_patch = json!({
                                "model": body["model"],
                                "effort": level,
                            });
                            if choice_base["speed"].as_str().is_some_and(|speed| {
                                !item
                                    .list("speeds")
                                    .iter()
                                    .any(|tier| tier["id"].as_str() == Some(speed))
                            }) {
                                tab_patch["speed"] = Value::Null;
                            }
                            tab_patch
                        } else {
                            body["effort"] = json!(level);
                            body
                        }
                    })
            };
            let off = blocked
                || body.is_none()
                || (!company && !here && bot["can_change_provider"] == false);
            let id = id.to_owned();
            let ask = (recover || shared).then(|| name.to_owned());
            let option = picker::row_for(k, group, item, name, direct, picked);
            if off {
                option.disabled(true).focusable(false).opacity(0.45)
            } else if picked && status.is_none() {
                option.disabled(true)
            } else {
                option.on_press(move |s: &mut State| {
                    if let Some(body) = &body {
                        select_model(s, &id, body, ask.as_deref());
                    }
                })
            }
        },
    );
    let tail = (!recover
        && chosen["available"] != false
        && current["unavailable"] != true
        && groups
            .iter()
            .any(|group| models::same_source(&bot, group) && group["unavailable"].is_null()))
    .then(|| {
        effort::control(
            s,
            k,
            &bot,
            &current,
            blocked || status.is_some(),
            wide - 24.0,
        )
    })
    .flatten();
    let manage = !s.fixture
        && s.moves_bots()
        && (groups.is_empty()
            || !company && (stale || groups.iter().all(|g| !g["unavailable"].is_null())));
    let others = tail.iter().map(|(_, h)| h + 4.0).sum::<f32>()
        + if manage { 32.0 } else { 0.0 }
        + if show_scope { 36.0 } else { 0.0 };
    if list_height > 0.0 {
        // Only the provider list scrolls. The effort slider stays anchored.
        let capacity = ((height - fixed - others) / picker::ROW).floor().max(1.0);
        let height = list_height.min(capacity * picker::ROW);
        menu = menu.raw(
            crate::view::parts::scrollbar(
                k,
                list.min_h(0.0).scroll(rune::ScrollSpec {
                    stick_bottom: false,
                }),
            ),
            wide - 8.0,
            height,
        );
    }
    if let Some((content, h)) = tail {
        menu = menu.raw(content, wide - 8.0, h);
    }
    if show_scope {
        menu = menu.raw(picker::scope(k, shared), wide - 8.0, 32.0);
    }
    if manage {
        let computer = bot["computer"].as_str().map(str::to_owned);
        menu = menu
            .item("model-manage", tr("管理供应商"), move |s| {
                s.model_menu = ModelMenuState::default();
                super::providers::open_on(s, computer.clone(), None);
            })
            .icon(&super::super::icons::SLIDERS_HORIZONTAL);
    }
    menu
}

pub(in crate::view) fn composer_tools(s: &State) -> super::super::menu::Menu {
    let off = !s.ready || s.busy || s.file_picker.is_some();
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    let menu = super::super::menu::Menu::new(200.0)
        .item_tx("attach-file", tr("添加附件"), |s, tx| {
            super::super::composer_attachments::pick(s, tx)
        })
        .icon(&super::super::icons::PAPERCLIP)
        .disabled(off);
    // A phone keeps photos and files apart, each with the system's own picker.
    #[cfg(any(target_os = "ios", target_os = "android"))]
    let menu = super::super::menu::Menu::new(200.0)
        .item("attach-photos", tr("照片"), |s| {
            super::super::composer_attachments::attach(s, true)
        })
        .icon(&super::super::icons::GALLERY)
        .disabled(off)
        .item("attach-files", tr("文件"), |s| {
            super::super::composer_attachments::attach(s, false)
        })
        .icon(&super::super::icons::FILE)
        .disabled(off);
    let menu = if super::super::island_dock::narrow(s) {
        menu.item(
            "composer-widget-glance",
            tr("挂件速览"),
            super::super::island_dock::glance::phone,
        )
        .icon(&super::super::icons::LAYOUT_DASHBOARD)
        .disabled(!s.ready)
    } else {
        menu
    };
    let menu = if super::super::repositories::github(s).is_some() {
        menu.item(
            "attach-repository",
            tr("GitHub 仓库"),
            super::super::repositories::open_picker,
        )
        .icon(&super::super::icons::GITHUB)
        .disabled(!s.ready || s.busy)
    } else {
        menu
    };
    if let Some(bot) = s
        .selected
        .clone()
        .filter(|bot| crate::view::vault::chat_available(s, bot))
    {
        menu.item("composer-vault-open", tr("存入保险箱"), move |s| {
            crate::view::vault::open_chat_form(s, &bot, None);
        })
        .icon(&super::icons::SHIELD_CHECK)
        .disabled(off)
    } else {
        menu
    }
}

#[cfg(test)]
mod history_tests {
    use crate::view::{parse_releases, release_history};

    #[test]
    fn every_release_is_listed_newest_first_with_its_day() {
        let notes = r#"{"next":[{"zh":"n"}],"dates":{"0.6.10":"2026-11-11","0.6.9":"2026-11-10"},"0.6.9":[{"zh":"9"}],"0.6.10":[{"zh":"10"}],"0.6.8":[]}"#;
        let found: Vec<_> = parse_releases(notes)
            .into_iter()
            .map(|(version, day, lines)| (version, day, lines.len()))
            .collect();
        assert_eq!(
            found,
            [
                ("0.6.10".into(), "2026-11-11".into(), 1),
                ("0.6.9".into(), "2026-11-10".into(), 1)
            ]
        );
        let shipped = release_history();
        assert!(!shipped.is_empty());
        assert!(
            shipped.iter().all(|(_, day, _)| day.len() == 10),
            "every shipped version has its day"
        );
    }

    #[test]
    fn secondary_tab_model_menu_shows_scope_note_on_personal_tab_only() {
        use super::*;
        use rune::{Env, Runtime};

        let base_state = |thread: Option<&str>| {
            let mut s = State {
                ready: true,
                bots: vec![json!({
                    "id": "b1",
                    "name": "助手",
                    "provider": "codex",
                    "vendor": null,
                    "model": "gpt-5.5",
                    "can_change_provider": true
                })],
                selected: Some("b1".into()),
                thread: thread.map(str::to_owned),
                threads: vec![json!({"id": "t-2", "title": "标签页 2"})],
                boot: json!({
                    "providers": [
                        {"id": "codex", "name": "Codex", "installed": true, "enabled": true, "signed_in": true, "models": [{"id": "gpt-5.5", "name": "GPT-5.5"}]},
                        {"id": "claude", "name": "Claude Code", "installed": true, "enabled": true, "signed_in": true, "models": [{"id": "opus", "name": "Opus"}]}
                    ]
                }),
                ..State::default()
            };
            s.model_menu.target = Some("b1".into());
            s
        };

        let render = |s: State| {
            let mut rt = Runtime::new(
                s,
                |s, _| {
                    let k = crate::theme::kit(false);
                    model_menu(s, &k, 600.0).build(&k)
                },
                (400.0, 600.0),
                Env::new(false, 1.0),
            );
            rt.frame(0.0);
            rt
        };

        let tab_rt = render(base_state(Some("t-2")));
        let scope_note = tab_rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("model-scope"))
            .and_then(|e| e.text);
        assert_eq!(scope_note.as_deref(), Some("仅当前对话"));

        let main_rt = render(base_state(None));
        assert!(main_rt.find("model-scope").is_none());
    }

    #[test]
    fn narrow_picker_shows_why_a_source_is_disabled() {
        use super::*;
        use rune::{Env, Runtime};

        for (width, shown) in [(390.0, true), (1180.0, false)] {
            let mut s = State::default();
            crate::fixtures::model_picker(&mut s);
            let source = &mut s.panel_cache.get_mut("/providers").unwrap()["providers"][0];
            let reason = "该服务商不支持团队 Bot";
            source["bots_unavailable"] = json!(reason);
            let id = source["id"].as_str().unwrap();
            let key = format!("model-source-{id}");
            let detail = format!("model-source-reason-{id}");
            let mut rt = Runtime::new(s, crate::view::view, (width, 800.0), Env::new(false, 1.0));
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            assert!(rt.find(&key).is_some());
            let words = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(detail.as_str()))
                .and_then(|e| e.text);
            assert_eq!(words.as_deref(), shown.then_some(reason), "{width}");
        }
    }

    #[test]
    fn a_narrow_window_reads_why_the_model_list_failed_without_a_tooltip() {
        use super::*;
        use rune::{Env, Runtime};

        for (width, shown) in [(390.0, true), (1180.0, false)] {
            let mut s = State::default();
            crate::fixtures::model_picker(&mut s);
            let path = s.providers_path(s.model_menu.target.as_deref());
            s.chat_model_reads
                .insert(path, CatalogueRead::Failed("offline".into()));
            let mut rt = Runtime::new(s, crate::view::view, (width, 800.0), Env::new(false, 1.0));
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            assert!(rt.find("model-node-read-error").is_some(), "{width}");
            assert_eq!(rt.find("model-node-read-reason").is_some(), shown);
        }
    }
}
