//! Anonymous counts of what this computer used, one file a day, sent to `workers/report`
//! (`POST /usage`) once the day is over. Names and counts only: the page, the kind of action, the
//! engine and model, the look; never a chat, a search word, a file name, a link or an account.
//! The owner's choice sits beside the counts. In open-source builds, reporting is off by default
//! (`crashes::default_enabled() == false`); official packaged builds enable it outside opt-in regions.
use crate::model::{Action, State};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    fs, io,
    path::{Path, PathBuf},
    sync::{
        LazyLock, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

/// The receiver takes this many names from one day.
const NAMES: usize = 300;
const MAX_COUNT: u64 = 1_000_000;

static IO: Mutex<()> = Mutex::new(());
static EPOCHS: LazyLock<Mutex<HashMap<PathBuf, u64>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn epoch_of(dir: &Path) -> u64 {
    EPOCHS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(dir)
        .copied()
        .unwrap_or(0)
}

fn bump_epoch(dir: &Path) {
    let mut epochs = EPOCHS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let entry = epochs.entry(dir.to_path_buf()).or_insert(0);
    *entry = entry.wrapping_add(1);
}

fn io_lock() -> MutexGuard<'static, ()> {
    IO.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let name = format!(
        ".{}.tmp.{}.{}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("usage"),
        std::process::id(),
        seq
    );
    let tmp = path.with_file_name(name);
    fs::write(&tmp, bytes)?;
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

pub fn dir(profile: &Path) -> PathBuf {
    profile.join(".genmubot/app/usage")
}

/// The EU and EEA, the UK, Switzerland, GDPR territories, and a system that doesn't say where it is.
fn asks_first(region: Option<&str>) -> bool {
    const ASK: &[&str] = &[
        "AT", "BE", "BG", "HR", "CY", "CZ", "DK", "EE", "FI", "FR", "DE", "GR", "HU", "IE", "IT",
        "LV", "LT", "LU", "MT", "NL", "PL", "PT", "RO", "SK", "SI", "ES", "SE", "IS", "LI", "NO",
        "GB", "UK", "CH", "AX", "GI", "GF", "GP", "MQ", "RE", "YT", "MF", "JE", "GG", "IM", "SJ",
    ];
    region.is_none_or(|region| ASK.contains(&region))
}

pub fn enabled(dir: &Path) -> bool {
    match fs::read_to_string(dir.join("choice")).as_deref() {
        Ok("on") => true,
        Ok("off") => false,
        _ => {
            crate::crashes::default_enabled()
                && !asks_first(genmubot_client_core::i18n::region().as_deref())
        }
    }
}

/// Off also drops the days not sent yet and this computer's id, so on again starts as a new one.
pub fn set_enabled(dir: &Path, on: bool) -> io::Result<()> {
    let _io = io_lock();
    bump_epoch(dir);
    fs::create_dir_all(dir)?;
    atomic_write(&dir.join("choice"), if on { b"on" } else { b"off" })?;
    let mut live = live();
    if let Some(live) = live.as_mut() {
        live.on = on;
        if on {
            live.ready = true;
        } else {
            *live = Live {
                day: live.day,
                ready: live.ready,
                ..Live::default()
            };
        }
    }
    drop(live);
    if !on {
        for (path, _) in days(dir) {
            let _ = fs::remove_file(path);
        }
        let _ = fs::remove_file(dir.join("device"));
    }
    Ok(())
}

/// The switch in settings and at first setup.
pub fn toggle(s: &mut State) {
    let Some(dir) = s.usage_dir.clone() else {
        return;
    };
    if set_enabled(&dir, !s.usage_stats).is_ok() {
        s.usage_stats = !s.usage_stats;
    }
}

#[derive(Default)]
struct Live {
    on: bool,
    /// True once the user is past first-run onboarding or has explicitly saved a choice.
    ready: bool,
    day: u64,
    minutes: u64,
    events: BTreeMap<String, u64>,
    settings: BTreeMap<String, String>,
    page: String,
    /// What the day was counted under, sent with it even after an update.
    version: String,
    language: String,
}

static LIVE: Mutex<Option<Live>> = Mutex::new(None);

fn live() -> MutexGuard<'static, Option<Live>> {
    LIVE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// What the receiver takes in a name: letters, digits and `_.=-`, at most 64.
fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_ascii_alphanumeric() || "_.=-".contains(*c))
        .take(64)
        .collect()
}

