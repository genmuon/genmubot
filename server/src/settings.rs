//! What this machine is, and the settings that belong to it rather than to one client.
use super::*;

pub fn init(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS app_settings(key TEXT PRIMARY KEY,value TEXT NOT NULL);",
    )
}
/// Off until the owner turns it on: it changes when this computer may sleep.
pub fn keep_awake(c: &Connection) -> bool {
    c.query_row(
        "SELECT value FROM app_settings WHERE key='keep_awake'",
        [],
        |r| r.get::<_, String>(0),
    )
    .is_ok_and(|value| value == "1")
}
/// On until the owner turns it off: every other device of the account connects to the primary.
pub fn stay_online(c: &Connection) -> bool {
    c.prepare_cached("SELECT value FROM app_settings WHERE key='stay_online'")
        .and_then(|mut q| q.query_row([], |r| r.get::<_, String>(0)))
        .map_or(true, |value| value != "0")
}
/// Keeps a desktop primary out of idle sleep while it runs on mains power (`caffeinate -s`
/// holds nothing on battery), for as long as the owner leaves Keep the primary server online on.
/// The display still sleeps, and closing a laptop's lid still does. caffeinate ends with this
/// process.
/// Known limit: the setting is read every 30 seconds, a channel from `patch` if that feels slow.
#[cfg(target_os = "macos")]
pub fn spawn_stay_online(a: App) {
    tokio::spawn(async move {
        let mut awake = Awake::default();
        loop {
            let want = stay_online(&a.read_db());
            awake.hold(want);
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        }
    });
}
#[cfg(target_os = "macos")]
#[derive(Default)]
pub struct Awake(Option<std::process::Child>);
#[cfg(target_os = "macos")]
impl Awake {
    pub fn hold(&mut self, want: bool) {
        let running = self
            .0
            .as_mut()
            .is_some_and(|child| matches!(child.try_wait(), Ok(None)));
        if !want || !running {
            if let Some(mut child) = self.0.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        if want && self.0.is_none() {
            self.0 = std::process::Command::new("caffeinate")
                .args(["-s", "-w", &std::process::id().to_string()])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .ok();
        }
    }
}
/// The owner's default provider, else the main Bot's.
pub fn default_provider(c: &Connection) -> rusqlite::Result<Option<String>> {
    c.query_row(
        "SELECT COALESCE((SELECT value FROM app_settings WHERE key='default_provider'),(SELECT b.provider FROM bots b JOIN bot_metadata m ON m.bot_id=b.id WHERE m.is_main=1))",
        [],
        |r| r.get(0),
    )
}
/// The main Bot's API vendor, unless the owner chose a default provider.
pub fn default_vendor(c: &Connection) -> rusqlite::Result<Option<String>> {
    c.query_row(
        "SELECT (SELECT m.vendor FROM bot_metadata m
            WHERE m.is_main=1 AND m.deleted_at IS NULL AND m.vendor<>''
              AND NOT EXISTS(SELECT 1 FROM app_settings WHERE key='default_provider' AND value<>''))",
        [],
        |r| r.get(0),
    )
}
/// The same on every device. Without one the owner is the letter the app gives them.
pub fn owner_avatar(c: &Connection) -> Option<String> {
    c.query_row(
        "SELECT value FROM app_settings WHERE key='owner_avatar' AND value<>''",
        [],
        |r| r.get(0),
    )
    .ok()
}
/// What money is shown in, everywhere: the owner's pages and what the bots write.
pub const CURRENCIES: [&str; 3] = ["USD", "JPY", "CNY"];
pub fn currency(c: &Connection) -> String {
    c.query_row(
        "SELECT value FROM app_settings WHERE key='currency'",
        [],
        |r| r.get::<_, String>(0),
    )
    .ok()
    .filter(|code| CURRENCIES.contains(&code.as_str()))
    .unwrap_or_else(|| "USD".into())
}
/// Cloudflare's own trace page on our domain: says which country the request came from.
#[cfg(not(test))]
const WHERE_URL: &str = "https://genmubot.com/cdn-cgi/trace";
const LOCATE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1);
// ISO 3166-1 alpha-2, from tzdb's public-domain iso3166.tab. Cloudflare's XX (unknown)
// and T1 (Tor) do not identify a country.
const COUNTRY_CODES: &str =
    "AD AE AF AG AI AL AM AO AQ AR AS AT AU AW AX AZ BA BB BD BE BF BG BH BI BJ \
    BL BM BN BO BQ BR BS BT BV BW BY BZ CA CC CD CF CG CH CI CK CL CM CN CO CR \
    CU CV CW CX CY CZ DE DJ DK DM DO DZ EC EE EG EH ER ES ET FI FJ FK FM FO FR \
    GA GB GD GE GF GG GH GI GL GM GN GP GQ GR GS GT GU GW GY HK HM HN HR HT HU \
    ID IE IL IM IN IO IQ IR IS IT JE JM JO JP KE KG KH KI KM KN KP KR KW KY KZ \
    LA LB LC LI LK LR LS LT LU LV LY MA MC MD ME MF MG MH MK ML MM MN MO MP MQ \
    MR MS MT MU MV MW MX MY MZ NA NC NE NF NG NI NL NO NP NR NU NZ OM PA PE PF \
    PG PH PK PL PM PN PR PS PT PW PY QA RE RO RS RU RW SA SB SC SD SE SG SH SI \
    SJ SK SL SM SN SO SR SS ST SV SX SY SZ TC TD TF TG TH TJ TK TL TM TN TO TR \
    TT TV TW TZ UA UG UM US UY UZ VA VC VE VG VI VN VU WF WS YE YT ZA ZM ZW";

