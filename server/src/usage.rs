//! Token use counted from the transcripts the CLIs already keep. A scan reads local files only:
//! nothing here runs a model or asks a provider. The one request is LiteLLM's public price list.
use super::*;
use rusqlite::OptionalExtension;
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::{Path as FsPath, PathBuf},
    sync::atomic::AtomicUsize,
    time::{Duration, Instant},
};

mod scan;
pub use scan::millis;
#[cfg(target_os = "linux")]
pub fn emit_worker_opencode(since: &str) -> Result<(), Box<dyn std::error::Error>> {
    scan::emit_worker_opencode(since.parse()?)
}
use scan::{read_file, read_opencode, transcripts};

const PRICES_URL: &str =
    "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json";
const PRICE_LIMIT: usize = 16 * 1024 * 1024;
const PRICE_SECONDS: i64 = 24 * 3600;
const RESCAN: Duration = Duration::from_secs(60);
/// Forks restamp copied history in a burst (0-40 ms apart); a real request follows a model turn.
const FORK_COPY_GAP_MS: i64 = 1000;
const SYNTHETIC: &str = "<synthetic>";
const SCHEMA: &str = "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;
CREATE TABLE IF NOT EXISTS calls(id TEXT PRIMARY KEY,provider TEXT NOT NULL,model TEXT NOT NULL,speed TEXT NOT NULL,at INTEGER NOT NULL,input INTEGER NOT NULL,cached INTEGER NOT NULL,cache_write INTEGER NOT NULL,output INTEGER NOT NULL,api INTEGER NOT NULL DEFAULT 0,vendor TEXT NOT NULL DEFAULT '') WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS calls_at ON calls(at);
CREATE TABLE IF NOT EXISTS files(path TEXT PRIMARY KEY,size INTEGER NOT NULL,mtime INTEGER NOT NULL,offset INTEGER NOT NULL,state TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY,at INTEGER NOT NULL,value TEXT NOT NULL) WITHOUT ROWID;";

/// Claude runs on a vendor's key keep their transcripts here (`runner::claude_vendor_environment`):
/// paid by the call, so the report counts them apart from a subscription's.
const CLAUDE_API: &str = "claude-api";

/// Where each CLI keeps its transcripts, once each.
fn sources(
    claude: PathBuf,
    codex: PathBuf,
    history: Option<&FsPath>,
) -> Vec<(&'static str, PathBuf)> {
    let mut roots = vec![(claude, codex)];
    roots.extend(history.map(|home| (home.join(".claude"), home.join(".codex"))));
    let mut found = Vec::new();
    for (claude, codex) in roots {
        for source in [
            ("claude", claude.join("projects")),
            ("codex", codex.join("sessions")),
            ("codex", codex.join("archived_sessions")),
        ] {
            if !found.contains(&source) {
                found.push(source);
            }
        }
    }
    found
}

/// OpenCode's own database under each home it may run from: this account's (or `XDG_DATA_HOME`),
/// the computer's when the backend runs from a profile, and the copy Genmubot installs on Windows.
fn opencode_sources(home: &FsPath, history: Option<&FsPath>) -> Vec<(&'static str, PathBuf)> {
    let db = |data: PathBuf| ("opencode", data.join("opencode").join("opencode.db"));
    let own = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .unwrap_or_else(|| home.join(".local").join("share"));
    let mut found = vec![db(own)];
    found.extend(history.map(|home| db(home.join(".local").join("share"))));
    #[cfg(windows)]
    found.extend(crate::readiness::windows_opencode_path().map(|exe| {
        db(crate::readiness::windows_opencode_profile(home, history, &exe).join("data"))
    }));
    found.dedup();
    found
}

/// One model request. The id comes from the request itself, so copies in other files collapse.
#[derive(Debug, PartialEq)]
struct Call {
    id: String,
    provider: &'static str,
    model: String,
    speed: String,
    at: i64,
    input: i64,
    cached: i64,
    write: i64,
    output: i64,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct Rates {
    input: f64,
    output: f64,
    read: f64,
    write: f64,
}
#[derive(Clone, Copy, Serialize, Deserialize)]
struct Price {
    standard: Rates,
    fast: Option<Rates>,
    ultrafast: Option<Rates>,
    #[serde(default)]
    max_input_tokens: Option<u64>,
}

/// Public LiteLLM model context-window catalog (model name -> max input tokens).
/// Contains no user-specific data; hydrated from the LiteLLM JSON or local cache.
static CONTEXT_WINDOWS: std::sync::LazyLock<Mutex<HashMap<String, u64>>> =
    std::sync::LazyLock::new(Default::default);

/// Deserialize an optional non-negative float while silently skipping non-numeric JSON values.
fn de_opt_f64<'de, D>(deserializer: D) -> Result<Option<f64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct Visitor;
    impl<'de> serde::de::Visitor<'de> for Visitor {
        type Value = Option<f64>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an optional float")
        }
        fn visit_f64<E>(self, v: f64) -> Result<Self::Value, E> {
            Ok(Some(v))
        }
        fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> {
            Ok(Some(v as f64))
        }
        fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
            Ok(Some(v as f64))
        }
        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Self::Value, A::Error> {
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
            Ok(None)
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> Result<Self::Value, A::Error> {
            while map
                .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                .is_some()
            {}
            Ok(None)
        }
    }
    deserializer.deserialize_any(Visitor)
}

/// Deserialize an optional u64 while silently skipping non-integer or negative JSON values.
fn de_opt_u64<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct Visitor;
    impl<'de> serde::de::Visitor<'de> for Visitor {
        type Value = Option<u64>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an optional u64")
        }
        fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
            Ok(Some(v))
        }
        fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> {
            Ok(u64::try_from(v).ok())
        }
        fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Self::Value, A::Error> {
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
            Ok(None)
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> Result<Self::Value, A::Error> {
            while map
                .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                .is_some()
            {}
            Ok(None)
        }
    }
    deserializer.deserialize_any(Visitor)
}

#[derive(Default)]
struct RawProviderSpecific {
    fast: Option<f64>,
}

impl<'de> serde::Deserialize<'de> for RawProviderSpecific {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = RawProviderSpecific;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an optional provider_specific_entry object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                let mut fast = None;
                while let Some(key) = map.next_key::<std::borrow::Cow<'de, str>>()? {
                    if key == "fast" {
                        fast = map.next_value_seed(OptF64Seed)?;
                    } else {
                        let _ = map.next_value::<serde::de::IgnoredAny>()?;
                    }
                }
                Ok(RawProviderSpecific { fast })
            }
            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(RawProviderSpecific::default())
            }
            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(RawProviderSpecific::default())
            }
            fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
                Ok(RawProviderSpecific::default())
            }
            fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
                Ok(RawProviderSpecific::default())
            }
            fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
                Ok(RawProviderSpecific::default())
            }
            fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
                Ok(RawProviderSpecific::default())
            }
            fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
                Ok(RawProviderSpecific::default())
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(RawProviderSpecific::default())
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

struct OptF64Seed;
impl<'de> serde::de::DeserializeSeed<'de> for OptF64Seed {
    type Value = Option<f64>;
    fn deserialize<D: serde::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Self::Value, D::Error> {
        de_opt_f64(deserializer)
    }
}

#[derive(Default, Deserialize)]
struct RawPriceEntry {
    #[serde(default, deserialize_with = "de_opt_f64")]
    input_cost_per_token: Option<f64>,
    #[serde(default, deserialize_with = "de_opt_f64")]
    output_cost_per_token: Option<f64>,
    #[serde(default, deserialize_with = "de_opt_f64")]
    cache_read_input_token_cost: Option<f64>,
    #[serde(default, deserialize_with = "de_opt_f64")]
    cache_creation_input_token_cost: Option<f64>,
    #[serde(default, deserialize_with = "de_opt_f64")]
    input_cost_per_token_priority: Option<f64>,
    #[serde(default, deserialize_with = "de_opt_f64")]
    output_cost_per_token_priority: Option<f64>,
    #[serde(default, deserialize_with = "de_opt_f64")]
    cache_read_input_token_cost_priority: Option<f64>,
    #[serde(default, deserialize_with = "de_opt_f64")]
    cache_creation_input_token_cost_priority: Option<f64>,
    #[serde(default, deserialize_with = "de_opt_f64")]
    input_cost_per_token_ultrafast: Option<f64>,
    #[serde(default, deserialize_with = "de_opt_f64")]
    output_cost_per_token_ultrafast: Option<f64>,
    #[serde(default, deserialize_with = "de_opt_f64")]
    cache_read_input_token_cost_ultrafast: Option<f64>,
    #[serde(default, deserialize_with = "de_opt_f64")]
    cache_creation_input_token_cost_ultrafast: Option<f64>,
    #[serde(default)]
    provider_specific_entry: RawProviderSpecific,
    #[serde(default, deserialize_with = "de_opt_u64")]
    max_input_tokens: Option<u64>,
    #[serde(default, deserialize_with = "de_opt_u64")]
    max_tokens: Option<u64>,
}

/// Top-level entry wrapper so non-object metadata values in the LiteLLM catalog are skipped cleanly.
struct MaybeRawPriceEntry(Option<RawPriceEntry>);

impl<'de> serde::Deserialize<'de> for MaybeRawPriceEntry {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = MaybeRawPriceEntry;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a model catalog entry")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                map: A,
            ) -> Result<Self::Value, A::Error> {
                let entry =
                    RawPriceEntry::deserialize(serde::de::value::MapAccessDeserializer::new(map))?;
                Ok(MaybeRawPriceEntry(Some(entry)))
            }
            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(MaybeRawPriceEntry(None))
            }
            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(MaybeRawPriceEntry(None))
            }
            fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
                Ok(MaybeRawPriceEntry(None))
            }
            fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
                Ok(MaybeRawPriceEntry(None))
            }
            fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
                Ok(MaybeRawPriceEntry(None))
            }
            fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
                Ok(MaybeRawPriceEntry(None))
            }
            fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
                Ok(MaybeRawPriceEntry(None))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(MaybeRawPriceEntry(None))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