/// Keeps only public model names from built-in CLIs/presets; custom vendors and private/fine-tuned
/// IDs are bucketed as `custom` so private names never leave the computer.
fn safe_model(vendor: Option<&str>, model: &str) -> String {
    const PRESETS: &[&str] = &[
        "anthropic",
        "openai",
        "google",
        "vertex",
        "openrouter",
        "deepseek",
        "kimi",
        "zai",
        "qwen",
        "doubao",
        "minimax",
        "siliconflow",
        "xai",
    ];
    const PREFIXES: &[&str] = &[
        "claude-",
        "gpt-",
        "o1",
        "o3",
        "o4",
        "codex",
        "gemini-",
        "deepseek-",
        "kimi-",
        "moonshot-",
        "qwen",
        "glm-",
        "doubao",
        "minimax",
        "grok-",
        "composer-",
        "auto",
        "sonnet",
        "opus",
        "haiku",
    ];
    let known_vendor = vendor.is_none_or(|v| PRESETS.contains(&v));
    let lower = model.to_ascii_lowercase();
    let known_model = !lower.starts_with("ft:") && PREFIXES.iter().any(|p| lower.starts_with(p));
    if known_vendor && known_model {
        clean(model)
    } else {
        "custom".to_owned()
    }
}

impl Live {
    fn count(&mut self, name: String) {
        if self.on && !name.ends_with(':') {
            let entry = self.events.entry(name).or_default();
            *entry = entry.saturating_add(1).min(MAX_COUNT);
        }
    }

