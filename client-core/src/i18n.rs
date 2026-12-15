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
        Self::from_json_with_overlays(language, &bundled_json(language), overlays, pack)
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
        let mut hot_ui = HashMap::new();
        if let Some(pack) = pack {
            // A text update can introduce a key before the user's language has a translation.
            if !matches!(language, "zh" | "zh-Hant" | "en" | "ja") {
                hot_ui.extend(lines(&pack["en"], "ui").filter(|(key, _)| !ui.contains_key(key)));
                for (key, line) in lines(&pack["en"], "server") {
                    server.entry(key).or_insert(line);
                }
            }
            server.extend(lines(&pack[language], "server"));
            hot_ui.extend(lines(&pack[language], "ui"));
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

fn fill(line: &str, values: &[&str]) -> String {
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
                    out.push_str(&line[copied..pos]);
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
            fill(line, values)
        }
    })
}

/// Zero-allocation fallback variant of [`t`] for no-placeholder UI strings.
/// Returns `Cow::Borrowed` when the active dictionary falls back to the source string
/// (the common path for Simplified Chinese and untranslated keys).
pub fn t_cow<'a>(text: &'a str) -> Cow<'a, str> {
    if let Some(key) = update_error(text) {
        return with_words(|words| match words.and_then(|words| words.ui(key)) {
            Some(line) => Cow::Owned(line.to_owned()),
            None => Cow::Borrowed(key),
        });
    }
    with_words(|words| match words.and_then(|words| words.ui(text)) {
        Some(line) => Cow::Owned(line.to_owned()),
        None => Cow::Borrowed(text),
    })
}

