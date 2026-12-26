//! The shared dictionaries. The Chinese source text is the fallback and stays the lookup key.
use std::{
    borrow::Cow,
    cell::RefCell,
    collections::HashMap,
    io::Read,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, RwLock,
    },
};

use flate2::{read::DeflateDecoder, write::DeflateEncoder, Compression};
use serde_json::Value;

struct CompiledTemplate {
    parts: Vec<String>,
    tail: String,
    translated: String,
}

impl CompiledTemplate {
    fn compile(key: &str, translated: String) -> Option<Self> {
        if !key.contains("{0}") {
            return None;
        }
        let mut parts = Vec::new();
        let mut rest = key;
        while let Some(at) = rest.find('{') {
            let end = rest[at..].find('}')? + at;
            parts.push(rest[..at].to_owned());
            rest = &rest[end + 1..];
        }
        if parts.is_empty() {
            return None;
        }
        Some(Self {
            parts,
            tail: rest.to_owned(),
            translated,
        })
    }

    fn match_values<'a>(&self, text: &'a str) -> Option<Vec<&'a str>> {
        let mut text = text.strip_prefix(self.parts[0].as_str())?;
        let mut values = Vec::with_capacity(self.parts.len());
        for literal in &self.parts[1..] {
            // Lazy: the first place the next literal shows up (it must take at least one char).
            let first_char_len = text.chars().next()?.len_utf8();
            if first_char_len >= text.len() {
                return None;
            }
            let rel = text[first_char_len..].find(literal.as_str())?;
            let at = first_char_len + rel;
            values.push(&text[..at]);
            text = &text[at + literal.len()..];
        }
        let last = text.strip_suffix(self.tail.as_str())?;
        if last.is_empty() {
            return None;
        }
        values.push(last);
        Some(values)
    }
}

struct Words {
    language: &'static str,
    ui: HashMap<String, String>,
    hot_ui: HashMap<String, String>,
    /// Pre-merged `ui` + `hot_ui` when a hot text pack is active so `t()` does a single lookup.
    /// `None` when `hot_ui` is empty (no extra memory in the common case).
    merged_ui: Option<HashMap<String, String>>,
    server: HashMap<String, String>,
    templates_by_first: HashMap<char, Vec<CompiledTemplate>>,
    wildcard_templates: Vec<CompiledTemplate>,
}

struct PackedOverlay {
    /// Deflate-compressed compact JSON of the hot text pack so all 15 languages stay ~1 MB
    /// instead of pinning a 15–20 MB `serde_json::Value` AST in RAM.
    compressed: Vec<u8>,
    /// English UI entries kept only until `init`/`set_language` builds `Words`, so `hot()` before
    /// `init` still works without decompressing.
    en_ui_pre_init: HashMap<String, String>,
}

impl PackedOverlay {
    fn from_value(pack: &Value, retain_pre_init: bool) -> Self {
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::fast());
        let _ = serde_json::to_writer(&mut encoder, pack);
        let compressed = encoder.finish().unwrap_or_default();
        let en_ui_pre_init = if retain_pre_init {
            lines(&pack["en"], "ui").collect()
        } else {
            HashMap::new()
        };
        Self {
            compressed,
            en_ui_pre_init,
        }
    }

    fn decode(&self) -> Option<Value> {
        let mut decoder = DeflateDecoder::new(self.compressed.as_slice());
        let mut json = String::new();
        decoder.read_to_string(&mut json).ok()?;
        serde_json::from_str(&json).ok()
    }
}

#[derive(Clone, Copy)]
enum OverlaySource {
    Static(&'static str),
    Lazy(fn() -> Cow<'static, str>),
}

impl OverlaySource {
    fn open(self) -> Cow<'static, str> {
        match self {
            Self::Static(text) => Cow::Borrowed(text),
            Self::Lazy(load) => load(),
        }
    }
}

struct Localization {
    words: Option<Arc<Words>>,
    // Keep the hot text pack compressed so switching languages keeps it applied without pinning
    // a 15-language JSON tree permanently on the heap.
    pack: Option<PackedOverlay>,
    // Layered locale overlays registered by plugin/enterprise crates, keyed by canonical
    // language code in registration order. Stays `None` when unused (OSS fast path).
    overlays: Option<HashMap<&'static str, Vec<OverlaySource>>>,
}

// The mobile watcher can install a pack before init. The same lock protects both the pack
// and the words that use it, including the first publication and any language switch.
static LOCALIZATION: RwLock<Localization> = RwLock::new(Localization::new());

// Monotonic epoch bumped under LOCALIZATION's write lock whenever `words` changes.
// Hot readers check this atomic against a thread-local snapshot to avoid touching the global RwLock.
static LOCALIZATION_EPOCH: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static WORDS_CACHE: RefCell<(u64, Option<Arc<Words>>)> = const { RefCell::new((0, None)) };
}