impl RawPriceEntry {
    fn context_window(&self) -> Option<u64> {
        self.max_input_tokens
            .filter(|n| *n > 0)
            .or_else(|| self.max_tokens.filter(|n| *n > 0))
    }

    fn into_price(self) -> Option<Price> {
        let standard = build_rates(
            self.input_cost_per_token,
            self.output_cost_per_token,
            self.cache_read_input_token_cost,
            self.cache_creation_input_token_cost,
            None,
        )?;
        let multiple = self.provider_specific_entry.fast.filter(|n| *n > 0.0);
        let fast = match multiple {
            Some(multiple) => Some(Rates {
                input: standard.input * multiple,
                output: standard.output * multiple,
                read: standard.read * multiple,
                write: standard.write * multiple,
            }),
            None => build_rates(
                self.input_cost_per_token_priority,
                self.output_cost_per_token_priority,
                self.cache_read_input_token_cost_priority,
                self.cache_creation_input_token_cost_priority,
                Some(&standard),
            ),
        };
        let ultrafast = build_rates(
            self.input_cost_per_token_ultrafast,
            self.output_cost_per_token_ultrafast,
            self.cache_read_input_token_cost_ultrafast,
            self.cache_creation_input_token_cost_ultrafast,
            Some(&standard),
        );
        let max_input_tokens = self.context_window();
        Some(Price {
            standard,
            fast,
            ultrafast,
            max_input_tokens,
        })
    }
}

type PriceCatalog = (HashMap<String, Price>, HashMap<String, u64>);

/// Streams the LiteLLM catalog JSON into compact pricing and context-window tables without
/// materializing a full `serde_json::Value` DOM.
fn parse_price_catalog(bytes: &[u8]) -> Result<PriceCatalog, String> {
    struct Catalog {
        prices: HashMap<String, Price>,
        windows: HashMap<String, u64>,
    }
    impl<'de> serde::Deserialize<'de> for Catalog {
        fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct Visitor;
            impl<'de> serde::de::Visitor<'de> for Visitor {
                type Value = Catalog;
                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("a model pricing catalog object")
                }
                fn visit_map<A: serde::de::MapAccess<'de>>(
                    self,
                    mut map: A,
                ) -> Result<Self::Value, A::Error> {
                    let mut prices = HashMap::new();
                    let mut windows = HashMap::new();
                    while let Some((name, MaybeRawPriceEntry(entry))) =
                        map.next_entry::<String, MaybeRawPriceEntry>()?
                    {
                        let Some(entry) = entry else {
                            continue;
                        };
                        let key = name.trim().to_lowercase();
                        if let Some(tokens) = entry.context_window() {
                            windows.insert(key.clone(), tokens);
                        }
                        if let Some(price) = entry.into_price() {
                            prices.insert(key, price);
                        }
                    }
                    Ok(Catalog { prices, windows })
                }
            }
            deserializer.deserialize_map(Visitor)
        }
    }
    let parsed: Catalog = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    Ok((parsed.prices, parsed.windows))
}

#[cfg(test)]
fn parse_context_windows(document: &Value) -> HashMap<String, u64> {
    serde_json::to_vec(document)
        .ok()
        .and_then(|bytes| parse_price_catalog(&bytes).ok())
        .map(|(_, windows)| windows)
        .unwrap_or_default()
}

fn cache_context_windows(windows: &HashMap<String, u64>) {
    if windows.is_empty() {
        return;
    }
    let mut guard = CONTEXT_WINDOWS.lock().unwrap();
    for (k, v) in windows {
        guard.insert(k.clone(), *v);
    }
}

fn builtin_context_window(model: &str) -> Option<u64> {
    let short = model.rsplit('/').next().unwrap_or(model);
    if short.starts_with("gpt-4.1")
        || short.starts_with("gemini-2.5")
        || short.starts_with("gemini-3")
    {
        Some(1_000_000)
    } else if short.starts_with("claude-")
        || short.starts_with("gpt-5")
        || short.starts_with("o3")
        || short.starts_with("o4")
    {
        Some(200_000)
    } else if short.starts_with("gpt-4o")
        || short.starts_with("deepseek")
        || short.contains("deepseek")
        || short.starts_with("qwen")
        || short.contains("qwen")
        || short.starts_with("glm-")
        || short.starts_with("minimax")
        || short.starts_with("kimi")
    {
        Some(128_000)
    } else {
        None
    }
}

/// Returns the known context window (in tokens) for `model`, checking the loaded LiteLLM catalog
/// first (with the same lowercase + `[...]` normalization used for pricing) and falling back to
/// built-in limits for major model families when offline.
pub fn context_window_for_model(model: &str) -> Option<u64> {
    let name = model.trim().to_lowercase();
    if name.is_empty() || name == "—" {
        return None;
    }
    if name.contains("[1m]") {
        return Some(1_000_000);
    }
    let base = name.split('[').next().unwrap_or_default().trim();
    if base.is_empty() {
        return None;
    }
    {
        let catalog = CONTEXT_WINDOWS.lock().unwrap();
        if let Some(&tokens) = catalog.get(base) {
            return Some(tokens);
        }
        if let Some(short) = base.rsplit('/').next() {
            if let Some(&tokens) = catalog.get(short) {
                return Some(tokens);
            }
        }
    }
    builtin_context_window(base)
}
/// Missing cache rates keep the model's usual ratio to input, or fall back to the input rate.
fn build_rates(
    input: Option<f64>,
    output: Option<f64>,
    read: Option<f64>,
    write: Option<f64>,
    standard: Option<&Rates>,
) -> Option<Rates> {
    let input = input.filter(|n| *n >= 0.0)?;
    let output = output.filter(|n| *n >= 0.0)?;
    let cache = |val: Option<f64>, rate: fn(&Rates) -> f64| {
        val.filter(|n| *n >= 0.0).unwrap_or(match standard {
            Some(base) if base.input > 0.0 => rate(base) / base.input * input,
            _ => input,
        })
    };
    Some(Rates {
        input,
        output,
        read: cache(read, |r| r.read),
        write: cache(write, |r| r.write),
    })
}
/// Above-272k, flex and batch variants are left out: transcripts do not record them.
#[cfg(test)]
fn parse_prices(document: &Value) -> HashMap<String, Price> {
    serde_json::to_vec(document)
        .ok()
        .and_then(|bytes| parse_price_catalog(&bytes).ok())
        .map(|(prices, _)| prices)
        .unwrap_or_default()
}
/// What tokens cost by kind, and what reading from the cache saved over paying input for it.
#[derive(Clone, Copy, Default)]
struct Costs {
    input: f64,
    read: f64,
    write: f64,
    output: f64,
    saved: f64,
}
impl Costs {
    fn total(&self) -> f64 {
        self.input + self.read + self.write + self.output
    }
    fn add(&mut self, other: &Costs) {
        self.input += other.input;
        self.read += other.read;
        self.write += other.write;
        self.output += other.output;
        self.saved += other.saved;
    }
}
fn cost_for_vendor(
    table: &HashMap<String, Price>,
    tally: &Tally,
    model: &str,
    speed: &str,
    vendor: Option<&str>,
) -> Option<Costs> {
    if vendor.is_some_and(providers::is_local_vendor) {
        return Some(Costs::default());
    }
    cost(table, tally, model, speed)
}

fn cost(table: &HashMap<String, Price>, tally: &Tally, model: &str, speed: &str) -> Option<Costs> {
    // Claude's `[1m]` context variants are priced at the base tier.
    let name = model.trim().to_lowercase();
    let base = name.split('[').next().unwrap_or_default().trim();
    let clean = base
        .strip_prefix("google/")
        .or_else(|| base.strip_prefix("models/"))
        .or_else(|| base.strip_prefix("publishers/google/models/"))
        .or_else(|| base.strip_prefix("opencode/"))
        .unwrap_or(base);
    let price = table
        .get(base)
        .or_else(|| table.get(clean))
        .or_else(|| table.get(&format!("gemini/{clean}")))
        .or_else(|| table.get(&format!("vertex_ai/{clean}")))
        .or_else(|| clean.rsplit_once('/').and_then(|(_, m)| table.get(m)))?;
    let tier = match speed {
        "fast" => price.fast,
        "ultrafast" => price.ultrafast,
        _ => None,
    };
    let rates = tier.unwrap_or(price.standard);
    let cached = tally.cached as f64;
    Some(Costs {
        input: tally.input as f64 * rates.input,
        read: cached * rates.read,
        write: tally.write as f64 * rates.write,
        output: tally.output as f64 * rates.output,
        saved: (cached * (rates.input - rates.read)).max(0.0),
    })
}

#[derive(Clone, Copy, Default)]
struct Tally {
    requests: i64,
    input: i64,
    cached: i64,
    write: i64,
    output: i64,
    cost: Option<Costs>,
}
impl Tally {
    fn add(&mut self, other: &Tally) {
        self.requests = self.requests.saturating_add(other.requests);
        self.input = self.input.saturating_add(other.input);
        self.cached = self.cached.saturating_add(other.cached);
        self.write = self.write.saturating_add(other.write);
        self.output = self.output.saturating_add(other.output);
        if let Some(cost) = &other.cost {
            self.cost.get_or_insert_default().add(cost);
        }
    }
    fn tokens(&self) -> i64 {
        self.input
            .saturating_add(self.cached)
            .saturating_add(self.write)
            .saturating_add(self.output)
    }
    fn json(&self, run_results: bool) -> Value {
        let mut value = json!({
            "requests": if run_results { 0 } else { self.requests },
            "input": self.input,
            "cached": self.cached,
            "cache_write": self.write,
            "output": self.output,
            "tokens": self.tokens(),
            "cost": self.cost.map(|c| c.total()),
        });
        if run_results {
            value["runs"] = json!(self.requests);
        }
        value
    }
}

