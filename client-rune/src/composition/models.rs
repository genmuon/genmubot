//! Pure projection of web/src/ModelMenu.tsx (`cliGroup`, `vendorGroup`, `groupsFor`,
//! `currentRow`, and `pick`). These values configure a Bot; they are never message mentions.
//! Only display/capability fields cross this boundary. Provider binaries, account details,
//! vendor endpoints, keys, errors, and arbitrary response fields are deliberately omitted.

use crate::model::JsonExt;
use genmubot_client_core::i18n::t;
use serde_json::{Value, json};

pub(crate) const GEMINI_SOURCE_REQUIRED: &str =
    "请在模型菜单中选择 Google 或 Vertex AI 下的 Gemini 模型";

fn provider(value: &str) -> bool {
    matches!(
        value,
        "codex" | "claude" | "cursor" | "antigravity" | "opencode" | "gemini"
    )
}

// Match server/src/bot_config.rs::valid_choice exactly. Model IDs are opaque;
// slash/colon forms can be legitimate provider choices rather than local file paths.
fn choice(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && !value.starts_with('-')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._:/@[]-~".contains(&byte))
}

fn text(value: &Value) -> Option<&str> {
    value.as_str().filter(|value| {
        !value
            .chars()
            .any(|ch| ch.is_control() && ch != '\n' && ch != '\t')
    })
}

fn source_id(value: &str) -> bool {
    choice(value)
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

fn vendor_engine(id: &str, engine: &str) -> bool {
    match id {
        "opencode-console" => engine == "opencode",
        "google" | "vertex" => engine == "gemini" || engine == "opencode",
        _ => matches!(engine, "codex" | "claude"),
    }
}

fn nullable(value: &Value) -> Option<&str> {
    value.as_nonempty_str()
}

fn normalize_gemini_provider<'a>(
    provider: Option<&'a str>,
    vendor: Option<&str>,
) -> Option<&'a str> {
    match (provider, vendor) {
        (Some("opencode"), Some("google")) => Some("gemini"),
        _ => provider,
    }
}

pub(crate) fn is_gemini_source(source: &Value) -> bool {
    matches!(source["id"].as_str(), Some("google" | "vertex"))
        || matches!(source["vendor"].as_str(), Some("google" | "vertex"))
        || source["engine"].as_str() == Some("gemini")
        || source["provider"].as_str() == Some("gemini")
}

pub(crate) fn normalize_gemini_model(model: &str) -> &str {
    let mut current = model.trim();
    loop {
        if let Some(rest) = current.strip_prefix("google/") {
            current = rest;
        } else if let Some(rest) = current.strip_prefix("models/") {
            current = rest;
        } else if let Some(rest) = current.strip_prefix("publishers/google/models/") {
            current = rest;
        } else {
            break;
        }
    }
    current
}

pub(crate) fn matches_model_id(gemini: bool, row_id: &str, candidate: &str) -> bool {
    row_id == candidate
        || (gemini && normalize_gemini_model(row_id) == normalize_gemini_model(candidate))
}

pub(crate) fn match_grouped_antigravity_row<'a>(
    item: &'a Value,
    selected: &'a str,
) -> Option<(&'a str, &'a str)> {
    let base = resolved_id(item)?;
    let effort = selected.strip_prefix(base)?.strip_prefix('-')?;
    item["efforts"]
        .as_array()
        .is_some_and(|levels| levels.iter().any(|level| level.as_str() == Some(effort)))
        .then_some((base, effort))
}

fn hidden(source: &Value, model: &Value) -> bool {
    let gemini = is_gemini_source(source);
    let target = model.as_str();
    source["hidden"].as_array().is_some_and(|ids| {
        ids.iter().any(|entry| {
            entry == model
                || match (entry.as_str(), target) {
                    (Some(a), Some(b)) => matches_model_id(gemini, a, b),
                    _ => false,
                }
        })
    })
}

fn fallback() -> Value {
    json!({"id":null,"name":t("默认", &[]),"description":"","efforts":[],"speeds":[]})
}