#[inline]
fn bump_epoch() {
    LOCALIZATION_EPOCH.fetch_add(1, Ordering::Release);
}

#[inline]
fn with_words<R>(f: impl FnOnce(Option<&Words>) -> R) -> R {
    let epoch = LOCALIZATION_EPOCH.load(Ordering::Acquire);
    WORDS_CACHE.with(|slot| {
        {
            let cached = slot.borrow();
            if cached.0 == epoch {
                return f(cached.1.as_deref());
            }
        }
        let (fresh_epoch, words) = {
            let guard = LOCALIZATION.read().unwrap();
            (
                LOCALIZATION_EPOCH.load(Ordering::Acquire),
                guard.words.clone(),
            )
        };
        let mut cached = slot.borrow_mut();
        *cached = (fresh_epoch, words);
        f(cached.1.as_deref())
    })
}

/// The languages the apps speak, each by its code and its own name, in the order the picker
/// lists them. A line a language has no translation for yet reads English; Traditional Chinese
/// reads the Simplified key instead.
pub const LANGUAGES: [(&str, &str); 15] = [
    ("id", "Bahasa Indonesia"),
    ("de", "Deutsch"),
    ("en", "English"),
    ("es", "Español"),
    ("fr", "Français"),
    ("it", "Italiano"),
    ("nl", "Nederlands"),
    ("pl", "Polski"),
    ("pt", "Português"),
    ("tr", "Türkçe"),
    ("ru", "Русский"),
    ("ja", "日本語"),
    ("zh", "简体中文"),
    ("zh-Hant", "繁體中文"),
    ("ko", "한국어"),
];

fn canonical_language(tag: &str) -> Option<&'static str> {
    let tag = tag
        .split(['.', '@'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut parts = tag.split(['-', '_']);
    match parts.next() {
        Some("zh") => Some(match parts.next() {
            None | Some("hans" | "cn" | "sg" | "my") => "zh",
            _ => "zh-Hant",
        }),
        // Java and older Android still say "in" for Indonesian.
        Some("in") => Some("id"),
        first => LANGUAGES
            .iter()
            .find(|(code, _)| Some(*code) == first)
            .map(|(code, _)| *code),
    }
}

/// One of [`LANGUAGES`] from a locale tag such as "ja-JP", "zh_TW.UTF-8" or "pt-BR"; English
/// for any other language.
pub fn language(tag: &str) -> &'static str {
    canonical_language(tag).unwrap_or("en")
}

fn lines<'a>(all: &'a Value, part: &str) -> impl Iterator<Item = (String, String)> + 'a {
    all[part]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
}

/// Deserializes a locale JSON directly into `(ui, server)` string maps without building an
/// intermediate `serde_json::Value` AST. Falls back to `Value` only if a section contains
/// non-string entries (such as test fixtures with malformed values).
fn parse_locale_maps(json: &str) -> (HashMap<String, String>, HashMap<String, String>) {
    if let Ok(mut sections) = serde_json::from_str::<HashMap<String, HashMap<String, String>>>(json)
    {
        let ui = sections.remove("ui").unwrap_or_default();
        let server = sections.remove("server").unwrap_or_default();
        return (ui, server);
    }
    let all: Value = serde_json::from_str(json).expect("locale json");
    (lines(&all, "ui").collect(), lines(&all, "server").collect())
}

fn builtin_overlay_json(language: &str) -> &'static str {
    match language {
        "en" => include_str!("i18n/en.json"),
        "ja" => include_str!("i18n/ja.json"),
        "zh" => include_str!("i18n/zh.json"),
        "zh-Hant" => include_str!("i18n/zh-Hant.json"),
        "ko" => include_str!("i18n/ko.json"),
        "es" => include_str!("i18n/es.json"),
        "fr" => include_str!("i18n/fr.json"),
        "de" => include_str!("i18n/de.json"),
        "it" => include_str!("i18n/it.json"),
        "pt" => include_str!("i18n/pt.json"),
        "ru" => include_str!("i18n/ru.json"),
        "tr" => include_str!("i18n/tr.json"),
        "nl" => include_str!("i18n/nl.json"),
        "pl" => include_str!("i18n/pl.json"),
        "id" => include_str!("i18n/id.json"),
        _ => unreachable!("normalized language"),
    }
}

/// Opened where it is read: the words it becomes are what stays in memory.
fn bundled_json(language: &str) -> Cow<'static, str> {
    match language {
        "en" => crate::packed!("en.json").into(),
        "ja" => crate::packed!("ja.json").into(),
        "zh" => include_str!("../../shared/locales/zh.json").into(),
        "zh-Hant" => crate::packed!("zh-Hant.json").into(),
        "ko" => crate::packed!("ko.json").into(),
        "es" => crate::packed!("es.json").into(),
        "fr" => crate::packed!("fr.json").into(),
        "de" => crate::packed!("de.json").into(),
        "it" => crate::packed!("it.json").into(),
        "pt" => crate::packed!("pt.json").into(),
        "ru" => crate::packed!("ru.json").into(),
        "tr" => crate::packed!("tr.json").into(),
        "nl" => crate::packed!("nl.json").into(),
        "pl" => crate::packed!("pl.json").into(),
        "id" => crate::packed!("id.json").into(),
        _ => unreachable!("normalized language"),
    }
}