pub struct Usage {
    path: PathBuf,
    sources: Vec<(&'static str, PathBuf)>,
    #[cfg(target_os = "linux")]
    worker_home: Option<PathBuf>,
    /// Whose sandbox reads OpenCode's database under `worker_home`.
    #[cfg(target_os = "linux")]
    worker: Option<crate::hooks::TeamWorker>,
    stop: Arc<AtomicBool>,
    opening: Mutex<()>,
    scanning: AtomicBool,
    scanned: Mutex<Option<Instant>>,
    done: AtomicUsize,
    total: AtomicUsize,
}
impl Usage {
    pub fn new(
        path: PathBuf,
        sources: Vec<(&'static str, PathBuf)>,
        stop: Arc<AtomicBool>,
    ) -> Self {
        Self {
            path,
            sources,
            #[cfg(target_os = "linux")]
            worker_home: None,
            #[cfg(target_os = "linux")]
            worker: None,
            stop,
            opening: Mutex::new(()),
            scanning: AtomicBool::new(false),
            scanned: Mutex::new(None),
            done: AtomicUsize::new(0),
            total: AtomicUsize::new(0),
        }
    }
    /// Kept apart from the main database: a first scan writes for a minute and must not hold its lock.
    pub fn local(path: PathBuf, stop: Arc<AtomicBool>, profile: &crate::service::Profile) -> Self {
        // The desktop backend's HOME is the app's profile, holding only what Genmubot ran; the rest
        // of this computer's conversations are under the account's own home.
        let mut found = sources(
            profile.claude.clone(),
            profile.codex.clone(),
            profile.history.as_deref(),
        );
        if let Some(data) = path.parent() {
            // The whole folder: each vendor has its own `vendor-claude/<vendor>/projects`.
            found.push((CLAUDE_API, data.join("vendor-claude")));
        }
        for source in opencode_sources(&profile.home, profile.history.as_deref()) {
            if !found.contains(&source) {
                found.push(source);
            }
        }
        Self::new(path, found, stop)
    }

    /// A team member's: their `home/` is their sandboxes' to write, so it is read as untrusted,
    /// and OpenCode's database there only in a sandbox of theirs.
    #[cfg(unix)]
    pub fn team(
        path: PathBuf,
        stop: Arc<AtomicBool>,
        home: &FsPath,
        worker: crate::hooks::TeamWorker,
    ) -> Self {
        let usage = Self::new(path, Vec::new(), stop);
        #[cfg(target_os = "linux")]
        let usage = usage.with_worker_home(home, Some(worker));
        #[cfg(not(target_os = "linux"))]
        let _ = (home, worker);
        usage
    }

    #[cfg(target_os = "linux")]
    fn with_worker_home(mut self, home: &FsPath, worker: Option<crate::hooks::TeamWorker>) -> Self {
        self.worker_home = Some(home.to_owned());
        self.worker = worker;
        self
    }

    fn open(&self) -> rusqlite::Result<Connection> {
        // Turning on WAL takes an exclusive lock without waiting, so a new file opens one at a time.
        let _one = self.opening.lock().unwrap();
        let c = Connection::open(&self.path)?;
        c.busy_timeout(Duration::from_secs(5))?;
        // From before calls said which vendor's key paid for them: counted again from the start.
        let unmarked: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='calls') AND NOT EXISTS(SELECT 1 FROM pragma_table_info('calls') WHERE name='vendor')",
            [],
            |r| r.get(0),
        )?;
        if unmarked {
            c.execute_batch("DROP TABLE calls; DROP TABLE IF EXISTS files;")?;
        }
        c.execute_batch(SCHEMA)?;
        Ok(c)
    }
    fn scan(&self) -> rusqlite::Result<()> {
        let mut c = self.open()?;
        let mut files = Vec::new();
        for (provider, dir) in &self.sources {
            // OpenCode keeps one database, not a folder of transcripts.
            if *provider == "opencode" {
                if dir.is_file() {
                    files.push((*provider, dir.clone()));
                }
            } else {
                transcripts(dir, provider, &mut files);
            }
        }
        let first_worker_file = files.len();
        #[cfg(target_os = "linux")]
        if let Some(home) = &self.worker_home {
            let api = (CLAUDE_API, home.join(".vendor-claude"));
            for (provider, dir) in sources(home.join(".claude"), home.join(".codex"), None)
                .into_iter()
                .chain([api])
            {
                scan::worker_transcripts(&dir, provider, &mut files, 0);
            }
        }
        self.done.store(0, Ordering::SeqCst);
        self.total.store(files.len(), Ordering::SeqCst);
        for (index, (provider, path)) in files.into_iter().enumerate() {
            if self.stop.load(Ordering::SeqCst) {
                break;
            }
            // A file can vanish while the CLI rotates it; the next scan catches what is left.
            let read = if provider == "opencode" {
                read_opencode(&mut c, &path)
            } else if index < first_worker_file {
                read_file(&mut c, provider, &path)
            } else {
                scan::read_worker_file(&mut c, provider, &path)
            };
            if let Err(file) = read {
                eprintln!("usage scan skipped {file}");
            }
            self.done.fetch_add(1, Ordering::SeqCst);
        }
        #[cfg(target_os = "linux")]
        if let (Some(home), Some(member)) = (
            self.worker_home
                .as_deref()
                .filter(|_| !self.stop.load(Ordering::SeqCst)),
            &self.worker,
        ) {
            if let Err(error) = scan::read_worker_opencode(&mut c, member, home) {
                eprintln!("worker OpenCode usage skipped: {error}");
            }
        }
        Ok(())
    }
    async fn update_prices(&self) -> Result<(), String> {
        let at: Option<i64> = self
            .open()
            .and_then(|c| {
                c.query_row("SELECT at FROM meta WHERE key='prices'", [], |r| r.get(0))
                    .optional()
            })
            .map_err(|e| e.to_string())?;
        if at.is_some_and(|at| approvals::now() - at < PRICE_SECONDS) {
            return Ok(());
        }
        let response = crate::http_client::shared()
            .get(PRICES_URL)
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|e| e.to_string())?;
        let (bytes, clipped) = connectors::capped(response, PRICE_LIMIT).await?;
        if clipped {
            return Err("price list is not usable".into());
        }
        let (table, windows) = parse_price_catalog(&bytes)?;
        drop(bytes);
        if table.is_empty() {
            return Err("price list is not usable".into());
        }
        cache_context_windows(&windows);
        let now = approvals::now();
        self.open()
            .and_then(|c| {
                c.execute(
                    "INSERT OR REPLACE INTO meta VALUES('prices',?1,?2)",
                    params![now, json!(table).to_string()],
                )?;
                if !windows.is_empty() {
                    c.execute(
                        "INSERT OR REPLACE INTO meta VALUES('context_windows',?1,?2)",
                        params![now, json!(windows).to_string()],
                    )?;
                }
                Ok(())
            })
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Hydrates the in-memory context-window catalog from the local usage SQLite cache if needed,
    /// then resolves `model`'s context window.
    pub fn context_window_for(&self, model: &str) -> Option<u64> {
        if CONTEXT_WINDOWS.lock().unwrap().is_empty() && self.path.is_file() {
            if let Ok(c) =
                Connection::open_with_flags(&self.path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            {
                let _ = c.busy_timeout(Duration::from_secs(5));
                let loaded = c
                    .query_row(
                        "SELECT value FROM meta WHERE key='context_windows'",
                        [],
                        |r| r.get::<_, String>(0),
                    )
                    .ok()
                    .and_then(|text| serde_json::from_str::<HashMap<String, u64>>(&text).ok())
                    .filter(|m| !m.is_empty())
                    .or_else(|| {
                        c.query_row("SELECT value FROM meta WHERE key='prices'", [], |r| {
                            r.get::<_, String>(0)
                        })
                        .ok()
                        .and_then(|text| serde_json::from_str::<HashMap<String, Price>>(&text).ok())
                        .map(|prices| {
                            prices
                                .into_iter()
                                .filter_map(|(k, p)| p.max_input_tokens.map(|t| (k, t)))
                                .collect::<HashMap<_, _>>()
                        })
                    });
                if let Some(windows) = loaded {
                    cache_context_windows(&windows);
                }
            }
        }
        context_window_for_model(model)
    }
    /// At most once a minute, in the background: the report answers with what is counted so far.
    fn refresh(self: &Arc<Self>) {
        let due = self
            .scanned
            .lock()
            .unwrap()
            .is_none_or(|at| at.elapsed() >= RESCAN);
        if !due || self.scanning.swap(true, Ordering::SeqCst) {
            return;
        }
        let usage = self.clone();
        tokio::spawn(async move {
            let worker = usage.clone();
            let (prices, scan) = tokio::join!(
                usage.update_prices(),
                tokio::task::spawn_blocking(move || worker.scan())
            );
            if let Err(e) = prices {
                eprintln!("usage prices not updated: {e}");
            }
            if let Ok(Err(e)) = scan {
                eprintln!("usage scan failed: {e}");
            }
            *usage.scanned.lock().unwrap() = Some(Instant::now());
            usage.scanning.store(false, Ordering::SeqCst);
        });
    }
    #[cfg(test)]
    fn report(&self, days: u32, after: i64) -> rusqlite::Result<Value> {
        self.report_with_prices(days, after)
            .map(|(report, _)| report)
    }
    /// `days` counts back from the start of today on this computer; 0 means everything.
    fn report_with_prices(
        &self,
        days: u32,
        after: i64,
    ) -> rusqlite::Result<(Value, HashMap<String, Price>)> {
        let c = self.open()?;
        let prices = load_prices(&c);
        let since = since(&c, days)?.max(after);
        let mut rows = c.prepare(
            "SELECT date(at/1000,'unixepoch','localtime'),provider,model,speed,COUNT(*),SUM(input),SUM(cached),SUM(cache_write),SUM(output),api,vendor FROM calls WHERE at>=?1 GROUP BY 1,2,3,4,10,11",
        )?;
        let rows = rows.query_map([since], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                Tally {
                    requests: r.get(4)?,
                    input: r.get(5)?,
                    cached: r.get(6)?,
                    write: r.get(7)?,
                    output: r.get(8)?,
                    cost: None,
                },
                r.get::<_, bool>(9)?.then_some(r.get::<_, String>(10)?),
            ))
        })?;
        let mut report = aggregate(days, &prices, rows, false)?;
        report["scanning"] = json!(self.scanning.load(Ordering::SeqCst));
        report["done"] = json!(self.done.load(Ordering::SeqCst));
        report["total"] = json!(self.total.load(Ordering::SeqCst));
        Ok((report, prices))
    }

    fn save_budget_config(&self, config: BudgetConfig) -> rusqlite::Result<()> {
        let c = self.open()?;
        c.execute(
            "INSERT OR REPLACE INTO meta VALUES(?1,?2,?3)",
            params![BUDGET_META_KEY, approvals::now(), json!(config).to_string()],
        )?;
        Ok(())
    }

    fn local_budget_parts(
        &self,
        db: &Mutex<Connection>,
    ) -> rusqlite::Result<(BudgetConfig, String, String, f64, f64)> {
        let c = self.open()?;
        let config = load_budget_config(&c);
        let (today, this_month, start): (String, String, i64) = c.query_row(
            "SELECT date('now','localtime'), strftime('%Y-%m','now','localtime'), CAST(strftime('%s','now','localtime','start of month','utc') AS INTEGER)*1000",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let prices = load_prices(&c);
        let mut stmt = c.prepare(
            "SELECT date(at/1000,'unixepoch','localtime'),model,speed,vendor,COUNT(*),SUM(input),SUM(cached),SUM(cache_write),SUM(output) FROM calls WHERE at>=?1 GROUP BY 1,2,3,4",
        )?;
        let mut daily_spent_usd = 0.0;
        let mut monthly_spent_usd = 0.0;
        let rows = stmt.query_map([start], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                Tally {
                    requests: r.get(4)?,
                    input: r.get(5)?,
                    cached: r.get(6)?,
                    write: r.get(7)?,
                    output: r.get(8)?,
                    cost: None,
                },
            ))
        })?;
        for row in rows {
            let (day, model, speed, vendor, tally) = row?;
            let vendor = (!vendor.is_empty()).then_some(vendor.as_str());
            let Some(c) = cost_for_vendor(&prices, &tally, &model, &speed, vendor) else {
                continue;
            };
            let usd = c.total();
            if day == today {
                daily_spent_usd += usd;
            }
            if day.starts_with(&this_month) {
                monthly_spent_usd += usd;
            }
        }
        // Include priced built-in Gemini and api-bridge runs recorded in the workbench DB
        // (no external CLI transcript).
        if let Ok(runs) = workbench_run_rows(
            db,
            0,
            start,
            RunFilter::Providers {
                providers: &["gemini"],
                include_api_bridge: true,
            },
        ) {
            for (day, _provider, model, speed, tally, paid) in runs {
                let Some(c) = cost_for_vendor(&prices, &tally, &model, &speed, paid.as_deref())
                else {
                    continue;
                };
                let usd = c.total();
                if day == today {
                    daily_spent_usd += usd;
                }
                if day.starts_with(&this_month) {
                    monthly_spent_usd += usd;
                }
            }
        }
        Ok((
            config,
            today,
            this_month,
            daily_spent_usd,
            monthly_spent_usd,
        ))
    }

    fn csv_rows(
        &self,
        days: u32,
        after: i64,
    ) -> rusqlite::Result<(CsvRows, i64, HashMap<String, Price>)> {
        let c = self.open()?;
        let prices = load_prices(&c);
        let start = since(&c, days)?.max(after);
        let mut stmt = c.prepare(
            "SELECT date(at/1000,'unixepoch','localtime'),provider,model,speed,vendor,COUNT(*),SUM(input),SUM(cached),SUM(cache_write),SUM(output) FROM calls WHERE at>=?1 GROUP BY 1,2,3,4,5",
        )?;
        let rows = stmt.query_map([start], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                Tally {
                    requests: r.get(5)?,
                    input: r.get(6)?,
                    cached: r.get(7)?,
                    write: r.get(8)?,
                    output: r.get(9)?,
                    cost: None,
                },
            ))
        })?;
        let mut grouped: BTreeMap<(String, String, String), Tally> = BTreeMap::new();
        let mut total_requests: i64 = 0;
        for row in rows {
            let (day, provider, model, speed, vendor, mut tally) = row?;
            let vendor = (!vendor.is_empty()).then_some(vendor.as_str());
            tally.cost = cost_for_vendor(&prices, &tally, &model, &speed, vendor);
            total_requests = total_requests.saturating_add(tally.requests);
            grouped
                .entry((day, provider, model))
                .or_default()
                .add(&tally);
        }
        Ok((grouped, total_requests, prices))
    }
}

