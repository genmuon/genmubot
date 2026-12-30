//! Saved model vendors, API probing, and credentials used to launch them.
use super::*;
use crate::api_bridge::Protocol;

/// What a list mixes in that no CLI can talk to. Whatever this misses, the owner can hide.
pub(super) const NOT_CHAT: [&str; 12] = [
    "embed",
    "rerank",
    "whisper",
    "tts",
    "transcri",
    "realtime",
    "audio",
    "image",
    "dall-e",
    "sora",
    "video",
    "moderation",
];
#[derive(Default, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct VendorForm {
    #[serde(default)]
    pub(super) name: String,
    #[serde(default)]
    pub(super) engine: String,
    #[serde(default)]
    pub(super) base_url: String,
    #[serde(default)]
    pub(super) api_key: String,
}
/// A vendor that needs nothing but its key, saved under its own id.
pub(super) struct Preset {
    pub(super) id: &'static str,
    pub(super) name: &'static str,
    pub(super) engine: &'static str,
    pub(super) keys_page: &'static str,
    /// A key only works where it was issued, so each address and its model list get a turn.
    pub(super) regions: &'static [(&'static str, &'static str)],
    /// From the vendor's docs, where its list doesn't say: the levels of a model whose id holds
    /// the word, the first that does ("" is any model). No word, no level offered.
    pub(super) efforts: &'static [(&'static str, &'static [&'static str])],
}
fn strip_dated_snapshot(name: &str) -> &str {
    name.rsplit_once("-20")
        .filter(|(_, date)| {
            let digits = date.replace('-', "");
            digits.len() == 6 && digits.bytes().all(|c| c.is_ascii_digit())
        })
        .map_or(name, |(id, _)| id)
}

fn strip_model_decorations(name: &str) -> &str {
    let bare = name.rsplit('/').next().unwrap_or(name);
    let bare = bare.split(':').next().unwrap_or(bare);
    let bare = bare.strip_suffix("[1m]").unwrap_or(bare);
    strip_dated_snapshot(bare)
}

// Model lists from these APIs may carry only an ID. Match documented models,
// including dated snapshots, without applying a provider-wide scale to unknown IDs.
pub(super) fn documented_effort(
    vendor: &str,
    name: &str,
) -> Option<(&'static [&'static str], Option<&'static str>)> {
    const THREE: &[&str] = &["low", "medium", "high"];
    const FOUR: &[&str] = &["low", "medium", "high", "xhigh"];
    const FIVE: &[&str] = &["low", "medium", "high", "xhigh", "max"];
    const OFF: &[&str] = &["none", "low", "medium", "high", "xhigh"];
    const MINIMAL: &[&str] = &["minimal", "low", "medium", "high"];
    let name = name.to_ascii_lowercase();
    let base = name.split(':').next().unwrap_or(name.as_str());
    let base = base.strip_suffix("[1m]").unwrap_or(base);
    let id = strip_dated_snapshot(base);
    let high = Some("high");
    let medium = Some("medium");
    let low = Some("low");
    let rule: (&[&str], Option<&str>) = match vendor {
        "openai" => match id {
            "gpt-6.3-astra" | "gpt-6-astra" => (FIVE, medium),
            "gpt-6.2-astra" | "gpt-6.2-sol" | "gpt-6.1-terra" => (FIVE, low),
            "gpt-6.1-sol" | "gpt-5.6-luna" | "gpt-5.6-terra" => (FIVE, medium),
            "gpt-6-sol" | "gpt-6-luna" | "gpt-5.6" | "gpt-5.6-sol" => {
                (&["none", "low", "medium", "high", "xhigh", "max"], medium)
            }
            "gpt-5.5-pro" => (&["medium", "high", "xhigh"], high),
            "gpt-5.4-pro" => (&["medium", "high", "xhigh"], medium),
            "gpt-5.2-pro" => (&["medium", "high", "xhigh"], None),
            "gpt-5.5" => (OFF, medium),
            "gpt-5.4" | "gpt-5.4-mini" | "gpt-5.4-nano" | "gpt-5.2" => (OFF, Some("none")),
            "gpt-5.1" => (&["none", "low", "medium", "high"], Some("none")),
            "gpt-5" | "gpt-5-mini" | "gpt-5-nano" => (MINIMAL, medium),
            "o1" | "o3" | "o3-mini" | "o4-mini" => (THREE, medium),
            _ => return None,
        },
        "anthropic" => match id {
            "claude-opus-5-5" | "claude-haiku-5-5" => (FIVE, medium),
            "claude-opus-5-6" | "claude-sonnet-5-6" | "claude-sonnet-5-5" | "claude-sonnet-5"
            | "claude-opus-5" | "claude-opus-4-8" | "claude-opus-4-7" | "claude-fable-5"
            | "claude-fable-5-1" | "claude-fable-5-2" | "claude-mythos-5" | "claude-mythos-5-1"
            | "claude-mythos-5-2" => (FIVE, high),
            "claude-sonnet-4-6" | "claude-opus-4-6" => (&["low", "medium", "high", "max"], high),
            "claude-opus-4-5" => (THREE, high),
            _ => return None,
        },
        GOOGLE | VERTEX => match id.strip_suffix("-preview").unwrap_or(id) {
            "gemini-4-neon" | "gemini-4-hydrogen" => (FOUR, high),
            "gemini-4-carbon" | "gemini-4-argon" | "gemini-3.8-flash" => (THREE, medium),
            "gemini-3.6-flash" => (MINIMAL, medium),
            "gemini-3.5-flash-lite" | "gemini-3.1-flash-lite" => (MINIMAL, Some("minimal")),
            "gemini-3.1-pro" => (THREE, high),
            "gemini-3-pro" => (&["low", "high"], high),
            "gemini-3-flash" => (MINIMAL, high),
            "gemini-2.5-pro" | "gemini-2.5-flash" | "gemini-2.5-flash-lite" => (THREE, None),
            _ => return None,
        },
        "xai" => match id {
            "grok-4.7" | "grok-4.6" => (FOUR, high),
            "grok-4.5" => (THREE, high),
            "grok-4.3" => (&["none", "low", "medium"], low),
            "grok-3-mini" | "grok-3-mini-fast" => (&["low", "high"], high),
            _ => return None,
        },
        "deepseek" if id.starts_with("deepseek-v4") => (&["low", "high", "max"], high),
        _ => return None,
    };
    Some(rule)
}

fn vendor_host(base_url: Option<&str>) -> Option<String> {
    base_url
        .and_then(|raw| reqwest::Url::parse(raw.trim()).ok())
        .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
}

fn documented_model_effort(
    vendor: &str,
    base_host: Option<&str>,
    model_id: &str,
) -> Option<(&'static [&'static str], Option<&'static str>)> {
    if let Some(rule) = documented_effort(vendor, model_id) {
        return Some(rule);
    }
    match base_host {
        Some("api.openai.com") => {
            if let Some(rule) = documented_effort("openai", model_id) {
                return Some(rule);
            }
        }
        Some("api.anthropic.com") => {
            if let Some(rule) = documented_effort("anthropic", model_id) {
                return Some(rule);
            }
        }
        _ => {}
    }
    if let Some((prefix, slug)) = model_id.split_once('/') {
        let mapped = match prefix.to_ascii_lowercase().as_str() {
            "openai" => Some("openai"),
            "anthropic" => Some("anthropic"),
            "google" => Some(GOOGLE),
            "x-ai" | "xai" => Some("xai"),
            "deepseek" => Some("deepseek"),
            _ => None,
        };
        if let Some(mapped) = mapped {
            return documented_effort(mapped, slug);
        }
    }
    None
}

pub(crate) fn adaptive_claude(model: &str) -> bool {
    documented_effort("anthropic", model).is_some_and(|(levels, _)| levels.contains(&"max"))
}

pub fn vendor_can_fast(id: &str, engine: &str) -> bool {
    engine == "codex" && !is_local_vendor(id) && !PRESETS.iter().any(|p| p.id == id)
}

pub(super) fn documented_ultrafast_openai(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        strip_model_decorations(&lower),
        "gpt-6.2-astra" | "gpt-6.2-sol" | "gpt-6.1-sol" | "gpt-6-astra"
    )
}

fn documented_openai_speeds(name: &str) -> Vec<Value> {
    let lower = name.to_ascii_lowercase();
    let id = strip_model_decorations(&lower);
    if id.ends_with("-pro")
        || id.contains("-pro-")
        || id.ends_with("-nano")
        || id.contains("-nano-")
        || id == "o1"
        || id.starts_with("o1-")
        || id.starts_with("o3-mini")
        || id.starts_with("gpt-3.5")
        || id.starts_with("gpt-4-turbo")
        || id == "gpt-4"
        || id.starts_with("gpt-4-0")
        || id.starts_with("gpt-4-32k")
        || id.contains("search")
    {
        return Vec::new();
    }
    if documented_ultrafast_openai(&lower) {
        return vec![
            json!({"id": "priority", "name": "Fast"}),
            json!({"id": "ultrafast", "name": "Ultrafast"}),
        ];
    }
    if id.starts_with("gpt-6")
        || id.starts_with("gpt-5")
        || id.starts_with("gpt-4.1")
        || id.starts_with("gpt-4o")
        || id.starts_with("chatgpt-4o")
        || id == "o3"
        || id.starts_with("o4-mini")
        || id.starts_with("codex-")
        || id.starts_with("gpt-reserve")
    {
        return vec![json!({"id": "priority", "name": "Fast"})];
    }
    Vec::new()
}