fn compile_templates(
    server: &HashMap<String, String>,
) -> (HashMap<char, Vec<CompiledTemplate>>, Vec<CompiledTemplate>) {
    let mut templates_by_first: HashMap<char, Vec<CompiledTemplate>> = HashMap::new();
    let mut wildcard_templates = Vec::new();
    for (key, line) in server {
        if let Some(tpl) = CompiledTemplate::compile(key, line.clone()) {
            if let Some(first_ch) = tpl.parts[0].chars().next() {
                templates_by_first.entry(first_ch).or_default().push(tpl);
            } else {
                wildcard_templates.push(tpl);
            }
        }
    }
    (templates_by_first, wildcard_templates)
}

impl Words {
    #[cfg(test)]
    fn load(tag: &str, pack: Option<&Value>) -> Self {
        Self::load_with_overlays(tag, &[], pack)
    }

    fn load_with_overlays(tag: &str, overlays: &[OverlaySource], pack: Option<&Value>) -> Self {
        let language = language(tag);
        let mut all_overlays = Vec::with_capacity(overlays.len() + 1);
        all_overlays.push(OverlaySource::Static(builtin_overlay_json(language)));
        all_overlays.extend_from_slice(overlays);
        Self::from_json_with_overlays(language, &bundled_json(language), &all_overlays, pack)
    }

    #[cfg(test)]
    fn from_json(language: &'static str, json: &str, pack: Option<&Value>) -> Self {
        Self::from_json_with_overlays(language, json, &[], pack)
    }

    fn from_json_with_overlays(
        language: &'static str,
        json: &str,
        overlays: &[OverlaySource],
        pack: Option<&Value>,
    ) -> Self {
        let (mut ui, mut server) = parse_locale_maps(json);
        for overlay_source in overlays {
            let overlay_json = overlay_source.open();
            let (overlay_ui, overlay_server) = parse_locale_maps(&overlay_json);
            ui.extend(overlay_ui);
            server.extend(overlay_server);
        }
        let uses_english_fallback = !matches!(language, "zh" | "zh-Hant" | "en");
        let mut hot_ui = HashMap::new();
        if let Some(pack) = pack {
            // A text update can introduce a key before the user's language has a translation.
            if uses_english_fallback {
                hot_ui.extend(lines(&pack["en"], "ui").filter(|(key, _)| !ui.contains_key(key)));
                for (key, line) in lines(&pack["en"], "server") {
                    server.entry(key).or_insert(line);
                }
            }
            server.extend(lines(&pack[language], "server"));
            hot_ui.extend(lines(&pack[language], "ui"));
        }
        if uses_english_fallback {
            let (en_overlay_ui, en_overlay_server) = parse_locale_maps(builtin_overlay_json("en"));
            for (key, line) in en_overlay_ui {
                ui.entry(key).or_insert(line);
            }
            for (key, line) in en_overlay_server {
                server.entry(key).or_insert(line);
            }
            let en_bundled = bundled_json("en");
            let (en_ui, en_server) = parse_locale_maps(&en_bundled);
            for (key, line) in en_ui {
                ui.entry(key).or_insert(line);
            }
            for (key, line) in en_server {
                server.entry(key).or_insert(line);
            }
        }
        let merged_ui = if hot_ui.is_empty() {
            None
        } else {
            let mut merged = HashMap::with_capacity(ui.len() + hot_ui.len());
            merged.extend(ui.iter().map(|(k, v)| (k.clone(), v.clone())));
            merged.extend(hot_ui.iter().map(|(k, v)| (k.clone(), v.clone())));
            Some(merged)
        };
        let (templates_by_first, wildcard_templates) = compile_templates(&server);
        Self {
            language,
            ui,
            hot_ui,
            merged_ui,
            server,
            templates_by_first,
            wildcard_templates,
        }
    }

    fn apply_overlay(&mut self, overlay_json: &str) {
        let (overlay_ui, overlay_server) = parse_locale_maps(overlay_json);
        if let Some(merged) = &mut self.merged_ui {
            for (key, line) in &overlay_ui {
                if !self.hot_ui.contains_key(key) {
                    merged.insert(key.clone(), line.clone());
                }
            }
        }
        self.ui.extend(overlay_ui);
        let mut server_changed = false;
        for (key, line) in overlay_server {
            self.server.insert(key, line);
            server_changed = true;
        }
        if server_changed {
            let (templates_by_first, wildcard_templates) = compile_templates(&self.server);
            self.templates_by_first = templates_by_first;
            self.wildcard_templates = wildcard_templates;
        }
    }