fn load_prices(c: &Connection) -> HashMap<String, Price> {
    c.query_row("SELECT value FROM meta WHERE key='prices'", [], |r| {
        r.get::<_, String>(0)
    })
    .ok()
    .and_then(|text| serde_json::from_str(&text).ok())
    .unwrap_or_default()
}

const BUDGET_META_KEY: &str = "spend_budget";
const DEFAULT_WARN_PERCENT: u8 = 80;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct BudgetConfig {
    #[serde(default)]
    daily_usd: Option<f64>,
    #[serde(default)]
    monthly_usd: Option<f64>,
    #[serde(default = "default_warn_percent")]
    warn_percent: u8,
}

fn default_warn_percent() -> u8 {
    DEFAULT_WARN_PERCENT
}

impl Default for BudgetConfig {
    fn default() -> Self {
        Self {
            daily_usd: None,
            monthly_usd: None,
            warn_percent: DEFAULT_WARN_PERCENT,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct BudgetInput {
    #[serde(default)]
    daily_usd: Option<f64>,
    #[serde(default)]
    monthly_usd: Option<f64>,
    #[serde(default)]
    warn_percent: Option<i64>,
}

fn load_budget_config(c: &Connection) -> BudgetConfig {
    c.query_row(
        "SELECT value FROM meta WHERE key=?1",
        [BUDGET_META_KEY],
        |r| r.get::<_, String>(0),
    )
    .ok()
    .and_then(|text| serde_json::from_str::<BudgetConfig>(&text).ok())
    .unwrap_or_default()
}

fn validate_budget(input: BudgetInput) -> Result<BudgetConfig, ApiError> {
    for limit in [input.daily_usd, input.monthly_usd].into_iter().flatten() {
        if !limit.is_finite() || limit <= 0.0 || limit > 1_000_000.0 {
            return Err(ApiError(StatusCode::BAD_REQUEST, "预算金额需大于 0".into()));
        }
    }
    let warn_percent = match input.warn_percent {
        None => DEFAULT_WARN_PERCENT,
        Some(v) if (10..=100).contains(&v) => v as u8,
        Some(_) => {
            return Err(ApiError(
                StatusCode::BAD_REQUEST,
                "预警阈值需在 10% 到 100% 之间".into(),
            ));
        }
    };
    Ok(BudgetConfig {
        daily_usd: input.daily_usd,
        monthly_usd: input.monthly_usd,
        warn_percent,
    })
}

fn budget_status_json(config: BudgetConfig, daily_spent_usd: f64, monthly_spent_usd: f64) -> Value {
    let valid_limit = |limit: Option<f64>| limit.filter(|&l| l.is_finite() && l > 0.0);
    let daily_limit = valid_limit(config.daily_usd);
    let monthly_limit = valid_limit(config.monthly_usd);
    let percent = |spent: f64, limit: Option<f64>| {
        limit.map(|l| ((spent / l) * 100.0).round().clamp(0.0, u32::MAX as f64) as u32)
    };
    let daily_percent = percent(daily_spent_usd, daily_limit);
    let monthly_percent = percent(monthly_spent_usd, monthly_limit);
    let warn_percent = f64::from(config.warn_percent);
    let is_exceeded = |spent: f64, limit: Option<f64>| limit.is_some_and(|l| spent >= l);
    let is_warning =
        |spent: f64, limit: Option<f64>| limit.is_some_and(|l| spent * 100.0 >= l * warn_percent);
    let exceeded =
        is_exceeded(daily_spent_usd, daily_limit) || is_exceeded(monthly_spent_usd, monthly_limit);
    let warning =
        is_warning(daily_spent_usd, daily_limit) || is_warning(monthly_spent_usd, monthly_limit);
    let alert = if exceeded {
        "exceeded"
    } else if warning {
        "warning"
    } else {
        "none"
    };
    json!({
        "daily_usd": daily_limit,
        "monthly_usd": monthly_limit,
        "warn_percent": config.warn_percent,
        "daily_spent_usd": daily_spent_usd,
        "monthly_spent_usd": monthly_spent_usd,
        "daily_percent": daily_percent,
        "monthly_percent": monthly_percent,
        "alert": alert,
    })
}

fn sum_elsewhere_daily_spend(reports: &[Value], today: &str, this_month: &str) -> (f64, f64) {
    let mut daily = 0.0;
    let mut monthly = 0.0;
    for report in reports {
        for row in report["daily"].as_array().into_iter().flatten() {
            let Some(day) = row["day"].as_str() else {
                continue;
            };
            let Some(cost) = row["cost"].as_f64().filter(|c| c.is_finite() && *c > 0.0) else {
                continue;
            };
            if day == today {
                daily += cost;
            }
            if day.starts_with(this_month) {
                monthly += cost;
            }
        }
    }
    (daily, monthly)
}

fn since(c: &Connection, days: u32) -> rusqlite::Result<i64> {
    match days {
        0 => Ok(0),
        days => c.query_row(
            "SELECT CAST(strftime('%s','now','localtime','start of day',?1,'utc') AS INTEGER)*1000",
            [format!("-{} days", days - 1)],
            |r| r.get(0),
        ),
    }
}

/// Day, engine, model, speed, what was used, and for calls paid on a key the vendor it was:
/// empty when nothing says which.
type UsageRow = (String, String, String, String, Tally, Option<String>);

/// Dearest first, then the most tokens: how models and vendors are listed.
fn dearest(a: &Tally, b: &Tally) -> std::cmp::Ordering {
    let cost = |tally: &Tally| tally.cost.map_or(0.0, |c| c.total());
    cost(b)
        .total_cmp(&cost(a))
        .then(b.tokens().cmp(&a.tokens()))
}

fn aggregate(
    days: u32,
    prices: &HashMap<String, Price>,
    rows: impl IntoIterator<Item = rusqlite::Result<UsageRow>>,
    run_results: bool,
) -> rusqlite::Result<Value> {
    let mut totals = Tally::default();
    let mut unpriced_tokens: i64 = 0;
    // What was paid by the call, a part of `totals`; the rest is a subscription's, priced as if.
    let mut api = Tally::default();
    // That part by whose key it was, and the tokens in it no price is known for: their cost is
    // missing from the vendor's, not zero.
    let mut vendors: BTreeMap<String, (Tally, i64)> = BTreeMap::new();
    let mut daily: BTreeMap<(String, String), Tally> = BTreeMap::new();
    let mut models: BTreeMap<(String, String, Option<String>), Tally> = BTreeMap::new();
    for row in rows {
        let (day, provider, model, speed, mut tally, paid) = row?;
        tally.cost = if provider == "antigravity" {
            None
        } else {
            cost_for_vendor(prices, &tally, &model, &speed, paid.as_deref())
        };
        if tally.cost.is_none() {
            unpriced_tokens = unpriced_tokens.saturating_add(tally.tokens().max(0));
        }
        totals.add(&tally);
        if let Some(vendor) = &paid {
            api.add(&tally);
            let (used, unpriced) = vendors.entry(vendor.clone()).or_default();
            used.add(&tally);
            if tally.cost.is_none() {
                *unpriced = unpriced.saturating_add(tally.tokens());
            }
        }
        daily
            .entry((day, provider.clone()))
            .or_default()
            .add(&tally);
        models
            .entry((provider, model, paid))
            .or_default()
            .add(&tally);
    }
    let days_json: Vec<Value> = daily
        .iter()
        .map(|((day, provider), tally)| {
            let mut row = tally.json(run_results);
            row["day"] = json!(day);
            row["provider"] = json!(provider);
            row
        })
        .collect();
    let mut ranked: Vec<_> = models.iter().collect();
    ranked.sort_by(|a, b| dearest(a.1, b.1));
    let models_json: Vec<Value> = ranked
        .into_iter()
        .map(|((provider, model, paid), tally)| {
            let mut row = tally.json(run_results);
            row["provider"] = json!(provider);
            row["model"] = json!(model);
            row["api"] = json!(paid.is_some());
            row["vendor"] = json!(paid);
            row
        })
        .collect();
    let mut ranked: Vec<_> = vendors.iter().collect();
    ranked.sort_by(|a, b| dearest(&a.1 .0, &b.1 .0));
    let vendors_json: Vec<Value> = ranked
        .into_iter()
        .map(|(vendor, (tally, unpriced))| {
            let mut row = tally.json(run_results);
            row["vendor"] = json!(vendor);
            row["unpriced"] = json!(unpriced);
            row
        })
        .collect();
    let mut totals_json = totals.json(run_results);
    totals_json["unpriced_tokens"] = json!(unpriced_tokens.max(0) as u64);
    // The whole range's cost by kind of token, and what the cache saved.
    if let Some(c) = totals.cost {
        totals_json["costs"] =
            json!({"input":c.input,"cache_read":c.read,"cache_write":c.write,"output":c.output});
        totals_json["saved"] = json!(c.saved);
    }
    Ok(json!({
        "scanning": false,
        "done": 0,
        "total": 0,
        "days": days,
        "priced": !prices.is_empty(),
        "totals": totals_json,
        "api": api.json(run_results),
        "vendors": vendors_json,
        "daily": days_json,
        "models": models_json,
    }))
}

#[derive(Clone, Copy)]
enum RunFilter<'a> {
    /// All workbench runs (member fallback mode when no CLI transcripts exist).
    All,
    /// Only built-in run-only engines (e.g. `antigravity`, `gemini`) and/or `api_bridge` runs.
    Providers {
        providers: &'a [&'a str],
        include_api_bridge: bool,
    },
}

fn query_run_rows(
    c: &Connection,
    days: u32,
    after: i64,
    filter: RunFilter<'_>,
) -> rusqlite::Result<Vec<UsageRow>> {
    // A fresh workbench can already read its CLI transcripts before its task schema exists.
    if !crate::schema::table_exists(c, "events")? {
        return Ok(Vec::new());
    }
    let mut query = c.prepare(
        "SELECT date(r.created_at,'localtime'), json_extract(r.data,'$.type'),
                json_extract(r.data,'$.usage'), (
                    SELECT start.data FROM events start
                    WHERE start.task_id=r.task_id AND start.id<r.id
                      AND start.kind IN ('running','fallback')
                    ORDER BY start.id DESC LIMIT 1
                )
         FROM events r WHERE r.kind='output' AND r.created_at>=?1
           AND json_extract(r.data,'$.type') IN ('result','turn.completed')
           AND json_type(r.data,'$.usage')='object'",
    )?;
    let start = since(c, days)?.max(after).max(0);
    let from: String = c
        .query_row(
            "SELECT strftime('%Y-%m-%dT%H:%M:%fZ',?1/1000.0,'unixepoch')",
            [start],
            |r| r.get::<_, Option<String>>(0),
        )?
        .unwrap_or_else(|| "9999-12-31T23:59:59.999Z".into());
    let rows = query.query_map(params![from], |r| {
        let day = r.get::<_, String>(0)?;
        let kind = r.get::<_, String>(1)?;
        let usage: Value = serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default();
        let launch: Value = r
            .get::<_, Option<String>>(3)?
            .and_then(|data| serde_json::from_str(&data).ok())
            .unwrap_or_default();
        let Some(provider) = launch["provider"].as_str().filter(|id| runner::known(id)) else {
            return Ok(None);
        };
        let is_api_bridge = usage["api_bridge"] == true;
        match filter {
            RunFilter::All => {}
            RunFilter::Providers {
                providers,
                include_api_bridge,
            } => {
                let matched = (include_api_bridge && is_api_bridge)
                    || (!is_api_bridge && providers.contains(&provider));
                if !matched {
                    return Ok(None);
                }
            }
        }
        let Some((input, cached, write, output)) = parse_run_tokens(&kind, provider, &usage) else {
            return Ok(None);
        };
        let speed = if is_api_bridge {
            launch["speed"].as_str().unwrap_or("").to_owned()
        } else {
            String::new()
        };
        let paid = if is_api_bridge {
            Some(launch["vendor"].as_str().unwrap_or("").to_owned())
        } else if provider == "gemini" {
            launch["vendor"]
                .as_str()
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        } else {
            None
        };
        Ok(Some((
            day,
            provider.to_owned(),
            launch["model"].as_str().unwrap_or("—").to_owned(),
            speed,
            Tally {
                requests: 1,
                input,
                cached,
                write,
                output,
                cost: None,
            },
            paid,
        )))
    })?;
    rows.filter_map(Result::transpose).collect()
}

fn parse_run_tokens(kind: &str, provider: &str, usage: &Value) -> Option<(i64, i64, i64, i64)> {
    let token = |key: &str| usage[key].as_i64().unwrap_or_default().max(0);
    let input = token("input_tokens");
    let (input, cached, write) = if kind == "turn.completed" {
        let cached = token("cached_input_tokens").min(input);
        let write = token("cache_write_input_tokens").min(input - cached);
        (input - cached - write, cached, write)
    } else {
        (
            input,
            token("cache_read_input_tokens"),
            token("cache_creation_input_tokens"),
        )
    };
    let output = token("output_tokens");
    if input == 0
        && cached == 0
        && write == 0
        && output == 0
        && !(provider == "antigravity" && usage["reported_cache_read_tokens"].is_i64())
    {
        return None;
    }
    Some((input, cached, write, output))
}

/// Saved turn results can report usage even when the worker left no readable CLI transcript.
/// These are run totals. Keep them separate from the request-by-request transcript counts.
fn from_runs(
    c: &Connection,
    days: u32,
    after: i64,
    filter: RunFilter<'_>,
    prices: &HashMap<String, Price>,
) -> rusqlite::Result<Value> {
    let rows = query_run_rows(c, days, after, filter)?;
    let mut report = aggregate(days, prices, rows.into_iter().map(Ok), true)?;
    report["source"] = json!("runs");
    Ok(report)
}

fn workbench_runs(
    db: &Mutex<Connection>,
    days: u32,
    after: i64,
    filter: RunFilter<'_>,
    prices: &HashMap<String, Price>,
) -> rusqlite::Result<Value> {
    let c = db.lock().unwrap();
    let Some(path) = c.path().filter(|path| !path.is_empty()).map(str::to_owned) else {
        return from_runs(&c, days, after, filter, prices);
    };
    // Read a snapshot without holding the workbench database lock during a historical scan.
    drop(c);
    let c = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    c.busy_timeout(Duration::from_secs(5))?;
    from_runs(&c, days, after, filter, prices)
}

fn workbench_run_rows(
    db: &Mutex<Connection>,
    days: u32,
    after: i64,
    filter: RunFilter<'_>,
) -> rusqlite::Result<Vec<UsageRow>> {
    let c = db.lock().unwrap();
    let Some(path) = c.path().filter(|path| !path.is_empty()).map(str::to_owned) else {
        return query_run_rows(&c, days, after, filter);
    };
    drop(c);
    let c = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    c.busy_timeout(Duration::from_secs(5))?;
    query_run_rows(&c, days, after, filter)
}

#[derive(Default)]
struct BotUsage {
    bot_id: String,
    bot_name: String,
    runs: u64,
    input: u64,
    cache_read: u64,
    cache_write: u64,
    output: u64,
    cost: Option<f64>,
    unpriced_tokens: u64,
}

impl BotUsage {
    fn tokens(&self) -> u64 {
        self.input
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write)
            .saturating_add(self.output)
    }
}