fn row(value: &Value) -> Option<Value> {
    let id = match value.get("id")? {
        Value::Null => Value::Null,
        Value::String(id) if choice(id) => json!(id),
        _ => return None,
    };
    let name = text(&value["name"])
        .or_else(|| id.as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| t("默认", &[]));
    let mut efforts: Vec<Value> = value
        .list("efforts")
        .iter()
        .filter_map(|value| {
            value
                .as_str()
                .filter(|value| choice(value))
                .map(|value| json!(value))
        })
        .collect();
    // A slider must move in increasing order. Preserve the source's order for
    // unfamiliar scales rather than translating them into invented levels.
    let rank = |v: &Value| {
        [
            "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
        ]
        .iter()
        .position(|level| v == level)
    };
    if efforts.iter().all(|v| rank(v).is_some()) {
        efforts.sort_by_key(rank);
        efforts.dedup();
    } else {
        let mut seen = std::collections::HashSet::new();
        efforts.retain(|effort| seen.insert(effort.clone()));
    }
    let speeds: Vec<Value> = value
        .list("speeds")
        .iter()
        .filter_map(|speed| {
            let id = speed["id"].as_str().filter(|value| choice(value))?;
            Some(json!({"id":id,"name":text(&speed["name"]).unwrap_or(id)}))
        })
        .collect();
    let mut item = json!({"id":id,"name":name,"description":text(&value["description"]).unwrap_or(""),"efforts":efforts,"speeds":speeds});
    if efforts.contains(&value["default_effort"]) {
        item["default_effort"] = value["default_effort"].clone();
    }
    Some(item)
}

fn models(source: &Value) -> Vec<Value> {
    source.list("models").iter().filter_map(row).collect()
}

/// Matches a legacy Antigravity `<base>-<effort>` model ID against grouped rows.
fn grouped_antigravity<'a>(rows: &'a [Value], selected: &'a str) -> Option<(usize, &'a str)> {
    rows.iter()
        .enumerate()
        .find_map(|(at, item)| Some((at, match_grouped_antigravity_row(item, selected)?.1)))
}

fn cli_group(bot: &Value, cli: &Value) -> Value {
    let rows = models(cli);
    let antigravity = cli["id"] == "antigravity";
    let mine = if bot["provider"] == cli["id"] && nullable(&bot["vendor"]).is_none() {
        nullable(&bot["model"])
    } else {
        None
    };
    let mine_row = mine.and_then(|selected| {
        rows.iter()
            .position(|item| item["id"].as_str() == Some(selected))
            .or_else(|| {
                antigravity
                    .then(|| grouped_antigravity(&rows, selected).map(|(at, _)| at))
                    .flatten()
            })
    });
    let preferred = nullable(&cli["preferred"]).and_then(|pref| {
        rows.iter()
            .position(|item| item["id"].as_str() == Some(pref))
            .map(|at| (at, None))
            .or_else(|| {
                antigravity
                    .then(|| grouped_antigravity(&rows, pref).map(|(at, e)| (at, Some(e))))
                    .flatten()
            })
    });
    let preferred_row = preferred.map(|(at, _)| at).or_else(|| {
        // A CLI may resolve its default to a specific model. Only merge it
        // with an exact, visible ID. A display name is never a stable key.
        let default = cli["models"]
            .as_array()?
            .iter()
            .find(|m| m.get("id").is_some_and(Value::is_null))?;
        let id = default["resolved_model"].as_str().filter(|id| choice(id))?;
        rows.iter()
            .position(|row| row["id"] == id && !hidden(cli, &row["id"]))
    });
    let mut lead = preferred_row
        .map(|at| rows[at].clone())
        .or_else(|| rows.iter().find(|item| item["id"].is_null()).cloned())
        .unwrap_or_else(fallback);
    if let Some(at) = preferred_row {
        lead["preferred_id"] = rows[at]["id"].clone();
    }
    lead["id"] = Value::Null;
    lead["name"] = preferred_row
        .map(|at| rows[at]["name"].clone())
        .unwrap_or_else(|| json!(t("默认", &[])));
    if let Some((_, Some(effort))) = preferred {
        lead["default_effort"] = json!(effort);
    }
    let mut visible = vec![lead];
    visible.extend(rows.into_iter().enumerate().filter_map(|(at, item)| {
        let _ = item["id"].as_str()?;
        // The leading row already represents this model, including its capabilities.
        (preferred_row != Some(at) && (Some(at) == mine_row || !hidden(cli, &item["id"])))
            .then_some(item)
    }));
    json!({"key":cli["id"],"name":text(&cli["name"]).unwrap_or_else(||cli["id"].as_str().unwrap_or("")),"provider":cli["id"],"vendor":null,"rows":visible})
}