    fn is_empty(&self) -> bool {
        self.server.is_empty() && self.ui.is_empty() && self.hot_ui.is_empty()
    }

    #[inline]
    fn ui(&self, text: &str) -> Option<&str> {
        let map = self.merged_ui.as_ref().unwrap_or(&self.ui);
        map.get(text).map(String::as_str)
    }
}

impl Localization {
    const fn new() -> Self {
        Self {
            words: None,
            pack: None,
            overlays: None,
        }
    }

    fn overlays_for(&self, language: &'static str) -> &[OverlaySource] {
        self.overlays
            .as_ref()
            .and_then(|map| map.get(language))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    fn init(&mut self, tag: &str) {
        if self.words.is_none() {
            self.set_language(tag);
        }
    }

    fn set_language(&mut self, tag: &str) {
        let decoded = self.pack.as_mut().and_then(|packed| {
            if !packed.en_ui_pre_init.is_empty() {
                packed.en_ui_pre_init.clear();
                packed.en_ui_pre_init.shrink_to_fit();
            }
            packed.decode()
        });
        let language = language(tag);
        let words =
            Words::load_with_overlays(language, self.overlays_for(language), decoded.as_ref());
        self.words = Some(Arc::new(words));
    }

    #[cfg(test)]
    fn register_overlay(&mut self, locale: &str, json: &'static str) {
        self.register_overlay_source(locale, OverlaySource::Static(json));
    }

    fn register_overlay_source(&mut self, locale: &str, source: OverlaySource) {
        let Some(canonical) = canonical_language(locale) else {
            return;
        };
        self.overlays
            .get_or_insert_with(HashMap::new)
            .entry(canonical)
            .or_default()
            .push(source);
        let is_active = self
            .words
            .as_ref()
            .is_some_and(|words| words.language == canonical);
        if !is_active {
            return;
        }
        if self.pack.is_some() {
            // Keep any active hot text pack layered on top of registered overlays.
            self.set_language(canonical);
        } else if let Some(words) = self.words.as_mut() {
            if let Some(unique) = Arc::get_mut(words) {
                let json = source.open();
                unique.apply_overlay(&json);
            } else {
                // Another thread still holds a cached snapshot; rebuild cleanly.
                self.set_language(canonical);
            }
        }
    }

    #[cfg(test)]
    fn clear_overlays(&mut self) {
        self.overlays = None;
        if let Some(language) = self.words.as_ref().map(|words| words.language) {
            self.set_language(language);
        }
    }

    fn overlay(&mut self, pack: Option<Value>) {
        match pack {
            Some(pack) => {
                let retain_pre_init = self.words.is_none();
                self.pack = Some(PackedOverlay::from_value(&pack, retain_pre_init));
                if let Some(language) = self.words.as_ref().map(|words| words.language) {
                    let words = Words::load_with_overlays(
                        language,
                        self.overlays_for(language),
                        Some(&pack),
                    );
                    self.words = Some(Arc::new(words));
                }
            }
            None => {
                self.pack = None;
                if let Some(language) = self.words.as_ref().map(|words| words.language) {
                    let words =
                        Words::load_with_overlays(language, self.overlays_for(language), None);
                    self.words = Some(Arc::new(words));
                }
            }
        }
    }

    fn hot(&self, text: &str) -> Option<&str> {
        match &self.words {
            Some(words) => words.hot_ui.get(text).map(String::as_str),
            None => self
                .pack
                .as_ref()?
                .en_ui_pre_init
                .get(text)
                .map(String::as_str),
        }
    }
}

/// Register an additional locale dictionary overlay (e.g. from an enterprise/plugin crate)
/// for the given locale code (e.g. "en", "ja", "zh-TW").
/// Entries in the overlay merge into the locale's `ui` and `server` maps (including compiled
/// `{0}` server templates!) and take effect immediately if `locale` is currently active or
/// whenever `set_language(locale)` is called later.
pub fn register_overlay(locale: &str, json: &'static str) {
    let mut guard = LOCALIZATION.write().unwrap();
    guard.register_overlay_source(locale, OverlaySource::Static(json));
    bump_epoch();
}

/// Register a lazy locale dictionary overlay loader. The loader is only called when `locale`
/// is active or later selected via `set_language`, avoiding upfront decompression and permanent
/// memory leaks for unused languages.
pub fn register_overlay_loader(locale: &str, load: fn() -> Cow<'static, str>) {
    let mut guard = LOCALIZATION.write().unwrap();
    guard.register_overlay_source(locale, OverlaySource::Lazy(load));
    bump_epoch();
}

// Keep an expected translation and the operation it checks in the same locale.
#[cfg(test)]
pub(crate) fn lock_test_language() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
pub fn clear_overlays_for_test() {
    let mut guard = LOCALIZATION.write().unwrap();
    guard.clear_overlays();
    bump_epoch();
}

/// Puts a verified text pack over the bundled words, or takes it off again. Views read t() as
/// they draw, so a redraw shows it.
pub fn overlay(pack: Option<Value>) {
    let mut guard = LOCALIZATION.write().unwrap();
    guard.overlay(pack);
    bump_epoch();
}

/// The saved choice first (Settings › General), else the system's.
pub fn init(saved: Option<String>) {
    let tag = saved.or_else(sys_locale::get_locale).unwrap_or_default();
    let mut guard = LOCALIZATION.write().unwrap();
    guard.init(&tag);
    bump_epoch();
}

/// Switches in place; views read t() as they draw, so a redraw is enough.
pub fn set_language(tag: &str) {
    let mut guard = LOCALIZATION.write().unwrap();
    guard.set_language(tag);
    bump_epoch();
}

/// The line a text pack gives for this one, for screens that carry their own words instead of
/// reading the dictionary.
pub fn hot(text: &str) -> Option<String> {
    let resolved = with_words(|words| words.map(|w| w.hot_ui.get(text).cloned()));
    match resolved {
        Some(value) => value,
        None => LOCALIZATION.read().unwrap().hot(text).map(str::to_owned),
    }
}

/// The system's region, as two capital letters, whatever language the app is shown in.
pub fn region() -> Option<String> {
    region_from_tag(&sys_locale::get_locale()?)
}

fn region_from_tag(tag: &str) -> Option<String> {
    let alpha2 = |s: &str| s.len() == 2 && s.bytes().all(|b| b.is_ascii_alphabetic());
    let alpha4 = |s: &str| s.len() == 4 && s.bytes().all(|b| b.is_ascii_alphabetic());
    // Explicit POSIX `@rg=XX...` region override takes precedence (e.g. `en_US@rg=dezzzz`).
    if let Some((_, modifier)) = tag.split_once('@') {
        for part in modifier.split([';', ',']) {
            let mut kv = part.splitn(2, '=');
            if let (Some(k), Some(v)) = (kv.next(), kv.next()) {
                if k.eq_ignore_ascii_case("rg") && v.len() >= 2 && alpha2(&v[..2]) {
                    return Some(v[..2].to_ascii_uppercase());
                }
            }
        }
    }
    let base = tag.split(['.', '@']).next().unwrap_or("");
    let subtags: Vec<&str> = base.split(['-', '_']).filter(|s| !s.is_empty()).collect();
    // Explicit BCP-47 `-u-...-rg-XX...` region override takes precedence (e.g. `en-US-u-rg-dezzzz`).
    if let Some(u_pos) = subtags.iter().position(|s| s.eq_ignore_ascii_case("u")) {
        let mut i = u_pos + 1;
        while i < subtags.len() {
            if subtags[i].len() == 1 {
                break;
            }
            if subtags[i].eq_ignore_ascii_case("rg") {
                if let Some(val) = subtags.get(i + 1) {
                    if val.len() >= 2 && alpha2(&val[..2]) {
                        return Some(val[..2].to_ascii_uppercase());
                    }
                }
            }
            i += 1;
        }
    }
    // Primary region subtag appears right after language, or after a 4-letter script subtag.
    // Never cross a 1-character extension singleton (`-u-`, `-t-`, `-x-`).
    let first = *subtags.get(1)?;
    if first.len() == 1 {
        return None;
    }
    if alpha2(first) {
        return Some(first.to_ascii_uppercase());
    }
    if alpha4(first) {
        let second = *subtags.get(2)?;
        if alpha2(second) {
            return Some(second.to_ascii_uppercase());
        }
    }
    None
}

pub fn current() -> &'static str {
    with_words(|words| words.map_or("en", |words| words.language))
}