fn per_bot_from_conn(
    c: &Connection,
    prices: &HashMap<String, Price>,
    days: u32,
    after: i64,
) -> rusqlite::Result<Vec<Value>> {
    if !crate::schema::table_exists(c, "events")?
        || !crate::schema::table_exists(c, "tasks")?
        || !crate::schema::table_exists(c, "bots")?
    {
        return Ok(Vec::new());
    }
    let start = since(c, days)?.max(after).max(0);
    let from: String = c
        .query_row(
            "SELECT strftime('%Y-%m-%dT%H:%M:%fZ',?1/1000.0,'unixepoch')",
            [start],
            |r| r.get::<_, Option<String>>(0),
        )?
        .unwrap_or_else(|| "9999-12-31T23:59:59.999Z".into());
    let mut query = c.prepare(
        "SELECT t.bot_id, COALESCE(b.name, t.bot_id), COALESCE(b.provider, ''),
                json_extract(r.data,'$.type'),
                json_extract(r.data,'$.usage'), (
                    SELECT start.data FROM events start
                    WHERE start.task_id=r.task_id AND start.id<r.id
                      AND start.kind IN ('running','fallback')
                    ORDER BY start.id DESC LIMIT 1
                )
         FROM events r
         JOIN tasks t ON t.id = r.task_id
         LEFT JOIN bots b ON b.id = t.bot_id
         WHERE r.kind='output' AND r.created_at>=?1
           AND json_extract(r.data,'$.type') IN ('result','turn.completed')
           AND json_type(r.data,'$.usage')='object'",
    )?;
    let mut by_bot: BTreeMap<String, BotUsage> = BTreeMap::new();
    let rows = query.query_map([from], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, Option<String>>(5)?,
        ))
    })?;
    for row in rows {
        let (bot_id, bot_name, bot_provider, kind, usage_raw, launch_raw) = row?;
        let usage: Value = serde_json::from_str(&usage_raw).unwrap_or_default();
        let launch: Value = launch_raw
            .and_then(|data| serde_json::from_str(&data).ok())
            .unwrap_or_default();
        let provider = launch["provider"]
            .as_str()
            .filter(|p| !p.is_empty())
            .unwrap_or(bot_provider.as_str());
        let model = launch["model"].as_str().unwrap_or("");
        let speed = launch["speed"].as_str().unwrap_or("");
        let vendor = launch["vendor"].as_str().filter(|v| !v.is_empty());
        let Some((input, cached, write, output)) = parse_run_tokens(&kind, provider, &usage) else {
            continue;
        };
        let run_tally = Tally {
            requests: 1,
            input,
            cached,
            write,
            output,
            cost: None,
        };
        let run_cost = if provider != "antigravity" && !model.is_empty() {
            cost_for_vendor(prices, &run_tally, model, speed, vendor).map(|c| c.total())
        } else {
            None
        };
        let entry = by_bot.entry(bot_id.clone()).or_insert_with(|| BotUsage {
            bot_id,
            bot_name: bot_name.clone(),
            ..Default::default()
        });
        entry.runs = entry.runs.saturating_add(1);
        entry.input = entry.input.saturating_add(input as u64);
        entry.cache_read = entry.cache_read.saturating_add(cached as u64);
        entry.cache_write = entry.cache_write.saturating_add(write as u64);
        entry.output = entry.output.saturating_add(output as u64);
        if let Some(usd) = run_cost {
            *entry.cost.get_or_insert(0.0) += usd;
        } else {
            entry.unpriced_tokens = entry
                .unpriced_tokens
                .saturating_add(run_tally.tokens().max(0) as u64);
        }
    }
    let mut list: Vec<BotUsage> = by_bot.into_values().collect();
    list.sort_by(|a, b| {
        b.cost
            .unwrap_or(0.0)
            .total_cmp(&a.cost.unwrap_or(0.0))
            .then_with(|| b.tokens().cmp(&a.tokens()))
            .then_with(|| a.bot_id.cmp(&b.bot_id))
    });
    Ok(list
        .into_iter()
        .map(|entry| {
            json!({
                "bot_id": entry.bot_id,
                "bot_name": entry.bot_name,
                "runs": entry.runs,
                "tokens": entry.tokens(),
                "input": entry.input,
                "cache_read": entry.cache_read,
                "cache_write": entry.cache_write,
                "output": entry.output,
                "cost": entry.cost,
                "unpriced_tokens": entry.unpriced_tokens,
            })
        })
        .collect())
}