    /// A page counts when it opens, and the look is kept up to date.
    fn look(&mut self, s: &State) {
        if s.team().is_some() {
            return;
        }
        self.ready = true;
        if !self.on {
            return;
        }
        let page = clean(s.panel.as_deref().unwrap_or("chat"));
        if self.page != page {
            self.count(format!("page:{page}"));
            self.page = page;
        }
        let settings: BTreeMap<String, String> = [
            ("theme", s.theme_mode.clone()),
            ("glass", s.glass_mode.clone()),
            ("language", s.language.clone()),
            ("font_size", s.font_size.round().to_string()),
            ("developer", s.developer.to_string()),
            ("crash_reports", s.crash_reports.to_string()),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_owned(), clean(&value).chars().take(32).collect()))
        .collect();
        if self.settings != settings {
            self.settings = settings;
        }
    }

    fn action(&mut self, s: &State, action: &Action) {
        if s.team().is_some() || !self.ready {
            return;
        }
        use Action as A;
        let name = match action {
            A::Scoped { action, .. } => return self.action(s, action),
            A::Send {
                bot,
                thread,
                snapshot,
                ..
            } => {
                let (provider, model) = ran_on(s, bot, thread.as_deref(), snapshot);
                for (kind, value) in [("run", provider), ("model", model)] {
                    if let Some(value) = value {
                        self.count(format!("{kind}:{}", clean(&value)));
                    }
                }
                "send"
            }
            A::SearchChats(_) => "search",
            A::NewThread => "new_thread",
            A::CloseThread { .. } => "close_thread",
            A::Reaction(_) => "reaction",
            A::Stop | A::StopBackground(_) => "stop",
            A::Retry(_) | A::RetrySnapshot(_) | A::RetryRoomTurn(_) => "retry",
            A::UploadFiles { .. } | A::UploadBytes { .. } | A::AttachWorkspaceFile { .. } => {
                "attach"
            }
            A::DownloadFile { .. }
            | A::DownloadWorkspaceFile { .. }
            | A::DownloadSpaceFile { .. } => "download",
            A::Approve { .. } => "approve",
            A::ApproveSshImport { .. } => "approve_ssh_import",
            A::ApproveAlways { .. } => "approve_always",
            A::ApproveEdited { .. } => "approve_edited",
            A::BatchActions { .. } => "batch_actions",
            A::Answer { .. } => "answer",
            A::CreateBot { .. } => "create_bot",
            A::SaveBot { .. } => "save_bot",
            A::SaveRoom { .. } => "save_room",
            A::SetRoomMode { .. } => "set_room_mode",
            A::SummarizeRoom { .. } => "summarize_room",
            A::ChooseModel { .. } | A::ChooseTabModel { .. } | A::ChooseCompanyModel { .. } => {
                "choose_model"
            }
            A::BotOperation(_) => "bot_operation",
            A::UpgradeLocalChats(_) => "upgrade_local_chats",
            A::EditIsland { .. } => "edit_widget",
            A::DeleteIsland(_) | A::ClearIsland(_) => "delete_widget",
            A::CreateConnectorIsland(_) => "create_widget",
            A::Connector(_) => "connector",
            A::OpenDocument(_) => "open_document",
            A::MarketPurchase(_) => "market_purchase",
            A::Ext(ext) => match ext.usage_name {
                Some(name) => name,
                None => return,
            },
            A::SaveVendor { .. } => "save_vendor",
            A::SaveSettings(_) => "save_settings",
            A::SetLanguage(_) => "set_language",
            _ => return,
        };
        self.count(name.into());
    }

    fn file(&self) -> Value {
        json!({
            "minutes": self.minutes,
            "events": self.events,
            "settings": self.settings,
            "version": self.version,
            "language": self.language,
        })
    }

    fn read(dir: &Path, day: u64) -> Self {
        let file: Value = fs::read_to_string(dir.join(format!("{day}.json")))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        let map = |field: &str| file[field].as_object().cloned().unwrap_or_default();
        Live {
            day,
            minutes: file["minutes"].as_u64().unwrap_or(0),
            events: map("events")
                .into_iter()
                .filter_map(|(name, times)| Some((name, times.as_u64()?)))
                .collect(),
            settings: map("settings")
                .into_iter()
                .filter_map(|(name, value)| Some((name, value.as_str()?.to_owned())))
                .collect(),
            version: file["version"].as_str().unwrap_or_default().to_owned(),
            language: file["language"].as_str().unwrap_or_default().to_owned(),
            ..Live::default()
        }
    }

    /// Advances by one minute and returns any day snapshots to persist plus whether the UTC day
    /// rolled over. Performs no filesystem I/O so `LIVE` stays lock-free during disk writes.
    fn advance(&mut self, today: u64) -> (Vec<(u64, String)>, bool) {
        if !self.on || !self.ready {
            return (Vec::new(), false);
        }
        let mut writes = Vec::new();
        let rolled = self.day != today;
        if rolled {
            if self.minutes > 0 || !self.events.is_empty() {
                writes.push((self.day, self.file().to_string()));
            }
            *self = Live {
                on: true,
                ready: true,
                day: today,
                version: std::mem::take(&mut self.version),
                ..Live::default()
            };
        }
        self.minutes = (self.minutes + 1).min(1440);
        genmubot_client_core::i18n::current().clone_into(&mut self.language);
        writes.push((today, self.file().to_string()));
        (writes, rolled)
    }

    #[cfg(test)]
    fn tick(&mut self, dir: &Path, today: u64) -> bool {
        let (writes, rolled) = self.advance(today);
        persist_writes(dir, writes);
        rolled
    }
}

fn persist_writes(dir: &Path, writes: Vec<(u64, String)>) {
    if writes.is_empty() {
        return;
    }
    let _io = io_lock();
    if !enabled(dir) {
        return;
    }
    if fs::create_dir_all(dir).is_ok() {
        for (day, json) in writes {
            let _ = atomic_write(&dir.join(format!("{day}.json")), json.as_bytes());
        }
    }
}

pub fn look(s: &State) {
    if let Some(live) = live().as_mut() {
        live.look(s);
    }
}

pub fn action(s: &State, action: &Action) {
    if let Some(live) = live().as_mut() {
        live.action(s, action);
    }
}