fn documented_anthropic_speeds(name: &str) -> Vec<Value> {
    let lower = name.to_ascii_lowercase();
    let id = strip_model_decorations(&lower);
    if id.starts_with("claude-fable-5")
        || id.starts_with("claude-mythos-5")
        || id == "claude-opus-5-5"
        || id == "claude-opus-4-6"
    {
        vec![json!({"id": "fast", "name": "Fast"})]
    } else {
        Vec::new()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AutoSpeedKind {
    OpenAi,
    Anthropic,
    OpenRouter,
    Groq,
}

fn auto_speed_kind(id: &str, base_host: Option<&str>) -> Option<AutoSpeedKind> {
    match id {
        "openai" => Some(AutoSpeedKind::OpenAi),
        "anthropic" => Some(AutoSpeedKind::Anthropic),
        "openrouter" => Some(AutoSpeedKind::OpenRouter),
        _ => match base_host {
            Some("api.openai.com") => Some(AutoSpeedKind::OpenAi),
            Some("api.anthropic.com") => Some(AutoSpeedKind::Anthropic),
            Some("openrouter.ai") => Some(AutoSpeedKind::OpenRouter),
            Some("api.groq.com") => Some(AutoSpeedKind::Groq),
            _ => None,
        },
    }
}

fn normalize_vendor_speed_tier(
    engine: &str,
    raw_id: &str,
    raw_name: Option<&str>,
) -> Option<Value> {
    let trimmed = raw_id.trim();
    if !bot_config::valid_choice(trimmed) {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(lower.as_str(), "default" | "standard") {
        return None;
    }
    let (id, default_name) = match lower.as_str() {
        "fast" | "priority" if engine == "codex" => ("priority", "Fast"),
        "fast" => ("fast", "Fast"),
        "priority" => ("priority", "Fast"),
        "performance" => ("performance", "Fast"),
        "nitro" => ("nitro", "Fast"),
        "ultrafast" | "ultra_fast" | "ultra-fast" => ("ultrafast", "Ultrafast"),
        _ => (trimmed, trimmed),
    };
    let name = raw_name
        .map(str::trim)
        .filter(|n| !n.is_empty() && n.len() <= 64)
        .unwrap_or(default_name);
    Some(json!({"id": id, "name": name}))
}

pub const OPENCODE_CONSOLE: &str = "opencode-console";
/// Built-in native Gemini API presets (Google AI Studio and Google Vertex AI).
pub const GOOGLE: &str = "google";
pub const VERTEX: &str = "vertex";
// Google may still list these during a staged retirement. Access varies
// by project, so a model name alone never means the model is unavailable.
const GOOGLE_TRANSITIONS: [&str; 4] = [
    "gemini-2.5-pro",
    "gemini-2.5-flash",
    "gemini-2.5-flash-lite",
    "gemini-4-argon",
];
/// Built-in first-class local OpenAI-compatible runtimes (keyless, loopback only).
pub const OLLAMA: &str = "ollama";
pub const LMSTUDIO: &str = "lmstudio";

pub fn is_key_optional_vendor(id: &str) -> bool {
    matches!(id, OLLAMA | LMSTUDIO)
}

pub fn is_local_vendor(id: &str) -> bool {
    is_key_optional_vendor(id)
}

/// A public catalogue does not imply anonymous generation. Only loopback
/// servers can be used without a credential.
pub(super) fn key_optional(id: &str, base_url: &str) -> bool {
    is_local_vendor(id)
        || (crate::api_bridge::is_loopback_base_url(base_url)
            && !PRESETS.iter().any(|p| p.id == id))
}

pub(super) const PRESETS: &[Preset] = &[
    Preset {
        id: "anthropic",
        name: "Anthropic",
        engine: "claude",
        keys_page: "https://platform.claude.com/settings/keys",
        regions: &[(
            "https://api.anthropic.com",
            "https://api.anthropic.com/v1/models?limit=1000",
        )],
        efforts: &[],
    },
    Preset {
        id: "openai",
        name: "OpenAI",
        engine: "codex",
        keys_page: "https://platform.openai.com/api-keys",
        regions: &[(
            "https://api.openai.com/v1",
            "https://api.openai.com/v1/models",
        )],
        efforts: &[],
    },
    Preset {
        id: GOOGLE,
        name: "Google",
        engine: "gemini",
        keys_page: "https://aistudio.google.com/apikey",
        regions: &[(
            crate::gemini_bridge::DEFAULT_GOOGLE_BASE_URL,
            "https://generativelanguage.googleapis.com/v1beta/models?pageSize=1000",
        )],
        efforts: &[],
    },
    Preset {
        id: VERTEX,
        name: "Google Vertex AI",
        engine: "gemini",
        keys_page: "https://console.cloud.google.com/vertex-ai/studio",
        regions: &[(
            "https://aiplatform.googleapis.com/v1",
            "https://aiplatform.googleapis.com/v1/publishers/google/models",
        )],
        efforts: &[],
    },
    Preset {
        id: OPENCODE_CONSOLE,
        name: "OpenCode Console",
        engine: "opencode",
        keys_page: "https://opencode.ai/console",
        regions: &[(
            "https://opencode.ai/console/api/v1",
            "https://opencode.ai/console/api/v1/models",
        )],
        efforts: &[],
    },
    Preset {
        id: "openrouter",
        name: "OpenRouter",
        engine: "claude",
        keys_page: "https://openrouter.ai/settings/keys",
        regions: &[(
            "https://openrouter.ai/api",
            "https://openrouter.ai/api/v1/models",
        )],
        efforts: &[],
    },
    Preset {
        id: "deepseek",
        name: "DeepSeek",
        engine: "claude",
        keys_page: "https://platform.deepseek.com/api_keys",
        regions: &[(
            "https://api.deepseek.com/anthropic",
            "https://api.deepseek.com/models",
        )],
        efforts: &[],
    },
    Preset {
        id: "moonshot",
        name: "Kimi",
        engine: "claude",
        keys_page: "https://platform.kimi.com/console/api-keys",
        regions: &[
            (
                "https://api.moonshot.cn/anthropic",
                "https://api.moonshot.cn/v1/models",
            ),
            (
                "https://api.moonshot.ai/anthropic",
                "https://api.moonshot.ai/v1/models",
            ),
            (
                "https://api.kimi.com/coding",
                "https://api.kimi.com/coding/v1/models",
            ),
        ],
        efforts: &[("", &["low", "high", "max"])],
    },
    Preset {
        id: "zhipu",
        name: "Z.ai",
        engine: "claude",
        keys_page: "https://bigmodel.cn/usercenter/proj-mgmt/apikeys",
        regions: &[
            (
                "https://open.bigmodel.cn/api/anthropic",
                "https://open.bigmodel.cn/api/paas/v4/models",
            ),
            (
                "https://api.z.ai/api/anthropic",
                "https://api.z.ai/api/paas/v4/models",
            ),
        ],
        // GLM-5.2 runs low as high; the later ones have all three.
        efforts: &[("glm-5.2", &["high", "max"]), ("", &["low", "high", "max"])],
    },
    Preset {
        id: "dashscope",
        name: "Qwen",
        engine: "claude",
        keys_page: "https://bailian.console.aliyun.com/",
        regions: &[
            (
                "https://dashscope.aliyuncs.com/apps/anthropic",
                "https://dashscope.aliyuncs.com/compatible-mode/v1/models",
            ),
            (
                "https://dashscope-intl.aliyuncs.com/apps/anthropic",
                "https://dashscope-intl.aliyuncs.com/compatible-mode/v1/models",
            ),
            (
                "https://coding.dashscope.aliyuncs.com/apps/anthropic",
                "https://coding.dashscope.aliyuncs.com/v1/models",
            ),
        ],
        // Each model has its own, and some refuse any other.
        efforts: &[
            ("qwen4-max", &["low", "high", "xhigh"]),
            ("qwen3.8-max", &["low", "medium", "xhigh"]),
            ("qwen3.8-flash", &["low", "medium", "xhigh"]),
            ("kimi-k3.1-pro", &["low", "medium", "high", "max"]),
            ("glm-5.3", &["low", "high", "max"]),
            ("glm-5.2", &["high", "max"]),
            ("deepseek-v4-pro", &["high", "max"]),
        ],
    },
    Preset {
        id: "ark",
        name: "Doubao",
        engine: "claude",
        keys_page: "https://console.volcengine.com/ark",
        regions: &[(
            "https://ark.cn-beijing.volces.com/api/compatible",
            "https://ark.cn-beijing.volces.com/api/v3/models",
        )],
        efforts: &[
            ("doubao-seed-2", &["minimal", "low", "medium", "high"]),
            ("thinking", &["low", "medium", "high"]),
        ],
    },
    Preset {
        id: "minimax",
        name: "MiniMax",
        engine: "claude",
        keys_page: "https://platform.minimaxi.com/user-center/basic-information/interface-key",
        regions: &[
            (
                "https://api.minimaxi.com/anthropic",
                "https://api.minimaxi.com/v1/models",
            ),
            (
                "https://api.minimax.io/anthropic",
                "https://api.minimax.io/v1/models",
            ),
        ],
        efforts: &[("m3.1-flash", &["low", "medium", "high", "xhigh", "max"])],
    },
    Preset {
        id: "siliconflow",
        name: "SiliconFlow",
        engine: "claude",
        keys_page: "https://cloud.siliconflow.cn/account/ak",
        regions: &[
            (
                "https://api.siliconflow.cn",
                "https://api.siliconflow.cn/v1/models?sub_type=chat",
            ),
            (
                "https://api.siliconflow.com",
                "https://api.siliconflow.com/v1/models?sub_type=chat",
            ),
        ],
        efforts: &[],
    },
    Preset {
        id: "xai",
        name: "xAI Grok",
        engine: "codex",
        keys_page: "https://console.x.ai",
        regions: &[("https://api.x.ai/v1", "https://api.x.ai/v1/models")],
        efforts: &[],
    },
    Preset {
        id: OLLAMA,
        name: "Ollama",
        engine: "codex",
        keys_page: "https://ollama.com",
        regions: &[(
            "http://127.0.0.1:11434/v1",
            "http://127.0.0.1:11434/v1/models",
        )],
        efforts: &[],
    },
    Preset {
        id: LMSTUDIO,
        name: "LM Studio",
        engine: "codex",
        keys_page: "https://lmstudio.ai",
        regions: &[(
            "http://127.0.0.1:1234/v1",
            "http://127.0.0.1:1234/v1/models",
        )],
        efforts: &[],
    },
];
pub(super) fn key_slot(id: &str) -> String {
    format!("vendor:{id}")
}
const COMPANY_KEY_PREFIX: &str = "company-vendor:";

fn company_key_slot(id: &str) -> String {
    format!("{COMPANY_KEY_PREFIX}{id}")
}

pub fn company_key(a: &App, id: &str) -> Option<String> {
    key_in(a, &company_key_slot(id))
}

pub(super) fn team_vendor(a: &crate::App, id: &str) -> bool {
    a.in_team()
        && !is_local_vendor(id)
        && (PRESETS.iter().any(|preset| preset.id == id)
            || (company_custom_id(id) && company_key(a, id).is_some()))
}

pub(super) fn require_company_vendor_key(
    a: &App,
    choice: &bot_config::ModelChoice,
) -> Result<(), String> {
    if choice
        .vendor
        .as_deref()
        .is_some_and(|id| team_vendor(a, id) && company_key(a, id).is_none())
    {
        return Err("模型供应商不可用，请重新选择".into());
    }
    Ok(())
}

pub fn forget_company_keys(a: &App) -> Result<(), ApiError> {
    let ids = a.connectors.store.ids(COMPANY_KEY_PREFIX);
    if !ids.is_empty() {
        let _c = a.db.lock().unwrap();
        a.connectors
            .store
            .remove(&ids.iter().map(String::as_str).collect::<Vec<_>>())
            .map_err(bad)?;
        for slot in &ids {
            if let Some(id) = slot.strip_prefix(COMPANY_KEY_PREFIX) {
                a.probes.bump_vendor_version(id);
            }
        }
    }
    Ok(())
}

pub(super) fn stored_key(a: &App, id: &str) -> Option<String> {
    key_in(a, &key_slot(id))
}
fn key_in(a: &App, slot: &str) -> Option<String> {
    a.connectors
        .store
        .get(slot)?
        .fields
        .remove("api_key")
        .filter(|key| !key.is_empty())
}
pub(super) fn valid_vendor_key(id: &str, key: &str, allow_op: bool) -> Result<(), ApiError> {
    if !allow_op && key.trim_start().starts_with("op://") {
        return Err(bad("API Key 无效"));
    }
    if id == VERTEX {
        if key.len() > 16_384
            || key
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        {
            return Err(bad("API Key 无效"));
        }
        if key.trim_start().starts_with('{')
            && crate::gemini_bridge::ServiceAccount::parse(key).is_err()
        {
            return Err(bad("服务账号 JSON 格式无效"));
        }
        return Ok(());
    }
    if key.len() > 4096 || key.chars().any(char::is_control) {
        return Err(bad("API Key 无效"));
    }
    Ok(())
}

pub(super) fn vendor_options(r: &rusqlite::Row, selected: Option<&str>) -> rusqlite::Result<Value> {
    let id: String = r.get(0)?;
    let engine: String = r.get(2)?;
    let base_url: String = r.get(3)?;
    let listed: Vec<Value> = serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default();
    let chosen: Option<Vec<Value>> = r
        .get::<_, Option<String>>(6)?
        .and_then(|levels| serde_json::from_str(&levels).ok());
    let models = match selected {
        Some(selected) => listed
            .iter()
            .find(|m| m["id"] == selected)
            .map(std::slice::from_ref)
            .unwrap_or_default(),
        None => &listed,
    };
    Ok(vendor_models_at(
        &id,
        &engine,
        Some(&base_url),
        models,
        chosen.as_ref(),
        r.get(7)?,
    ))
}

pub(super) fn vendor_row(a: &App, r: &rusqlite::Row) -> rusqlite::Result<Value> {
    let id: String = r.get(0)?;
    let mut row = vendor_options(r, None)?;
    row["has_key"] = json!(if team_vendor(a, &id) {
        company_key(a, &id).is_some()
    } else {
        is_key_optional_vendor(&id) || stored_key(a, &id).is_some()
    });
    row["key_optional"] = json!(
        is_local_vendor(&id)
            || (row["has_key"] == false && key_optional(&id, r.get_ref(3)?.as_str()?))
    );
    // A preset's name is the code's: a rename reaches the rows saved under the old one.
    row["name"] = match PRESETS.iter().find(|preset| preset.id == id) {
        Some(preset) => json!(preset.name),
        None => json!(r.get::<_, String>(1)?),
    };
    row["base_url"] = json!(r.get::<_, String>(3)?);
    row["error"] = json!(r.get::<_, Option<String>>(5)?);
    Ok(row)
}

#[cfg(test)]
pub(super) fn vendor_models(
    id: &str,
    engine: &str,
    listed: &[Value],
    chosen: Option<&Vec<Value>>,
    fast: bool,
) -> Value {
    vendor_models_at(id, engine, None, listed, chosen, fast)
}

pub(super) fn vendor_models_at(
    id: &str,
    engine: &str,
    base_url: Option<&str>,
    listed: &[Value],
    chosen: Option<&Vec<Value>>,
    fast: bool,
) -> Value {
    let tier = if engine == "codex" {
        "priority"
    } else {
        "fast"
    };
    let preset = PRESETS.iter().find(|preset| preset.id == id);
    let base_host = vendor_host(base_url);
    let auto_speed = auto_speed_kind(id, base_host.as_deref());
    // Official presets and recognized API hosts auto-detect per-model speed tiers without a manual
    // switch; generic custom Codex relays still expose `can_fast` for manual opt-in/out.
    let can_fast = auto_speed.is_none() && vendor_can_fast(id, engine);
    let base_speeds = if can_fast && fast {
        vec![json!({"id": tier, "name": "Fast"})]
    } else {
        Vec::new()
    };
    let mut all_speeds = base_speeds.clone();
    // These presets describe effort per model. A saved vendor filter can only narrow
    // that set. Custom relays can still use owner-supplied levels if discovery is silent.
    let per_model = matches!(
        id,
        "anthropic" | "openai" | "xai" | "deepseek" | GOOGLE | VERTEX
    ) || !preset.is_none_or(|p| p.efforts.is_empty());
    let mut levels = [false; LEVELS.len()];
    let mut explicit = false;
    let models = listed
        .iter()
        .filter_map(|m| {
            let model_id = m["id"].as_str()?;
            let documented = documented_model_effort(id, base_host.as_deref(), model_id);
            let generic_efforts = m["generic_efforts"] == true;
            let own = m["efforts"]
                .as_array()
                .filter(|_| !(generic_efforts && documented.is_some()))
                .cloned()
                .or_else(|| {
                    let levels = documented.map(|(levels, _)| levels).or_else(|| {
                        let lower = model_id.to_lowercase();
                        preset?
                            .efforts
                            .iter()
                            .find(|(word, _)| lower.contains(word))
                            .map(|(_, levels)| *levels)
                    })?;
                    Some(levels.iter().map(|level| json!(level)).collect())
                })
                .or_else(|| m["efforts"].as_array().cloned())
                .or_else(|| per_model.then(Vec::new));
            if let Some(own) = &own {
                explicit = true;
                for (index, level) in LEVELS.iter().enumerate() {
                    levels[index] |= own.iter().any(|l| l == level);
                }
            }
            let model_speeds = if let Some(reported) = m["speeds"].as_array() {
                let mut normalized = Vec::new();
                for entry in reported {
                    let raw_id = entry["id"].as_str().or_else(|| entry.as_str());
                    if let Some(tier_val) = raw_id.and_then(|raw| {
                        normalize_vendor_speed_tier(engine, raw, entry["name"].as_str())
                    }) {
                        if !normalized
                            .iter()
                            .any(|existing: &Value| existing["id"] == tier_val["id"])
                        {
                            normalized.push(tier_val);
                        }
                    }
                }
                normalized
            } else {
                match auto_speed {
                    Some(AutoSpeedKind::OpenAi) => documented_openai_speeds(model_id),
                    Some(AutoSpeedKind::Anthropic) => documented_anthropic_speeds(model_id),
                    Some(AutoSpeedKind::OpenRouter) => {
                        if !model_id.contains(':') {
                            vec![json!({"id": "nitro", "name": "Fast"})]
                        } else {
                            Vec::new()
                        }
                    }
                    Some(AutoSpeedKind::Groq) => {
                        vec![json!({"id": "performance", "name": "Fast"})]
                    }
                    None if m["has_service_tier"] == true && !is_local_vendor(id) => {
                        vec![json!({"id": tier, "name": "Fast"})]
                    }
                    None if can_fast && fast => {
                        let mut fallback = base_speeds.clone();
                        if engine == "codex" && documented_ultrafast_openai(model_id) {
                            fallback.push(json!({"id": "ultrafast", "name": "Ultrafast"}));
                        }
                        fallback
                    }
                    None => Vec::new(),
                }
            };
            for tier_val in &model_speeds {
                if !all_speeds
                    .iter()
                    .any(|existing| existing["id"] == tier_val["id"])
                {
                    all_speeds.push(tier_val.clone());
                }
            }
            let name = m["name"].as_str().unwrap_or(model_id);
            let efforts = effective_efforts(own.as_ref(), chosen);
            let default = m["default_effort"]
                .as_str()
                .or_else(|| documented.and_then(|(_, level)| level));
            Some(with_default_effort(
                model(
                    model_id.into(),
                    name.into(),
                    "".into(),
                    Value::Array(efforts),
                    Value::Array(model_speeds),
                ),
                default,
            ))
        })
        .collect();
    let speeds = Value::Array(all_speeds);
    let discovered: Vec<_> = LEVELS
        .iter()
        .zip(levels)
        .filter_map(|(level, supported)| supported.then_some(*level))
        .collect();
    let supported = if explicit {
        Some(discovered.clone())
    } else if let Some(preset) = preset.filter(|p| !p.efforts.is_empty()) {
        Some(
            LEVELS
                .into_iter()
                .filter(|level| {
                    preset
                        .efforts
                        .iter()
                        .any(|(_, levels)| levels.contains(level))
                })
                .collect(),
        )
    } else if per_model || is_local_vendor(id) || id == OPENCODE_CONSOLE {
        Some(Vec::new())
    } else {
        None
    };
    let mut row = json!({
        "id": id,
        "engine": engine,
        "supported_efforts": supported,
        "speeds": speeds,
        "fast": fast,
        "can_fast": can_fast,
    });
    row["models"] = Value::Array(models);
    row["efforts"] = chosen.map_or_else(|| json!(discovered), |levels| json!(levels));
    row
}

#[cfg(unix)]
pub(super) fn company_preset(id: &str) -> Result<&'static Preset, ApiError> {
    PRESETS
        .iter()
        .find(|preset| preset.id == id && !is_local_vendor(preset.id))
        .ok_or_else(|| unknown("找不到这个供应商"))
}

#[derive(Default, Deserialize, serde::Serialize)]
pub struct CompanyVendorCatalogue {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    pub base_url: Option<String>,
    pub models: Vec<Value>,
    pub error: Option<String>,
}

/// A company-owned preset has the same display and model options as a personal one.
#[cfg(unix)]
pub fn company_vendor_row(
    id: &str,
    base_url: Option<&str>,
    models: &[Value],
    has_key: bool,
    error: Option<&str>,
    choices: &Value,
) -> Result<Value, ApiError> {
    let preset = company_preset(id)?;
    let base = preset
        .regions
        .iter()
        .find(|(base, _)| Some(*base) == base_url)
        .unwrap_or(&preset.regions[0])
        .0;
    company_custom_vendor_row(
        id,
        preset.name,
        preset.engine,
        base,
        models,
        has_key,
        error,
        choices,
    )
}

#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
pub fn company_custom_vendor_row(
    id: &str,
    name: &str,
    engine: &str,
    base_url: &str,
    models: &[Value],
    has_key: bool,
    error: Option<&str>,
    choices: &Value,
) -> Result<Value, ApiError> {
    let choices = if choices.is_null() {
        ProviderChoices::default()
    } else {
        decode_company_provider_choices(id, choices)?
    };
    let efforts = choices
        .efforts
        .as_ref()
        .map(|levels| levels.iter().map(|level| json!(level)).collect());
    let mut row = vendor_models_at(
        id,
        engine,
        Some(base_url),
        models,
        efforts.as_ref(),
        choices.fast,
    );
    row["name"] = json!(name);
    row["base_url"] = json!(base_url);
    row["has_key"] = json!(has_key);
    row["error"] = json!(error);
    add_choices(&mut row, Some(&json!(choices)));
    Ok(row)
}
/// A model takes no level its vendor doesn't list for it, and a vendor that lists nothing about a
/// model leaves it to the owner.
pub(super) fn effective_efforts(
    own: Option<&Vec<Value>>,
    chosen: Option<&Vec<Value>>,
) -> Vec<Value> {
    match (own, chosen) {
        (Some(own), Some(chosen)) => own
            .iter()
            .filter(|level| chosen.contains(level))
            .cloned()
            .collect(),
        (Some(levels), None) | (None, Some(levels)) => levels.clone(),
        (None, None) => Vec::new(),
    }
}
pub(super) const VENDOR_COLUMNS: &str = "id,name,engine,base_url,models,error,efforts,fast";
pub(super) fn vendor_rows(a: &App, c: &Connection) -> rusqlite::Result<Vec<Value>> {
    let sql = format!("SELECT {VENDOR_COLUMNS} FROM model_vendors ORDER BY created_at,rowid");
    let mut q = c.prepare(&sql)?;
    let rows = q.query_map([], |r| vendor_row(a, r))?.collect();
    rows
}
/// The owner's vendors that can be called now, oldest first: id, name and address.
pub(crate) fn keyed_vendors(
    a: &App,
    c: &Connection,
) -> rusqlite::Result<Vec<(String, String, String)>> {
    let mut q =
        c.prepare("SELECT id,name,base_url FROM model_vendors ORDER BY created_at,rowid")?;
    let rows = q
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<Vec<(String, String, String)>>>()?;
    Ok(rows
        .into_iter()
        .filter(|(id, _, base)| key_optional(id, base) || stored_key(a, id).is_some())
        .map(
            |(id, name, base)| match PRESETS.iter().find(|p| p.id == id) {
                Some(preset) => (id, preset.name.to_owned(), base),
                None => (id, name, base),
            },
        )
        .collect())
}
/// Whether an address the owner added is an API's base, so its other endpoints are beside it.
pub(crate) fn custom_api_base(id: &str, base: &str) -> bool {
    shared_api(id, "codex", base)
}
pub fn vendor_engine(c: &Connection, id: &str) -> rusqlite::Result<Option<String>> {
    c.query_row("SELECT engine FROM model_vendors WHERE id=?1", [id], |r| {
        r.get::<_, String>(0)
    })
    .optional()
}

pub fn vendor_exists(c: &Connection, id: &str) -> rusqlite::Result<bool> {
    if id.is_empty() {
        return Ok(false);
    }
    Ok(vendor_engine(c, id)?.is_some())
}

/// Resolve within one source. Prefer the selection (even if hidden), then the first
/// visible model, then the first available. Cat requires a known catalogue.
pub(super) fn preferred_vendor_model(
    listed: &[Value],
    choices: Option<&Value>,
    allow_unlisted: bool,
) -> Option<String> {
    let choices = choices.unwrap_or(&Value::Null);
    let preferred = choices["preferred"]
        .as_str()
        .filter(|id| bot_config::valid_choice(id));
    let added = choices["added"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str);
    let mut ids = listed
        .iter()
        .filter_map(|m| m["id"].as_str())
        .chain(added)
        .filter(|id| bot_config::valid_choice(id));
    let Some(first) = ids.clone().next() else {
        return preferred.filter(|_| allow_unlisted).map(str::to_owned);
    };
    if let Some(id) = preferred.filter(|id| ids.clone().any(|mid| mid == *id)) {
        return Some(id.to_owned());
    }
    let hidden: BTreeSet<_> = choices["hidden"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    Some(
        ids.find(|id| !hidden.contains(id))
            .unwrap_or(first)
            .to_owned(),
    )
}

/// Loopback ports owned by Genmubot's own API listeners (never valid vendor targets).
pub(super) fn own_loopback_ports(a: &App) -> Vec<u16> {
    crate::runner::loopback_ports(&a.origins())
}

/// Validates that a custom URL for local presets (`ollama` / `lmstudio`) targets loopback only
/// and never targets Genmubot's own local API port(s).
pub(super) fn clean_loopback_url_for(
    value: &str,
    blocked_ports: &[u16],
) -> Result<String, ApiError> {
    vendor_url(value, blocked_ports, true)
}

/// Keys go to this address, so plain http is only for something on this machine, and never
/// Genmubot's own local API port(s).
pub(super) fn clean_url_for(value: &str, blocked_ports: &[u16]) -> Result<String, ApiError> {
    vendor_url(value, blocked_ports, false)
}

fn vendor_url(value: &str, blocked_ports: &[u16], local_only: bool) -> Result<String, ApiError> {
    let refused = || {
        bad(if local_only {
            "本地模型服务只允许填写本机地址（localhost / 127.0.0.1 / [::1]）"
        } else {
            "请填写完整的 https:// 地址"
        })
    };
    let url = reqwest::Url::parse(value.trim()).map_err(|_| refused())?;
    let local = crate::api_bridge::is_loopback_host(&url);
    let reachable = match url.scheme() {
        "http" => local,
        "https" => local || !local_only,
        _ => false,
    };
    if !reachable
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(refused());
    }
    if local
        && url
            .port_or_known_default()
            .is_some_and(|port| blocked_ports.contains(&port))
    {
        return Err(bad("无效的供应商地址"));
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

impl VendorForm {
    pub(super) fn custom(
        &self,
        blocked_ports: &[u16],
    ) -> Result<(String, String, String), ApiError> {
        let base = clean_url_for(&self.base_url, blocked_ports)?;
        let mut name = self.name.trim().to_owned();
        if name.is_empty() {
            let url = reqwest::Url::parse(&base).map_err(|_| bad("无效的供应商地址"))?;
            name = url
                .host_str()
                .unwrap_or_default()
                .chars()
                .take(60)
                .collect();
        }
        if name.is_empty() || name.chars().count() > 60 {
            return Err(bad("供应商名字须为 1–60 个字符"));
        }
        if !matches!(self.engine.as_str(), "" | "claude" | "codex") {
            return Err(bad("只有 Claude Code 和 Codex 能用供应商"));
        }
        Ok((name, self.engine.clone(), base))
    }

    // Reuse a key only with its original address and format. Keep the last
    // working format first on rotation, so a gateway accepting both doesn't
    // silently change the engine and reset the Bot's model.
    pub(super) fn reuse_target(
        engine: &mut String,
        base: &str,
        saved_engine: &str,
        saved_base: &str,
    ) -> bool {
        if base != saved_base {
            return false;
        }
        if engine.is_empty() && matches!(saved_engine, "codex" | "claude") {
            saved_engine.clone_into(engine);
        }
        engine == saved_engine
    }
    // Only a new connection or a newly supplied key can try another format.
    // Never persist a guess or send a generation request to test a credential.
    pub(super) async fn discover_custom(
        &self,
        engine: &mut String,
        base: &str,
        key: &str,
    ) -> Result<Vec<Value>, String> {
        if !engine.is_empty() && (!self.engine.is_empty() || self.api_key.trim().is_empty()) {
            return probe_custom(engine, base, key).await.map_err(Into::into);
        }
        let preferred = std::mem::take(engine);
        let url = reqwest::Url::parse(base).map_err(|_| "无效的供应商地址")?;
        let (first, alternative) = match url.host_str() {
            Some("api.anthropic.com") => ("claude", None),
            Some("api.openai.com") => ("codex", None),
            _ if base.ends_with("/v1/messages") => ("claude", None),
            _ if base.ends_with("/chat/completions") || base.ends_with("/responses") => {
                ("codex", None)
            }
            _ if preferred == "claude"
                || (preferred.is_empty() && base.ends_with("/anthropic")) =>
            {
                ("claude", Some("codex"))
            }
            _ => ("codex", Some("claude")),
        };
        let mut selected = first;
        let mut result = probe_custom(first, base, key).await;
        if let (Err(CatalogueError::Format(_)), Some(next)) = (&result, alternative) {
            selected = next;
            result = probe_custom(next, base, key).await;
        }
        let models = result?;
        *engine = selected.to_owned();
        Ok(models)
    }
}

pub(super) async fn probe_custom(
    engine: &str,
    base_url: &str,
    key: &str,
) -> Result<Vec<Value>, CatalogueError> {
    let claude = engine == "claude";
    let url = if claude {
        format!(
            "{}/v1/models?limit=1000",
            crate::api_bridge::anthropic_root(base_url)
        )
    } else {
        format!("{}/models", crate::api_bridge::openai_base_url(base_url))
    };
    let models = probe(&url, key, claude).await?;
    checked_models(models, key).map_err(CatalogueError::Format)
}

/// Preserve the difference between a silent vendor (null) and a model with no selector ([]).
pub(super) fn listed_model(m: &Value) -> Option<Value> {
    let id = m["id"].as_str().filter(|id| bot_config::valid_choice(id))?;
    let lower = id.to_lowercase();
    if NOT_CHAT.iter().any(|word| lower.contains(word)) {
        return None;
    }
    let name = m["display_name"]
        .as_str()
        .or(m["name"].as_str())
        .filter(|name| name.len() <= 256)
        .unwrap_or(id);
    let levels = &m["capabilities"]["effort"];
    let reasoning = &m["reasoning"];
    let allowed = LEVELS
        .iter()
        .copied()
        .filter(|&level| level != "none" || reasoning["mandatory"] != true);
    let reported = [
        "supported_reasoning_levels",
        "supportedReasoningEfforts",
        "supportedEffortLevels",
        "reasoning_efforts",
        "supported_efforts",
        "efforts",
    ]
    .into_iter()
    .find_map(|key| m[key].as_array())
    .or_else(|| reasoning["supported_efforts"].as_array());
    let mut generic_efforts = false;
    let efforts = if let Some(values) = reported {
        json!(allowed
            .filter(|&level| values.iter().any(|value| value == level
                || value["effort"] == level
                || value["reasoningEffort"] == level))
            .collect::<Vec<_>>())
    } else if levels.is_object() {
        let supported = LEVELS.iter().filter(|l| {
            levels["supported"] != false
                && (levels[**l]["supported"] == true || levels[**l] == true)
        });
        json!(supported.collect::<Vec<_>>())
    } else if let Some(variants) = m["variants"].as_object() {
        let supported: Vec<&str> = allowed
            .filter(|&level| variants.contains_key(level))
            .collect();
        if supported.is_empty() {
            Value::Null
        } else {
            json!(supported)
        }
    } else if reasoning.is_object() {
        // OpenRouter uses explicit null for all effort values and omission for no selector.
        if reasoning
            .get("supported_efforts")
            .is_some_and(Value::is_null)
        {
            json!(allowed.collect::<Vec<_>>())
        } else {
            json!([])
        }
    } else if let Some(parameters) = m["supported_parameters"].as_array() {
        if parameters
            .iter()
            .any(|p| p == "reasoning_effort" || p == "reasoning")
        {
            generic_efforts = true;
            json!(["low", "medium", "high"])
        } else {
            json!([])
        }
    } else if m["thinking"].as_bool() == Some(true) {
        generic_efforts = true;
        json!(["low", "medium", "high"])
    } else {
        Value::Null
    };
    let default = [
        "default_reasoning_level",
        "defaultReasoningEffort",
        "defaultEffortLevel",
        "default_effort",
    ]
    .iter()
    .find_map(|key| m[*key].as_str())
    .or_else(|| levels["default"].as_str())
    .or_else(|| {
        reasoning["default_effort"]
            .as_str()
            .filter(|_| reasoning["default_enabled"] != false)
    });
    let mut row = with_default_effort(json!({"id":id,"name":name,"efforts":efforts}), default);
    if generic_efforts {
        row["generic_efforts"] = json!(true);
    }
    let reported_speeds = ["service_tiers", "serviceTiers", "speeds"]
        .into_iter()
        .find_map(|key| m[key].as_array())
        .or_else(|| {
            ["additional_speed_tiers", "additionalSpeedTiers"]
                .into_iter()
                .find_map(|key| m[key].as_array())
        });
    if let Some(tiers) = reported_speeds {
        let mut parsed = Vec::new();
        for entry in tiers {
            let raw_id = entry["id"].as_str().or_else(|| entry.as_str());
            if let Some(tier_val) =
                raw_id.and_then(|raw| normalize_vendor_speed_tier("", raw, entry["name"].as_str()))
            {
                if !parsed
                    .iter()
                    .any(|existing: &Value| existing["id"] == tier_val["id"])
                {
                    parsed.push(tier_val);
                }
            }
        }
        row["speeds"] = Value::Array(parsed);
    } else if let Some(supports_fast) = m["supportsFastMode"]
        .as_bool()
        .or_else(|| m["supports_fast_mode"].as_bool())
    {
        row["speeds"] = if supports_fast {
            json!([{"id": "fast", "name": "Fast"}])
        } else {
            json!([])
        };
    } else if m["supported_parameters"]
        .as_array()
        .is_some_and(|params| params.iter().any(|p| p == "service_tier"))
    {
        row["has_service_tier"] = json!(true);
    }
    Some(row)
}
pub(super) fn vendor_client() -> &'static reqwest::Client {
    crate::http_client::no_redirect()
}
/// What a vendor's row says once its key was turned away, on a save or in a run.
pub(super) const KEY_REJECTED: &str = "这个 API Key 被拒绝了";
/// Shown when a local daemon (Ollama / LM Studio) is not reachable on loopback.
pub(super) const LOCAL_UNREACHABLE: &str = "连不上本地模型服务，请先启动 Ollama 或 LM Studio";
/// A turn on the owner's own key tells what a save can't: a key the vendor turns away mid-way marks
/// the row as a failed save does, and a turn that finished takes that mark back. Only this fixed
/// line is kept, never what the vendor answered.
pub fn key_outcome(a: &App, id: &str, version: u64, result: &Result<(), String>) {
    if is_local_vendor(id) && stored_key(a, id).is_none() {
        return;
    }
    let c = a.db.lock().unwrap();
    if a.probes.vendor_version(id) != version {
        return;
    }
    let _ = match result.as_ref().map_err(String::as_str) {
        Ok(()) => c.execute(
            "UPDATE model_vendors SET error=NULL WHERE id=?1 AND error=?2",
            params![id, KEY_REJECTED],
        ),
        Err(runner::KEY_REFUSED) => c.execute(
            "UPDATE model_vendors SET error=?2 WHERE id=?1",
            params![id, KEY_REJECTED],
        ),
        Err(_) => return,
    };
}
/// The name a vendor goes by: a preset's is the code's, a custom one's the owner's.
pub fn vendor_name(c: &Connection, id: &str) -> Option<String> {
    match PRESETS.iter().find(|preset| preset.id == id) {
        Some(preset) => Some(preset.name.to_owned()),
        None => c
            .query_row("SELECT name FROM model_vendors WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .ok(),
    }
}
#[derive(Debug)]
pub(super) enum CatalogueError {
    Format(String),
    Stop(String),
}

impl From<CatalogueError> for String {
    fn from(error: CatalogueError) -> Self {
        match error {
            CatalogueError::Format(message) | CatalogueError::Stop(message) => message,
        }
    }
}

async fn with_key(
    request: reqwest::RequestBuilder,
    key: &str,
    anthropic_url: Option<&str>,
) -> Result<reqwest::Response, CatalogueError> {
    let mut request = request
        .timeout(Duration::from_secs(10))
        .header(reqwest::header::USER_AGENT, "genmubot/0.1");
    if let Some(url) = anthropic_url {
        request = crate::api_bridge::anthropic_headers(request, key, url);
    } else if !key.is_empty() {
        request = request.bearer_auth(key);
    }
    let response = request
        .send()
        .await
        .map_err(|_| CatalogueError::Stop("连不上这个地址".into()))?;
    match response.status().as_u16() {
        401 | 403 => Err(CatalogueError::Format(KEY_REJECTED.into())),
        _ => Ok(response),
    }
}
async fn model_list(url: &str, key: &str, anthropic: bool) -> Result<Value, CatalogueError> {
    let parsed =
        reqwest::Url::parse(url).map_err(|_| CatalogueError::Stop("无效的供应商地址".into()))?;
    let request = if crate::api_bridge::is_loopback_host(&parsed) {
        local_probe_client_for(&parsed)
            .await
            .map_err(CatalogueError::Stop)?
            .get(parsed)
    } else {
        vendor_client().get(parsed)
    };
    let response = with_key(request, key, anthropic.then_some(url)).await?;
    match response.status().as_u16() {
        200..=299 => {}
        404 => return Err(CatalogueError::Format("这个地址没有模型列表".into())),
        status @ (400 | 405 | 422) => {
            return Err(CatalogueError::Format(format!("这个地址返回了 {status}")))
        }
        status => return Err(CatalogueError::Stop(format!("这个地址返回了 {status}"))),
    }
    response
        .json()
        .await
        .map_err(|_| CatalogueError::Format("这个地址返回的不是模型列表".into()))
}

const RELAY_ENDPOINTS: [(&str, Protocol); 3] = [
    ("openai", Protocol::OpenAi),
    ("openai-response", Protocol::Responses),
    ("anthropic", Protocol::Anthropic),
];

fn relay_model(model: &Value) -> Option<Value> {
    let mut entry = listed_model(model)?;
    // Retain only known endpoint types, never a URL from the catalogue.
    if let Some(kinds) = model["supported_endpoint_types"].as_array() {
        let known = RELAY_ENDPOINTS
            .into_iter()
            .filter_map(|(kind, _)| kinds.iter().any(|v| v == kind).then_some(kind))
            .collect::<Vec<_>>();
        if !known.is_empty() {
            entry["supported_endpoint_types"] = json!(known);
        }
    }
    Some(entry)
}

/// Keep one time and size budget for the whole catalogue, including continuation pages.
async fn catalogue_pages(
    url: &str,
    key: &str,
    protocol: Protocol,
) -> Result<(Vec<Value>, BTreeSet<String>), CatalogueError> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut next = url.to_owned();
    let mut models = Vec::new();
    let mut ids = BTreeSet::new();
    let mut cursors = BTreeSet::new();
    let mut transitions = BTreeSet::new();
    let invalid = || CatalogueError::Stop("这个地址返回的不是模型列表".into());
    loop {
        let mut page = tokio::time::timeout_at(deadline, async {
            if protocol == Protocol::Gemini {
                google_model_page(&next, key)
                    .await
                    .map_err(CatalogueError::Stop)
            } else {
                model_list(&next, key, protocol == Protocol::Anthropic).await
            }
        })
        .await
        .map_err(|_| CatalogueError::Stop("连不上这个地址".into()))?
        .map_err(|error| {
            if cursors.is_empty() {
                error
            } else {
                CatalogueError::Stop(error.into())
            }
        })?;
        let (listed, param, cursor) = if protocol == Protocol::Gemini {
            if !page["models"].is_array() {
                return Err(invalid());
            }
            let token = page["nextPageToken"].take();
            let (listed, checks) = google_models(page);
            transitions.extend(checks);
            (listed, "pageToken", token)
        } else {
            let rows = page["data"].as_array().ok_or_else(|| {
                if cursors.is_empty() {
                    CatalogueError::Format("这个地址返回的不是模型列表".into())
                } else {
                    invalid()
                }
            })?;
            let listed = rows
                .iter()
                .filter_map(relay_model)
                .take(MAX_VENDOR_MODELS)
                .collect();
            let param = if protocol == Protocol::Anthropic {
                "after_id"
            } else {
                "after"
            };
            let cursor = match &page["has_more"] {
                Value::Bool(true) if page["last_id"].as_str().is_some_and(|s| !s.is_empty()) => {
                    page["last_id"].take()
                }
                Value::Bool(false) | Value::Null => Value::Null,
                _ => return Err(invalid()),
            };
            (listed, param, cursor)
        };
        for entry in listed {
            if ids.insert(entry["id"].as_str().unwrap_or_default().to_owned()) {
                models.push(entry);
            }
            if models.len() == MAX_VENDOR_MODELS {
                return Ok((models, transitions));
            }
        }
        if cursor.is_null() || cursor == "" {
            return Ok((models, transitions));
        }
        let token = cursor.as_str().ok_or_else(invalid)?;
        if token.len() > 4096
            || (!key.is_empty() && token.contains(key))
            || cursors.len() >= 32
            || !cursors.insert(token.to_owned())
        {
            return Err(invalid());
        }
        // Encode just the cursor on the original endpoint. Never follow a URL from the response.
        let mut target = reqwest::Url::parse(url).map_err(|_| invalid())?;
        target.query_pairs_mut().append_pair(param, token);
        next = target.into();
    }
}

async fn probe(url: &str, key: &str, anthropic: bool) -> Result<Vec<Value>, CatalogueError> {
    let protocol = if anthropic {
        Protocol::Anthropic
    } else {
        Protocol::OpenAi
    };
    catalogue_pages(url, key, protocol)
        .await
        .map(|(models, _)| models)
}

/// Only a custom, shared API base can select a format per model. Full
/// endpoints and built-in providers (including local daemons) stay explicit.
pub(super) fn shared_api(id: &str, engine: &str, base: &str) -> bool {
    matches!(engine, "claude" | "codex")
        && !PRESETS.iter().any(|p| p.id == id)
        && reqwest::Url::parse(base).is_ok_and(|url| {
            let path = url.path().trim_end_matches('/');
            (path.is_empty() || path.ends_with("/v1"))
                && !matches!(url.host_str(), Some("api.anthropic.com" | "api.openai.com"))
        })
}

fn model_family(id: &str) -> Option<Protocol> {
    let name = id.rsplit('/').next()?;
    let family = |prefix: &str| {
        name.split_at_checked(prefix.len())
            .is_some_and(|(head, rest)| {
                head.eq_ignore_ascii_case(prefix)
                    && (rest.is_empty()
                        || rest.starts_with(['-', '_'])
                        || rest.starts_with(|c: char| c.is_ascii_digit()))
            })
    };
    if family("gpt") {
        Some(Protocol::OpenAi)
    } else if ["claude", "opus", "sonnet", "haiku"]
        .into_iter()
        .any(family)
    {
        Some(Protocol::Anthropic)
    } else {
        None
    }
}

/// Both workbenches and execution nodes use their own saved catalogue.
/// Prefer the configured format when the relay advertises more than one.
pub(super) fn relay_protocols(engine: &str, model: &str, models: &[Value]) -> Vec<Protocol> {
    use Protocol::{Anthropic, OpenAi, Responses};
    if let Some(kinds) = catalogue_entry(models, Some(model), false)
        .and_then(|(row, _)| row["supported_endpoint_types"].as_array())
    {
        let mut order = RELAY_ENDPOINTS;
        if engine == "claude" {
            order.rotate_right(1);
        }
        let listed: Vec<_> = order
            .into_iter()
            .filter_map(|(kind, protocol)| kinds.iter().any(|v| v == kind).then_some(protocol))
            .collect();
        if !listed.is_empty() {
            return listed;
        }
    }
    // A filtered catalogue or an opaque alias must not hand an API turn to a local CLI.
    match (engine, model_family(model)) {
        ("claude", Some(OpenAi)) => vec![OpenAi, Anthropic, Responses],
        ("claude", _) | ("codex", Some(Anthropic)) => vec![Anthropic, OpenAi, Responses],
        ("codex", _) => vec![OpenAi, Responses, Anthropic],
        _ => Vec::new(),
    }
}

async fn local_probe_client_for(url: &reqwest::Url) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(2));
    if let Some(host) = url
        .host_str()
        .filter(|h| crate::api_bridge::is_localhost_name(h))
    {
        let port = url
            .port_or_known_default()
            .ok_or_else(|| "无效的供应商地址".to_owned())?;
        let addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host, port))
            .await
            .map_err(|_| LOCAL_UNREACHABLE.to_owned())?
            .collect();
        if addrs.is_empty()
            || !addrs
                .iter()
                .all(|addr| addr.ip().to_canonical().is_loopback())
        {
            return Err("无效的供应商地址".to_owned());
        }
        builder = builder.resolve_to_addrs(host, &addrs);
    }
    builder.build().map_err(|_| LOCAL_UNREACHABLE.to_owned())
}

