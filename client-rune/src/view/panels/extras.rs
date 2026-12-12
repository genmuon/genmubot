use super::super::menu::Menu;
use super::{action, note, tr};
use crate::composition::models;
use crate::model::{
    Action, CatalogueRead, ModelChangeStatus, ModelTarget, NODE_API_UPGRADE, State,
    node_catalogue_needs_api_upgrade,
};
use crate::theme::FocusHalo as _;
use rune::{Color, El, col, el, icon, row, text};
use rune_kit::Kit;
use serde_json::{Value, json};

pub(super) fn about(s: &State, k: &Kit) -> El {
    let machine = s.panel_cache.get("/settings").unwrap_or(&s.panel_data);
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
            .control_size(rune_kit::ControlSize::Small)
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
        .gap(5.0)
        .child(super::list(k, rows))
        .child(
            text(tr("字体：SIL OFL 1.1 · 图标：Solar Icons（CC-BY-4.0）"))
                .font(crate::theme::font(k, 12.0, 400.0))
                .color(k.c.text_muted)
                .px(10.0)
                .pb(4.0),
        )
        .child(history(s, k))
}

fn history(s: &State, k: &Kit) -> El {
    let section = col().w_full().gap(5.0).child(heading(k, "更新历史", None));
    let language = genmubot_client_core::i18n::current();
    let Some((latest, older)) = crate::view::release_history().split_first() else {
        return section;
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
        col()
            .w_full()
            .px(10.0)
            .py(8.0)
            .gap(4.0)
            .child(head)
            .children(crate::view::update::release_history_rows(
                k, lines, language,
            ))
    };
    let section =
        section.child(super::list(k, vec![version_card(latest)]).key("about-history-list"));
    if older.is_empty() {
        return section;
    }
    let open = s.edits.contains_key(OLDER);
    let count = older.len();
    section.child(crate::view::disclosure(
        k,
        "about-history-older",
        text(tr("更早的版本"))
            .font(crate::theme::font(k, 13.0, 500.0))
            .color(k.c.text_base),
        Some(count.to_string()),
        open,
        move |s: &mut State| {
            if s.edits.remove(OLDER).is_none() {
                s.edits.insert(OLDER.into(), rune::TextEdit::new("on"));
            }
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
const MODEL_SEARCH: &str = "chat-model-search";

#[derive(Default)]
pub(crate) struct ModelMenuState {
    pub(crate) target: Option<String>,
    expanded: Option<String>,
    revealed: bool,
    effort_preview: Option<usize>,
    /// A Bot-wide model choice waiting for confirmation: its name and the change.
    pub(crate) asked: Option<(String, Value)>,
    /// The level last let go at, written and not yet back on the Bot.
    effort_pending: Option<usize>,
}

impl ModelMenuState {
    pub(crate) fn model_saved(&mut self) {
        self.effort_pending = None;
    }
}

/// The chip the open model menu hangs from, named by the chip's own key: a lone Bot's chip stays
/// one element across Bots and reports where it is drawn only when that moves.
pub(in crate::view) fn model_anchor(s: &State) -> Option<String> {
    let id = s.model_menu.target.as_ref()?;
    let room = s
        .bots
        .iter()
        .find(|bot| bot["id"].as_str() == s.selected.as_deref())
        .is_some_and(|bot| bot["members"].is_array());
    Some(chip_key(id, room))
}

fn chip_key(id: &str, room: bool) -> String {
    if room {
        format!("composer-model-{id}")
    } else {
        "composer-model".into()
    }
}

#[derive(Hash, PartialEq, Eq)]
struct ReplyModelKey {
    bot_id: String,
    provider: Option<String>,
    vendor: Option<String>,
    model: Option<String>,
}

trait ReplyModelLookup {
    fn parts(&self) -> (&str, Option<&str>, Option<&str>, Option<&str>);
}

impl ReplyModelLookup for ReplyModelKey {
    fn parts(&self) -> (&str, Option<&str>, Option<&str>, Option<&str>) {
        (
            self.bot_id.as_str(),
            self.provider.as_deref(),
            self.vendor.as_deref(),
            self.model.as_deref(),
        )
    }
}

impl<'a> ReplyModelLookup for (&'a str, Option<&'a str>, Option<&'a str>, Option<&'a str>) {
    fn parts(&self) -> (&str, Option<&str>, Option<&str>, Option<&str>) {
        *self
    }
}

impl<'a> std::borrow::Borrow<dyn ReplyModelLookup + 'a> for ReplyModelKey {
    fn borrow(&self) -> &(dyn ReplyModelLookup + 'a) {
        self
    }
}

impl PartialEq for dyn ReplyModelLookup + '_ {
    fn eq(&self, other: &Self) -> bool {
        self.parts() == other.parts()
    }
}

impl Eq for dyn ReplyModelLookup + '_ {}

impl std::hash::Hash for dyn ReplyModelLookup + '_ {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.parts().hash(state);
    }
}