/// The current language as a full tag such as zh-CN or pt-BR, for dates, numbers and the
/// account pages.
pub fn locale() -> &'static str {
    locale_for(current())
}

/// Regional tag for one of the supported app languages.
pub fn locale_for(language: &str) -> &'static str {
    match language {
        "zh" => "zh-CN",
        "zh-Hant" => "zh-TW",
        "ja" => "ja-JP",
        "ko" => "ko-KR",
        "es" => "es-ES",
        "fr" => "fr-FR",
        "de" => "de-DE",
        "it" => "it-IT",
        "pt" => "pt-BR",
        "ru" => "ru-RU",
        "tr" => "tr-TR",
        "nl" => "nl-NL",
        "pl" => "pl-PL",
        "id" => "id-ID",
        _ => "en-US",
    }
}

type PrefixSuffixRule = (&'static str, &'static str, bool, &'static str, &'static str);
type SuffixRule = (&'static str, &'static str);

const EN_PREFIX_SUFFIX_RULES: &[PrefixSuffixRule] = &[
    ("these ", " emails", false, "this ", " email"),
    ("all ", " items", true, "", "1 item"),
    ("all ", " lines", true, "", "1 line"),
];

const EN_SUFFIX_RULES: &[SuffixRule] = &[
    (" unpriced tokens", " unpriced token"),
    (" unread emails", " unread email"),
    (" selected items", " selected item"),
    (" memory files", " memory file"),
    (" more disabled apps", " more disabled app"),
    (" migration items", " migration item"),
    (" MCP servers", " MCP server"),
    (" import files", " import file"),
    (" local chats", " local chat"),
    (" local conversations", " local conversation"),
    (" more skipped items", " more skipped item"),
    (" binary files", " binary file"),
    (" tokens", " token"),
    (" bots", " bot"),
    (" Bots", " Bot"),
    (" owners", " owner"),
    (" bookmarks", " bookmark"),
    (" repositories", " repository"),
    (" files", " file"),
    (" characters", " character"),
    (" emails", " email"),
    (" threads", " thread"),
    (" runs", " run"),
    (" requests", " request"),
    (" steps", " step"),
    (" turns", " turn"),
    (" changes", " change"),
    (" checks", " check"),
    (" items", " item"),
    (" rows", " row"),
    (" columns", " column"),
    (" lines", " line"),
    (" conversations", " conversation"),
    (" minutes", " minute"),
    (" times", " time"),
    (" secrets", " secret"),
    (" chats", " chat"),
    (" hours", " hour"),
    (" members", " member"),
];