/// Starts counting on this computer, and sends what earlier days left.
pub fn start(dir: PathBuf, version: &'static str) {
    let today = crate::crashes::today();
    let has_choice = dir.join("choice").exists();
    *live() = Some(Live {
        on: enabled(&dir),
        ready: has_choice,
        version: version.into(),
        ..Live::read(&dir, today)
    });
    let base = crate::crashes::report_url();
    std::thread::spawn(move || {
        if has_choice || days(&dir).iter().any(|(_, day)| *day < today) {
            upload(&dir, &base, version, today);
        }
        loop {
            std::thread::sleep(Duration::from_secs(60));
            let now = crate::crashes::today();
            let (writes, rolled) = live()
                .as_mut()
                .map_or((Vec::new(), false), |live| live.advance(now));
            persist_writes(&dir, writes);
            if rolled {
                upload(&dir, &base, version, now);
            }
        }
    });
}

/// The engine and model a message goes to: one named in the message itself, else its tab's pick
/// while the tab is on the Bot's engine, else the Bot's own.
fn ran_on(
    s: &State,
    bot: &str,
    thread: Option<&str>,
    snapshot: &crate::composition::SendSnapshot,
) -> (Option<String>, Option<String>) {
    if let Some(named) = snapshot
        .references
        .mentions
        .as_ref()
        .and_then(|mentions| mentions.model.as_ref())
    {
        return (
            Some(named.provider.clone()),
            Some(safe_model(named.vendor.as_deref(), &named.model)),
        );
    }
    let Some(bot) = s.bots.iter().find(|item| item["id"] == bot) else {
        return (None, None);
    };
    let picked = thread
        .and_then(|thread| s.threads.iter().find(|tab| tab["id"] == thread))
        .map(|tab| &tab["model"])
        .filter(|picked| {
            picked.is_object()
                && (picked["provider"].is_null() || picked["provider"] == bot["provider"])
        });
    let source = picked.unwrap_or(bot);
    let model = source["model"].as_str().or(bot["model"].as_str());
    let vendor = source["vendor"].as_str().or(bot["vendor"].as_str());
    (
        bot["provider"].as_str().map(str::to_owned),
        model.map(|m| safe_model(vendor, m)),
    )
}

/// Every `<day>.json` in `dir`.
fn days(dir: &Path) -> Vec<(PathBuf, u64)> {
    let mut days: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let day = path
                .extension()
                .is_some_and(|extension| extension == "json")
                .then(|| path.file_stem()?.to_str()?.parse().ok())??;
            Some((path, day))
        })
        .collect();
    days.sort_by_key(|(_, day)| *day);
    days
}

/// This computer's random id, made the first time a day goes out. Caller holds `IO`.
fn device(dir: &Path) -> Option<String> {
    let path = dir.join("device");
    if let Ok(id) = fs::read_to_string(&path)
        && id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    {
        return Some(id);
    }
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).ok()?;
    let id: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    atomic_write(&path, id.as_bytes()).ok()?;
    Some(id)
}