fn per_bot_usage(
    db: &Mutex<Connection>,
    prices: &HashMap<String, Price>,
    days: u32,
    after: i64,
) -> rusqlite::Result<Vec<Value>> {
    let c = db.lock().unwrap();
    let Some(path) = c.path().filter(|path| !path.is_empty()).map(str::to_owned) else {
        return per_bot_from_conn(&c, prices, days, after);
    };
    drop(c);
    let c = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    c.busy_timeout(Duration::from_secs(5))?;
    per_bot_from_conn(&c, prices, days, after)
}

#[derive(Deserialize)]
pub struct Range {
    days: Option<u32>,
    /// Only calls from this time on (milliseconds): the primary asking has the earlier ones.
    after: Option<i64>,
}

/// Whose calls before when (milliseconds) are already counted here, as `{"<computer>": since}`:
/// each primary this one took the place of, with the usage it brought along. Other desktops'
/// earlier calls never came here, so they still count.
pub const PRIMARY_SINCE: &str = "primary-since";
/// In a primary's copy for its successor: its own [`PRIMARY_SINCE`] and itself as of now.
pub const MOVED_FROM: &str = "moved-from";

/// [`PRIMARY_SINCE`] in `data`: none when it never took another's place.
pub fn cut_off(data: &std::path::Path) -> HashMap<String, i64> {
    let said = std::fs::read(data.join(PRIMARY_SINCE)).ok();
    let said: Option<HashMap<String, i64>> = said.and_then(|b| serde_json::from_slice(&b).ok());
    said.unwrap_or_default()
}

/// What a primary hands on with its usage: what it had taken over, and its own until `now`.
pub fn handed_on(data: &std::path::Path, me: Option<String>, now: i64) -> HashMap<String, i64> {
    let mut cut = cut_off(data);
    cut.extend(me.map(|me| (me, now)));
    cut
}
/// This computer's usage, with every other desktop's of the owner's added in (work computers): a
/// Bot that ran there left its transcripts there. `computers` is each one's own totals.
pub async fn route(
    State(a): State<App>,
    Query(range): Query<Range>,
    node: Option<axum::Extension<crate::hooks::WorkSide>>,
) -> ApiResult {
    a.usage.refresh();
    let usage = a.usage.clone();
    let days = range.days.unwrap_or(30).min(36_500);
    let after = range.after.unwrap_or(0);
    let member = a.hooks.policy().company_models(&a) && !a.hooks.policy().shared(&a);
    let include_budget = !member && node.is_none();
    let db = a.db.clone();
    let (mut report, budget_parts) = tokio::task::spawn_blocking(move || {
        let (mut report, prices) = usage.report_with_prices(days, after)?;
        let fallback = member && report["totals"]["requests"] == 0;
        // Antigravity, built-in Gemini, and built-in `api-bridge` runs have no external CLI
        // transcript directory. Merge their recorded workbench runs even for a mixed report; other
        // engines still get their normal transcript counts (no double counting). In member fallback
        // mode (`requests == 0`), include all workbench runs once without double-counting.
        const RUN_ONLY_PROVIDERS: &[&str] = &["antigravity", "gemini"];
        let run_filter = if fallback {
            RunFilter::All
        } else {
            RunFilter::Providers {
                providers: RUN_ONLY_PROVIDERS,
                include_api_bridge: true,
            }
        };
        match workbench_runs(&db, days, after, run_filter, &prices) {
            Ok(runs) if runs["totals"]["runs"].as_u64().unwrap_or(0) > 0 => {
                merge(&mut report, &runs)
            }
            Ok(_) => {}
            Err(error) if fallback => return Err(error),
            // The additional stream is optional: don't hide a valid transcript report if the
            // live workbench can't be read on this poll.
            Err(error) => eprintln!("could not read workbench run usage: {error}"),
        }
        let per_bot = match per_bot_usage(&db, &prices, days, after) {
            Ok(rows) => rows,
            Err(error) => {
                eprintln!("could not read per-bot usage: {error}");
                Vec::new()
            }
        };
        report["per_bot"] = json!(per_bot);
        let budget_parts = if include_budget {
            match usage.local_budget_parts(&db) {
                Ok(parts) => Some(parts),
                Err(error) => {
                    eprintln!("could not read spend budget: {error}");
                    None
                }
            }
        } else {
            None
        };
        Ok::<_, rusqlite::Error>((report, budget_parts))
    })
    .await
    .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "没能读取用量".into()))??;
    name_vendors(&a.db.lock().unwrap(), &mut report);
    // A desktop can also be the personal primary. A node answers with its own usage only.
    if member || node.is_some() {
        return Ok(Json(report));
    }
    let desktops = a.computers.desktops();
    if desktops.is_empty() {
        if let Some((config, _, _, daily, monthly)) = budget_parts {
            report["budget"] = budget_status_json(config, daily, monthly);
        }
        return Ok(Json(report));
    }
    let cut = cut_off(&a.data_dir());
    let after = |id: &str| cut.get(id).copied();
    let theirs = futures_util::future::join_all(
        desktops
            .iter()
            .map(|(id, _, online)| elsewhere(&a, id, *online, days, after(id))),
    )
    .await;
    let mut computers = vec![json!({"id":null,"totals":report["totals"].clone()})];
    let mut merged_reports = Vec::new();
    for ((id, name, _), (there, at)) in desktops.iter().cloned().zip(theirs) {
        let Some(there) = there else { continue };
        merge(&mut report, &there);
        computers.push(json!({"id":id,"name":name,"at":at,"totals":there["totals"]}));
        merged_reports.push(there);
    }
    report["computers"] = json!(computers);
    if let Some((config, today, this_month, local_daily, local_monthly)) = budget_parts {
        let (extra_daily, extra_monthly) = if days == 0 || days >= 31 {
            sum_elsewhere_daily_spend(&merged_reports, &today, &this_month)
        } else {
            let month_reports = elsewhere_reports(&a, &desktops, 31).await;
            sum_elsewhere_daily_spend(&month_reports, &today, &this_month)
        };
        report["budget"] = budget_status_json(
            config,
            local_daily + extra_daily,
            local_monthly + extra_monthly,
        );
    }
    // Vendors only another desktop ran on, which this one's settings name.
    name_vendors(&a.db.lock().unwrap(), &mut report);
    Ok(Json(report))
}