const DE_PREFIX_SUFFIX_RULES: &[PrefixSuffixRule] = &[
    ("Alle ", " Minuten", true, "", "Jede Minute"),
    ("alle ", " Minuten", true, "", "jede Minute"),
    ("Alle ", " Stunden", true, "", "Jede Stunde"),
    ("alle ", " Stunden", true, "", "jede Stunde"),
    ("Alle ", " Zeilen", true, "", "1 Zeile"),
    ("Alle ", " Anfragen", true, "", "1 Anfrage"),
    ("Die ersten ", " Zeilen", false, "Die erste ", " Zeile"),
    ("die ", " neuesten wurden", true, "", "die neueste wurde"),
];

const DE_CLAUSE_START_RULES: &[SuffixRule] = &[
    (" Erinnerungsdateien werden", " Erinnerungsdatei wird"),
    (" Unterhaltungen werden", " Unterhaltung wird"),
];

const DE_SUFFIX_RULES: &[SuffixRule] = &[
    (" Bots arbeiten", " Bot arbeitet"),
    (" nicht bepreiste Token", " nicht bepreister Token"),
    (" ungelesene E-Mails", " ungelesene E-Mail"),
    (" ausgewählte Elemente", " ausgewähltes Element"),
    (" weitere deaktivierte Apps", " weitere deaktivierte App"),
    (" lokale Chats", " lokaler Chat"),
    (" lokale Unterhaltungen", " lokale Unterhaltung"),
    (
        " weitere übersprungene Einträge",
        " weiterer übersprungener Eintrag",
    ),
    (" importierbare Dateien", " importierbare Datei"),
    (" Text-Regeldateien", " Text-Regeldatei"),
    (" warten", " wartet"),
    (" Tokens", " Token"),
    (" Bots", " Bot"),
    (" Repositorys", " Repository"),
    (" Dateien", " Datei"),
    (" E-Mails", " E-Mail"),
    (" Threads", " Thread"),
    (" Anfragen", " Anfrage"),
    (" Ausführungen", " Ausführung"),
    (" Schritte", " Schritt"),
    (" Runden", " Runde"),
    (" Änderungen", " Änderung"),
    (" Prüfungen", " Prüfung"),
    (" Zeilen", " Zeile"),
    (" Spalten", " Spalte"),
    (" Erinnerungsdateien", " Erinnerungsdatei"),
    (" Unterhaltungen", " Unterhaltung"),
    (" Migrationsdateien", " Migrationsdatei"),
    (" Minuten", " Minute"),
    (" Importdateien", " Importdatei"),
    (" Geheimnisse", " Geheimnis"),
    (" Vorgänge", " Vorgang"),
    (" Stunden", " Stunde"),
    (" Mitglieder", " Mitglied"),
    (" Chats", " Chat"),
    (" Einträgen", " Eintrag"),
];

#[inline]
fn has_word_boundary(after: &str, matched_len: usize) -> bool {
    after[matched_len..]
        .chars()
        .next()
        .is_none_or(|ch| !ch.is_alphabetic())
}