/// What a reply's bubble names as its model, with the source whose mark goes beside it: the
/// model the Bot is set to, or for its default the source's own name (Codex, a vendor). A group
/// chat answers through its members, so it names none.
pub(in crate::view) fn reply_model(
    s: &State,
    bot: &Value,
    run: Option<&Value>,
) -> Option<(String, String)> {
    if bot["members"].is_array() {
        return None;
    }
    let setting = run.unwrap_or(bot);
    let bot_id = bot["id"].as_str().unwrap_or_default();
    let provider = setting["provider"].as_str();
    let vendor = setting["vendor"].as_str();
    let model = setting["model"].as_str();
    let lookup = (bot_id, provider, vendor, model);
    if let Some(known) = NAMED.with(|named| {
        named
            .borrow()
            .get(&lookup as &dyn ReplyModelLookup)
            .cloned()
    }) {
        return known;
    }
    let found = named(s, bot, run);
    let owned_key = ReplyModelKey {
        bot_id: bot_id.to_owned(),
        provider: provider.map(str::to_owned),
        vendor: vendor.map(str::to_owned),
        model: model.map(str::to_owned),
    };
    NAMED.with(|named| named.borrow_mut().insert(owned_key, found.clone()));
    found
}

thread_local! {
    /// What one view's replies name as their model. Every reply on screen asks, most with the
    /// same Bot and run, and each answer builds the whole model list.
    static NAMED: std::cell::RefCell<std::collections::HashMap<ReplyModelKey, Option<(String, String)>>> =
        std::cell::RefCell::default();
}

/// Before a view: the Bot's setting or the model lists may have changed since the last.
pub(in crate::view) fn begin() {
    NAMED.with(|named| named.borrow_mut().clear());
}