/// Mainland China pays in yuan, Japan in yen, other known countries in dollars.
fn currency_of(trace: &str) -> Option<&'static str> {
    let mut locations = trace.lines().filter_map(|line| line.strip_prefix("loc="));
    let country = locations.next()?;
    if locations.next().is_some() {
        return None;
    }
    match country {
        "JP" => Some("JPY"),
        "CN" => Some("CNY"),
        code if COUNTRY_CODES
            .split_ascii_whitespace()
            .any(|known| known == code) =>
        {
            Some("USD")
        }
        _ => None,
    }
}

async fn locate_currency(url: &str) -> Option<&'static str> {
    let reply = crate::http_client::shared()
        .get(url)
        .timeout(LOCATE_TIMEOUT)
        .send()
        .await
        .ok()?;
    let content_type = reply
        .headers()
        .get(reqwest::header::CONTENT_TYPE)?
        .to_str()
        .ok()?;
    if !reply.status().is_success()
        || !content_type
            .split(';')
            .next()?
            .trim()
            .eq_ignore_ascii_case("text/plain")
    {
        return None;
    }
    currency_of(&reply.text().await.ok()?)
}

/// Resolve before the first bootstrap quote, sharing one attempt across devices. On failure the
/// snapshot uses USD without saving it; it can try again when the server next starts.
pub async fn place_currency(a: &App) {
    let chosen = a
        .read_db()
        .prepare_cached("SELECT 1 FROM app_settings WHERE key='currency'")
        .and_then(|mut q| q.exists([]))
        .unwrap_or(false);
    if chosen {
        return;
    }
    #[cfg(test)]
    let Some(url) = a.currency_trace_url.as_deref() else {
        return;
    };
    #[cfg(not(test))]
    let url = WHERE_URL;
    a.currency_placed
        .get_or_init(|| async {
            if let Some(code) = locate_currency(url).await {
                // A user can still save a choice while the request is in flight.
                let inserted =
                    a.db.lock()
                        .unwrap()
                        .execute(
                            "INSERT OR IGNORE INTO app_settings(key,value) VALUES('currency',?1)",
                            [code],
                        )
                        .unwrap_or(0);
                if inserted > 0 {
                    a.sync.bump_boot();
                }
            }
        })
        .await;
}
/// Monotonic epoch bumped whenever `"language"` is written to `app_settings`, so per-`App`
/// cached language lookups invalidate cleanly across all write paths (including transactions
/// that may roll back and direct test calls on a raw `Connection`).
static LANGUAGE_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn language_epoch() -> u64 {
    LANGUAGE_EPOCH.load(std::sync::atomic::Ordering::Acquire)
}