fn try_singular_rules(
    out: &mut String,
    prefix: &str,
    after: &str,
    prefix_suffix_rules: &[PrefixSuffixRule],
    clause_start_rules: &[SuffixRule],
    suffix_rules: &[SuffixRule],
) -> Option<usize> {
    for &(p_end, a_start, omit_one, new_p_end, new_a_start) in prefix_suffix_rules {
        if prefix.ends_with(p_end)
            && after.starts_with(a_start)
            && has_word_boundary(after, a_start.len())
        {
            out.push_str(&prefix[..prefix.len() - p_end.len()]);
            out.push_str(new_p_end);
            if !omit_one {
                out.push('1');
            }
            out.push_str(new_a_start);
            return Some(a_start.len());
        }
    }
    if prefix.is_empty() {
        for &(a_start, new_a_start) in clause_start_rules {
            if after.starts_with(a_start) && has_word_boundary(after, a_start.len()) {
                out.push('1');
                out.push_str(new_a_start);
                return Some(a_start.len());
            }
        }
    }
    for &(a_start, new_a_start) in suffix_rules {
        if after.starts_with(a_start) && has_word_boundary(after, a_start.len()) {
            out.push_str(prefix);
            out.push('1');
            out.push_str(new_a_start);
            return Some(a_start.len());
        }
    }
    None
}

fn push_singular_one(
    language: Option<&str>,
    out: &mut String,
    prefix: &str,
    after: &str,
) -> Option<usize> {
    match language {
        Some("en") => try_singular_rules(
            out,
            prefix,
            after,
            EN_PREFIX_SUFFIX_RULES,
            &[],
            EN_SUFFIX_RULES,
        ),
        Some("de") => try_singular_rules(
            out,
            prefix,
            after,
            DE_PREFIX_SUFFIX_RULES,
            DE_CLAUSE_START_RULES,
            DE_SUFFIX_RULES,
        )
        .or_else(|| {
            try_singular_rules(
                out,
                prefix,
                after,
                EN_PREFIX_SUFFIX_RULES,
                &[],
                EN_SUFFIX_RULES,
            )
        }),
        None => try_singular_rules(
            out,
            prefix,
            after,
            EN_PREFIX_SUFFIX_RULES,
            &[],
            EN_SUFFIX_RULES,
        )
        .or_else(|| {
            try_singular_rules(
                out,
                prefix,
                after,
                DE_PREFIX_SUFFIX_RULES,
                DE_CLAUSE_START_RULES,
                DE_SUFFIX_RULES,
            )
        }),
        Some(_) => None,
    }
}

#[cfg(test)]
fn fill(line: &str, values: &[&str]) -> String {
    fill_for(None, line, values)
}

fn fill_for(language: Option<&str>, line: &str, values: &[&str]) -> String {
    if values.is_empty() || !line.as_bytes().contains(&b'{') {
        return line.to_owned();
    }
    let extra: usize = values.iter().map(|v| v.len()).sum();
    let mut out = String::with_capacity(line.len().saturating_add(extra));
    let bytes = line.as_bytes();
    let mut pos = 0;
    let mut copied = 0;
    while pos < bytes.len() {
        if bytes[pos] == b'{' {
            let start = pos + 1;
            let mut end = start;
            let mut index: usize = 0;
            let mut overflow = false;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                if let Some(next) = index
                    .checked_mul(10)
                    .and_then(|n| n.checked_add(usize::from(bytes[end] - b'0')))
                {
                    index = next;
                } else {
                    overflow = true;
                }
                end += 1;
            }
            if !overflow && end > start && end < bytes.len() && bytes[end] == b'}' {
                if let Some(value) = values.get(index) {
                    let prefix = &line[copied..pos];
                    let after = &line[end + 1..];
                    if *value == "1" {
                        if let Some(consumed) = push_singular_one(language, &mut out, prefix, after)
                        {
                            pos = end + 1 + consumed;
                            copied = pos;
                            continue;
                        }
                    }
                    out.push_str(prefix);
                    out.push_str(value);
                    pos = end + 1;
                    copied = pos;
                    continue;
                }
            }
        }
        pos += 1;
    }
    out.push_str(&line[copied..]);
    out
}