fn vendor_group(vendor: &Value, mine: Option<&str>) -> Value {
    let gemini = is_gemini_source(vendor);
    let mut rows: Vec<Value> = models(vendor)
        .into_iter()
        .filter(|item| {
            item["id"].as_str().is_some_and(|id| {
                mine.is_some_and(|selected| matches_model_id(gemini, id, selected))
                    || !hidden(vendor, &item["id"])
            })
        })
        .collect();
    // Rust's stable sort preserves the API order within preferred/nonpreferred buckets.
    let preferred = nullable(&vendor["preferred"]);
    rows.sort_by_key(|item| {
        !item["id"]
            .as_str()
            .is_some_and(|id| preferred.is_some_and(|pref| matches_model_id(gemini, id, pref)))
    });
    json!({"key":vendor["id"],"name":text(&vendor["name"]).unwrap_or_else(||vendor["id"].as_str().unwrap_or("")),"provider":vendor["engine"],"vendor":vendor["id"],"rows":rows})
}

fn runs(cli: &Value) -> bool {
    cli["installed"] == true && cli["enabled"] == true
}

/// Custom loopback APIs can also be keyless, but still have editable custom settings.
pub fn is_local_preset(vendor: &Value) -> bool {
    matches!(vendor["id"].as_str(), Some("ollama" | "lmstudio"))
}

pub fn is_key_optional_vendor(vendor: &Value) -> bool {
    vendor["key_optional"] == true || is_local_preset(vendor)
}

/// Whether a saved vendor satisfies credential readiness (has a saved key or is key-optional).
pub fn vendor_has_credentials(vendor: &Value) -> bool {
    vendor["has_key"] != false || is_key_optional_vendor(vendor)
}

/// Whether a saved vendor has at least one visible (non-hidden) selectable model.
pub fn vendor_has_visible_models(vendor: &Value) -> bool {
    models(vendor)
        .iter()
        .any(|item| !item["id"].is_null() && !hidden(vendor, &item["id"]))
        || vendor["added"].as_array().is_some_and(|added| {
            added
                .iter()
                .any(|id| id.as_str().is_some_and(choice) && !hidden(vendor, id))
        })
}

/// Whether an API vendor's engine has a built-in direct API runtime and can run
/// without the corresponding external CLI installed.
///
/// `opencode-console` remains CLI-gated for initial setup and catalogue exposure (matching
/// `server/src/providers.rs`); the server's `api-bridge` support for it is a runtime fallback
/// if the `opencode` binary disappears post-setup.
pub fn direct_api_engine(engine: &str) -> bool {
    matches!(engine, "claude" | "codex" | "gemini")
}

/// Whether a source lists models and the owner has hidden every one of them.
fn all_hidden(source: &Value) -> bool {
    let mut named = models(source)
        .into_iter()
        .filter(|item| !item["id"].is_null())
        .peekable();
    named.peek().is_some() && named.all(|item| hidden(source, &item["id"]))
}

/// The active CLI can stay visible after sign-out, but cannot supply new choices.
pub(super) fn cli_unavailable(cli: &Value) -> Option<&str> {
    if let Some(reason) = text(&cli["bots_unavailable"]).filter(|r| !r.is_empty()) {
        Some(reason)
    } else if cli["installed"] == false {
        Some("未安装")
    } else if cli["enabled"] == false {
        Some("已停用")
    } else if cli["login_unconfirmed"] == true {
        Some("登录未完成")
    } else if cli["signed_in"] == false {
        Some("未登录")
    } else {
        None
    }
}

/// The same check backs a Bot's menus, the default selection and the send gate.
/// A remote subscription additionally needs explicit sign-in evidence.
pub(crate) fn cli_ready(cli: &Value) -> bool {
    runs(cli) && cli_unavailable(cli).is_none()
}