/// The language the owner picked in the app, as the app last said it. None until it has.
pub fn language(c: &Connection) -> Option<(&'static str, &'static str)> {
    let code: String = c
        .query_row(
            "SELECT value FROM app_settings WHERE key='language'",
            [],
            |r| r.get(0),
        )
        .ok()?;
    LANGUAGES.iter().find(|(c, _)| *c == code).copied()
}
/// The owner's pick. Seed files nobody has written to follow it.
pub fn set_language(c: &Connection, code: &str) -> rusqlite::Result<()> {
    set(c, "language", code)?;
    memory::localize(c, code)
}
/// The app's languages, as the app names them, with what to call each in a note to a bot.
pub const LANGUAGES: [(&str, &str); 15] = [
    ("zh", "简体中文"),
    ("zh-Hant", "繁体中文"),
    ("ja", "日语"),
    ("en", "英语"),
    ("ko", "韩语"),
    ("es", "西班牙语"),
    ("fr", "法语"),
    ("de", "德语"),
    ("it", "意大利语"),
    ("pt", "葡萄牙语"),
    ("ru", "俄语"),
    ("tr", "土耳其语"),
    ("nl", "荷兰语"),
    ("pl", "波兰语"),
    ("id", "印尼语"),
];
/// The preferred supported language on a browser request (including language-region tags).
pub fn browser_language(headers: &HeaderMap) -> &'static str {
    let header = headers
        .get(axum::http::header::ACCEPT_LANGUAGE)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");
    preferred_language(header).unwrap_or("en")
}

pub fn preferred_language(header: &str) -> Option<&'static str> {
    let mut best = (0.0_f32, None);
    for range in header.split(',') {
        let mut fields = range.trim().split(';');
        let tag = fields
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let quality = fields.next().map_or(1.0, |q| {
            q.trim()
                .strip_prefix("q=")
                .and_then(|q| q.parse().ok())
                .unwrap_or(0.0)
        });
        if quality <= best.0 || !(0.0..=1.0).contains(&quality) {
            continue;
        }
        let mut parts = tag.split('-');
        let base = parts.next().unwrap_or_default();
        let locale = if base == "zh" {
            match parts.next() {
                Some("hant" | "tw" | "hk" | "mo") => "zh-Hant",
                _ => "zh",
            }
        } else if let Some(&(code, _)) = LANGUAGES.iter().find(|(code, _)| *code == base) {
            code
        } else {
            continue;
        };
        best = (quality, Some(locale));
    }
    best.1
}

static EXTRA_WORDS: std::sync::OnceLock<&'static [(&'static str, &'static [u8])]> =
    std::sync::OnceLock::new();

/// Registers an extension's own dictionaries, one `(language code, packed <language>.json)` per
/// language: the words only it shows, its server's sentences, and its Chinese copy overrides.
/// Codes are the app's ([`LANGUAGES`], e.g. "zh-Hant"), and each file has the shape of
/// `shared/locales/<code>.json` (`{"ui": {...}, "server": {...}}`), packed by `packed::pack_bytes`.
pub fn register_extra_words(files: &'static [(&'static str, &'static [u8])]) {
    let _ = EXTRA_WORDS.set(files);
}

pub(crate) fn has_extra_words() -> bool {
    EXTRA_WORDS.get().is_some()
}

/// The registered extension dictionary for `language`, opened once when something first reads that
/// language, like [`dictionary`]. Null when there is none.
pub(crate) fn extra_words(language: &str) -> &'static Value {
    static EXTRA_OPENED: [std::sync::OnceLock<Value>; LANGUAGES.len()] =
        [const { std::sync::OnceLock::new() }; LANGUAGES.len()];
    let file = EXTRA_WORDS
        .get()
        .and_then(|files| files.iter().find(|(code, _)| *code == language));
    let at = LANGUAGES.iter().position(|(code, _)| *code == language);
    let (Some((_, packed)), Some(at)) = (file, at) else {
        return &Value::Null;
    };
    EXTRA_OPENED[at].get_or_init(|| {
        serde_json::from_str(&crate::packed::open(packed)).expect("extension dictionary")
    })
}