fn ensure_budget_allowed(a: &App, headers: &HeaderMap) -> Result<(), ApiError> {
    if (a.hooks.policy().company_models(a) && !a.hooks.policy().shared(a))
        || a.hooks.policy().guest(a, headers)
    {
        return Err(ApiError(StatusCode::FORBIDDEN, "权限不足".into()));
    }
    Ok(())
}

async fn elsewhere_reports(a: &App, desktops: &[(String, String, bool)], days: u32) -> Vec<Value> {
    if desktops.is_empty() {
        return Vec::new();
    }
    let cut = cut_off(&a.data_dir());
    let theirs = futures_util::future::join_all(
        desktops
            .iter()
            .map(|(id, _, online)| elsewhere(a, id, *online, days, cut.get(id).copied())),
    )
    .await;
    theirs.into_iter().filter_map(|(there, _)| there).collect()
}

async fn budget_status_with_elsewhere(
    a: &App,
    parts: (BudgetConfig, String, String, f64, f64),
) -> Value {
    let (config, today, this_month, local_daily, local_monthly) = parts;
    let desktops = a.computers.desktops();
    let (extra_daily, extra_monthly) = if desktops.is_empty() {
        (0.0, 0.0)
    } else {
        let reports = elsewhere_reports(a, &desktops, 31).await;
        sum_elsewhere_daily_spend(&reports, &today, &this_month)
    };
    budget_status_json(
        config,
        local_daily + extra_daily,
        local_monthly + extra_monthly,
    )
}

pub async fn get_budget(State(a): State<App>, headers: HeaderMap) -> ApiResult {
    ensure_budget_allowed(&a, &headers)?;
    a.usage.refresh();
    let usage = a.usage.clone();
    let db = a.db.clone();
    let parts = tokio::task::spawn_blocking(move || usage.local_budget_parts(&db))
        .await
        .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "没能读取用量".into()))??;
    Ok(Json(budget_status_with_elsewhere(&a, parts).await))
}

pub async fn put_budget(
    State(a): State<App>,
    headers: HeaderMap,
    Json(input): Json<BudgetInput>,
) -> ApiResult {
    ensure_budget_allowed(&a, &headers)?;
    let config = validate_budget(input)?;
    let usage = a.usage.clone();
    let db = a.db.clone();
    let parts = tokio::task::spawn_blocking(move || {
        usage.save_budget_config(config)?;
        usage.local_budget_parts(&db)
    })
    .await
    .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "没能读取用量".into()))??;
    Ok(Json(budget_status_with_elsewhere(&a, parts).await))
}

fn csv_escape(value: &str) -> String {
    let safe = if value.starts_with(['=', '+', '-', '@', '\t', '\r', '\n'])
        || value.trim_start().starts_with(['=', '+', '-', '@'])
    {
        format!("'{value}")
    } else {
        value.to_owned()
    };
    if safe.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", safe.replace('"', "\"\""))
    } else {
        safe
    }
}

type CsvRows = BTreeMap<(String, String, String), Tally>;

fn merge_elsewhere_into_csv(grouped: &mut CsvRows, there: &Value) {
    for row in there["daily"].as_array().into_iter().flatten() {
        let Some(day) = row["day"].as_str() else {
            continue;
        };
        let Some(provider) = row["provider"].as_str() else {
            continue;
        };
        let requests = row["requests"]
            .as_i64()
            .filter(|&n| n > 0)
            .or_else(|| row["runs"].as_i64())
            .unwrap_or(0)
            .max(0);
        let tally = Tally {
            requests,
            input: row["input"].as_i64().unwrap_or(0).max(0),
            cached: row["cached"].as_i64().unwrap_or(0).max(0),
            write: row["cache_write"].as_i64().unwrap_or(0).max(0),
            output: row["output"].as_i64().unwrap_or(0).max(0),
            cost: row["cost"]
                .as_f64()
                .filter(|c| c.is_finite() && *c >= 0.0)
                .map(|total| Costs {
                    input: total,
                    read: 0.0,
                    write: 0.0,
                    output: 0.0,
                    saved: 0.0,
                }),
        };
        if tally.requests == 0 && tally.tokens() == 0 {
            continue;
        }
        grouped
            .entry((day.to_owned(), provider.to_owned(), "—".to_owned()))
            .or_default()
            .add(&tally);
    }
}

fn format_usage_csv(rows: &CsvRows) -> String {
    let mut out = String::from(
        "date,provider,model,requests,input_tokens,cache_read_tokens,cache_write_tokens,output_tokens,total_tokens,cost_usd\n",
    );
    for ((day, provider, model), tally) in rows {
        let cost_str = tally
            .cost
            .map(|c| format!("{:.6}", c.total()))
            .unwrap_or_default();
        out.push_str(&format!(
            "{},{},{},{},{},{},{},{},{},{}\n",
            csv_escape(day),
            csv_escape(provider),
            csv_escape(model),
            tally.requests,
            tally.input,
            tally.cached,
            tally.write,
            tally.output,
            tally.tokens(),
            cost_str,
        ));
    }
    out
}

pub async fn export_csv(State(a): State<App>, Query(range): Query<Range>) -> ApiResult {
    a.usage.refresh();
    let usage = a.usage.clone();
    let days = range.days.unwrap_or(30).min(36_500);
    let after = range.after.unwrap_or(0);
    let member = a.hooks.policy().company_models(&a) && !a.hooks.policy().shared(&a);
    let db = a.db.clone();
    let mut grouped = tokio::task::spawn_blocking(move || {
        let (mut grouped, total_requests, prices) = usage.csv_rows(days, after)?;
        let fallback = member && total_requests == 0;
        const RUN_ONLY_PROVIDERS: &[&str] = &["antigravity", "gemini"];
        let run_filter = if fallback {
            RunFilter::All
        } else {
            RunFilter::Providers {
                providers: RUN_ONLY_PROVIDERS,
                include_api_bridge: true,
            }
        };
        match workbench_run_rows(&db, days, after, run_filter) {
            Ok(runs) => {
                for (day, provider, model, speed, mut tally, paid) in runs {
                    if provider != "antigravity" {
                        tally.cost =
                            cost_for_vendor(&prices, &tally, &model, &speed, paid.as_deref());
                    }
                    grouped
                        .entry((day, provider, model))
                        .or_default()
                        .add(&tally);
                }
            }
            Err(error) if fallback => return Err(error),
            Err(error) => eprintln!("could not read workbench run usage for export: {error}"),
        }
        Ok::<_, rusqlite::Error>(grouped)
    })
    .await
    .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "没能读取用量".into()))??;
    if !member {
        let desktops = a.computers.desktops();
        if !desktops.is_empty() {
            for there in elsewhere_reports(&a, &desktops, days).await {
                merge_elsewhere_into_csv(&mut grouped, &there);
            }
        }
    }
    let csv = format_usage_csv(&grouped);
    let label = if days == 0 || days >= 36_500 {
        "all".to_owned()
    } else {
        format!("{days}d")
    };
    Ok(Json(json!({
        "filename": format!("genmubot-usage-{label}.csv"),
        "csv": csv,
    })))
}

/// How long another desktop's report is used before it is asked again.
const THEIRS_FOR: i64 = 60;
const MAX_THEIRS: usize = 64;

/// Each desktop's last report per range, and when it came: one that is away still counts.
#[allow(clippy::type_complexity)]
static THEIRS: std::sync::LazyLock<Mutex<HashMap<(String, u32), (Value, i64)>>> =
    std::sync::LazyLock::new(Default::default);

/// `computer`'s report for `days`, and when it was read: a fresh one when it is due and online,
/// else the last one there was.
async fn elsewhere(
    a: &App,
    computer: &str,
    online: bool,
    days: u32,
    after: Option<i64>,
) -> (Option<Value>, i64) {
    let key = (computer.to_owned(), days);
    let kept = THEIRS.lock().unwrap().get(&key).cloned();
    let now = approvals::now();
    if let Some((report, at)) = &kept {
        if !online || now - at < THEIRS_FOR {
            return (Some(report.clone()), *at);
        }
    }
    // One that did not answer (an older version there, say) is not waited for again each read.
    static SILENT: Mutex<Option<HashMap<String, i64>>> = Mutex::new(None);
    let silent = |since: Option<i64>| {
        let mut silent = SILENT.lock().unwrap();
        let silent = silent.get_or_insert_with(HashMap::new);
        match since {
            Some(at) => {
                let prev = silent.insert(computer.to_owned(), at);
                while silent.len() > MAX_THEIRS {
                    let oldest = silent
                        .iter()
                        .min_by_key(|(_, ts)| **ts)
                        .map(|(k, _)| k.clone());
                    let Some(oldest) = oldest else { break };
                    silent.remove(&oldest);
                }
                prev
            }
            None => silent.get(computer).copied(),
        }
    };
    let last = || {
        kept.clone()
            .map_or((None, 0), |(report, at)| (Some(report), at))
    };
    if !online || silent(None).is_some_and(|at| now - at < THEIRS_FOR) {
        return last();
    }
    let path = match after {
        Some(after) => format!("/api/usage?days={days}&after={after}"),
        None => format!("/api/usage?days={days}"),
    };
    let request = json!({"method":"GET","path":path});
    let asked = a
        .hooks
        .execution()
        .ask_within(a, computer, request, Duration::from_secs(10));
    match asked.await {
        Ok((200, report)) if report["totals"].is_object() => {
            let mut theirs = THEIRS.lock().unwrap();
            theirs.insert(key, (report.clone(), now));
            while theirs.len() > MAX_THEIRS {
                let oldest = theirs
                    .iter()
                    .min_by_key(|(_, (_, at))| *at)
                    .map(|(k, _)| k.clone());
                let Some(oldest) = oldest else { break };
                theirs.remove(&oldest);
            }
            (Some(report), now)
        }
        _ => {
            silent(Some(now));
            last()
        }
    }
}