/// CLI groups retain their API order, followed by vendor groups in API order.
/// The Bot's current CLI source can be shown while its status is unknown.
pub fn groups(bot: &Value, providers: &[Value], vendors: &[Value]) -> Vec<Value> {
    groups_with_cli(bot, providers, vendors, |cli| {
        (runs(cli) && cli["signed_in"] != false && cli["login_unconfirmed"] != true)
            || (bot["provider"] == cli["id"] && nullable(&bot["vendor"]).is_none())
    })
}

/// Host subscriptions on a team node need a confirmed sign-in.
pub fn machine_groups(bot: &Value, providers: &[Value], vendors: &[Value]) -> Vec<Value> {
    groups_with_cli(bot, providers, vendors, crate::model::machine_cli_ready)
}

fn groups_with_cli(
    bot: &Value,
    providers: &[Value],
    vendors: &[Value],
    available: impl Fn(&Value) -> bool,
) -> Vec<Value> {
    let mut result = Vec::new();
    for cli in providers {
        if cli["id"] != "gemini"
            && cli["id"].as_str().is_some_and(provider)
            && available(cli)
            && !all_hidden(cli)
        {
            let mut group = cli_group(bot, cli);
            if let Some(reason) = cli_unavailable(cli) {
                group["unavailable"] = reason.into();
            }
            result.push(group);
        }
    }
    result.extend(node_api_groups(bot, providers, vendors));
    result
}

/// Native Gemini has no CLI. Other direct API vendors respect the host's enabled flag.
pub fn node_api_groups(bot: &Value, providers: &[Value], vendors: &[Value]) -> Vec<Value> {
    vendor_groups(Some(bot), vendors, |engine| {
        if engine == "gemini" {
            true
        } else if let Some(cli) = providers.iter().find(|cli| cli["id"] == engine) {
            cli["enabled"] == true && (direct_api_engine(engine) || cli["installed"] == true)
        } else {
            direct_api_engine(engine)
        }
    })
}

/// A team member's models, and a team Bot's: the company's keys alone, on engines its workbench
/// comes with. The server sends nothing else.
pub fn company_groups(vendors: &[Value]) -> Vec<Value> {
    // A previously selected model has no exception to the company's current list.
    vendor_groups(None, vendors, |_| true)
}

fn vendor_groups(
    bot: Option<&Value>,
    vendors: &[Value],
    engine_runs: impl Fn(&str) -> bool,
) -> Vec<Value> {
    let mut result = Vec::new();
    for vendor in vendors {
        let Some(id) = vendor["id"].as_str().filter(|id| source_id(id)) else {
            continue;
        };
        let Some(engine) = vendor["engine"]
            .as_str()
            .filter(|engine| vendor_engine(id, engine))
        else {
            continue;
        };
        let visible = models(vendor)
            .iter()
            .any(|item| !item["id"].is_null() && !hidden(vendor, &item["id"]));
        let active = bot.filter(|bot| bot["vendor"] == id);
        let key_optional_errored = is_key_optional_vendor(vendor)
            && vendor["error"].as_str().is_some_and(|e| !e.is_empty());
        let ready = !key_optional_errored
            && vendor_has_credentials(vendor)
            && visible
            && engine_runs(engine);
        if !all_hidden(vendor) && (active.is_some() || ready) {
            let mut group = vendor_group(vendor, active.and_then(|bot| nullable(&bot["model"])));
            if !ready {
                group["unavailable"] = "不可用".into();
            }
            result.push(group);
        }
    }
    result
}

pub fn same_source(bot: &Value, group: &Value) -> bool {
    let bot_vendor = nullable(&bot["vendor"]);
    let group_vendor = nullable(&group["vendor"]);
    bot_vendor == group_vendor
        && normalize_gemini_provider(nullable(&bot["provider"]), bot_vendor)
            == normalize_gemini_provider(nullable(&group["provider"]), group_vendor)
}