fn named(s: &State, bot: &Value, run: Option<&Value>) -> Option<(String, String)> {
    // A finished reply says what its run used; before that, what the Bot is set to.
    let setting = run.unwrap_or(bot);
    let provider = setting["provider"].as_str().unwrap_or("codex");
    let source = setting["vendor"].as_str().unwrap_or(provider).to_owned();
    let mut chosen = bot.clone();
    for key in ["provider", "vendor", "model"] {
        chosen[key] = setting[key].clone();
    }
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

fn missing_node_model(bot: &Value, data: &Value, groups: &[Value]) -> bool {
    bot["computer"].is_string()
        && data["providers"].is_array()
        && (bot["vendor"].is_string() || data["isolated_primary"] == true)
        && !groups
            .iter()
            .any(|group| group["vendor"] == bot["vendor"] && group["provider"] == bot["provider"])
}

fn effort_name(level: Option<&str>) -> String {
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

fn model_target(s: &State, target: Option<&str>) -> Option<Value> {
    let selected = open_bot(s).filter(|bot| !crate::model::chat_only(bot))?;
    if let Some(members) = selected["members"].as_array() {
        let target = target?;
        if !members.iter().any(|id| id == target) {
            return None;
        }
        s.bots
            .iter()
            .find(|bot| bot["id"] == target && !crate::model::chat_only(bot))
            .map(|bot| with_tab_model(s, bot))
    } else if target.is_none_or(|id| selected["id"] == id) {
        Some(with_tab_model(s, selected))
    } else {
        None
    }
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
        return row()
            .h(MODEL_CHIP)
            .px(10.0)
            .gap(4.0)
            .center_y()
            .child(super::providers::brands::mark(source, k))
            .child(note(caption, k).key("team-model-read-only").truncate());
    }
    let members = selected["members"].as_array();
    let bots = if let Some(members) = members {
        members
            .iter()
            .filter_map(|member| s.bots.iter().find(|bot| &bot["id"] == member))
            .filter(|bot| !crate::model::chat_only(bot))
            .map(|bot| with_tab_model(s, bot))
            .collect()
    } else {
        vec![with_tab_model(s, selected)]
    };
    let mut chips = row()
        .key("composer-models")
        .gap(2.0)
        .center_y()
        .flex_wrap()
        .min_w(0.0);
    // A phone's box is narrow, and so is a line shared by a room: only whose model, in icons;
    // the name is in the chip's menu.
    let icons_only = members.is_some_and(|members| narrow || members.len() > 2);
    for bot in &bots {
        let Some(id) = bot["id"].as_str() else {
            continue;
        };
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
        let unavailable = (data["isolated_primary"] == true && s.node_model_unavailable(id))
            || company["available"] == false
            || s.node_model_unavailable(id)
            || missing_node_model(bot, data, &groups)
            || current["unavailable"] == true;
        let mut caption = if data["isolated_primary"] == true && s.node_model_unavailable(id) {
            let name = if name.is_empty() || name == tr("默认") {
                tr("默认模型")
            } else {
                name.to_owned()
            };
            genmubot_client_core::i18n::t("{0}（不可用）", &[&name])
        } else if company["available"] == false
            || s.node_model_unavailable(id)
            || missing_node_model(bot, data, &groups)
        {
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
        if company.is_null()
            && !missing
            && let Some(effort) = bot["effort"].as_str().or_else(|| {
                (!unavailable)
                    .then(|| current["default_effort"].as_str())
                    .flatten()
            })
        {
            caption.push_str(" · ");
            caption.push_str(&effort_name(Some(effort)));
        }
        let open = s.panel.as_deref() == Some("composer-model")
            && s.model_menu.target.as_deref() == Some(id);
        let mut chip = row()
            .key(chip_key(id, members.is_some()))
            .role("button")
            .label(if members.is_some() {
                genmubot_client_core::i18n::t(
                    "{0} 的模型和思考强度",
                    &[bot["name"].as_str().unwrap_or("Bot")],
                )
            } else {
                tr("模型和思考强度")
            })
            .expanded(open)
            .fill(if open {
                k.c.text_base.alpha(0.07)
            } else {
                Color::TRANSPARENT
            })
            .focusable(true)
            .focus_halo(k, crate::theme::radius::PILL)
            // The model chip: a 34px pill, 10px sides, 12/600 ink-2, 16px glyphs.
            .h(MODEL_CHIP)
            .px(10.0)
            .gap(4.0)
            .radius(crate::theme::radius::PILL)
            .center_y()
            .hover(crate::theme::hover_fill(k));
        if members.is_some() {
            chip = chip.child(crate::art::avatar(s, bot, 16.0, k.dark));
        }
        chip = chip.child(super::providers::brands::mark(source, k));
        // Clay: a ghost key takes the clay ink.
        let ink = if crate::theme::is_clay(k) {
            k.c.text_accent
        } else {
            k.c.text_weak
        };
        if !icons_only {
            chip = chip.child(
                text(caption)
                    .font(crate::theme::font(k, 12.0, 600.0))
                    .color(ink)
                    .truncate()
                    .min_w(0.0)
                    .shrink(),
            );
            if !narrow {
                chip = chip.child(icon(&super::super::icons::CHEVRON_DOWN, 16.0).color(ink));
            }
            chip = chip
                .min_w(0.0)
                .shrink()
                .max_w(if narrow { 160.0 } else { 280.0 });
        }
        // The model menu hangs from the chip that opened it.
        let anchor = chip_key(id, members.is_some());
        s.motion.mark_mounted_anchor(&anchor);
        chip = chip.on_drawn_layout_tx(move |s: &mut State, rect, tx| {
            s.motion.record_anchor(&anchor, rect);
            tx.live_only();
        });
        let id = id.to_owned();
        chips = chips.child(chip.on_press(move |s: &mut State| {
            s.edits.remove(MODEL_SEARCH);
            s.model_menu = ModelMenuState {
                target: Some(id.clone()),
                ..Default::default()
            };
            super::super::open_panel(s, "composer-model", None);
            let path = s.providers_path(Some(&id));
            s.read_chat_models(path, true);
        }));
    }
    chips
}

fn write_model(s: &mut State, id: &str, body: &Value) -> bool {
    let Some(bot) = model_target(s, s.model_menu.target.as_deref())
        .filter(|bot| s.ready && bot["id"] == id && !s.stale_chat_models(id))
    else {
        return false;
    };
    // Another model has its own levels: a kept slider position no longer applies.
    s.model_menu.effort_preview = None;
    s.model_menu.effort_pending = None;
    s.dispatch(model_action(s, &bot, body));
    true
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

fn room_member_ids(bot: &Value) -> impl Iterator<Item = &str> {
    bot["members"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

pub(crate) fn chat_model_node_changed(s: &mut State, bot: &str) {
    if s.selected.as_deref() == Some(bot) {
        s.company_conversation_model = Value::Null;
    }
    s.pending_composer_speeds
        .retain(|target, _| target.bot != bot);
    if s.model_menu.target.as_deref() == Some(bot) {
        s.edits.remove(MODEL_SEARCH);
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
    if !bot["members"].is_array() {
        return vec![s.providers_path(bot["id"].as_str())];
    }
    room_member_ids(bot)
        .filter(|id| {
            s.bots
                .iter()
                .any(|member| member["id"] == *id && !crate::model::chat_only(member))
        })
        .map(|id| s.providers_path(Some(id)))
        .collect()
}

/// A single step in the cycle, including where it will be saved.
fn speed_step(s: &State, id: &str) -> Option<(usize, String, ModelTarget, Action)> {
    let bot = model_target(s, Some(id))?;
    if bot["shown_company_model"]["available"] == false || s.stale_chat_models(id) {
        return None;
    }
    let groups = catalogue(s, &bot, s.catalogue(Some(id)));
    let current = models::current(&bot, &groups);
    let mut speeds = vec![(None, "标准")];
    for tier in current["speeds"].as_array().into_iter().flatten() {
        let Some(value) = tier["id"].as_str() else {
            continue;
        };
        if !matches!(value, "default" | "standard")
            && !speeds.iter().any(|(id, _)| *id == Some(value))
        {
            let label = match tier["name"].as_str().unwrap_or(value) {
                "Fast" => "快速",
                "Ultrafast" => "极速",
                name => name,
            };
            speeds.push((Some(value), label));
        }
    }
    if speeds.len() == 1 {
        return None;
    }
    // Some Codex replies list Ultrafast before priority.
    speeds.sort_by_key(|(id, _)| match id {
        None => 0,
        Some("fast" | "priority") => 1,
        Some("ultrafast") => 2,
        _ => 3,
    });
    let (target, _) = s.model_operation(&model_action(s, &bot, &json!({"speed":null})))?;
    let active = bot["speed"].as_str();
    let index = speeds.iter().position(|(id, _)| *id == active).unwrap_or(0);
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

pub(in crate::view) fn composer_speed(s: &State, k: &Kit, key: f32) -> Option<El> {
    let bot = open_bot(s)?;
    let id = bot["id"].as_str()?;
    let room = bot["members"].is_array();
    let step = (!room).then(|| speed_step(s, id)).flatten();
    let has_speeds = if room {
        room_member_ids(bot).any(|id| speed_step(s, id).is_some())
    } else {
        step.is_some()
    };
    let enabled = s.ready && has_speeds && (room || s.model_change_status(id).is_none());
    let index = step.as_ref().map_or(0, |(index, ..)| *index);
    let shown = step.map_or_else(
        || tr("速度"),
        |(_, label, ..)| format!("{} · {label}", tr("速度")),
    );
    let help = if !has_speeds {
        tr("当前模型不支持速度调节")
    } else if !s.ready {
        tr("后台尚未连接")
    } else {
        shown.clone()
    };
    let open = s.panel.as_deref() == Some("composer-speed");
    let ink = if !enabled {
        k.c.text_faint
    } else if index > 0 {
        k.c.text_accent
    } else {
        k.c.text_weak
    };
    let hover_ink = if enabled {
        super::super::icons::action_hover_ink(k, ink)
    } else {
        ink
    };
    let mut bolts = row().center_y().gap(-7.0).a11y_hidden();
    for i in 0..index.clamp(1, 3) {
        bolts = bolts.child(
            icon(
                &super::super::icons::ZAP,
                if index > 1 { 15.0 } else { 16.0 },
            )
            .key(format!("composer-speed-bolt-{i}"))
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
        .fill(if open {
            k.c.text_base.alpha(0.07)
        } else {
            Color::TRANSPARENT
        })
        .hover(crate::theme::hover_fill(k))
        .press(k.c.pressed)
        .focus_halo(k, crate::theme::radius::MD)
        .child(bolts);
    if room {
        s.motion.mark_mounted_anchor("composer-speed");
        Some(
            button
                .expanded(open)
                .on_drawn_layout_tx(|s: &mut State, rect, tx| {
                    s.motion.record_anchor("composer-speed", rect);
                    tx.live_only();
                })
                .on_press(|s: &mut State| {
                    if s.panel.as_deref() == Some("composer-speed") {
                        super::close(s);
                    } else {
                        super::super::open_panel(s, "composer-speed", None);
                    }
                }),
        )
    } else {
        let id = id.to_owned();
        Some(button.on_press(move |s: &mut State| cycle_speed(s, &id)))
    }
}

pub(in crate::view) fn composer_speed_menu(s: &State) -> Menu {
    let mut menu = Menu::new(280.0);
    if let Some(room) = open_bot(s) {
        for id in room_member_ids(room) {
            let Some((_, speed, ..)) = speed_step(s, id) else {
                continue;
            };
            let name = s
                .bots
                .iter()
                .find(|bot| bot["id"] == id)
                .and_then(|bot| bot["name"].as_str())
                .unwrap_or("Bot");
            let blocked = !s.ready || s.model_change_status(id).is_some();
            let id = id.to_owned();
            menu = menu
                .item(
                    format!("composer-speed-{id}"),
                    format!("{name} · {speed}"),
                    move |s| {
                        cycle_speed(s, &id);
                    },
                )
                .icon(&super::super::icons::ZAP)
                .disabled(blocked);
        }
    }
    menu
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
    let ink = k.c.text_weak;
    let mut line = row()
        .w_full()
        .min_w(0.0)
        .min_h(24.0)
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(
            text(tr(title))
                .role("heading")
                .font(crate::theme::font(k, 12.0, 500.0))
                .color(ink)
                .min_w(0.0)
                .shrink()
                .truncate(),
        )
        .child(
            el().h(1.0)
                .grow(1.0)
                .min_w(8.0)
                .fill(crate::theme::separator(k)),
        );
    if let Some(action) = action {
        line = line.child(action.min_w(0.0).shrink());
    }
    line
}

/// `.model-tuning`: a hairline over a heading and its control.
fn tuning(k: &Kit, key: &str, heading: El, control: El) -> El {
    col()
        .key(key)
        .w_full()
        .gap(4.0)
        .child(el().h(0.5).w_full().fill(crate::theme::separator(k)))
        .child(
            col()
                .w_full()
                .gap(4.0)
                .pt(6.0)
                .px(4.0)
                .pb(2.0)
                .child(heading)
                .child(control),
        )
}

const TUNING: f32 = 64.5;
/// The model chip stands as tall as the composer's keys beside it.
const MODEL_CHIP: f32 = 34.0;

/// Personal and team chats use the same expandable provider list.
fn model_list(
    k: &Kit,
    groups: &[Value],
    expanded: Option<&str>,
    query: &str,
    mut option: impl FnMut(&Value, &Value) -> El,
) -> (El, usize) {
    use super::super::menu::line;
    let mut list = col().key("model-list").w_full().instant_changes();
    let mut rows = 0;
    for group in groups {
        let Some(key) = group["key"].as_str() else {
            continue;
        };
        let name = group["name"].as_str().unwrap_or(key);
        let items = group["rows"].as_array().map_or(&[][..], Vec::as_slice);
        if !query.is_empty() {
            // Show every matching source together without changing the user's expanded group.
            let source_matches =
                name.to_lowercase().contains(query) || key.to_lowercase().contains(query);
            let mut matches = items
                .iter()
                .filter(|item| {
                    source_matches
                        || ["id", "name"].iter().any(|field| {
                            item[*field]
                                .as_str()
                                .is_some_and(|s| s.to_lowercase().contains(query))
                        })
                })
                .peekable();
            if group["unavailable"].is_string() || matches.peek().is_none() {
                continue;
            }
            rows += 1;
            list = list.child(
                row()
                    .h(28.0)
                    .center_y()
                    .gap(8.0)
                    .px(8.0)
                    .key(format!("model-source-{key}"))
                    .child(super::providers::brands::mark(key, k))
                    .child(note(name, k).truncate().min_w(0.0).grow(1.0)),
            );
            let mut options = col().role("radiogroup").label(name).w_full();
            for item in matches {
                rows += 1;
                options = options.child(option(group, item).pl(30.0));
            }
            list = list.child(options);
            continue;
        }
        // An engine this Bot can't run: greyed out, the reason on hover, never opened.
        if let Some(reason) = group["unavailable"].as_str() {
            rows += 1;
            list = list.child(
                line(
                    k,
                    format!("model-source-{key}"),
                    name.to_owned(),
                    Some(super::providers::brands::mark(key, k)),
                    None,
                    false,
                    None,
                    false,
                )
                .role("button")
                .disabled(true)
                .opacity(0.45)
                .help(genmubot_client_core::i18n::t_server(reason)),
            );
            continue;
        }
        let open = expanded == Some(key);
        let next = if open { "" } else { key }.to_owned();
        let chevron = if open {
            &super::super::icons::CHEVRON_DOWN
        } else {
            &super::super::icons::CHEVRON_RIGHT
        };
        rows += 1;
        let header = line(
            k,
            format!("model-source-{key}"),
            name.to_owned(),
            Some(super::providers::brands::mark(key, k)),
            Some(icon(chevron, 16.0).color(k.c.text_muted)),
            false,
            None,
            false,
        )
        .role("button")
        .expanded(open)
        .on_press(move |s: &mut State| s.model_menu.expanded = Some(next.clone()));
        if open {
            // Keep keyboard focus off the search field until it is tapped. Long lists keep
            // the source in sight as the current selection scrolls into view.
            let header = header.autofocus();
            let header = if items.len() > 12 {
                header.fill(k.c.page).sticky_top(0.0)
            } else {
                header
            };
            let mut options = col().role("radiogroup").label(name).w_full();
            for item in items {
                rows += 1;
                options = options.child(option(group, item).pl(30.0));
            }
            list = list.child(col().w_full().child(header).child(options));
        } else {
            list = list.child(header);
        }
    }
    (list, rows)
}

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
pub(in crate::view) fn model_menu(s: &State, k: &Kit) -> Menu {
    use super::super::menu::line;
    let mut menu = Menu::new(296.0).gap(4.0);
    let Some(bot) = model_target(s, s.model_menu.target.as_deref()) else {
        return menu.raw(note("先选择一个 Bot。", k).padding(8.0), 288.0, 36.0);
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
    let recover = in_tab && s.node_model_unavailable(id);
    let blocked = stale
        || !s.ready
        || s.computer_move_pending(id)
        || (in_tab && s.bot_model_save_pending(id))
        || (company && matches!(status, Some(ModelChangeStatus::Saving(_))));
    if let Some((name, body)) = s.model_menu.asked.clone().filter(|_| shared || recover) {
        let title = genmubot_client_core::i18n::t("换成 {0}？", &[&name]);
        let (details, cancel_key, confirm_key) = if shared {
            (
                "这是团队 Bot，所有人和它的对话都会一起换成这个模型。",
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
        let height = crate::view::confirm_dialog::height(s, k, &title, &details, 296.0);
        let id = id.to_owned();
        let dialog = crate::view::confirm_dialog::Confirm {
            title: &title,
            body: crate::view::confirm_dialog::consequence(k, details),
            confirm: &tr("切换"),
            danger: false,
            busy: false,
            blocked,
            cancel_key,
            confirm_key,
        }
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
        return menu.raw(dialog, 296.0, height);
    }

    // Personal tabs normally choose within the Bot's source. If that vendor is missing
    // on this node, an explicit Bot-wide choice can make the active tab usable again.
    let groups: Vec<Value> = catalogue(s, &bot, data)
        .into_iter()
        .filter(|group| {
            if recover {
                group["vendor"].is_null()
                    || data["vendors"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|vendor| {
                            vendor["id"] == group["vendor"]
                                && models::vendor_has_credentials(vendor)
                        })
            } else {
                !in_tab
                    || (group["provider"] == bot["provider"] && group["vendor"] == bot["vendor"])
            }
        })
        .collect();
    let current = models::current(&bot, &groups);
    let active_source = bot["vendor"].as_str().or_else(|| bot["provider"].as_str());
    let open = s.model_menu.expanded.as_deref().or_else(|| {
        let usable = |group: &&Value| group["unavailable"].is_null();
        active_source
            .filter(|source| {
                groups
                    .iter()
                    .filter(usable)
                    .any(|group| group["key"] == *source)
            })
            .or_else(|| {
                groups
                    .iter()
                    .find(usable)
                    .and_then(|group| group["key"].as_str())
            })
    });
    let mut fixed = 8.0;
    if let Some(status) = status {
        let failed = matches!(status, ModelChangeStatus::Failed);
        let style = crate::theme::font(k, 12.0, 400.0).lh(crate::theme::line(k, 16.8));
        let failed_message = tr(ModelChangeStatus::Failed.message());
        let (_, line_height) = rune::text::measure(&failed_message, &[], style, Some(272.0));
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
        menu = menu.raw(words, 288.0, height);
        fixed += height + 4.0;
    }
    if bot["computer"].is_string() && node_catalogue_needs_api_upgrade(data) {
        let style = crate::theme::font(k, 12.0, 400.0).lh(crate::theme::line(k, 16.8));
        let (_, words) = rune::text::measure(&tr(NODE_API_UPGRADE), &[], style, Some(272.0));
        let height = (16.0 + words).max(36.0);
        menu = menu.raw(
            note(NODE_API_UPGRADE, k)
                .key("model-node-api-upgrade")
                .role("status")
                .padding(8.0),
            288.0,
            height,
        );
        fixed += height + 4.0;
    }
    if !(stale || company && groups.is_empty())
        && (recover
            || current["unavailable"] == true
            || chosen["available"] == false
            || missing_node_model(&bot, data, &groups))
    {
        menu = menu.raw(
            note(
                if recover && !groups.is_empty() {
                    "为 Bot 选择新的默认模型"
                } else {
                    "模型已不可用，请重新选择。"
                },
                k,
            )
            .padding(8.0),
            288.0,
            36.0,
        );
        fixed += 40.0;
    }
    if !company
        && bot["can_change_provider"] == false
        && let Some(reason) = bot["provider_change_blocked_reason"].as_str()
    {
        menu = menu.raw(note(reason, k).padding(8.0), 288.0, 36.0);
        fixed += 40.0;
    }
    if in_tab && !company && !recover {
        let style = crate::theme::font(k, 12.0, 400.0).lh(crate::theme::line(k, 16.8));
        let scope_note = "当前仅切换此标签页模型；切换引擎请回到主对话";
        let (_, words) = rune::text::measure(&tr(scope_note), &[], style, Some(272.0));
        let height = (16.0 + words).max(36.0);
        menu = menu.raw(
            note(scope_note, k).key("model-tab-scope-note").padding(8.0),
            288.0,
            height,
        );
        fixed += height + 4.0;
    }
    if stale || groups.is_empty() {
        let retry = action(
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
        menu = menu.raw(controls.child(retry), 288.0, 44.0);
        fixed += 48.0;
    }
    let searchable = groups
        .iter()
        .filter(|g| g["unavailable"].is_null())
        .filter_map(|g| g["rows"].as_array())
        .map(Vec::len)
        .sum::<usize>()
        > 12;
    let query = if searchable {
        let search =
            super::search_well_with(s, k, MODEL_SEARCH, "搜索模型", Vec::new(), |input| {
                input.on_change(|s: &mut State, tx| {
                    s.model_menu.revealed = false;
                    tx.scroll_to_instant("model-list", 0.0, 0.0);
                    tx.instant();
                })
            });
        menu = menu.raw(
            col().w_full().padding(4.0).child(search),
            288.0,
            super::TOOLBAR + 8.0,
        );
        fixed += super::TOOLBAR + 12.0;
        s.edits
            .get(MODEL_SEARCH)
            .map_or_else(String::new, |edit| edit.text.trim().to_lowercase())
    } else {
        String::new()
    };
    // No thread row means inheritance. An explicit null follows the team directly
    // even if the Bot's own default is later changed.
    let scoped = company && company_thread(s, &bot).is_some();
    let base = &bot["company_model"];
    let matching_name = |choice: &Value| {
        groups
            .iter()
            .find(|group| group["vendor"] == choice["vendor"])
            .and_then(|group| group["rows"].as_array())
            .and_then(|rows| rows.iter().find(|row| row["id"] == choice["model"]))
            .and_then(|row| row["name"].as_str())
    };
    let inherited_name = scoped
        .then(|| matching_name(base))
        .flatten()
        .filter(|_| base["available"] == true && chosen["overridden"].is_boolean());
    let inherited = inherited_name.is_some() && chosen["overridden"] == false;
    if company && !groups.is_empty() && query.is_empty() {
        if scoped {
            menu = menu.raw(heading(k, "当前对话", None).px(8.0), 288.0, 24.0);
            fixed += 28.0;
        }
        if let Some(name) = inherited_name {
            let id = id.to_owned();
            let follow = genmubot_client_core::i18n::t("跟随 Bot 默认 · {0}", &[name]);
            menu = menu
                .item("model-inherit-bot", follow, move |s| {
                    write_model(s, &id, &json!({"inherit":true}));
                })
                .checked(inherited)
                .disabled(blocked || (inherited && status.is_none()));
            fixed += 32.0;
        }
        if let Some(name) = matching_name(&data["default_model"]) {
            let follow = genmubot_client_core::i18n::t("跟随团队默认 · {0}", &[name]);
            let following = !inherited && chosen["follows_team"] == true;
            let ask = (shared && (!following || status.is_some())).then(|| follow.clone());
            let id = id.to_owned();
            menu = menu
                .item("model-follow-company", follow, move |s| {
                    select_model(s, &id, &json!({"model":null}), ask.as_deref());
                })
                .checked(following)
                .disabled(blocked || (following && status.is_none()));
            fixed += 32.0;
        }
    }
    let choice_base = if recover {
        s.bots.iter().find(|row| row["id"] == id).unwrap_or(&bot)
    } else {
        &bot
    };
    let (list, rows) = model_list(k, &groups, open, &query, |group, item| {
        let key = group["key"].as_str().unwrap_or("");
        let mid = item["id"].as_str().unwrap_or("default");
        let name = item["name"].as_str().unwrap_or(mid);
        let display = match item["default_effort"].as_str() {
            Some(effort) => format!("{name} · {}", effort_name(Some(effort))),
            None => name.to_owned(),
        };
        let display = if item["id"].is_null() && name != tr("默认") {
            genmubot_client_core::i18n::t("跟随首选 · {0}", &[&display])
        } else {
            display
        };
        let here = models::same_source(&bot, group);
        let picked = here
            && !inherited
            && current["id"] == item["id"]
            && (!company || (chosen["follows_team"] != true && chosen["available"] != false));
        let body = if company {
            Some(json!({"model":{"vendor":group["vendor"],"model":item["id"]}}))
        } else {
            models::pick(choice_base, group, item).ok().map(|body| {
                if in_tab && !recover {
                    json!({"model":body["model"]})
                } else {
                    body
                }
            })
        };
        let off =
            blocked || body.is_none() || (!company && !here && bot["can_change_provider"] == false);
        let key = if group["vendor"].is_string() {
            format!("model-vendor-{key}-{mid}")
        } else {
            format!("model-{key}-{mid}")
        };
        let id = id.to_owned();
        let ask = (recover || (shared && (!picked || status.is_some()))).then(|| display.clone());
        let mut option =
            line(k, &key, display, None, None, false, Some(picked), false).role("radio");
        if picked && query.is_empty() && !s.model_menu.revealed {
            option = option.on_layout_tx(move |s: &mut State, _, tx| {
                if !s.model_menu.revealed {
                    s.model_menu.revealed = true;
                    tx.scroll_center_in_instant("model-list", key.clone());
                }
            });
        }
        if off {
            option.disabled(true).focusable(false).opacity(0.45)
        } else if company && picked && status.is_none() {
            option.disabled(true)
        } else {
            option.on_press(move |s: &mut State| {
                if let Some(body) = &body {
                    select_model(s, &id, body, ask.as_deref());
                }
            })
        }
    });
    let tail = tuning_controls(s, k, &bot, &groups, &current);
    let manage = !s.fixture && s.moves_bots() && (!company || groups.is_empty());
    let bot_default = scoped
        && !stale
        && query.is_empty()
        && chosen["available"] == true
        && !inherited
        && matching_name(chosen).is_some()
        && !matches!(status, Some(ModelChangeStatus::Saving(_)))
        && ["vendor", "model", "follows_team", "effort", "speed"]
            .iter()
            .any(|key| base[*key] != chosen[*key]);
    let others = tail.iter().map(|(_, h)| h + 4.0).sum::<f32>()
        + if manage { 32.0 } else { 0.0 }
        + if bot_default { 43.0 } else { 0.0 };
    if rows > 0 {
        // Never open on a partial row next to the search field.
        let capacity = ((480.0 - fixed - others) / 28.0).floor().max(1.0) as usize;
        let height = rows.min(capacity) as f32 * 28.0;
        menu = menu.raw(
            crate::view::parts::scrollbar(
                k,
                list.min_h(0.0).scroll(rune::ScrollSpec {
                    stick_bottom: false,
                }),
            ),
            288.0,
            height,
        );
    } else if !query.is_empty() {
        menu = menu.raw(
            note("无匹配", k).key("model-search-empty").padding(8.0),
            288.0,
            36.0,
        );
    }
    for (content, h) in tail {
        menu = menu.raw(content, 288.0, h);
    }
    if bot_default {
        let model = if chosen["follows_team"] == true {
            Value::Null
        } else {
            json!({"vendor":chosen["vendor"],"model":chosen["model"]})
        };
        let request =
            json!({"thread":null,"model":model,"effort":chosen["effort"],"speed":chosen["speed"]});
        let id = id.to_owned();
        menu = menu
            .sep()
            .item("model-set-bot-default", tr("设为 Bot 默认"), move |s| {
                write_model(s, &id, &request);
            })
            .disabled(blocked);
    }
    if manage {
        let computer = bot["computer"].as_str().map(str::to_owned);
        menu = menu
            .item("model-manage", tr("管理供应商"), move |s| {
                s.model_menu = ModelMenuState::default();
                let path = crate::model::providers_on(computer.as_deref());
                super::providers::clear_node_edits(s);
                s.providers_computer = computer.clone();
                super::open(s, "providers", Some(&path));
            })
            .icon(&super::super::icons::SLIDERS_HORIZONTAL);
    }
    menu
}

fn tuning_controls(
    s: &State,
    k: &Kit,
    bot: &Value,
    groups: &[Value],
    current: &Value,
) -> Vec<(El, f32)> {
    let id = bot["id"].as_str().unwrap_or_default();
    let blocked = !s.ready || s.model_change_status(id).is_some() || s.stale_chat_models(id);
    let mut tail = Vec::new();
    if let Some(efforts) = current["efforts"]
        .as_array()
        .filter(|items| !items.is_empty())
    {
        tail.push((
            effort_slider(
                s,
                k,
                bot,
                groups,
                efforts,
                current["default_effort"].as_str(),
                blocked,
            ),
            TUNING,
        ));
    }
    tail
}

fn effort_slider(
    s: &State,
    k: &Kit,
    bot: &Value,
    groups: &[Value],
    efforts: &[Value],
    default_effort: Option<&str>,
    blocked: bool,
) -> El {
    let levels: Vec<Option<&str>> = std::iter::once(None)
        .chain(efforts.iter().filter_map(Value::as_str).map(Some))
        .collect();
    let active = bot["effort"].as_str().or(default_effort);
    let selected = levels
        .iter()
        .position(|level| *level == active)
        .unwrap_or(0);
    let max = levels.len() - 1;
    let shown = s
        .model_menu
        .effort_preview
        .or(s.model_menu.effort_pending)
        .unwrap_or(selected)
        .min(max);
    let patches: Vec<Option<Value>> = levels
        .iter()
        .map(|level| models::effort(bot, groups, *level).ok())
        .collect();
    let id = bot["id"].as_str().unwrap_or("").to_owned();
    let thread = s.thread.clone();
    let name = effort_name(levels[shown]);
    // A slider with ticks: dragging previews the level, releasing writes it once.
    let slider = crate::view::parts::Slider {
        key: "model-effort".into(),
        label: tr("思考强度"),
        value: shown as f32,
        min: 0.0,
        max: max as f32,
        step: 1.0,
        width: 272.0,
        value_text: name.clone(),
        ticks: Some(1.0),
        disabled: blocked,
    }
    .build(
        k,
        |s: &mut State, level| s.model_menu.effort_preview = Some(level.round() as usize),
        move |s: &mut State, level| {
            if s.panel.as_deref() != Some("composer-model")
                || s.model_menu.target.as_deref() != Some(id.as_str())
                || s.thread != thread
                || s.model_change_status(&id).is_some()
            {
                return;
            }
            s.model_menu.effort_preview = None;
            let next = level.round() as usize;
            // Against the level still on its way, so going back to the saved one overrides it.
            let current = s.model_menu.effort_pending.unwrap_or(selected);
            if next != current
                && let Some(Some(body)) = patches.get(next)
                && write_model(s, &id, body)
            {
                // The thumb stays where it was let go until the Bot's new level comes back.
                s.model_menu.effort_pending = Some(next);
            }
        },
    );
    tuning(
        k,
        "model-effort-section",
        heading(k, "思考强度", Some(name)),
        slider.mx(4.0),
    )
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
                    model_menu(s, &k).build(&k)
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
            .find(|e| e.key.as_deref() == Some("model-tab-scope-note"))
            .and_then(|e| e.text);
        assert_eq!(
            scope_note.as_deref(),
            Some("当前仅切换此标签页模型；切换引擎请回到主对话")
        );

        let main_rt = render(base_state(None));
        assert!(main_rt.find("model-tab-scope-note").is_none());
    }
}