pub(super) fn ollama_tag_models(body: Value) -> Vec<Value> {
    body["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let name = item["name"]
                .as_str()
                .filter(|id| bot_config::valid_choice(id))?;
            let lower = name.to_lowercase();
            if NOT_CHAT.iter().any(|word| lower.contains(word)) {
                return None;
            }
            Some(json!({"id": name, "name": name, "efforts": Value::Null}))
        })
        .take(MAX_VENDOR_MODELS)
        .collect()
}

async fn local_get(
    client: &reqwest::Client,
    url: &str,
    key: &str,
) -> Result<reqwest::Response, String> {
    let mut req = client
        .get(url)
        .timeout(Duration::from_secs(2))
        .header(reqwest::header::USER_AGENT, "genmubot/0.1");
    if !key.is_empty() {
        req = req.bearer_auth(key);
    }
    req.send().await.map_err(|_| LOCAL_UNREACHABLE.to_owned())
}

/// Probes a local Ollama or LM Studio daemon on loopback with a fast 2s no-proxy client.
/// Never emits `KEY_REJECTED` when no key was supplied.
#[cfg(test)]
pub(super) async fn probe_local_vendor(
    id: &str,
    base_url: &str,
    key: &str,
) -> Result<Vec<Value>, String> {
    probe_local_vendor_with_blocked(id, base_url, key, &[crate::port()]).await
}

