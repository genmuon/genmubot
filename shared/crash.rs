//! A panic leaves one small note on this computer; the desktop app sends the notes on its next
//! start (`client-rune/src/crashes.rs`) to the report receiver. A note says where the program
//! stopped, never what the owner was doing: no account, no chat, no file contents. Built into
//! both the server and the client by path, so the two write the same thing.
use std::{
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

static DEFAULT_ENABLED: AtomicBool = AtomicBool::new(false);

pub fn dir(home: &Path) -> PathBuf {
    home.join(".genmubot/app/crashes")
}

/// Default crash/telemetry posture when no explicit choice file exists.
/// Open-source builds default to `false` (opt-in); official commercial builds may opt into `true`.
#[allow(dead_code)]
pub fn default_enabled() -> bool {
    DEFAULT_ENABLED.load(Ordering::Relaxed)
}

#[allow(dead_code)]
pub fn set_default_enabled(on: bool) {
    DEFAULT_ENABLED.store(on, Ordering::Relaxed);
}

/// Explicit `off` always disables, explicit `on` always enables; otherwise follows `default_enabled()`.
pub fn enabled(dir: &Path) -> bool {
    if dir.join("off").exists() {
        return false;
    }
    if dir.join("on").exists() {
        return true;
    }
    default_enabled()
}

pub fn today() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() / 86_400)
}

/// The server the app runs has the app's profile as its home and is told the owner's own home
/// beside it. Neither travels.
pub fn homes() -> Vec<PathBuf> {
    std::env::var_os("GENMUBOT_LOCAL_CHATS_HOME")
        .map(PathBuf::from)
        .into_iter()
        .chain(std::env::home_dir())
        .collect()
}

/// Known limit: only the home folders are taken out; a name written elsewhere in the text would
/// stay. So a crash note carries no text built at run time (`install`), and a problem report
/// shows its text to the owner before it is sent.
pub fn without_homes(text: &str, homes: &[PathBuf]) -> String {
    let mut text = text.to_owned();
    for home in homes.iter().filter_map(|home| home.to_str()) {
        // Windows hands a canonical path back as \\?\C:\…; a text can carry either spelling.
        let home = home.strip_prefix(r"\\?\").unwrap_or(home);
        if home.len() > 1 {
            text = text.replace(home, "~");
        }
    }
    text
}

/// Notes panics from here on, then lets whatever handled them before carry on.
pub fn install(app: &'static str, version: &'static str, dir: PathBuf) {
    let homes = homes();
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(location) = info.location().filter(|_| enabled(&dir)) {
            // A message built at run time can quote what the program was handling (a path, a
            // name, the text being cut), so only a panic's fixed words are kept.
            let message = info
                .payload()
                .downcast_ref::<&'static str>()
                .copied()
                .unwrap_or_default();
            let note = note(
                app,
                version,
                location.file(),
                location.line(),
                message,
                &homes,
            );
            let _ = save(&dir, &note);
        }
        before(info);
    }));
}

/// What gets sent, in the shape the report receiver takes. `file` is as the compiler saw it: ours
/// are relative, a dependency's sits under the build machine's registry or git checkouts.
pub fn note(
    app: &str,
    version: &str,
    file: &str,
    line: u32,
    message: &str,
    homes: &[PathBuf],
) -> serde_json::Value {
    let file = file.replace('\\', "/");
    let file = match (
        file.rsplit_once("/registry/src/"),
        file.rsplit_once("/git/checkouts/"),
    ) {
        (Some((_, rest)), _) => rest.split_once('/').map_or(rest, |(_, path)| path),
        (_, Some((_, rest))) => rest,
        _ => file.as_str(),
    };
    let skip = file.chars().count().saturating_sub(180);
    let file: String = file.chars().skip(skip).collect();
    // The receiver counts 200 UTF-16 units and takes no control characters.
    let mut units = 0;
    let message: String = without_homes(message, homes)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take_while(|c| {
            units += c.len_utf16();
            units <= 200
        })
        .collect();
    serde_json::json!({
        "app": app,
        "version": version,
        "os": format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
        "location": format!("{file}:{line}"),
        "message": message,
    })
}

/// One note a day for one place, sent or not: a program that keeps falling over at the same
/// line counts once.
pub fn save(dir: &Path, note: &serde_json::Value) -> std::io::Result<()> {
    let mut hasher = DefaultHasher::new();
    (note["app"].as_str(), note["location"].as_str()).hash(&mut hasher);
    let name = format!("{}-{:016x}", today(), hasher.finish());
    if dir.join(format!("{name}.json")).exists() || dir.join(format!("{name}.sent")).exists() {
        return Ok(());
    }
    fs::create_dir_all(dir)?;
    fs::write(dir.join(format!("{name}.json")), note.to_string())
}