/// Inspects a translated no-placeholder UI string directly from the thread-local dictionary
/// snapshot with zero heap allocation across all languages.
pub fn with_t<R>(text: &str, f: impl FnOnce(&str) -> R) -> R {
    let key = update_error(text).unwrap_or(text);
    with_words(|words| {
        let line = words.and_then(|words| words.ui(key)).unwrap_or(key);
        f(line)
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
            fill(line, values)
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
/// on the hot path and skipping traversal completely when no dictionary is active.
pub(crate) fn translate_server_value(value: &mut Value, server_words: &[&str]) {
    with_words(|words| {
        let Some(words) = words else {
            return;
        };
        if words.is_empty() {
            return;
        }
        translate_value_with(value, words, server_words);
    });
}

fn translate_value_with(value: &mut Value, words: &Words, server_words: &[&str]) {
    match value {
        Value::Object(map) => {
            for (key, item) in map.iter_mut() {
                match item {
                    Value::String(s) if server_words.contains(&key.as_str()) => {
                        if let Some(translated) = server_text_changed(words, s) {
                            *s = translated;
                        }
                    }
                    other => translate_value_with(other, words, server_words),
                }
            }
        }
        Value::Array(items) => {
            for item in items.iter_mut() {
                translate_value_with(item, words, server_words);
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
                return Some(fill(&tpl.translated, &values));
            }
        }
    }
    for tpl in &words.wildcard_templates {
        if let Some(values) = tpl.match_values(text) {
            return Some(fill(&tpl.translated, &values));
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
mod tests {
    use super::*;

    /// Keys stay in the order JavaScript's sort gives them (UTF-16 code units), as the website's
    /// sort-locales.mjs writes them: lines added at the same time then land apart and merge cleanly.
    #[test]
    fn locale_keys_stay_sorted() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../shared/locales");
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let mut previous: Option<Vec<u16>> = None;
            for line in std::fs::read_to_string(&path).unwrap().lines() {
                if !line.starts_with("    \"") {
                    previous = None;
                    continue;
                }
                let key = serde_json::Deserializer::from_str(line.trim_start())
                    .into_iter::<String>()
                    .next()
                    .unwrap()
                    .unwrap();
                let units: Vec<u16> = key.encode_utf16().collect();
                assert!(
                    previous.as_ref().is_none_or(|p| *p < units),
                    "{} is out of order at {key:?}",
                    path.display()
                );
                previous = Some(units);
            }
        }
    }

    fn dictionary(language: &str, part: &str) -> HashMap<String, String> {
        let all = serde_json::from_str(&bundled_json(language)).unwrap();
        lines(&all, part).collect()
    }

    #[test]
    fn every_packed_dictionary_opens_as_the_file_it_was() {
        for (code, _) in LANGUAGES {
            let file = format!(
                "{}/../shared/locales/{code}.json",
                env!("CARGO_MANIFEST_DIR")
            );
            assert_eq!(bundled_json(code), std::fs::read_to_string(file).unwrap());
        }
    }

    /// Scripts read the languages from the file names (`bump.py`, the website); the app reads
    /// `LANGUAGES`. Adding a language means both.
    #[test]
    fn the_locale_files_are_exactly_the_languages() {
        let dir = format!("{}/../shared/locales", env!("CARGO_MANIFEST_DIR"));
        let mut files = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|f| {
                let name = f.unwrap().file_name().into_string().unwrap();
                name.strip_suffix(".json").map(str::to_owned)
            })
            .collect::<Vec<_>>();
        let mut codes = LANGUAGES.map(|(code, _)| code.to_owned()).to_vec();
        files.sort();
        codes.sort();
        assert_eq!(files, codes);
    }

    #[test]
    fn native_permission_and_disconnect_copy_always_names_the_primary_server() {
        let keys = [
            "允许此 Bot 读写主服务器上的所有文件",
            "它将不受沙盒限制，能读改主服务器上的任何文件，包括 SSH 密钥和其他项目。只给你信任的 Bot。",
            "Gmail、云端硬盘、日历和 Google Play 会一起断开，主服务器上的授权会删除。",
            "主服务器上的授权会删除，Bot 不能再用它。",
        ];
        for language in ["zh", "en", "ja"] {
            let words = dictionary(language, "ui");
            for key in keys {
                let text = words.get(key).map_or(key, String::as_str);
                assert!(text.contains(match language {
                    "zh" => "主服务器",
                    "ja" => "メインサーバー",
                    _ => "primary server",
                }));
                assert!(
                    !text.contains("this computer")
                        && !text.contains("このコンピュータ")
                        && !text.contains("本设备")
                );
            }
        }
    }

    #[test]
    fn languages_and_dictionaries() {
        assert_eq!(language("ja-JP"), "ja");
        assert_eq!(language("zh-Hans-CN"), "zh");
        assert_eq!(language("zh-CN"), "zh");
        assert_eq!(language("zh_CN.UTF-8"), "zh");
        assert_eq!(language("zh"), "zh");
        assert_eq!(language("zh-TW"), "zh-Hant");
        assert_eq!(language("zh-Hant-HK"), "zh-Hant");
        assert_eq!(language("zh-Hant"), "zh-Hant");
        assert_eq!(language("ja_JP.UTF-8"), "ja");
        assert_eq!(language("fr"), "fr");
        assert_eq!(language("pt-BR"), "pt");
        assert_eq!(language("in_ID"), "id");
        assert_eq!(language("sv-SE"), "en");
        assert_eq!(language(""), "en");
        for (code, _) in LANGUAGES {
            assert_eq!(language(code), code);
        }
        assert_eq!(
            dictionary("en", "ui").get("发送").map(String::as_str),
            Some("Send")
        );
        assert_eq!(
            matches("剩 {0}%，{1} 重置", "剩 40%，明天 重置"),
            Some(vec!["40".into(), "明天".into()])
        );
        assert_eq!(matches("{0} 个", "3 个"), Some(vec!["3".into()]));
        assert_eq!(matches("{0} 个", " 个"), None);
    }

    /// A line keeps the {0}s of its English one, or the screen shows a wrong value or none.
    #[test]
    fn every_language_covers_the_catalog_and_keeps_its_placeholders() {
        fn blanks(line: &str) -> Vec<&str> {
            let mut found: Vec<_> = line
                .split('{')
                .skip(1)
                .filter_map(|rest| Some(rest.split_once('}')?.0))
                .filter(|inside| !inside.is_empty() && inside.bytes().all(|b| b.is_ascii_digit()))
                .collect();
            found.sort_unstable();
            found
        }
        for (code, _) in LANGUAGES {
            for part in ["ui", "server"] {
                let english = dictionary("en", part);
                let translated = dictionary(code, part);
                if code != "zh" {
                    for key in english.keys() {
                        assert!(
                            translated
                                .get(key)
                                .is_some_and(|text| !text.trim().is_empty()),
                            "{code}.{part} is missing {key:?}"
                        );
                    }
                }
                for (key, line) in translated {
                    let source = english.get(&key).unwrap_or(&key);
                    assert_eq!(blanks(&line), blanks(source), "{code}.{part}: {key}");
                }
            }
        }
    }

    #[test]
    fn widget_permission_lines_have_one_template_each() {
        // The server writes these with the names filled in. A second template that also fits
        // would leave the translation to the map's order.
        let asks = [
            ("读取你的 github", "读取你的 {0}"),
            ("访问 api.example.com", "访问 {0}"),
            (
                "使用你填的「kuro」，只发给 127.0.0.1",
                "使用你填的「{0}」，只发给 {1}",
            ),
            (
                "每 30 分钟在后台运行一次，可能给你发提醒",
                "每 {0} 分钟在后台运行一次，可能给你发提醒",
            ),
        ];
        for language in ["en", "ja"] {
            let server = dictionary(language, "server");
            for (ask, key) in asks {
                let fits: Vec<&str> = server
                    .keys()
                    .map(String::as_str)
                    .filter(|key| matches(key, ask).is_some())
                    .collect();
                assert_eq!(fits, [key], "{language}: {ask}");
            }
        }
    }

    #[test]
    fn mention_error_keeps_the_plugin_id() {
        let key = "所选插件不可用或未授权：{0}";
        let message = "所选插件不可用或未授权：fixture.plugin-1";
        let values = matches(key, message).unwrap();
        assert_eq!(values, ["fixture.plugin-1"]);
        for language in ["en", "ja"] {
            let server = dictionary(language, "server");
            assert!(fill(&server[key], &[&values[0]]).ends_with(&values[0]));
        }
    }

    #[test]
    fn native_update_labels_keep_the_version_in_both_translations() {
        for language in ["en", "ja"] {
            let words = dictionary(language, "ui");
            for key in [
                "正在下载 {0}…",
                "{0} 已下载",
                "正在准备更新到 {0}…",
                "重启将停止正在运行的任务",
                "重启更新",
                "更新失败",
                "更新配置缺失或无效",
                "请重新打开应用以重试。",
                "请重新打开应用以重试更新。",
            ] {
                let translated = words.get(key).unwrap();
                assert_ne!(translated, key);
                if key.contains("{0}") {
                    assert!(fill(translated, &["0.3.3"]).contains("0.3.3"));
                }
            }
        }
    }

    #[test]
    fn native_update_error_translation_has_fixed_captions() {
        for (message, key) in [
            ("Update request timed out", "更新请求超时"),
            (
                "Could not connect to the update server",
                "无法连接更新服务器",
            ),
            ("Update request failed", "更新请求失败"),
            (
                "Update configuration is missing or invalid",
                "更新配置缺失或无效",
            ),
        ] {
            assert_eq!(update_error(message), Some(key));
            assert_eq!(dictionary("en", "ui")[key], message);
            assert_ne!(dictionary("ja", "ui")[key], message);
        }
        for other in [
            "Update request failed: private detail",
            "Update server returned HTTP 40",
            "Update server returned HTTP ４０４",
            "Update server returned HTTP 404 extra detail",
            "unrelated error",
        ] {
            assert_eq!(update_error(other), None);
        }
    }

    #[test]
    fn an_update_server_http_status_shows_a_plain_caption_without_the_code() {
        let (en, ja) = (dictionary("en", "ui"), dictionary("ja", "ui"));
        for status in ["401", "404", "500", "503"] {
            let message = format!("Update server returned HTTP {status}");
            let key = update_error(&message).unwrap();
            assert_eq!(key, "暂时拿不到更新，稍后再试");
            for caption in [key, en[key].as_str(), ja[key].as_str()] {
                assert!(!caption.contains(status) && !caption.contains("HTTP"));
            }
        }
    }

    #[test]
    fn every_updater_message_has_a_caption() {
        let (en, ja) = (dictionary("en", "ui"), dictionary("ja", "ui"));
        for message in [
            "Could not initialize the update connection",
            "Could not read update metadata",
            "Could not open staged update",
            "Update package does not match its manifest",
            "Update package size does not match its manifest",
            "Update installer product version does not match",
            "Update installer signing certificate does not match",
            "Could not start the update installer",
            "Invalid update signature",
            "Invalid update manifest",
            "Unexpected update channel",
            "Missing update version",
            "Invalid update version",
            "Invalid update asset URL",
            "Invalid update hash",
            "Invalid update size",
            "Update metadata is too large",
            "Could not create update directory",
            "Could not stage update package",
            "Could not save update package",
            "Cannot find Windows PowerShell",
            "Could not start Windows installer verification",
            "Could not read Windows installer verification",
            "Windows could not verify the update installer",
        ] {
            let Some(key) = update_error(message) else {
                panic!("no caption: {message}");
            };
            assert!(en.contains_key(key) && ja.contains_key(key), "{key}");
        }
    }

    fn translation_key(source: &str) -> String {
        assert!(source.starts_with('"'), "quoted translation key");
        let mut escaped = false;
        for (at, ch) in source.char_indices().skip(1) {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                // Use Rust's literal rules, including \n, \" and Unicode escapes.
                return syn::parse_str::<syn::LitStr>(&source[..=at])
                    .expect("valid Rust translation string")
                    .value();
            }
        }
        panic!("unterminated translation string");
    }

    #[test]
    fn source_translation_keys_decode_rust_strings() {
        for (source, expected) in [
            (r#""普通 {0}", rest"#, "普通 {0}"),
            (r#""换行\n\n{0}", rest"#, "换行\n\n{0}"),
            (
                r#""引号 \"{0}\"，路径 C:\\tmp", rest"#,
                "引号 \"{0}\"，路径 C:\\tmp",
            ),
            (r#""\0\t\r\x41\u{732b}", rest"#, "\0\t\rA猫"),
            (r#""尾部\\", rest"#, "尾部\\"),
            (r#""反斜杠加引号\\\"", rest"#, "反斜杠加引号\\\""),
            ("\"跨行\\\n    接续\", rest", "跨行接续"),
            ("\"原样\n换行\", rest", "原样\n换行"),
        ] {
            assert_eq!(translation_key(source), expected, "{source}");
        }
    }

    #[test]
    fn ask_cat_error_prompt_keeps_newlines_and_error() {
        let key = translation_key(r#""遇到这个报错，该怎么办？\n\n{0}", &[&words])"#);
        assert_eq!(key, "遇到这个报错，该怎么办？\n\n{0}");
        for language in ["en", "ja"] {
            let words = dictionary(language, "ui");
            let question = fill(&words[&key], &["fixture error"]);
            assert!(
                question.ends_with("\n\nfixture error"),
                "{language}: {question}"
            );
            assert!(!question.contains("{0}"));
        }
    }

    /// The web's rule for the desktop's words too: every t("…") has both translations.
    #[test]
    fn every_line_has_its_translations() {
        let (en, ja) = (dictionary("en", "ui"), dictionary("ja", "ui"));
        let mut missing = Vec::new();
        let mut files = vec![
            std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src")),
            std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../client-rune/src")),
        ];
        while let Some(path) = files.pop() {
            if path.is_dir() {
                files.extend(std::fs::read_dir(&path).unwrap().map(|f| f.unwrap().path()));
                continue;
            }
            let name = path.file_name().unwrap().to_string_lossy();
            if path.ends_with("i18n.rs")
                || path.extension().is_none_or(|e| e != "rs")
                || name.contains("test")
                || name.contains("fixture")
                || path.components().any(|c| c.as_os_str() == "tests")
            {
                continue; // As on the web, the module that defines t() is not read.
            }
            let source = std::fs::read_to_string(&path).unwrap();
            let calls = source
                .match_indices("t(\"")
                .map(|(at, _)| (at, at + 3))
                .chain(source.match_indices("tr(\"").map(|(at, _)| (at, at + 4)))
                .chain(
                    source
                        .match_indices("bundled_t(\"")
                        .map(|(at, _)| (at, at + 11)),
                );
            for (at, start) in calls {
                // Ignore suffix matches inside longer identifiers.
                if source[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_') {
                    continue;
                }
                let key = translation_key(&source[start - 1..]);
                if !(en.contains_key(&key) && ja.contains_key(&key)) {
                    missing.push(format!(
                        "{}: {key}",
                        path.file_name().unwrap().to_string_lossy()
                    ));
                }
            }
        }
        assert!(
            missing.is_empty(),
            "needs en and ja:\n{}",
            missing.join("\n")
        );
    }

    /// The client's error exits translate what they show, and the server's words arrive
    /// translated already: a line in the reader's language must come back unchanged.
    #[test]
    fn a_translated_line_reads_back_as_itself() {
        for (language, _) in LANGUAGES.iter().filter(|(code, _)| *code != "zh") {
            let words = Words::load(language, None);
            for line in words.ui.values().chain(words.server.values()) {
                let shown = fill(line, &["7"; 4]);
                if words.ui.contains_key(&shown) || words.server.contains_key(&shown) {
                    continue;
                }
                assert_eq!(server_text(&words, &shown), shown, "{language}");
            }
        }
    }

    #[test]
    fn a_text_pack_goes_over_the_bundled_lines_and_only_those_it_names() {
        let pack = serde_json::json!({
            "en": {"ui": {"发送": "Post", "新按钮": "New button", "不是文字": 3}, "server": {"新的一句": "A new line"}},
            "zh": {"ui": {"发送": "发出"}},
        });
        let en = Words::load("en", Some(&pack));
        assert_eq!(en.ui("发送"), Some("Post"));
        assert_eq!(en.ui("不是文字"), None);
        assert_eq!(en.ui.get("发送"), Words::load("en", None).ui.get("发送"));
        assert_eq!(server_text(&en, "新的一句"), "A new line");
        assert_eq!(Words::load("zh", Some(&pack)).ui("发送"), Some("发出"));
        // A language the pack leaves out keeps what came with the app.
        let ja = Words::load("ja", Some(&pack));
        assert_eq!(ja.ui("发送"), Words::load("ja", None).ui("发送"));
        let fr = Words::load("fr", Some(&pack));
        assert_eq!(fr.ui("发送"), Words::load("fr", None).ui("发送"));
        assert_eq!(fr.ui("新按钮"), Some("New button"));
        assert!(!fr.ui.contains_key("新按钮"));
        assert_eq!(server_text(&fr, "新的一句"), "A new line");
    }

    #[test]
    fn first_pack_and_init_stay_in_sync_in_both_orders() {
        for pack_first in [false, true] {
            let localization = RwLock::new(Localization::new());
            let pack = || {
                serde_json::json!({
                    "en": {"ui": {"发送": "Post"}},
                    "ja": {"ui": {"发送": "投函"}},
                })
            };
            std::thread::scope(|scope| {
                let mut state = localization.write().unwrap();
                let (ready, started) = std::sync::mpsc::sync_channel(0);
                let localization = &localization;
                scope.spawn(move || {
                    ready.send(()).unwrap();
                    let mut state = localization.write().unwrap();
                    if pack_first {
                        state.init("en");
                    } else {
                        state.overlay(Some(pack()));
                    }
                });
                started.recv().unwrap();
                if pack_first {
                    state.overlay(Some(pack()));
                    assert_eq!(state.hot("发送"), Some("Post"));
                } else {
                    state.init("en");
                }
            });
            let mut state = localization.into_inner().unwrap();
            assert_eq!(state.hot("发送"), Some("Post"));
            assert_eq!(state.words.as_ref().unwrap().ui("发送"), Some("Post"));
            state.set_language("ja-JP");
            assert_eq!(state.hot("发送"), Some("投函"));
            assert_eq!(state.words.as_ref().unwrap().ui("发送"), Some("投函"));
            state.overlay(None);
            assert_eq!(state.hot("发送"), None);
            assert_eq!(
                state.words.as_ref().unwrap().ui("发送"),
                Words::load("ja", None).ui("发送")
            );
        }
    }

    #[test]
    fn compressed_pack_overlay_survives_language_switches_and_releases_pre_init_cache() {
        let mut state = Localization::new();
        let pack = serde_json::json!({
            "en": {"ui": {"发送": "Ship", "新按钮": "New button"}, "server": {"服务行": "Server EN"}},
            "ja": {"ui": {"发送": "送る"}, "server": {"服务行": "サーバー JA"}},
            "fr": {"ui": {"发送": "Envoyer"}},
        });
        state.overlay(Some(pack));
        assert_eq!(state.hot("发送"), Some("Ship"));
        assert!(!state.pack.as_ref().unwrap().compressed.is_empty());
        assert!(!state.pack.as_ref().unwrap().en_ui_pre_init.is_empty());

        state.init("en");
        assert!(state.pack.as_ref().unwrap().en_ui_pre_init.is_empty());
        assert_eq!(state.words.as_ref().unwrap().ui("发送"), Some("Ship"));

        state.set_language("ja-JP");
        assert_eq!(state.words.as_ref().unwrap().ui("发送"), Some("送る"));
        assert_eq!(
            server_text(state.words.as_ref().unwrap(), "服务行"),
            "サーバー JA"
        );

        state.set_language("fr-FR");
        assert_eq!(state.words.as_ref().unwrap().ui("发送"), Some("Envoyer"));
        assert_eq!(
            state.words.as_ref().unwrap().ui("新按钮"),
            Some("New button")
        );

        state.overlay(None);
        assert!(state.pack.is_none());
        assert_eq!(
            state.words.as_ref().unwrap().ui("发送"),
            Words::load("fr", None).ui("发送")
        );
    }

    #[test]
    fn next_release_shows_bundled_chinese_without_the_previous_pack() {
        let shipped: Value = serde_json::from_str(&bundled_json("zh")).unwrap();
        assert!(shipped["ui"].is_object() && shipped["server"].is_object());

        let next_release = r#"{"ui":{"发送":"发出"},"server":{"已用 {0} 个":"使用了 {0} 个"}}"#;
        let words = Words::from_json("zh", next_release, None);
        assert_eq!(words.ui("发送"), Some("发出"));
        assert_eq!(server_text(&words, "已用 3 个"), "使用了 3 个");
        assert_eq!(words.ui("其他原文"), None);

        let pack = serde_json::json!({"zh": {"ui": {"发送": "立即发送"}}});
        let words = Words::from_json("zh", next_release, Some(&pack));
        assert_eq!(words.ui("发送"), Some("立即发送"));
        assert_eq!(words.ui["发送"], "发出");
        assert_eq!(server_text(&words, "已用 3 个"), "使用了 3 个");
    }

    #[test]
    fn region_parser_handles_bcp47_posix_extensions_and_overrides() {
        assert_eq!(region_from_tag("en_GB.UTF-8").as_deref(), Some("GB"));
        assert_eq!(region_from_tag("en_UK.UTF-8").as_deref(), Some("UK"));
        assert_eq!(region_from_tag("zh-Hans-CN").as_deref(), Some("CN"));
        assert_eq!(region_from_tag("de-DE@euro").as_deref(), Some("DE"));
        assert_eq!(region_from_tag("en-US").as_deref(), Some("US"));
        assert_eq!(region_from_tag("en-US-u-rg-dezzzz").as_deref(), Some("DE"));
        assert_eq!(region_from_tag("en_US@rg=gbzzzz").as_deref(), Some("GB"));
        // Extensions, charsets, UN M.49 regions, and POSIX C must never invent a false region.
        assert_eq!(region_from_tag("C"), None);
        assert_eq!(region_from_tag("POSIX"), None);
        assert_eq!(region_from_tag("de-u-ca-gregory"), None);
        assert_eq!(region_from_tag("fr-u-hc-h23"), None);
        assert_eq!(region_from_tag("en-150-u-ca-gregory"), None);
        assert_eq!(region_from_tag("de.EUC-JP"), None);
        assert_eq!(region_from_tag("fr@ab"), None);
    }

    #[test]
    fn ios_explains_every_system_permission_in_every_app_language() {
        let ios_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../client-rune/ios");
        if !ios_dir.is_dir() {
            // Proprietary iOS shell is stripped in the Personal Open-Source Edition.
            return;
        }
        let plist = std::fs::read_to_string(ios_dir.join("Genmubot/Info.plist")).unwrap();
        let catalog: Value = serde_json::from_str(
            &std::fs::read_to_string(ios_dir.join("Genmubot/InfoPlist.xcstrings")).unwrap(),
        )
        .unwrap();
        let keys: Vec<_> = plist
            .split("<key>")
            .filter_map(|entry| entry.split_once("</key>"))
            .map(|(key, _)| key)
            .filter(|key| key.ends_with("UsageDescription"))
            .collect();
        assert!(!keys.is_empty());
        for (locale, _) in LANGUAGES {
            let apple = match locale {
                "zh" => "zh-Hans",
                "pt" => "pt-BR",
                other => other,
            };
            for key in &keys {
                let unit = &catalog["strings"][*key]["localizations"][apple]["stringUnit"];
                assert_eq!(unit["state"], "translated", "{apple}: {key}");
                assert!(
                    unit["value"]
                        .as_str()
                        .is_some_and(|text| !text.trim().is_empty()),
                    "{apple}: {key}"
                );
            }
        }
    }

    /// Every locale JSON file has zero duplicate keys
    /// in raw JSON text (which `serde_json` silently overwrites!) and exact key-set parity
    /// across all non-`zh` locales against `en.json`.
    #[test]
    fn locale_json_files_have_no_raw_duplicate_keys_and_exact_key_parity() {
        /// Walks a flat JSON object (`"ui"` or `"server"`) and returns its keys in raw file order.
        fn raw_object_keys(section: &str) -> Vec<String> {
            let mut keys = Vec::new();
            let bytes = section.as_bytes();
            let mut i = 0;
            let mut depth = 0usize;
            while i < bytes.len() {
                match bytes[i] {
                    b'{' => {
                        depth += 1;
                        i += 1;
                    }
                    b'}' => {
                        depth = depth.saturating_sub(1);
                        i += 1;
                    }
                    b'"' => {
                        let start = i;
                        i += 1;
                        let mut esc = false;
                        while i < bytes.len() {
                            if esc {
                                esc = false;
                            } else if bytes[i] == b'\\' {
                                esc = true;
                            } else if bytes[i] == b'"' {
                                i += 1;
                                break;
                            }
                            i += 1;
                        }
                        let raw_str = &section[start..i];
                        let mut j = i;
                        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                            j += 1;
                        }
                        if depth == 2 && j < bytes.len() && bytes[j] == b':' {
                            let decoded: String =
                                serde_json::from_str(raw_str).expect("valid JSON string key");
                            keys.push(decoded);
                        }
                    }
                    _ => i += 1,
                }
            }
            keys
        }

        let en_ui: std::collections::BTreeSet<String> =
            dictionary("en", "ui").into_keys().collect();
        let en_server: std::collections::BTreeSet<String> =
            dictionary("en", "server").into_keys().collect();

        for (code, _) in LANGUAGES {
            let raw = bundled_json(code);
            let parsed: Value = serde_json::from_str(&raw).unwrap();
            let ui_len = parsed["ui"].as_object().unwrap().len();
            let server_len = parsed["server"].as_object().unwrap().len();
            let raw_keys = raw_object_keys(&raw);
            assert_eq!(
                raw_keys.len(),
                ui_len + server_len,
                "{code}.json contains duplicate keys (raw={} vs parsed={})",
                raw_keys.len(),
                ui_len + server_len
            );
            if code != "zh" {
                let ui: std::collections::BTreeSet<String> =
                    dictionary(code, "ui").into_keys().collect();
                let server: std::collections::BTreeSet<String> =
                    dictionary(code, "server").into_keys().collect();
                assert_eq!(ui, en_ui, "{code}.json ui keys diverge from en.json");
                assert_eq!(
                    server, en_server,
                    "{code}.json server keys diverge from en.json"
                );
            }
        }
    }

    #[test]
    fn compiled_templates_match_prefix_wildcard_lazy_and_edge_cases() {
        let json = r#"{
            "ui": {"发送": "Send"},
            "server": {
                "精确匹配": "Exact match",
                "已用 {0}，剩 {1}": "Used {0}, left {1}",
                "{0} 个文件已上传": "{0} files uploaded",
                "路径 {0}/{1}/{2}": "Path {0}/{1}/{2}"
            }
        }"#;
        let words = Words::from_json("en", json, None);
        assert!(words.templates_by_first.contains_key(&'已'));
        assert!(words.templates_by_first.contains_key(&'路'));
        assert_eq!(words.wildcard_templates.len(), 1);

        // Exact server & UI hits
        assert_eq!(server_text(&words, "精确匹配"), "Exact match");
        assert_eq!(server_text(&words, "发送"), "Send");
        assert_eq!(server_text(&words, ""), "");

        // Prefix-bucketed templates (lazy multi-placeholder & CJK)
        assert_eq!(server_text(&words, "已用 3，剩 7"), "Used 3, left 7");
        assert_eq!(
            server_text(&words, "已用 1，剩 2，剩 3"),
            "Used 1, left 2，剩 3"
        );
        assert_eq!(server_text(&words, "已用 ，剩 7"), "已用 ，剩 7");
        assert_eq!(server_text(&words, "已用 3，剩 "), "已用 3，剩 ");
        assert_eq!(server_text(&words, "路径 a/b/c/d"), "Path a/b/c/d");

        // Wildcard-bucketed templates (starting with {0})
        assert_eq!(server_text(&words, "42 个文件已上传"), "42 files uploaded");
        assert_eq!(server_text(&words, " 个文件已上传"), " 个文件已上传");
        assert_eq!(matches("{0}{1}", "a"), None);
        assert_eq!(matches("{0}{1}", "ab"), Some(vec!["a".into(), "b".into()]));

        // update_error fast-path still covers 'G' and 'T' prefixes
        assert_eq!(
            update_error("Genmubot must run from its app bundle to update"),
            Some("Genmubot 需要从应用程序包运行才能更新")
        );
        assert_eq!(
            update_error("The update could not be installed"),
            Some("更新没能装上")
        );
        assert_eq!(update_error("发送"), None);

        // Recursive value translation translates only server_words keys
        let mut payload = serde_json::json!({
            "message": "已用 3，剩 7",
            "title": "42 个文件已上传",
            "ignored": "已用 3，剩 7",
            "nested": [{"error": "精确匹配", "text": "精确匹配"}]
        });
        translate_value_with(&mut payload, &words, &["message", "title", "error"]);
        assert_eq!(payload["message"], "Used 3, left 7");
        assert_eq!(payload["title"], "42 files uploaded");
        assert_eq!(payload["ignored"], "已用 3，剩 7");
        assert_eq!(payload["nested"][0]["error"], "Exact match");
        assert_eq!(payload["nested"][0]["text"], "精确匹配");
    }

    static GLOBAL_I18N_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct GlobalI18nGuard {
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    impl GlobalI18nGuard {
        fn lock(reset_words: bool) -> Self {
            let lock = GLOBAL_I18N_TEST_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            clear_overlays_for_test();
            overlay(None);
            if reset_words {
                let mut guard = LOCALIZATION.write().unwrap();
                guard.words = None;
                bump_epoch();
            }
            Self { _lock: lock }
        }
    }

    impl Drop for GlobalI18nGuard {
        fn drop(&mut self) {
            overlay(None);
            clear_overlays_for_test();
        }
    }

    #[test]
    fn overlay_registered_before_set_language_translates_ui_and_server_templates() {
        let _guard = GlobalI18nGuard::lock(true);

        register_overlay(
            "en",
            r#"{
                "ui": {
                    "企业工作台": "Enterprise Workspace",
                    "企业席位 {0}": "Enterprise seats {0}"
                },
                "server": {
                    "企业认证失败": "Enterprise authentication failed",
                    "企业配额已用 {0}/{1}": "Enterprise quota used {0}/{1}",
                    "{0} 个企业成员待审批": "{0} enterprise members pending approval"
                }
            }"#,
        );
        // Registration before init/set_language does not eagerly load dictionaries.
        assert!(LOCALIZATION.read().unwrap().words.is_none());

        set_language("en");

        assert_eq!(t("企业工作台", &[]), "Enterprise Workspace");
        assert_eq!(t("企业席位 {0}", &["12"]), "Enterprise seats 12");
        assert_eq!(bundled_t("企业工作台", &[]), "Enterprise Workspace");
        // Untouched core keys continue to work.
        assert_eq!(t("发送", &[]), dictionary("en", "ui")["发送"]);

        assert_eq!(t_server("企业认证失败"), "Enterprise authentication failed");
        assert_eq!(t_server("企业配额已用 8/10"), "Enterprise quota used 8/10");
        assert_eq!(
            t_server("5 个企业成员待审批"),
            "5 enterprise members pending approval"
        );

        let mut payload = serde_json::json!({
            "error": "企业配额已用 8/10",
            "message": "5 个企业成员待审批",
            "ignored": "企业认证失败"
        });
        translate_server_value(&mut payload, &["error", "message"]);
        assert_eq!(payload["error"], "Enterprise quota used 8/10");
        assert_eq!(payload["message"], "5 enterprise members pending approval");
        assert_eq!(payload["ignored"], "企业认证失败");
    }

    #[test]
    fn overlay_registered_after_set_language_updates_active_words_immediately() {
        let _guard = GlobalI18nGuard::lock(false);

        set_language("en");
        let core_send = dictionary("en", "ui")["发送"].clone();
        let core_new = dictionary("en", "ui")["+ 新建"].clone();
        let core_plugin_err = fill(
            &dictionary("en", "server")["所选插件不可用或未授权：{0}"],
            &["alpha"],
        );
        assert_eq!(t("发送", &[]), core_send);
        assert_eq!(t_server("所选插件不可用或未授权：alpha"), core_plugin_err);

        register_overlay(
            "en",
            r#"{
                "ui": {
                    "发送": "Dispatch",
                    "企业审计日志": "Enterprise Audit Log"
                },
                "server": {
                    "所选插件不可用或未授权：{0}": "Enterprise policy blocked plugin: {0}",
                    "同步 {0} 条审计记录失败": "Failed to sync {0} audit records",
                    "{0} 策略已过期": "{0} policy expired"
                }
            }"#,
        );

        // Active dictionary updates immediately without calling set_language again.
        assert_eq!(t("发送", &[]), "Dispatch");
        assert_eq!(bundled_t("发送", &[]), "Dispatch");
        assert_eq!(t("企业审计日志", &[]), "Enterprise Audit Log");
        // Untouched core keys stay intact.
        assert_eq!(t("+ 新建", &[]), core_new);
        // Overridden and new {0} server templates work immediately (stale templates replaced).
        assert_eq!(
            t_server("所选插件不可用或未授权：alpha"),
            "Enterprise policy blocked plugin: alpha"
        );
        assert_eq!(
            t_server("同步 14 条审计记录失败"),
            "Failed to sync 14 audit records"
        );
        assert_eq!(t_server("SSO 策略已过期"), "SSO policy expired");

        let mut payload = serde_json::json!({
            "error": "所选插件不可用或未授权：alpha",
            "detail": "同步 14 条审计记录失败"
        });
        translate_server_value(&mut payload, &["error", "detail"]);
        assert_eq!(payload["error"], "Enterprise policy blocked plugin: alpha");
        assert_eq!(payload["detail"], "Failed to sync 14 audit records");

        // Clearing overlays restores core keys and core templates cleanly.
        clear_overlays_for_test();
        assert_eq!(t("发送", &[]), core_send);
        assert_eq!(t("企业审计日志", &[]), "企业审计日志");
        assert_eq!(t_server("所选插件不可用或未授权：alpha"), core_plugin_err);
    }

    #[test]
    fn multiple_overlays_merge_in_order_and_survive_locale_switches() {
        let _guard = GlobalI18nGuard::lock(true);

        register_overlay(
            "en",
            r#"{
                "ui": {
                    "企业开关": "Enterprise Toggle v1",
                    "仅第一层": "Layer 1 Only"
                },
                "server": {
                    "组织 {0} 已冻结": "Org {0} frozen (v1)",
                    "仅一层服务 {0}": "Layer 1 server {0}"
                }
            }"#,
        );
        register_overlay(
            "en",
            r#"{
                "ui": {
                    "企业开关": "Enterprise Toggle v2",
                    "仅第二层": "Layer 2 Only"
                },
                "server": {
                    "组织 {0} 已冻结": "Org {0} frozen (v2)"
                }
            }"#,
        );
        register_overlay(
            "ja",
            r#"{
                "ui": {
                    "企业开关": "エンタープライズ切替"
                },
                "server": {
                    "组织 {0} 已冻结": "組織 {0} は凍結されました"
                }
            }"#,
        );
        register_overlay(
            "zh-TW",
            r#"{
                "ui": {
                    "企业开关": "企業開關"
                }
            }"#,
        );
        // Unsupported locale codes must be ignored rather than polluting English.
        register_overlay(
            "xx-YY",
            r#"{
                "ui": {
                    "发送": "Corrupted"
                }
            }"#,
        );

        set_language("en");
        assert_eq!(t("企业开关", &[]), "Enterprise Toggle v2");
        assert_eq!(t("仅第一层", &[]), "Layer 1 Only");
        assert_eq!(t("仅第二层", &[]), "Layer 2 Only");
        assert_eq!(t("发送", &[]), dictionary("en", "ui")["发送"]);
        assert_eq!(t_server("组织 acme 已冻结"), "Org acme frozen (v2)");
        assert_eq!(t_server("仅一层服务 9"), "Layer 1 server 9");

        // Switch en -> ja: ja overlay applies, en overlay does not bleed through.
        set_language("ja");
        assert_eq!(t("企业开关", &[]), "エンタープライズ切替");
        assert_eq!(t("仅第一层", &[]), "仅第一层");
        assert_eq!(t("发送", &[]), dictionary("ja", "ui")["发送"]);
        assert_eq!(t_server("组织 acme 已冻结"), "組織 acme は凍結されました");

        // Switch ja -> zh-Hant: "zh-TW" registration normalized to "zh-Hant".
        set_language("zh-Hant");
        assert_eq!(t("企业开关", &[]), "企業開關");

        // Switch back -> en: both en overlays remain intact in registration order.
        set_language("en");
        assert_eq!(t("企业开关", &[]), "Enterprise Toggle v2");
        assert_eq!(t("仅第一层", &[]), "Layer 1 Only");
        assert_eq!(t("仅第二层", &[]), "Layer 2 Only");
        assert_eq!(t_server("组织 acme 已冻结"), "Org acme frozen (v2)");
        assert_eq!(t_server("仅一层服务 9"), "Layer 1 server 9");
    }

    #[test]
    fn registered_overlays_compose_under_hot_text_pack() {
        let mut state = Localization::new();
        state.register_overlay(
            "en",
            r#"{
                "ui": {
                    "企业按钮": "Enterprise Button",
                    "企业标题": "Enterprise Title"
                },
                "server": {
                    "企业提示 {0}": "Enterprise notice {0}"
                }
            }"#,
        );
        state.init("en");
        assert_eq!(
            state.words.as_ref().unwrap().ui("企业按钮"),
            Some("Enterprise Button")
        );

        // Hot text pack overrides registered overlay in ui(), while registered overlay stays in bundled ui map.
        state.overlay(Some(serde_json::json!({
            "en": {
                "ui": {"企业按钮": "Hot Enterprise Button"},
                "server": {"企业提示 {0}": "Hot notice {0}"}
            }
        })));
        let words = state.words.as_ref().unwrap();
        assert_eq!(words.ui("企业按钮"), Some("Hot Enterprise Button"));
        assert_eq!(
            words.ui.get("企业按钮").map(String::as_str),
            Some("Enterprise Button")
        );
        assert_eq!(words.ui("企业标题"), Some("Enterprise Title"));
        assert_eq!(server_text(words, "企业提示 3"), "Hot notice 3");

        // Registering another overlay while a hot text pack is active keeps the hot pack on top.
        state.register_overlay(
            "en",
            r#"{
                "ui": {
                    "企业按钮": "Enterprise Button v2",
                    "企业脚注": "Enterprise Footer"
                }
            }"#,
        );
        let words = state.words.as_ref().unwrap();
        assert_eq!(words.ui("企业按钮"), Some("Hot Enterprise Button"));
        assert_eq!(
            words.ui.get("企业按钮").map(String::as_str),
            Some("Enterprise Button v2")
        );
        assert_eq!(words.ui("企业脚注"), Some("Enterprise Footer"));

        // Removing the hot text pack reveals the registered overlays underneath.
        state.overlay(None);
        let words = state.words.as_ref().unwrap();
        assert_eq!(words.ui("企业按钮"), Some("Enterprise Button v2"));
        assert_eq!(words.ui("企业脚注"), Some("Enterprise Footer"));
        assert_eq!(server_text(words, "企业提示 3"), "Enterprise notice 3");
    }

    #[test]
    fn single_pass_fill_and_lockfree_cow_lookups_preserve_semantics() {
        assert_eq!(fill("hello world", &[]), "hello world");
        assert_eq!(fill("plain text", &["a", "b"]), "plain text");
        assert_eq!(fill("{0} -> {1} ({0})", &["A", "B"]), "A -> B (A)");
        assert_eq!(fill("{0} {9} {bad} {", &["ok"]), "ok {9} {bad} {");
        // Single-pass avoids re-expanding placeholder syntax inside user-provided values.
        assert_eq!(fill("{0} and {1}", &["{1}", "real"]), "{1} and real");

        let _guard = GlobalI18nGuard::lock(false);
        set_language("zh");
        let borrowed = t_cow("未翻译的原文标题");
        assert!(matches!(borrowed, Cow::Borrowed("未翻译的原文标题")));
        set_language("en");
        let translated = t_cow("发送");
        assert!(matches!(translated, Cow::Owned(_)));
        assert_eq!(translated.as_ref(), t("发送", &[]));
        let with_len = with_t("发送", str::len);
        assert_eq!(with_len, translated.len());
    }

    #[test]
    fn lazy_overlay_loader_only_invokes_for_active_language() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static EN_LOADS: AtomicUsize = AtomicUsize::new(0);
        static JA_LOADS: AtomicUsize = AtomicUsize::new(0);

        fn load_en() -> Cow<'static, str> {
            EN_LOADS.fetch_add(1, Ordering::SeqCst);
            Cow::Owned(r#"{"ui":{"懒加载键":"Lazy EN"}}"#.to_owned())
        }
        fn load_ja() -> Cow<'static, str> {
            JA_LOADS.fetch_add(1, Ordering::SeqCst);
            Cow::Owned(r#"{"ui":{"懒加载键":"Lazy JA"}}"#.to_owned())
        }

        let mut state = Localization::new();
        state.register_overlay_source("en", OverlaySource::Lazy(load_en));
        state.register_overlay_source("ja", OverlaySource::Lazy(load_ja));
        // Registration alone must not inflate any locale.
        assert_eq!(EN_LOADS.load(Ordering::SeqCst), 0);
        assert_eq!(JA_LOADS.load(Ordering::SeqCst), 0);

        state.init("zh");
        assert_eq!(EN_LOADS.load(Ordering::SeqCst), 0);
        assert_eq!(JA_LOADS.load(Ordering::SeqCst), 0);

        state.set_language("ja");
        assert_eq!(EN_LOADS.load(Ordering::SeqCst), 0);
        assert_eq!(JA_LOADS.load(Ordering::SeqCst), 1);
        assert_eq!(
            state.words.as_ref().unwrap().ui("懒加载键"),
            Some("Lazy JA")
        );

        state.set_language("en");
        assert_eq!(EN_LOADS.load(Ordering::SeqCst), 1);
        assert_eq!(
            state.words.as_ref().unwrap().ui("懒加载键"),
            Some("Lazy EN")
        );
    }
}