// Native update errors have fixed safe captions. An HTTP status means nothing to most people,
// so it stays in the updater's stderr diagnostics and every status gets the same plain caption.
fn update_error(text: &str) -> Option<&'static str> {
    if !matches!(
        text.as_bytes().first(),
        Some(b'C' | b'G' | b'I' | b'M' | b'N' | b'T' | b'U' | b'W')
    ) {
        return None;
    }
    let key = match text {
        "Update request timed out" => "更新请求超时",
        "Could not connect to the update server" => "无法连接更新服务器",
        "Update request failed"
        | "Could not initialize the update connection"
        | "Could not read update metadata" => "更新请求失败",
        "Update configuration is missing or invalid" => "更新配置缺失或无效",
        "No update package for this computer" => "没有适用于这台电脑的更新包",
        "Genmubot must run from its app bundle to update" => {
            "Genmubot 需要从应用程序包运行才能更新"
        }
        "Move Genmubot to the Applications folder, then open it again to update" => {
            "请把 Genmubot 移到“应用程序”文件夹，再重新打开以更新"
        }
        "Genmubot cannot replace itself in this folder" => {
            "Genmubot 没有权限替换所在文件夹里的自己"
        }
        "The update could not be installed" | "Could not start the update installer" => {
            "更新没能装上"
        }
        "The new version did not start, so the previous version was kept" => {
            "新版本没能启动，已保留原来的版本"
        }
        "Could not read update package" => "无法读取更新包",
        "The update package could not be opened" | "Could not open staged update" => {
            "无法打开更新包"
        }
        "The update's code signature is invalid"
        | "Update installer signing certificate does not match" => "更新包的代码签名无效",
        "Update signing team does not match" => "更新包的签名团队不一致",
        "Update bundle does not match its manifest"
        | "Update package does not match its manifest"
        | "Update package size does not match its manifest"
        | "Update installer product version does not match" => "更新包和清单不一致",
        "Invalid update signature"
        | "Invalid update manifest"
        | "Unexpected update channel"
        | "Missing update version"
        | "Invalid update version"
        | "Invalid update asset URL"
        | "Invalid update hash"
        | "Invalid update size"
        | "Update metadata is too large" => "更新信息无效",
        "Could not create update directory"
        | "Could not stage update package"
        | "Could not save update package" => "无法保存更新包",
        "Cannot find Windows PowerShell"
        | "Could not start Windows installer verification"
        | "Could not read Windows installer verification"
        | "Windows could not verify the update installer" => "Windows 无法验证更新安装包",
        _ => {
            let status = text.strip_prefix("Update server returned HTTP ")?;
            if status.len() != 3 || !status.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            "暂时拿不到更新，稍后再试"
        }
    };
    Some(key)
}

pub fn t(text: &str, values: &[&str]) -> String {
    let key = update_error(text).unwrap_or(text);
    with_words(|words| {
        let line = words.and_then(|words| words.ui(key)).unwrap_or(key);
        if values.is_empty() {
            line.to_owned()
        } else {
            fill_for(words.map(|w| w.language), line, values)
        }
    })
}

/// Translates a line sent as an instruction using the dictionary shipped with this app.
pub fn bundled_t(text: &str, values: &[&str]) -> String {
    with_words(|words| {
        let line = words
            .and_then(|words| words.ui.get(text))
            .map_or(text, String::as_str);
        if values.is_empty() {
            line.to_owned()
        } else {
            fill_for(words.map(|w| w.language), line, values)
        }
    })
}

/// For words the server wrote, which may have numbers or names filled in already.
pub fn t_server(text: &str) -> String {
    with_words(|words| match words {
        Some(words) => server_text(words, text),
        None => text.to_string(),
    })
}

/// Translates `server_words` string fields inside a JSON value in place, holding no global lock
/// on the hot path and skipping traversal completely when no dictionary is active. A chat
/// event keeps its `message` as written: the projection tells the server's own lines from an
/// engine's by their Chinese, and translates them itself.
pub(crate) fn translate_server_value(value: &mut Value, server_words: &[&str]) {
    with_words(|words| {
        let Some(words) = words else {
            return;
        };
        if words.is_empty() {
            return;
        }
        translate_value_with(value, words, server_words, false);
    });
}

fn translate_value_with(value: &mut Value, words: &Words, server_words: &[&str], event: bool) {
    match value {
        Value::Object(map) => {
            for (key, item) in map.iter_mut() {
                match item {
                    Value::String(s)
                        if server_words.contains(&key.as_str()) && !(event && key == "message") =>
                    {
                        if let Some(translated) = server_text_changed(words, s) {
                            *s = translated;
                        }
                    }
                    other => {
                        translate_value_with(other, words, server_words, event || key == "event")
                    }
                }
            }
        }
        Value::Array(items) => {
            for item in items.iter_mut() {
                translate_value_with(item, words, server_words, event);
            }
        }
        _ => {}
    }
}

fn server_text_changed(words: &Words, text: &str) -> Option<String> {
    if let Some(line) = words.server.get(text) {
        return Some(line.clone());
    }
    if let Some(line) = words.ui(text) {
        return Some(line.to_owned());
    }
    let first = text.chars().next()?;
    if let Some(bucket) = words.templates_by_first.get(&first) {
        for tpl in bucket {
            if let Some(values) = tpl.match_values(text) {
                return Some(fill_for(Some(words.language), &tpl.translated, &values));
            }
        }
    }
    for tpl in &words.wildcard_templates {
        if let Some(values) = tpl.match_values(text) {
            return Some(fill_for(Some(words.language), &tpl.translated, &values));
        }
    }
    None
}

fn server_text(words: &Words, text: &str) -> String {
    server_text_changed(words, text).unwrap_or_else(|| text.to_string())
}

#[cfg(test)]
fn matches(key: &str, text: &str) -> Option<Vec<String>> {
    let tpl = CompiledTemplate::compile(key, String::new())?;
    let values = tpl.match_values(text)?;
    Some(values.into_iter().map(str::to_owned).collect())
}

#[cfg(test)]
mod tests;