/// Each finished day, oldest first, then it is gone. A week late, or switched off, it is dropped
/// unsent. Offline, limited or down, it and every later day wait: the receiver takes no day older
/// than one it already has.
fn upload(dir: &Path, base: &str, version: &str, today: u64) {
    let mut client: Option<reqwest::blocking::Client> = None;
    for (path, day) in days(dir) {
        if day >= today {
            continue;
        }
        let (epoch, live, device) = {
            let _io = io_lock();
            let epoch = epoch_of(dir);
            if day + 7 < today || !enabled(dir) {
                let _ = fs::remove_file(&path);
                continue;
            }
            if !path.exists() {
                continue;
            }
            let live = Live::read(dir, day);
            let Some(device) = device(dir) else {
                return;
            };
            (epoch, live, device)
        };
        let mut events: Vec<(String, u64)> = live
            .events
            .into_iter()
            .filter_map(|(k, v)| (v > 0).then_some((k, v.min(MAX_COUNT))))
            .collect();
        events.sort_by_key(|(_, times)| std::cmp::Reverse(*times));
        let events: Map<String, Value> = live
            .settings
            .iter()
            .map(|(name, value)| (format!("setting:{name}={value}"), 1))
            .chain(events)
            .filter(|(name, _)| !name.ends_with('='))
            .take(NAMES)
            .map(|(name, times)| (name, json!(times)))
            .collect();
        let body = json!({
            "device": device,
            "day": day,
            "version": if live.version.is_empty() { version } else { &live.version },
            "os": format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
            "language": if live.language.is_empty() {
                genmubot_client_core::i18n::current()
            } else {
                &live.language
            },
            "minutes": live.minutes.min(1440),
            "events": events,
        });
        let http = match &client {
            Some(http) => http,
            None => match reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(10))
                .build()
            {
                Ok(built) => client.insert(built),
                Err(_) => return,
            },
        };
        // Re-check opt-out immediately before sending to avoid racing with set_enabled(false).
        if epoch_of(dir) != epoch || !enabled(dir) {
            return;
        }
        let answer = http
            .post(format!("{base}/usage"))
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body.to_string())
            .send();
        if !answer.is_ok_and(|answer| {
            answer.status().is_success() || answer.status() == 400 || answer.status() == 413
        }) {
            return;
        }
        let _io = io_lock();
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_that_want_a_yes_first_start_off() {
        assert!(
            asks_first(Some("DE"))
                && asks_first(Some("GB"))
                && asks_first(Some("UK"))
                && asks_first(Some("CH"))
                && asks_first(Some("GI"))
                && asks_first(Some("JE"))
        );
        assert!(asks_first(None));
        assert!(!asks_first(Some("US")) && !asks_first(Some("JP")) && !asks_first(Some("CN")));
        let home = tempfile::tempdir().unwrap();
        let dir = dir(home.path());
        set_enabled(&dir, true).unwrap();
        assert!(enabled(&dir));
        fs::write(dir.join("1.json"), "{}").unwrap();
        fs::write(dir.join("device"), "a".repeat(32)).unwrap();
        set_enabled(&dir, false).unwrap();
        assert!(!enabled(&dir));
        let mut left: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        left.sort();
        assert_eq!(left, ["choice"]);
    }

    #[test]
    fn custom_and_private_models_are_bucketed_as_custom() {
        assert_eq!(safe_model(None, "claude-opus-5-5"), "claude-opus-5-5");
        assert_eq!(
            safe_model(Some("deepseek"), "deepseek-chat"),
            "deepseek-chat"
        );
        assert_eq!(
            safe_model(Some("google"), "gemini-2.5-pro"),
            "gemini-2.5-pro"
        );
        assert_eq!(
            safe_model(Some("vertex"), "gemini-2.5-flash"),
            "gemini-2.5-flash"
        );
        assert_eq!(
            safe_model(Some("my-corp-gateway"), "claude-opus-5-5"),
            "custom"
        );
        assert_eq!(
            safe_model(None, "ft:gpt-4o:acme-corp:secret-project"),
            "custom"
        );
        assert_eq!(safe_model(None, "internal-llama-secret"), "custom");
    }

    #[test]
    fn pre_onboarding_never_writes_usage_files() {
        let home = tempfile::tempdir().unwrap();
        let dir = dir(home.path());
        set_enabled(&dir, true).unwrap();
        let mut live = Live {
            on: true,
            ready: false,
            day: 19,
            version: "0.6.11".into(),
            ..Live::default()
        };
        assert!(!live.tick(&dir, 19));
        assert!(days(&dir).is_empty());
    }

    #[test]
    fn counts_say_what_was_used_and_nothing_typed() {
        let mut live = Live {
            on: true,
            day: 10,
            ..Live::default()
        };
        let mut s = State {
            bots: vec![json!({"id": "b", "provider": "claude", "model": "claude-opus-5-5"})],
            ..State::default()
        };
        live.look(&s);
        live.look(&s);
        s.panel = Some("settings".into());
        live.look(&s);
        let send = |thread: Option<&str>, references| Action::Send {
            origin: crate::model::SendOrigin::Composer,
            session: 1,
            bot: "b".into(),
            thread: thread.map(str::to_owned),
            key: "k".into(),
            sent: "a secret plan".into(),
            attachment_ids: Vec::new(),
            snapshot: crate::composition::SendSnapshot::capture(
                crate::composition::Scope::new(1, "b", thread),
                "a secret plan",
                &[],
                references,
                Default::default(),
            )
            .unwrap(),
        };
        let send = send(None, Default::default());
        live.action(
            &s,
            &Action::Scoped {
                session: 1,
                action: Box::new(send),
            },
        );
        live.action(&s, &Action::Refresh);
        let events: Vec<_> = live.events.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        assert_eq!(
            events,
            [
                ("model:claude-opus-5-5", 1),
                ("page:chat", 1),
                ("page:settings", 1),
                ("run:claude", 1),
                ("send", 1)
            ]
        );
        assert_eq!(live.settings["theme"], "system");
        assert!(!live.file().to_string().contains("secret"));

        // A tab's own pick, and a model named in the message, are what the message runs on.
        s.threads = vec![json!({"id": "t", "model": {"model": "claude-sonnet-5-5"}})];
        let snapshot = |thread: Option<&str>, references| {
            crate::composition::SendSnapshot::capture(
                crate::composition::Scope::new(1, "b", thread),
                "hi",
                &[],
                references,
                Default::default(),
            )
            .unwrap()
        };
        assert_eq!(
            ran_on(&s, "b", Some("t"), &snapshot(Some("t"), Default::default())),
            (Some("claude".into()), Some("claude-sonnet-5-5".into()))
        );
        let named = crate::composition::References {
            mentions: Some(crate::composition::Mentions {
                model: Some(crate::composition::ModelMention {
                    provider: "codex".into(),
                    vendor: None,
                    model: "gpt-5.5".into(),
                }),
                plugins: None,
                widgets: None,
            }),
            reply: None,
        };
        assert_eq!(
            ran_on(&s, "b", Some("t"), &snapshot(Some("t"), named)),
            (Some("codex".into()), Some("gpt-5.5".into()))
        );

        // Off, nothing counts.
        live.on = false;
        live.action(&s, &Action::NewThread);
        assert!(!live.events.contains_key("new_thread"));
    }

    #[test]
    fn a_finished_day_goes_once_and_today_stays() {
        let home = tempfile::tempdir().unwrap();
        let dir = dir(home.path());
        set_enabled(&dir, true).unwrap();
        let mut live = Live {
            on: true,
            ready: true,
            day: 19,
            version: "0.6.11".into(),
            ..Live::default()
        };
        assert!(!live.tick(&dir, 19));
        live.count("send".into());
        live.settings.insert("theme".into(), "dark".into());
        assert!(!live.tick(&dir, 19));
        // Midnight: yesterday is left as it was, today starts empty.
        assert!(live.tick(&dir, 20));
        assert_eq!(live.minutes, 1);
        fs::write(dir.join("5.json"), r#"{"minutes":3}"#).unwrap();
        fs::write(dir.join("18.json"), r#"{"minutes":4}"#).unwrap();

        // The receiver is down: the oldest day is tried, and nothing after it.
        let (down, tried) = crate::crashes::tests::receiver(503);
        upload(&dir, &down, "0.6.12", 20);
        assert!(
            tried
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .contains("\"day\":18")
        );
        assert!(tried.recv_timeout(Duration::from_millis(300)).is_err());
        fs::remove_file(dir.join("18.json")).unwrap();

        let (base, asked) = crate::crashes::tests::receiver(204);
        upload(&dir, &base, "0.6.12", 20);
        let request = asked.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(request.starts_with("POST /usage HTTP/1.1"), "{request}");
        let body: Value = serde_json::from_str(request.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(body["day"], 19);
        assert_eq!(body["minutes"], 2);
        assert_eq!(body["events"], json!({"send": 1, "setting:theme=dark": 1}));
        // Counted before an update, it goes as the version that counted it.
        assert_eq!(body["version"], "0.6.11");
        assert_eq!(body["language"], genmubot_client_core::i18n::current());
        assert_eq!(body["device"].as_str().unwrap().len(), 32);
        assert_eq!(body.as_object().unwrap().len(), 7);
        // The week-old day went unsent, and today waits for tomorrow.
        assert!(asked.recv_timeout(Duration::from_millis(300)).is_err());
        assert_eq!(
            days(&dir).iter().map(|(_, day)| *day).collect::<Vec<_>>(),
            [20]
        );
    }
}