pub(super) async fn probe_local_vendor_with_blocked(
    id: &str,
    base_url: &str,
    key: &str,
    blocked_ports: &[u16],
) -> Result<Vec<Value>, String> {
    let cleaned = clean_loopback_url_for(base_url, blocked_ports).map_err(|err| err.1)?;
    let parsed = reqwest::Url::parse(&cleaned).map_err(|_| "无效的供应商地址".to_owned())?;
    let client = local_probe_client_for(&parsed).await?;
    let trimmed_base = cleaned.trim_end_matches('/');
    let models_url = format!("{}/models", crate::api_bridge::openai_base_url(&cleaned));
    let mut first_error: Option<String> = None;
    let mut models_connected_empty = false;

    match local_get(&client, &models_url, key).await {
        Ok(resp) => match resp.status().as_u16() {
            200..=299 => match resp.json::<Value>().await {
                Ok(body) => {
                    let models: Vec<Value> = body["data"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(listed_model)
                        .take(MAX_VENDOR_MODELS)
                        .collect();
                    if !models.is_empty() {
                        return Ok(models);
                    }
                    models_connected_empty = true;
                }
                Err(_) => {
                    first_error = Some("这个地址返回的不是模型列表".into());
                }
            },
            401 | 403 if !key.is_empty() => {
                first_error = Some(KEY_REJECTED.into());
            }
            status => {
                first_error = Some(format!("这个地址返回了 {status}"));
            }
        },
        Err(err) => {
            first_error = Some(err);
        }
    }

    if id == OLLAMA {
        let origin = trimmed_base.strip_suffix("/v1").unwrap_or(trimmed_base);
        let tags_url = format!("{origin}/api/tags");
        if let Ok(resp) = local_get(&client, &tags_url, key).await {
            if resp.status().is_success() {
                if let Ok(body) = resp.json::<Value>().await {
                    if body["models"].is_array() {
                        return Ok(ollama_tag_models(body));
                    }
                }
            }
        }
    }

    if models_connected_empty {
        return Ok(Vec::new());
    }

    Err(first_error.unwrap_or_else(|| LOCAL_UNREACHABLE.to_owned()))
}

fn opencode_console_models(body: Value) -> Vec<Value> {
    // Chat models from OpenCode Models, addressed by the native CLI as opencode/<id>.
    body["opencode"]["models"]
        .as_object()
        .into_iter()
        .flat_map(|models| models.values())
        .filter(|row| row["type"] == "chat")
        .filter_map(listed_model)
        .take(MAX_VENDOR_MODELS)
        .collect()
}

async fn google_model_page(url: &str, key: &str) -> Result<Value, String> {
    let response = vendor_client()
        .get(url)
        .timeout(Duration::from_secs(10))
        .header("x-goog-api-key", key)
        .send()
        .await
        .map_err(|_| "连不上这个地址")?;
    let status = response.status().as_u16();
    if status == 401 {
        return Err(KEY_REJECTED.into());
    }
    if !response.status().is_success() {
        if matches!(status, 400 | 403)
            && response
                .json::<Value>()
                .await
                .is_ok_and(|body| crate::gemini_bridge::invalid_api_key(&body["error"]))
        {
            return Err(KEY_REJECTED.into());
        }
        return Err(format!("这个地址返回了 {status}"));
    }
    response
        .json()
        .await
        .map_err(|_| "这个地址返回的不是模型列表".into())
}

/// Use the same API family and authentication as the native Gemini bridge.
pub(super) async fn probe_google(url: &str, key: &str) -> Result<Vec<Value>, String> {
    let (mut models, transitions) = catalogue_pages(url, key, Protocol::Gemini).await?;
    // Discovery can include models that no longer accept new projects. Check
    // those in parallel, without generating replies or probing on each chat.
    let base = url.split('?').next().unwrap_or(url);
    let check = transitions.into_iter().map(|id| async move {
        let response = count_tokens(&format!("{base}/{id}:countTokens"), key)
            .timeout(Duration::from_secs(2))
            .send()
            .await
            .ok()?;
        if response.status() != reqwest::StatusCode::NOT_FOUND {
            return None;
        }
        let body = response.json::<Value>().await.ok()?;
        (body["error"]["status"] == "NOT_FOUND"
            && body["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains(&id)))
        .then_some(id)
    });
    for denied in futures_util::future::join_all(check)
        .await
        .into_iter()
        .flatten()
    {
        models.retain(|m| m["id"] != denied);
    }
    Ok(models)
}

fn count_tokens(url: &str, key: &str) -> reqwest::RequestBuilder {
    vendor_client()
        .post(url)
        .header("x-goog-api-key", key)
        .json(&json!({"contents":[{"role":"user","parts":[{"text":"hi"}]}]}))
}

pub(super) fn google_models(body: Value) -> (Vec<Value>, BTreeSet<String>) {
    let mut transitions = BTreeSet::new();
    let models = body["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let id = crate::gemini_bridge::normalize_model_id(row["name"].as_str()?);
            let methods = row["supportedGenerationMethods"].as_array()?;
            if !id.starts_with("gemini-")
                || !crate::gemini_bridge::valid_model_id(&id)
                || !methods.iter().any(|op| op == "generateContent")
            {
                return None;
            }
            let model = listed_model(&json!({
                "id": id,
                "name": row["displayName"],
                "thinking": row["thinking"]
            }))?;
            if GOOGLE_TRANSITIONS.contains(&id.as_str())
                && methods.iter().any(|op| op == "countTokens")
            {
                transitions.insert(id);
            }
            Some(model)
        })
        .take(MAX_VENDOR_MODELS)
        .collect();
    (models, transitions)
}

pub(super) fn curated_vertex_models() -> Vec<Value> {
    [
        "gemini-2.5-pro",
        "gemini-2.5-flash",
        "gemini-2.5-flash-lite",
        "gemini-2.0-flash",
    ]
    .into_iter()
    .filter_map(|id| listed_model(&json!({"id": id, "name": id})))
    .collect()
}

pub(super) fn vertex_models(body: Value) -> Vec<Value> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for row in body["models"]
        .as_array()
        .into_iter()
        .flatten()
        .chain(body["data"].as_array().into_iter().flatten())
    {
        if let Some(raw) = row["id"].as_str().or_else(|| row["name"].as_str()) {
            let clean = crate::gemini_bridge::normalize_model_id(raw);
            if clean.starts_with("gemini-") && seen.insert(clean.clone()) {
                let mut model = row.clone();
                model["id"] = json!(clean);
                model["name"] = json!(clean);
                if let Some(entry) = listed_model(&model) {
                    out.push(entry);
                }
            }
        }
    }
    for curated in curated_vertex_models() {
        if let Some(id) = curated["id"].as_str() {
            if seen.insert(id.to_owned()) {
                out.push(curated);
            }
        }
    }
    out.truncate(MAX_VENDOR_MODELS);
    out
}

async fn probe_vertex(base: &str, list: &str, key: &str) -> Result<Vec<Value>, String> {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return Err(KEY_REJECTED.into());
    }
    if trimmed.starts_with('{') {
        let sa = crate::gemini_bridge::ServiceAccount::parse(trimmed)
            .map_err(|_| "服务账号 JSON 格式无效".to_owned())?;
        let (token, _, _) = sa
            .exchange_token_with_jwt(vendor_client())
            .await
            .map_err(|err| match err {
                crate::gemini_bridge::TokenExchangeError::AuthRejected(_)
                | crate::gemini_bridge::TokenExchangeError::InvalidResponse => {
                    KEY_REJECTED.to_owned()
                }
                crate::gemini_bridge::TokenExchangeError::Network(_) => "连不上这个地址".to_owned(),
            })?;
        // Best-effort discovery of publisher models; fall back to curated list if restricted.
        let endpoint = sa.models_endpoint(None);
        if let Ok(resp) = vendor_client()
            .get(endpoint)
            .timeout(Duration::from_secs(10))
            .header(reqwest::header::USER_AGENT, "genmubot/0.1")
            .bearer_auth(&token)
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(body) = resp.json::<Value>().await {
                    return Ok(vertex_models(body));
                }
            }
        }
        return Ok(curated_vertex_models());
    }

    // Vertex AI Express API key: probe model listing first, fall back to zero-cost countTokens.
    let resp = vendor_client()
        .get(list)
        .timeout(Duration::from_secs(10))
        .header(reqwest::header::USER_AGENT, "genmubot/0.1")
        .header("x-goog-api-key", trimmed)
        .send()
        .await
        .map_err(|_| "连不上这个地址".to_owned())?;
    match resp.status().as_u16() {
        200..=299 => {
            let body = resp.json::<Value>().await.unwrap_or_default();
            return Ok(vertex_models(body));
        }
        400 | 401 | 403 => return Err(KEY_REJECTED.into()),
        _ => {}
    }

    let probe_url = format!("{base}/publishers/google/models/gemini-2.5-flash:countTokens");
    let count_resp = count_tokens(&probe_url, trimmed)
        .timeout(Duration::from_secs(10))
        .header(reqwest::header::USER_AGENT, "genmubot/0.1")
        .send()
        .await
        .map_err(|_| "连不上这个地址".to_owned())?;
    match count_resp.status().as_u16() {
        200..=299 => Ok(curated_vertex_models()),
        400 | 401 | 403 => Err(KEY_REJECTED.into()),
        status => Err(format!("这个地址返回了 {status}")),
    }
}