/// Adds the numbers of one tally's JSON to another's; a cost known on either side is kept.
fn add_json(to: &mut Value, from: &Value) {
    for field in [
        "requests",
        "input",
        "cached",
        "cache_write",
        "output",
        "tokens",
    ] {
        to[field] = json!(to[field].as_u64().unwrap_or(0) + from[field].as_u64().unwrap_or(0));
    }
    for field in ["runs", "unpriced", "unpriced_tokens"] {
        if let Some(more) = from[field].as_u64() {
            to[field] = json!(to[field].as_u64().unwrap_or(0).saturating_add(more));
        }
    }
    for field in ["cost", "saved"] {
        if let Some(more) = from[field].as_f64() {
            to[field] = json!(to[field].as_f64().unwrap_or(0.0) + more);
        }
    }
    if let Some(parts) = from["costs"].as_object() {
        if !to["costs"].is_object() {
            to["costs"] = json!({});
        }
        for (part, more) in parts {
            let had = to["costs"][part].as_f64().unwrap_or(0.0);
            to["costs"][part] = json!(had + more.as_f64().unwrap_or(0.0));
        }
    }
}

/// Another computer's report added into `report`: its totals, days and models.
fn merge(report: &mut Value, there: &Value) {
    let (mut totals, mut api) = (report["totals"].take(), report["api"].take());
    add_json(&mut totals, &there["totals"]);
    add_json(&mut api, &there["api"]);
    report["totals"] = totals;
    report["api"] = api;
    if report["totals"]["requests"] == 0 && report["totals"]["runs"].as_u64().unwrap_or(0) > 0 {
        let already_priced_runs = report["source"] == "runs" && report["priced"] == true;
        report["source"] = json!("runs");
        report["priced"] = json!(
            already_priced_runs
                || (there["priced"] == true && report["totals"]["cost"].is_number())
        );
    } else if report["totals"]["requests"].as_u64().unwrap_or(0) > 0 && report["source"] == "runs" {
        report.as_object_mut().unwrap().remove("source");
        report["priced"] = there["priced"].clone();
    }
    for (list, same) in [
        ("daily", &["day", "provider"][..]),
        ("models", &["provider", "model", "api", "vendor"][..]),
        ("vendors", &["vendor"][..]),
    ] {
        let mut rows = report[list].as_array().cloned().unwrap_or_default();
        for row in there[list].as_array().into_iter().flatten() {
            match rows
                .iter_mut()
                .find(|kept| same.iter().all(|field| kept[*field] == row[*field]))
            {
                Some(kept) => add_json(kept, row),
                None => rows.push(row.clone()),
            }
        }
        report[list] = json!(rows);
    }
    let order = |a: &Value, b: &Value, by: &str| a[by].as_str().cmp(&b[by].as_str());
    if let Some(days) = report["daily"].as_array_mut() {
        days.sort_by(|a, b| order(a, b, "day").then(order(a, b, "provider")));
    }
    for list in ["models", "vendors"] {
        let Some(rows) = report[list].as_array_mut() else {
            continue;
        };
        let cost = |row: &Value| row["cost"].as_f64().unwrap_or(0.0);
        rows.sort_by(|a, b| {
            cost(b)
                .total_cmp(&cost(a))
                .then(b["tokens"].as_u64().cmp(&a["tokens"].as_u64()))
        });
    }
    if let Some(other_bots) = there["per_bot"].as_array() {
        let mut rows = report["per_bot"].as_array().cloned().unwrap_or_default();
        for row in other_bots {
            match rows.iter_mut().find(|kept| kept["bot_id"] == row["bot_id"]) {
                Some(kept) => {
                    for field in [
                        "runs",
                        "tokens",
                        "input",
                        "cache_read",
                        "cache_write",
                        "output",
                        "unpriced_tokens",
                    ] {
                        kept[field] = json!(kept[field]
                            .as_u64()
                            .unwrap_or(0)
                            .saturating_add(row[field].as_u64().unwrap_or(0)));
                    }
                    if let Some(more) = row["cost"].as_f64() {
                        kept["cost"] = json!(kept["cost"].as_f64().unwrap_or(0.0) + more);
                    }
                }
                None => rows.push(row.clone()),
            }
        }
        rows.sort_by(|a, b| {
            b["cost"]
                .as_f64()
                .unwrap_or(0.0)
                .total_cmp(&a["cost"].as_f64().unwrap_or(0.0))
                .then_with(|| b["tokens"].as_u64().cmp(&a["tokens"].as_u64()))
                .then_with(|| a["bot_id"].as_str().cmp(&b["bot_id"].as_str()))
        });
        report["per_bot"] = json!(rows);
    }
}

/// What each vendor in the report is called here: its name in the settings, or the preset's for
/// a company's key. One this workbench no longer has keeps the name another computer gave it, or
/// none, which the page shows as a deleted vendor.
fn name_vendors(c: &Connection, report: &mut Value) {
    for row in report["vendors"].as_array_mut().into_iter().flatten() {
        let Some(id) = row["vendor"].as_str().filter(|id| !id.is_empty()) else {
            continue;
        };
        if let Some(name) = providers::vendor_name(c, id) {
            row["name"] = json!(name);
        }
    }
}

#[cfg(test)]
mod context_window_tests {
    use super::*;

    #[test]
    fn context_window_resolves_litellm_catalog_and_builtin_fallbacks() {
        let doc = json!({
            "custom-test-model-alpha": {
                "input_cost_per_token": 0.000001,
                "output_cost_per_token": 0.000002,
                "max_input_tokens": 350000
            },
            "custom-test-model-beta": {
                "max_tokens": 64000
            }
        });
        let parsed = parse_prices(&doc);
        assert_eq!(
            parsed["custom-test-model-alpha"].max_input_tokens,
            Some(350_000)
        );
        let windows = parse_context_windows(&doc);
        cache_context_windows(&windows);

        assert_eq!(
            context_window_for_model("custom-test-model-alpha"),
            Some(350_000)
        );
        assert_eq!(
            context_window_for_model("provider/custom-test-model-beta"),
            Some(64_000)
        );
        assert_eq!(
            context_window_for_model("claude-sonnet-4-6[1m]"),
            Some(1_000_000)
        );
        // Offline built-in fallbacks
        assert_eq!(context_window_for_model("claude-sonnet-4-6"), Some(200_000));
        assert_eq!(context_window_for_model("gpt-5-codex"), Some(200_000));
        assert_eq!(context_window_for_model("o3-mini"), Some(200_000));
        assert_eq!(context_window_for_model("o4-mini"), Some(200_000));
        assert_eq!(context_window_for_model("gpt-4.1-mini"), Some(1_000_000));
        assert_eq!(context_window_for_model("gpt-4o"), Some(128_000));
        assert_eq!(context_window_for_model("gemini-2.5-pro"), Some(1_000_000));
        assert_eq!(context_window_for_model("gemini-3-flash"), Some(1_000_000));
        assert_eq!(context_window_for_model("deepseek-reasoner"), Some(128_000));
        assert_eq!(context_window_for_model("qwen3-coder"), Some(128_000));
        assert_eq!(context_window_for_model("glm-4.5"), Some(128_000));
        assert_eq!(context_window_for_model("minimax-m1"), Some(128_000));
        assert_eq!(context_window_for_model("kimi-k2"), Some(128_000));
        assert_eq!(context_window_for_model("unknown-alien-model-xyz"), None);
        assert_eq!(context_window_for_model(""), None);
    }

    #[test]
    fn local_vendor_runs_always_price_at_zero_usd() {
        let doc = json!({
            "deepseek-r1": {
                "input_cost_per_token": 0.000001,
                "output_cost_per_token": 0.000004
            },
            "llama-3.1-70b": {
                "input_cost_per_token": 0.0000008,
                "output_cost_per_token": 0.0000016
            }
        });
        let prices = parse_prices(&doc);
        let tally = Tally {
            requests: 1,
            input: 100_000,
            cached: 0,
            write: 0,
            output: 25_000,
            cost: None,
        };
        // Cloud vendor matches real price.
        let cloud = cost_for_vendor(&prices, &tally, "deepseek-r1", "", Some("deepseek")).unwrap();
        assert!(cloud.total() > 0.19);
        // Local Ollama & LM Studio ALWAYS price at $0.0 even when model ID matches a cloud model.
        for local in [providers::OLLAMA, providers::LMSTUDIO] {
            for model in ["deepseek-r1", "llama-3.1-70b", "custom-local-gguf"] {
                let c = cost_for_vendor(&prices, &tally, model, "", Some(local)).unwrap();
                assert_eq!(c.total(), 0.0, "local={local} model={model}");
            }
        }
        // Aggregation reports 0.0 cost and 0 unpriced tokens for local runs.
        let rows: Vec<rusqlite::Result<UsageRow>> = vec![
            Ok((
                "2026-12-08".into(),
                "codex".into(),
                "deepseek-r1".into(),
                String::new(),
                tally,
                Some(providers::OLLAMA.into()),
            )),
            Ok((
                "2026-12-08".into(),
                "codex".into(),
                "llama-3.1-70b".into(),
                String::new(),
                tally,
                Some(providers::LMSTUDIO.into()),
            )),
        ];
        let report = aggregate(30, &prices, rows, true).unwrap();
        assert_eq!(report["totals"]["cost"].as_f64(), Some(0.0));
        assert_eq!(report["totals"]["unpriced_tokens"].as_u64(), Some(0));
        assert_eq!(report["api"]["cost"].as_f64(), Some(0.0));
        for v in report["vendors"].as_array().unwrap() {
            assert_eq!(v["cost"].as_f64(), Some(0.0));
            assert_eq!(v["unpriced"].as_u64(), Some(0));
        }
    }
}