/// Match web currentRow: a model missing from an existing source is unavailable;
/// before its source list arrives the Bot's own choice remains the display fallback.
pub fn current(bot: &Value, groups: &[Value]) -> Value {
    let group = groups.iter().find(|group| same_source(bot, group));
    let selected = nullable(&bot["model"]);
    if let Some(rows) = group
        .filter(|group| group["unavailable"].is_null())
        .and_then(|group| group["rows"].as_array())
    {
        let gemini = group.is_some_and(is_gemini_source);
        if let Some(raw) = rows.iter().find(|item| {
            let item_id = resolved_id(item);
            (selected.is_none() && item["id"].is_null())
                || item_id == selected
                || match (gemini, item_id, selected) {
                    (true, Some(id), Some(sel)) => {
                        normalize_gemini_model(id) == normalize_gemini_model(sel)
                    }
                    _ => false,
                }
        }) && let Some(mut item) = row(raw)
        {
            item["unavailable"] = json!(false);
            if let Some(id) = raw["preferred_id"].as_str().filter(|id| choice(id)) {
                item["preferred_id"] = json!(id);
            }
            return item;
        }
        if let Some(group) = group
            && group["provider"] == "antigravity"
            && nullable(&group["vendor"]).is_none()
            && let Some(selected) = selected
            && let Some((at, effort)) = grouped_antigravity(rows, selected)
            && let Some(mut item) = row(&rows[at])
        {
            item["unavailable"] = json!(false);
            item["default_effort"] = json!(effort);
            item["legacy_effort"] = json!(effort);
            if let Some(id) = rows[at].get("preferred_id") {
                item["preferred_id"] = id.clone();
            }
            return item;
        }
    }
    let mut item = fallback();
    if let Some(model) = selected.filter(|model| choice(model)) {
        item["id"] = json!(model);
        item["name"] = json!(model);
    }
    item["unavailable"] =
        json!(group.is_some_and(|group| selected.is_some() || !group["unavailable"].is_null()));
    item
}

/// A recent entry is only a lookup key into the live, permission-filtered catalogue.
/// Keep neither names nor credentials in the device's workbench preferences.
#[derive(Clone, Debug, Hash, serde::Serialize, serde::Deserialize)]
pub(crate) struct RecentModel {
    target: crate::model::ModelTarget,
    computer: Option<String>,
    provider: String,
    vendor: Option<String>,
    model: Option<String>,
    effort: Option<String>,
}

pub(crate) const HISTORY_LIMIT: usize = 96;

pub(crate) fn resolved_id(item: &Value) -> Option<&str> {
    nullable(&item["id"]).or_else(|| nullable(&item["preferred_id"]))
}

impl RecentModel {
    pub(crate) fn from_current(
        target: crate::model::ModelTarget,
        bot: &Value,
        group: &Value,
        item: &Value,
    ) -> Option<Self> {
        if item["unavailable"] == true
            || bot["shown_company_model"]["available"] == false
            || !group["unavailable"].is_null()
        {
            return None;
        }
        Some(Self {
            target,
            computer: nullable(&bot["computer"]).map(str::to_owned),
            provider: group["provider"].as_str()?.to_owned(),
            vendor: nullable(&group["vendor"]).map(str::to_owned),
            model: resolved_id(item).map(str::to_owned),
            effort: nullable(&bot["effort"])
                .or_else(|| nullable(&item["legacy_effort"]))
                .filter(|level| supports(item, level))
                .map(str::to_owned),
        })
    }

    pub(crate) fn in_scope(&self, target: &crate::model::ModelTarget, bot: &Value) -> bool {
        &self.target == target && self.computer.as_deref() == nullable(&bot["computer"])
    }

    pub(crate) fn matches(&self, group: &Value, item: &Value) -> bool {
        group["provider"] == self.provider
            && self.vendor.as_deref() == nullable(&group["vendor"])
            && self.model.as_deref() == resolved_id(item)
    }

    pub(crate) fn level<'a>(&'a self, item: &Value) -> Option<&'a str> {
        self.effort
            .as_deref()
            .filter(|level| self.model.is_some() && supports(item, level))
    }

    pub(crate) fn remember(self, entries: &mut Vec<Self>) {
        entries.retain(|entry| {
            self.target != entry.target
                || self.computer != entry.computer
                || self.provider != entry.provider
                || self.vendor != entry.vendor
                || self.model != entry.model
        });
        entries.insert(0, self);
        entries.truncate(HISTORY_LIMIT);
    }
}