/// The first address that takes the key, and its models. Claude Code's address is knocked on with an
/// empty request: the key is judged before the body, so nothing is generated or billed. Codex's
/// addresses judge the body first, and their lists aren't public, so there the list is the test.
pub(super) async fn find_region(
    preset: &Preset,
    key: &str,
) -> (&'static str, Result<Vec<Value>, String>) {
    let claude = preset.engine == "claude";
    let mut refused = Err(KEY_REJECTED.to_string());
    for (base, list) in preset.regions {
        // Anthropic's own model list is authenticated. Relay catalogues can be public.
        if claude && preset.id != "anthropic" {
            let messages = crate::api_bridge::anthropic_messages_url(base);
            let request = vendor_client().post(&messages).json(&json!({}));
            if let Err(error) = with_key(request, key, Some(&messages)).await {
                let error = String::from(error);
                // An address that could not be asked may be the one that takes this key.
                if error != KEY_REJECTED {
                    refused = Err(error);
                }
                continue;
            }
        }
        let models = if preset.id == OPENCODE_CONSOLE {
            model_list(list, key, false)
                .await
                .map(opencode_console_models)
                .map_err(String::from)
        } else if preset.id == GOOGLE {
            probe_google(list, key).await
        } else if preset.id == VERTEX {
            probe_vertex(base, list, key).await
        } else {
            probe(list, key, preset.id == "anthropic")
                .await
                .map_err(String::from)
        };
        match models {
            Ok(models) if !models.is_empty() => return (base, Ok(models)),
            Err(error) if !claude => refused = Err(error),
            Ok(_) => return (base, Err("这个地址没有模型列表".into())),
            Err(error) => return (base, Err(error)),
        }
    }
    (preset.regions[0].0, refused)
}