/// The page and the app use the same words. The source language also has a few copy overrides.
pub fn translated<'a>(locale: &str, part: &str, key: &'a str) -> &'a str {
    [dictionary(locale), extra_words(locale)]
        .into_iter()
        .find_map(|words| {
            words[part][key]
                .as_str()
                .or_else(|| words["ui"][key].as_str())
        })
        .unwrap_or(key)
}
/// [`translated`] for a sentence of the server's with its blanks filled in, for readers that have
/// no dictionary of their own.
pub fn translated_line(locale: &str, line: &str) -> String {
    let whole = translated(locale, "server", line);
    if whole != line {
        return whole.to_owned();
    }
    [dictionary(locale), extra_words(locale)]
        .into_iter()
        .filter_map(|words| words["server"].as_object())
        .flatten()
        .filter(|(key, _)| key.contains("{0}"))
        .filter_map(|(key, words)| Some((key.len(), filled(key, words.as_str()?, line)?)))
        // A key that is mostly blanks fits other lines too: the one that says the most is meant.
        .max_by_key(|(said, _)| *said)
        .map_or_else(|| line.to_owned(), |(_, line)| line)
}
/// `words` with what stands in `line` at the blanks of `key`, or None when `line` is not `key`.
fn filled(key: &str, words: &str, line: &str) -> Option<String> {
    // A last blank runs to the end of the line.
    let (key, line) = (format!("{key}\0"), format!("{line}\0"));
    let mut parts = key.split(['{', '}']);
    let mut rest = line.strip_prefix(parts.next()?)?;
    let mut values = HashMap::new();
    while let (Some(blank), Some(after)) = (parts.next(), parts.next()) {
        let (value, left) = rest.split_once(after)?;
        if value.is_empty() {
            return None;
        }
        values.insert(blank, value);
        rest = left;
    }
    // All in one go: a value may look like a blank itself.
    words
        .split(['{', '}'])
        .enumerate()
        .map(|(at, part)| match at % 2 {
            0 => Some(part),
            _ => values.get(part).copied(),
        })
        .collect()
}
/// The dictionary the apps show a language with; Chinese reads its keys as they are.
pub fn dictionary(language: &str) -> &'static Value {
    // Each is opened once, when something first reads that language.
    static OPENED: [std::sync::OnceLock<Value>; LANGUAGES.len()] =
        [const { std::sync::OnceLock::new() }; LANGUAGES.len()];
    let Some(at) = LANGUAGES.iter().position(|(code, _)| *code == language) else {
        return &Value::Null;
    };
    OPENED[at].get_or_init(|| {
        let text = match language {
            "en" => crate::packed!("en.json"),
            "ja" => crate::packed!("ja.json"),
            "zh-Hant" => crate::packed!("zh-Hant.json"),
            "ko" => crate::packed!("ko.json"),
            "es" => crate::packed!("es.json"),
            "fr" => crate::packed!("fr.json"),
            "de" => crate::packed!("de.json"),
            "it" => crate::packed!("it.json"),
            "pt" => crate::packed!("pt.json"),
            "ru" => crate::packed!("ru.json"),
            "tr" => crate::packed!("tr.json"),
            "nl" => crate::packed!("nl.json"),
            "pl" => crate::packed!("pl.json"),
            "id" => crate::packed!("id.json"),
            "zh" => include_str!("../../shared/locales/zh.json").into(),
            _ => unreachable!(),
        };
        serde_json::from_str(&text).expect("bundled dictionary")
    })
}
/// Units of each currency to a dollar. Known limit: fixed figures for when the rates can't be
/// fetched; a few percent out is fine for showing what something roughly costs.
const FALLBACK_RATES: &str = r#"{"USD":1,"JPY":155,"CNY":7}"#;
const RATES_URL: &str = "https://api.frankfurter.dev/v1/latest?base=USD&symbols=JPY,CNY";
fn read_rates(text: &str) -> Option<Value> {
    let rates = serde_json::from_str::<Value>(text).ok()?["rates"].take();
    let (jpy, cny) = (rates["JPY"].as_f64()?, rates["CNY"].as_f64()?);
    Some(json!({"USD": 1, "JPY": jpy, "CNY": cny}))
}
/// The European Central Bank's figures, by way of Frankfurter, at most once a day. Asked for in
/// the background: the page never waits on it, and the last figures stand meanwhile.
pub fn rates(a: &App, c: &Connection) -> Value {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let kept = c
        .query_row(
            "SELECT value FROM app_settings WHERE key='rates'",
            [],
            |r| r.get::<_, String>(0),
        )
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok());
    let fresh = kept
        .as_ref()
        .is_some_and(|kept| now.saturating_sub(kept["at"].as_u64().unwrap_or(0)) < 86_400);
    if !fresh
        && !a.hooks.test()
        && !a
            .rates_refreshing
            .swap(true, std::sync::atomic::Ordering::SeqCst)
    {
        let a = a.clone();
        let stale = kept.as_ref().map_or_else(
            || serde_json::from_str(FALLBACK_RATES).unwrap(),
            |kept| kept["rates"].clone(),
        );
        tokio::spawn(async move {
            let fetched = async {
                read_rates(
                    &crate::http_client::shared()
                        .get(RATES_URL)
                        .timeout(std::time::Duration::from_secs(10))
                        .send()
                        .await
                        .ok()?
                        .text()
                        .await
                        .ok()?,
                )
            }
            .await;
            // Offline, the last figures stand and it asks again in an hour.
            let kept = match fetched {
                Some(rates) => json!({"at": now, "rates": rates}),
                None => json!({"at": now - 86_400 + 3_600, "rates": stale}),
            };
            if set(&a.db(), "rates", &kept.to_string()).is_ok() {
                a.sync.bump_boot();
            }
            a.rates_refreshing
                .store(false, std::sync::atomic::Ordering::SeqCst);
        });
    }
    kept.map_or_else(
        || serde_json::from_str(FALLBACK_RATES).unwrap(),
        |kept| kept["rates"].clone(),
    )
}
pub async fn get(State(a): State<App>) -> ApiResult {
    let (currency, rates, awake, online) = {
        let c = a.read_db();
        (currency(&c), rates(&a, &c), keep_awake(&c), stay_online(&c))
    };
    Ok(Json(json!({
        "currency": currency,
        "rates": rates,
        "version": format!(
            "{} ({})",
            env!("CARGO_PKG_VERSION"),
            env!("GENMUBOT_REVISION").get(..7).unwrap_or(env!("GENMUBOT_REVISION"))
        ),
        "build": release::info(),
        "os": std::env::consts::OS,
        "data_dir": service::data_dir().map_err(|e| bad(e.to_string()))?,
        "keep_awake": awake,
        "stay_online": online,
    })))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Changes {
    keep_awake: Option<bool>,
    stay_online: Option<bool>,
    /// Empty goes back to the letter.
    owner_avatar: Option<String>,
    currency: Option<String>,
}
pub fn set(c: &Connection, key: &str, value: &str) -> rusqlite::Result<usize> {
    let rows = c.execute(
        "INSERT INTO app_settings(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        [key, value],
    )?;
    if key == "language" {
        LANGUAGE_EPOCH.fetch_add(1, std::sync::atomic::Ordering::Release);
    }
    Ok(rows)
}
pub async fn patch(State(a): State<App>, Json(changes): Json<Changes>) -> ApiResult {
    let avatar = changes.owner_avatar.as_deref();
    if avatar.is_some_and(|emoji| !emoji.is_empty() && !bot_config::valid_emoji(emoji)) {
        return Err(bad("请选一个支持的 Unicode 表情"));
    }
    if changes
        .currency
        .as_deref()
        .is_some_and(|code| !CURRENCIES.contains(&code))
    {
        return Err(bad("货币只能是 USD、JPY 或 CNY"));
    }
    {
        let c = a.db.lock().unwrap();
        if let Some(keep) = changes.keep_awake {
            set(&c, "keep_awake", if keep { "1" } else { "0" })?;
        }
        if let Some(stay) = changes.stay_online {
            set(&c, "stay_online", if stay { "1" } else { "0" })?;
        }
        if let Some(emoji) = avatar {
            set(&c, "owner_avatar", emoji)?;
        }
        if let Some(code) = &changes.currency {
            set(&c, "currency", code)?;
        }
    }
    a.sync.bump_boot();
    get(State(a)).await
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_primary_stays_online_until_the_owner_turns_it_off() {
        let c = Connection::open_in_memory().unwrap();
        init(&c).unwrap();
        assert!(stay_online(&c), "nothing saved: on");
        set(&c, "stay_online", "0").unwrap();
        assert!(!stay_online(&c));
        set(&c, "stay_online", "1").unwrap();
        assert!(stay_online(&c));
        // Saved by an older build next to it, the run-time setting does not decide this one.
        set(&c, "keep_awake", "0").unwrap();
        assert!(stay_online(&c));
    }
    #[test]
    fn browser_language_prefers_supported_ranges_and_distinguishes_chinese_scripts() {
        for (header, expect) in [
            ("fr-CA, en;q=0.8", Some("fr")),
            ("es;q=0, zz, zh-Hant-HK;q=0.9", Some("zh-Hant")),
            ("zh-TW", Some("zh-Hant")),
            ("zh-Hans-TW", Some("zh")),
            ("ru;q=0.3, ko-KR;q=0.9", Some("ko")),
            ("zz, de;q=0", None),
        ] {
            assert_eq!(preferred_language(header), expect);
        }
    }
    #[test]
    fn a_packed_dictionary_opens_as_the_file_it_was() {
        let mut required_ui = std::collections::BTreeSet::new();
        crate::packed::collect_rust_string_literals(
            include_str!("../../shared/turn_failure.rs"),
            &mut required_ui,
        );
        for text in [
            include_str!("cat/manual.md"),
            include_str!("cat.rs"),
            include_str!("bot_config.rs"),
        ] {
            crate::packed::collect_braced_labels(text, &mut required_ui);
        }
        crate::packed::collect_heading_substrings(include_str!("cat/manual.md"), &mut required_ui);
        for (code, _) in LANGUAGES {
            let file = format!(
                "{}/../shared/locales/{code}.json",
                env!("CARGO_MANIFEST_DIR")
            );
            let kept: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
            let packed = dictionary(code);
            assert_eq!(packed["server"], kept["server"], "{code} server mismatch");
            if let Some(kept_ui) = kept["ui"].as_object() {
                for key in &required_ui {
                    if let Some(expected) = kept_ui.get(key) {
                        assert_eq!(&packed["ui"][key], expected, "{code} missing ui key {key}");
                    }
                }
            }
        }
        assert!(dictionary("xx").is_null());
    }
    #[test]
    fn every_line_of_the_servers_is_translated_with_its_blanks_filled_in() {
        // A file may well be called {1}.
        let fill = |text: &str| {
            text.replace("{1}", "值 1")
                .replace("{2}", "值 2")
                .replace("{0}", "{1}")
        };
        for (code, _) in LANGUAGES.iter().filter(|(code, _)| *code != "zh") {
            for (key, words) in dictionary(code)["server"].as_object().unwrap() {
                let expected = fill(words.as_str().unwrap());
                assert_eq!(translated_line(code, &fill(key)), expected, "{code}: {key}");
            }
        }
        assert_eq!(translated_line("zh", "找不到「值 0」"), "找不到「值 0」");
    }
    #[test]
    fn the_currency_follows_the_country_cloudflare_sees() {
        let trace =
            |loc: &str| format!("fl=1\nh=genmubot.com\nip=0.0.0.0\nloc={loc}\ntls=TLSv1.3\n");
        for (loc, code) in [("JP", "JPY"), ("CN", "CNY"), ("HK", "USD"), ("US", "USD")] {
            assert_eq!(currency_of(&trace(loc)), Some(code));
        }
        for loc in ["", "XX", "T1", "ZZ", "jp", "JPN", "JP\nloc=US"] {
            assert_eq!(currency_of(&trace(loc)), None, "{loc}");
        }
        assert_eq!(currency_of("<html>"), None);
        assert_eq!(currency_of("fl=1\nip=0.0.0.0\n"), None);
    }
    #[test]
    fn rates_read_from_frankfurter_and_a_currency_must_be_one_of_three() {
        let said = r#"{"amount":1.0,"base":"USD","date":"2026-11-03","rates":{"CNY":6.6723,"JPY":158.29}}"#;
        assert_eq!(
            read_rates(said),
            Some(json!({"USD": 1, "JPY": 158.29, "CNY": 6.6723}))
        );
        assert_eq!(read_rates("<html>moved</html>"), None);
        let fallback: Value = serde_json::from_str(FALLBACK_RATES).unwrap();
        assert!(CURRENCIES.iter().all(|code| fallback[code].is_number()));
        let c = Connection::open_in_memory().unwrap();
        init(&c).unwrap();
        assert_eq!(currency(&c), "USD");
        set(&c, "currency", "JPY").unwrap();
        assert_eq!(currency(&c), "JPY");
        set(&c, "currency", "EUR").unwrap();
        assert_eq!(currency(&c), "USD");
    }
}