/// Produce a complete model choice for the Bot PATCH. The supplied row
/// is resolved by id against the displayed group, so its arbitrary fields/capabilities
/// cannot be copied into a request. The server remains the authority for availability.
pub fn pick(bot: &Value, group: &Value, selected: &Value) -> Result<Value, String> {
    let selected_id = selected
        .get("id")
        .filter(|id| id.is_null() || id.as_str().is_some_and(choice))
        .ok_or("所选模型无效，请重新选择。")?;
    let item = group
        .list("rows")
        .iter()
        .find(|item| item.get("id") == Some(selected_id))
        .and_then(row)
        .ok_or("所选模型不在当前列表中，请重新读取。")?;
    pick_listed(bot, group, &item)
}

/// The picker already holds the normalized row from this group. Searching
/// the catalogue for every row while drawing a long list would be quadratic.
pub(crate) fn pick_listed(bot: &Value, group: &Value, item: &Value) -> Result<Value, String> {
    if !group["unavailable"].is_null() {
        return Err("模型已不可用，请重新选择。".into());
    }
    let next_provider = group["provider"]
        .as_str()
        .filter(|value| provider(value))
        .ok_or("模型来源无效，请重新读取模型列表。")?;
    let vendor = match group.get("vendor") {
        Some(Value::Null) => None,
        Some(Value::String(id)) if source_id(id) => Some(id.as_str()),
        _ => return Err("模型供应商无效，请重新读取模型列表。".into()),
    };
    if next_provider == "gemini" && vendor.is_none() {
        return Err(GEMINI_SOURCE_REQUIRED.into());
    }
    if vendor.is_some_and(|id| !vendor_engine(id, next_provider)) {
        return Err("此供应商不能使用所选模型引擎。".into());
    }
    if !same_source(bot, group) && bot["can_change_provider"] == false {
        return Err("当前 Bot 暂时不能更换模型来源，请等待当前操作完成。".into());
    }
    if vendor.is_some() && item["id"].is_null() {
        return Err("请为供应商选择一个具体模型。".into());
    }
    let effort = bot["effort"].as_str().filter(|level| {
        same_source(bot, group)
            && nullable(&bot["model"]) == nullable(&item["id"])
            && supports(item, level)
    });
    let speed = bot["speed"].as_str().filter(|speed| {
        item["speeds"].as_array().is_some_and(|speeds| {
            speeds
                .iter()
                .any(|option| option["id"].as_str() == Some(speed))
        })
    });
    // Earlier choices can commit before this one even if the picker still shows the old Bot.
    Ok(
        json!({"provider":next_provider,"model":item["id"],"vendor":vendor,"effort":effort,"speed":speed}),
    )
}

pub(crate) fn supports(item: &Value, level: &str) -> bool {
    item["efforts"]
        .as_array()
        .is_some_and(|levels| levels.iter().any(|value| value == level))
}

/// A null effort override restores the model default.
pub fn effort(bot: &Value, groups: &[Value], selected: Option<&str>) -> Result<Value, String> {
    let item = current(bot, groups);
    if let Some(level) = selected
        && !item["efforts"]
            .as_array()
            .is_some_and(|levels| levels.iter().any(|value| value.as_str() == Some(level)))
    {
        return Err("此模型不支持所选思考强度。".into());
    }
    // Migrating a legacy grouped Antigravity `<base>-<effort>` model when the user changes effort
    // ensures resetting to default or changing levels does not keep the stale suffixed ID.
    if nullable(&bot["model"]) != nullable(&item["id"]) && resolved_id(&item).is_some() {
        return Ok(json!({"model":item["id"],"effort":selected}));
    }
    Ok(json!({"effort":selected}))
}

pub fn speed(bot: &Value, groups: &[Value], selected: Option<&str>) -> Result<Value, String> {
    let item = current(bot, groups);
    if let Some(speed) = selected
        && !item["speeds"].as_array().is_some_and(|speeds| {
            speeds
                .iter()
                .any(|value| value["id"].as_str() == Some(speed))
        })
    {
        return Err("此模型不支持所选速度。".into());
    }
    Ok(json!({"speed":selected}))
}

#[cfg(test)]
#[path = "models_tests.rs"]
mod tests;