pub(super) fn remove_secret_models(models: &mut Vec<Value>, secret: &str) {
    if !secret.is_empty() {
        models.retain(|model| {
            ["id", "name"].iter().all(|field| {
                model[*field]
                    .as_str()
                    .is_none_or(|value| !value.contains(secret))
            })
        });
    }
}

pub(super) fn checked_models(mut models: Vec<Value>, key: &str) -> Result<Vec<Value>, String> {
    remove_secret_models(&mut models, key);
    if models.is_empty() {
        return Err("这个地址没有模型列表".into());
    }
    Ok(models)
}

/// Check a company key with a preset's own addresses before publishing it.
#[cfg(unix)]
pub async fn probe_company_vendor(
    id: &str,
    key: &str,
) -> Result<(&'static str, Result<Vec<Value>, String>), ApiError> {
    let preset = company_preset(id)?;
    let key = key.trim();
    if key.is_empty() {
        return Err(bad("API Key 无效"));
    }
    valid_vendor_key(id, key, false)?;
    let (region, found) = find_region(preset, key).await;
    Ok((region, found.and_then(|models| checked_models(models, key))))
}

#[cfg(unix)]
pub async fn probe_company_custom_vendor(
    form: &VendorForm,
    previous_key: Option<&str>,
    previous_base_url: Option<&str>,
    previous_engine: Option<&str>,
) -> Result<(String, String, String, String, Result<Vec<Value>, String>), ApiError> {
    let (name, mut engine, base_url) = form.custom(&[crate::port()])?;
    let asked = form.api_key.trim();
    if asked.len() > 4096 || asked.chars().any(char::is_control) || asked.starts_with("op://") {
        return Err(bad("API Key 无效"));
    }
    let unchanged = previous_engine
        .zip(previous_base_url)
        .is_some_and(|(saved, url)| VendorForm::reuse_target(&mut engine, &base_url, saved, url));
    if asked.is_empty() && previous_key.is_some_and(|key| !key.is_empty()) && !unchanged {
        return Err(bad("更换供应商地址时请重新输入 API Key"));
    }
    let key = if asked.is_empty() {
        previous_key
            .filter(|key| !key.is_empty())
            .ok_or_else(|| bad("API Key 无效"))?
            .to_owned()
    } else {
        asked.to_owned()
    };
    let found = form.discover_custom(&mut engine, &base_url, &key).await;
    if let (Err(message), true) = (&found, engine.is_empty()) {
        return Err(conflict(message));
    }
    Ok((name, engine, base_url, key, found))
}

pub(super) async fn save_vendor(a: &App, id: &str, form: VendorForm) -> ApiResult {
    save_vendor_in(a, id, form, None, None).await
}

async fn save_vendor_in(
    a: &App,
    id: &str,
    form: VendorForm,
    company_choices: Option<ProviderChoices>,
    catalogue: Option<&CompanyVendorCatalogue>,
) -> ApiResult {
    let company = company_choices.is_some();
    if id == OPENCODE_CONSOLE && !company {
        return Err(unknown("找不到这个供应商"));
    }
    if is_local_vendor(id) && (company || a.in_team()) {
        return Err(unknown("找不到这个供应商"));
    }
    let blocked_ports = own_loopback_ports(a);
    let preset = PRESETS.iter().find(|preset| preset.id == id);
    let (name, mut engine, mut base_url) = match preset {
        Some(preset) if is_local_vendor(preset.id) => {
            let url = if form.base_url.trim().is_empty() {
                clean_loopback_url_for(preset.regions[0].0, &blocked_ports)?
            } else {
                clean_loopback_url_for(&form.base_url, &blocked_ports)?
            };
            (preset.name.to_owned(), preset.engine.to_owned(), url)
        }
        Some(preset) => (
            preset.name.to_owned(),
            preset.engine.to_owned(),
            preset.regions[0].0.to_owned(),
        ),
        None => form.custom(&blocked_ports)?,
    };
    let key = form.api_key.trim();
    valid_vendor_key(id, key, true)?;
    let slot = if company {
        company_key_slot(id)
    } else {
        key_slot(id)
    };
    let version = a.probes.vendor_version(id);
    let existing = key_in(a, &slot);
    // A format correction needs fresh credentials, but a verified correction
    // at the same address still belongs to the same Bot and its conversations.
    let (address_changed, endpoint_changed) =
        if !company && (preset.is_none() || is_local_vendor(id)) {
            a.db()
                .query_row(
                    "SELECT engine,base_url FROM model_vendors WHERE id=?1",
                    [id],
                    |r| {
                        let saved_base = r.get_ref(1)?.as_str()?;
                        let reusable = VendorForm::reuse_target(
                            &mut engine,
                            &base_url,
                            r.get_ref(0)?.as_str()?,
                            saved_base,
                        );
                        Ok((base_url != saved_base, !reusable))
                    },
                )
                .optional()?
                .unwrap_or_default()
        } else {
            (false, false)
        };
    if key.is_empty() && endpoint_changed && existing.is_some() {
        return Err(bad("更换供应商地址时请重新输入 API Key"));
    }
    if company && key.is_empty() {
        return Err(bad("公司的 API Key 无效"));
    }
    let key = if key.is_empty() {
        existing.clone().unwrap_or_default()
    } else {
        key.to_owned()
    };
    if key.is_empty() && !key_optional(id, &base_url) {
        return Err(bad("API Key 无效"));
    }
    let found = if let Some(catalogue) = catalogue {
        if let Some(preset) = preset {
            let base = preset
                .regions
                .iter()
                .find(|(base, _)| Some(*base) == catalogue.base_url.as_deref())
                .ok_or_else(|| bad("无效的供应商地址"))?;
            base_url = base.0.to_owned();
        } else {
            base_url = clean_url_for(
                catalogue.base_url.as_deref().unwrap_or_default(),
                &blocked_ports,
            )?;
        }
        Ok((
            serde_json::to_string(&catalogue.models).map_err(|_| bad("模型设置无效"))?,
            catalogue.error.clone(),
        ))
    } else {
        match a.connectors.store.resolve(a, &key).await {
            Ok(secret) => {
                let found = match preset {
                    Some(preset) if is_local_vendor(preset.id) => {
                        probe_local_vendor_with_blocked(
                            preset.id,
                            &base_url,
                            &secret,
                            &blocked_ports,
                        )
                        .await
                    }
                    Some(preset) => {
                        let (region, found) = find_region(preset, &secret).await;
                        base_url = region.to_owned();
                        found
                    }
                    None => form.discover_custom(&mut engine, &base_url, &secret).await,
                };
                found
                    .and_then(|models| {
                        if preset.is_none() || is_local_vendor(id) {
                            Ok(models)
                        } else {
                            checked_models(models, &secret)
                        }
                    })
                    .map(|models| (Value::Array(models).to_string(), None))
            }
            Err(error) => Err(error),
        }
    };
    let mut c = a.db.lock().unwrap();
    let tx = c.transaction()?;
    let store = &a.connectors.store;
    let previous = store.get(&slot);
    let active = previous
        .as_ref()
        .and_then(|entry| entry.fields.get("api_key"))
        .map(String::as_str)
        .filter(|key| !key.is_empty());
    let write_key = !key.is_empty() && active != Some(key.as_str());
    let saved_engine = vendor_engine(&tx, id)?;
    if !company {
        if version != a.probes.vendor_version(id) || active != existing.as_deref() {
            return Err(conflict("模型设置已经改变，请重新读取"));
        }
        // A retry on the same connection may record its error, but never install a
        // refused key or replace a working vendor with an unverified connection.
        if let Err(reason) = &found {
            if engine.is_empty()
                || endpoint_changed
                || (write_key && (saved_engine.is_some() || reason == KEY_REJECTED))
            {
                return Err(conflict(reason));
            }
        }
    }
    let mut affected = BTreeSet::new();
    if saved_engine.as_ref().is_some_and(|saved| saved != &engine) {
        // A new key can change the catalogue format on the same gateway.
        // Keep the API identity instead of silently switching to a CLI login.
        let rebind = !company && !address_changed && found.is_ok();
        let engine = rebind.then_some(engine.as_str());
        affected = change_vendor_binding(&tx, &elsewhere(a, &tx)?, id, None, engine)?;
    }
    // A failed check is no reason to forget what the last good one found.
    let (models, error) = match found {
        Ok(status) => status,
        Err(error) if company && write_key => {
            // A previous key's models were never discovered under this company grant.
            ("[]".into(), Some(error))
        }
        Err(error) => {
            let saved = tx
                .query_row(
                    "SELECT models,base_url FROM model_vendors WHERE id=?1",
                    [id],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                )
                .optional()?;
            // Nor does it say which of a preset's regions this key belongs to.
            let (models, url) = saved.unwrap_or_else(|| ("[]".to_owned(), base_url.clone()));
            if preset.is_some() && !is_local_vendor(id) {
                base_url = url;
            }
            (models, Some(error))
        }
    };
    if !company && !address_changed && error.is_none() && (saved_engine.is_some() || id == GOOGLE) {
        affected.extend(refresh_vendor_choices(
            a,
            &tx,
            id,
            &serde_json::from_str::<Vec<Value>>(&models).unwrap_or_default(),
        )?);
    }
    let initial_fast = vendor_can_fast(id, &engine);
    tx.execute(
        "INSERT INTO model_vendors(id,name,engine,base_url,models,error,fast) VALUES(?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(id) DO UPDATE SET name=excluded.name,engine=excluded.engine,base_url=excluded.base_url,models=excluded.models,error=excluded.error",
        params![id, name, engine, base_url, models, error, initial_fast],
    )?;
    let save_key = || {
        if write_key {
            store
                .update(&slot, |entry| {
                    entry.fields.insert("api_key".into(), key.clone());
                })
                .map_err(bad)?;
        }
        Ok::<_, ApiError>(())
    };
    if let Some(choices) = company_choices {
        write_choices(&tx, id, choices)?;
        // Install the new catalogue with the old grant already gone.
        if write_key && active.is_some() {
            store.remove(&[&slot]).map_err(bad)?;
        }
        tx.commit()?;
        a.probes.bump_vendor_version(id);
        a.warm_pool.evict_provider("codex");
        save_key()?;
    } else {
        // A failed credential write rolls back the vendor row and any changed bot choices.
        save_key()?;
        if let Err(error) = tx.commit() {
            if write_key {
                store
                    .update_entries(&slot, |entries| {
                        if let Some(previous) = previous {
                            entries.insert(slot.clone(), previous);
                        } else {
                            entries.remove(&slot);
                        }
                        Ok(true)
                    })
                    .map_err(bad)?;
            }
            return Err(error.into());
        }
        a.probes.bump_vendor_version(id);
        a.warm_pool.evict_provider("codex");
    }
    notify_vendor_bots(a, affected);
    let sql = format!("SELECT {VENDOR_COLUMNS} FROM model_vendors WHERE id=?1");
    let mut row = c.query_row(&sql, [id], |r| vendor_row(a, r))?;
    add_choices(&mut row, choices_for(&c, id)?.as_ref());
    Ok(Json(row))
}

/// The computer of each Bot that does not run on the primary.
pub(super) fn elsewhere(a: &App, c: &Connection) -> rusqlite::Result<HashMap<String, String>> {
    // `desktop_runtime_db` has vendors but no Bots.
    Ok(if c.table_exists(Some("main"), "bot_metadata")? {
        a.hooks.execution().placements(a, c)?.computers
    } else {
        HashMap::new()
    })
}

/// Whether the Bot runs on the computer `?2`, or on the primary without one. `?3` is `elsewhere`.
const RUNS_THERE: &str = "(SELECT value FROM json_each(?3) WHERE key=bot_metadata.bot_id) IS ?2";

pub(super) fn google_transition(model: &str, choices: &Value) -> bool {
    GOOGLE_TRANSITIONS.contains(&model)
        && !choices["added"]
            .as_array()
            .is_some_and(|ids| ids.iter().any(|id| id == model))
}

pub(super) fn google_removed(model: &str, listed: &[Value], choices: &Value) -> bool {
    !listed.is_empty()
        && google_transition(model, choices)
        && !listed.iter().any(|row| row["id"] == model)
}

// A catalogue saved by an older client may never have checked project access.
// Reuse a normal refresh before claiming the first affected turn, so its
// history and the actual request agree. No check for other models or accounts.
pub(crate) async fn prepare_gemini(a: &App, bot: &str, task: &str) -> rusqlite::Result<()> {
    if a.in_team() {
        return Ok(());
    }
    {
        let c = a.db();
        if a.hooks.execution().chosen(a, &c, bot)?.is_some() {
            return Ok(());
        }
        let thread = crate::bot_workbench::thread_of(&c, task).unwrap_or_default();
        let mut choice = crate::bot_workbench::thread_choice(a, &c, bot, &thread);
        if choice.vendor.is_none() && restore_gemini_source(a, &c, bot)? {
            choice = crate::bot_workbench::thread_choice(a, &c, bot, &thread);
        }
        if choice.vendor.as_deref() != Some(GOOGLE) {
            return Ok(());
        }
        let Some(id) = choice.model.or_else(|| initial_vendor_model(&c, GOOGLE)) else {
            return Ok(());
        };
        if !GOOGLE_TRANSITIONS.contains(&id.as_str()) {
            return Ok(());
        }
        let options = choices_for(&c, GOOGLE)?.unwrap_or_default();
        if !google_transition(&id, &options) || stored_key(a, GOOGLE).is_none() {
            return Ok(());
        }
        // A Bot can return from a different device after this refresh.
        if a.probes.vendor_version(GOOGLE) != 0 {
            let raw = c
                .query_row(
                    "SELECT models FROM model_vendors WHERE id=?1 AND error IS NULL",
                    [GOOGLE],
                    |r| r.get::<_, String>(0),
                )
                .optional()?;
            if let Some(listed) = raw.and_then(|s| serde_json::from_str::<Vec<Value>>(&s).ok()) {
                if google_removed(&id, &listed, &options) {
                    let tx = c.unchecked_transaction()?;
                    let affected = refresh_vendor_choices(a, &tx, GOOGLE, &listed)?;
                    tx.commit()?;
                    notify_vendor_bots(a, affected);
                }
            }
            return Ok(());
        }
    }
    let _ = tokio::time::timeout(
        Duration::from_secs(3),
        save_vendor(a, GOOGLE, VendorForm::default()),
    )
    .await;
    Ok(())
}

// Repair local saved selections in the same transaction as a successful
// refresh. The desktop has its own catalogue and resolves its choices there.
fn notify_vendor_bots(a: &App, bots: BTreeSet<String>) {
    if !bots.is_empty() {
        a.sync.bump_bots();
        for bot in bots {
            a.sync.bump_chat(&bot);
        }
    }
}

pub(super) fn retired_default(old: &str, listed: &[Value], choices: &Value) -> bool {
    !listed.is_empty()
        && !listed.iter().any(|row| row["id"] == old)
        && !choices["added"]
            .as_array()
            .is_some_and(|ids| ids.iter().any(|v| v == old))
}

/// Compare against the previous catalogue before replacing it. A failed or
/// empty list cannot establish retirement. Preserve explicit non-defaults.
pub(super) fn refresh_vendor_choices(
    a: &App,
    c: &Connection,
    id: &str,
    listed: &[Value],
) -> rusqlite::Result<BTreeSet<String>> {
    let affected = BTreeSet::new();
    if listed.is_empty() || !c.table_exists(Some("main"), "bot_metadata")? {
        return Ok(affected);
    }
    let choices = choices_for(c, id)?.unwrap_or_default();
    let Some(next) = preferred_vendor_model(listed, Some(&choices), false) else {
        return Ok(affected);
    };
    let previous = initial_vendor_model(c, id);
    let mut removed: Vec<_> = GOOGLE_TRANSITIONS
        .into_iter()
        .filter(|m| id == GOOGLE && google_removed(m, listed, &choices))
        .collect();
    if let Some(old) = previous
        .as_deref()
        .filter(|old| retired_default(old, listed, &choices))
    {
        removed.push(old);
    }
    replace_retired(c, &elsewhere(a, c)?, id, None, &removed, &next)
}

fn replace_retired(
    c: &Connection,
    elsewhere: &HashMap<String, String>,
    id: &str,
    computer: Option<&str>,
    removed: &[&str],
    next: &str,
) -> rusqlite::Result<BTreeSet<String>> {
    let mut affected = BTreeSet::new();
    if removed.is_empty() {
        return Ok(affected);
    }
    let removed = json!(removed).to_string();
    let args = params![removed, computer, json!(elsewhere).to_string(), next, id];
    for sql in [
        format!(
            "UPDATE bot_metadata SET model=?4,effort=NULL,speed=NULL
         WHERE vendor=?5 AND model IN (SELECT value FROM json_each(?1)) AND {RUNS_THERE}
         RETURNING bot_id"
        ),
        format!(
            "UPDATE thread_models SET model=?4,effort=NULL,speed=NULL
         WHERE vendor=?5 AND model IN (SELECT value FROM json_each(?1)) AND thread_id IN (
             SELECT t.id FROM bot_threads t JOIN bot_metadata ON bot_metadata.bot_id=t.bot_id
             WHERE bot_metadata.vendor=?5 AND {RUNS_THERE})
         RETURNING (SELECT bot_id FROM bot_threads WHERE id=thread_id)"
        ),
    ] {
        let mut statement = c.prepare(&sql)?;
        for bot in statement.query_map(args, |r| r.get::<_, String>(0))? {
            affected.insert(bot?);
        }
    }
    Ok(affected)
}

/// A node's previous catalogue is private to that machine. Apply only changes
/// confirmed by this save, within its requested computer and vendor.
pub(super) fn apply_node_changes(
    a: &App,
    computer: &str,
    id: &str,
    engine: &str,
    listed: &[Value],
    change: &Value,
) -> rusqlite::Result<()> {
    if !change.is_object() || listed.is_empty() || a.hooks.policy().company_models(a) || a.shared()
    {
        return Ok(());
    }
    let c = a.db();
    let tx = c.unchecked_transaction()?;
    let elsewhere = elsewhere(a, &tx)?;
    let mut affected = BTreeSet::new();
    if change["rebind"] == true
        && matches!(engine, "claude" | "codex")
        && !PRESETS.iter().any(|p| p.id == id)
    {
        affected = change_vendor_binding(&tx, &elsewhere, id, Some(computer), Some(engine))?;
    }
    if let (Some(old), Some(next)) = (change["old"].as_str(), change["next"].as_str()) {
        if bot_config::valid_choice(old)
            && bot_config::valid_choice(next)
            && !listed.iter().any(|row| row["id"] == old)
            && listed.iter().any(|row| row["id"] == next)
        {
            affected.extend(replace_retired(
                &tx,
                &elsewhere,
                id,
                Some(computer),
                &[old],
                next,
            )?);
        }
    }
    tx.commit()?;
    notify_vendor_bots(a, affected);
    Ok(())
}

/// Invalidate affected launches and update only this computer's Bot bindings.
fn change_vendor_binding(
    c: &Connection,
    elsewhere: &HashMap<String, String>,
    id: &str,
    computer: Option<&str>,
    engine: Option<&str>,
) -> rusqlite::Result<BTreeSet<String>> {
    if !c.table_exists(Some("main"), "bot_metadata")? {
        return Ok(BTreeSet::new());
    }
    let elsewhere = json!(elsewhere).to_string();
    let affected = c
        .prepare(&format!(
            "INSERT INTO bot_execution_versions SELECT bot_id,1 FROM bot_metadata
             WHERE vendor=?1 AND {RUNS_THERE}
             ON CONFLICT(bot_id) DO UPDATE SET generation=generation+1
             RETURNING bot_id"
        ))?
        .query_map(params![id, computer, elsewhere], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    if let Some(engine) = engine {
        let args = params![id, computer, elsewhere, engine];
        c.execute(
            &format!(
                "UPDATE bots SET provider=?4 WHERE id IN (
                SELECT bot_id FROM bot_metadata WHERE vendor=?1 AND {RUNS_THERE})"
            ),
            args,
        )?;
        c.execute(
            &format!(
                "UPDATE thread_models SET provider=?4 WHERE vendor=?1 AND thread_id IN (
                SELECT t.id FROM bot_threads t JOIN bot_metadata ON bot_metadata.bot_id=t.bot_id
                WHERE bot_metadata.vendor=?1 AND {RUNS_THERE})"
            ),
            args,
        )?;
        return Ok(affected);
    }
    // Removing a local Gemini preset revokes the key immediately. There is no
    // standalone CLI to switch to. Keep the source so reconnecting the same
    // preset can resume its Bots without ever picking a different account.
    if computer.is_none() && matches!(id, GOOGLE | VERTEX) && !vendor_exists(c, id)? {
        return Ok(affected);
    }
    c.execute(
        &format!(
            "UPDATE bot_metadata SET vendor=NULL,model=NULL,effort=NULL,speed=NULL
             WHERE vendor=?1 AND {RUNS_THERE}"
        ),
        params![id, computer, elsewhere],
    )?;
    Ok(affected)
}

/// `elsewhere`: the computer of each Bot that does not run on the primary.
pub fn reset_node_vendor(
    c: &Connection,
    elsewhere: &HashMap<String, String>,
    computer: &str,
    id: &str,
) -> rusqlite::Result<()> {
    let tx = c.unchecked_transaction()?;
    change_vendor_binding(&tx, elsewhere, id, Some(computer), None)?;
    // Dormant workbenches may not have initialized this table yet.
    if tx.table_exists(Some("main"), "bot_vendor_nodes")? {
        tx.execute(
            "DELETE FROM bot_vendor_nodes WHERE computer=?1 AND vendor=?2",
            params![computer, id],
        )?;
    }
    tx.commit()
}
pub async fn create_vendor(State(a): State<App>, Json(form): Json<VendorForm>) -> ApiResult {
    save_vendor(&a, &Uuid::new_v4().to_string(), form).await
}
pub(super) fn known_vendor(a: &App, id: &str) -> Result<(), ApiError> {
    match vendor_engine(&a.db.lock().unwrap(), id)? {
        Some(_) => Ok(()),
        None => Err(ApiError(StatusCode::NOT_FOUND, "找不到这个供应商".into())),
    }
}
pub async fn update_vendor(
    State(a): State<App>,
    Path(id): Path<String>,
    Json(form): Json<VendorForm>,
) -> ApiResult {
    if !PRESETS.iter().any(|preset| preset.id == id) {
        known_vendor(&a, &id)?;
    }
    save_vendor(&a, &id, form).await
}
/// Drops the vendor's row and what names it: whether it was there, and the Bots that ran on it.
fn remove_vendor(a: &App, c: &Connection, id: &str) -> rusqlite::Result<(bool, BTreeSet<String>)> {
    let found = c.execute("DELETE FROM model_vendors WHERE id=?1", [id])? > 0;
    let affected = change_vendor_binding(c, &elsewhere(a, c)?, id, None, None)?;
    c.execute("DELETE FROM provider_choices WHERE id=?1", [id])?;
    if c.table_exists(Some("main"), "bot_backups")? {
        c.execute(
            "DELETE FROM bot_backups WHERE provider=?1",
            [format!("vendor:{id}")],
        )?;
    }
    Ok((found, affected))
}
pub async fn delete_vendor(State(a): State<App>, Path(id): Path<String>) -> ApiResult {
    let mut c = a.db.lock().unwrap();
    let tx = c.transaction()?;
    let (found, affected) = remove_vendor(&a, &tx, &id)?;
    if !found {
        return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个供应商".into()));
    }
    a.connectors.store.remove(&[&key_slot(&id)]).map_err(bad)?;
    tx.commit()?;
    notify_vendor_bots(&a, affected);
    a.probes.bump_vendor_version(&id);
    a.warm_pool.evict_provider("codex");
    Ok(Json(json!({"deleted":true,"id":id})))
}
/// The vendors that take nothing but a key, `(id, name)`: what a company stores keys for.
pub fn presets() -> impl Iterator<Item = (&'static str, &'static str)> {
    PRESETS
        .iter()
        .filter(|preset| !is_local_vendor(preset.id))
        .map(|preset| (preset.id, preset.name))
}
/// The company's keys, which the entry pushes to the team Bots' workbench and to every
/// non-admin's: each preset takes the company's key, saved and checked when it changed or its
/// last check failed, and one the company dropped goes with its key.
pub async fn company_keys(
    a: &App,
    keys: &BTreeMap<String, String>,
    choices: &BTreeMap<String, Value>,
    catalogues: &BTreeMap<String, CompanyVendorCatalogue>,
) -> Result<(), ApiError> {
    let failed = |id: &str| -> bool {
        let c = a.db.lock().unwrap();
        c.query_row(
            "SELECT error IS NOT NULL FROM model_vendors WHERE id=?1",
            [id],
            |r| r.get(0),
        )
        .unwrap_or(false)
    };
    for preset in PRESETS.iter().filter(|p| !is_local_vendor(p.id)) {
        let Some(key) = keys.get(preset.id) else {
            if company_key(a, preset.id).is_some() {
                let _c = a.db.lock().unwrap();
                a.connectors
                    .store
                    .remove(&[&company_key_slot(preset.id)])
                    .map_err(bad)?;
                a.probes.bump_vendor_version(preset.id);
                a.warm_pool.evict_provider("codex");
            }
            continue;
        };
        // Admin workbenches use the ordinary provider choices. The company policy still
        // supplies the exact authorized model IDs for restricted workbenches.
        let options = choices
            .get(preset.id)
            .map(|choices| decode_company_provider_choices(preset.id, choices))
            .transpose()?
            .unwrap_or_default();
        let catalogue = catalogues.get(preset.id);
        let needs_save = catalogue.is_some()
            || company_key(a, preset.id).as_deref() != Some(key)
            || failed(preset.id)
            || vendor_engine(&a.db.lock().unwrap(), preset.id)?.as_deref() != Some(preset.engine);
        if needs_save {
            let form = VendorForm {
                name: String::new(),
                engine: String::new(),
                base_url: String::new(),
                api_key: key.clone(),
            };
            let _ = save_vendor_in(a, preset.id, form, Some(options), catalogue).await?;
        } else {
            let mut c = a.db.lock().unwrap();
            let tx = c.transaction()?;
            write_choices(&tx, preset.id, options)?;
            tx.commit()?;
        }
    }
    let custom_ids: std::collections::BTreeSet<&str> = catalogues
        .iter()
        .filter(|(id, cat)| {
            company_custom_id(id)
                && cat.name.is_some()
                && matches!(cat.engine.as_deref(), Some("codex" | "claude"))
                && cat.base_url.is_some()
                && keys
                    .get(id.as_str())
                    .is_some_and(|key| !key.trim().is_empty())
        })
        .map(|(id, _)| id.as_str())
        .collect();
    for slot in a.connectors.store.ids(COMPANY_KEY_PREFIX) {
        if let Some(id) = slot.strip_prefix(COMPANY_KEY_PREFIX) {
            if !PRESETS.iter().any(|p| p.id == id) && !custom_ids.contains(id) {
                let mut c = a.db.lock().unwrap();
                let tx = c.transaction()?;
                let (_, affected) = remove_vendor(a, &tx, id)?;
                tx.commit()?;
                notify_vendor_bots(a, affected);
                a.connectors.store.remove(&[&slot]).map_err(bad)?;
                a.probes.bump_vendor_version(id);
                a.warm_pool.evict_provider("codex");
            }
        }
    }
    for id in custom_ids {
        let Some(catalogue) = catalogues.get(id) else {
            continue;
        };
        let (Some(name), Some(engine), Some(base_url)) = (
            catalogue.name.as_deref(),
            catalogue.engine.as_deref(),
            catalogue.base_url.as_deref(),
        ) else {
            continue;
        };
        let key = keys.get(id).cloned().unwrap_or_default();
        let options = choices
            .get(id)
            .map(|choices| decode_company_provider_choices(id, choices))
            .transpose()?
            .unwrap_or_default();
        let form = VendorForm {
            name: name.to_owned(),
            engine: engine.to_owned(),
            base_url: base_url.to_owned(),
            api_key: key,
        };
        let _ = save_vendor_in(a, id, form, Some(options), Some(catalogue)).await?;
    }
    Ok(())
}
pub(crate) fn saved_vendor(
    a: &App,
    c: &Connection,
    id: &str,
    model: Option<&str>,
) -> Result<runner::Vendor, String> {
    if is_local_vendor(id) && a.in_team() {
        return Err("找不到这个供应商".into());
    }
    let (name, base_url, protocols) = c
        .query_row(
            "SELECT name,base_url,engine,models FROM model_vendors WHERE id=?1",
            [id],
            |r| {
                let base_url: String = r.get(1)?;
                let engine: String = r.get(2)?;
                let protocols =
                    if let Some(model) = model.filter(|_| shared_api(id, &engine, &base_url)) {
                        let models: Vec<Value> =
                            serde_json::from_str(r.get_ref(3)?.as_str()?).unwrap_or_default();
                        relay_protocols(&engine, model, &models)
                    } else {
                        Vec::new()
                    };
                Ok((r.get::<_, String>(0)?, base_url, protocols))
            },
        )
        .map_err(|_| "This bot's model vendor no longer exists")?;
    clean_url_for(&base_url, &own_loopback_ports(a)).map_err(|err| err.1)?;
    let company = a.hooks.policy().company_models(a);
    let key = if company || team_vendor(a, id) {
        company_key(a, id).ok_or(super::COMPANY_MODEL_REQUIRED)?
    } else {
        match (stored_key(a, id), PRESETS.iter().find(|p| p.id == id)) {
            (Some(key), _) => key,
            // Key-optional local presets (Ollama / LM Studio) run keyless by default.
            (None, Some(preset)) if is_key_optional_vendor(preset.id) => String::new(),
            // A custom address may be a server on this machine that asks for none.
            (None, None) if key_optional(id, &base_url) => String::new(),
            // Anything else without its key has nothing to send.
            (None, preset) => {
                return Err(format!(
                    "还没给 {} 填 API Key，到设置的模型供应商页填上再发消息",
                    preset.map_or(name.as_str(), |preset| preset.name)
                ))
            }
        }
    };
    Ok(runner::Vendor {
        protocols,
        company,
        id: id.to_owned(),
        name: PRESETS
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.name.to_owned())
            .unwrap_or(name),
        base_url,
        key,
        version: a.probes.vendor_version(id),
    })
}

pub(crate) async fn resolve_vendor(a: &App, vendor: &mut runner::Vendor) -> Result<(), String> {
    if vendor.key.starts_with("op://") {
        vendor.key = a.connectors.store.resolve(a, &vendor.key).await?;
    }
    Ok(())
}

/// Read when a run starts, so a changed key or address counts from the next message.
pub async fn launch_vendor(a: &App, id: &str) -> Result<runner::Vendor, String> {
    launch_model_vendor(a, id, None).await
}

pub(crate) async fn launch_model_vendor(
    a: &App,
    id: &str,
    model: Option<&str>,
) -> Result<runner::Vendor, String> {
    let mut vendor = saved_vendor(a, &a.read_db(), id, model)?;
    resolve_vendor(a, &mut vendor).await?;
    Ok(vendor)
}
