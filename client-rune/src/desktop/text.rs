//! Hot updates of the words alone. Each app version can have its own `v<base>/text.json`
//! containing both the changed lines and their signature. The lines go over the bundled
//! dictionaries as soon as they are read. Desktops read it with their update check and
//! phones read it on its own.

use super::signed::*;
use genmubot_client_core::i18n;
use reqwest::blocking::Client;
use serde_json::Value;
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
};

const MANIFEST: &str = "text.json";
const MAX_TEXT: u64 = 1024 * 1024;

#[derive(serde::Deserialize)]
struct Envelope {
    payload: String,
    signature: String,
}

/// The build and the lines a signed pack carries, if it is for this app version.
pub(super) fn named(config: &Config, bytes: &[u8], version: &str) -> Result<(u32, Value), String> {
    if bytes.len() as u64 > MAX_TEXT {
        return Err("Update metadata is too large".into());
    }
    let envelope: Envelope =
        serde_json::from_slice(bytes).map_err(|_| "Invalid text update envelope")?;
    // Base64 encodes an Ed25519 signature of 64 bytes in 88 ASCII characters.
    if envelope.signature.len() != 88 {
        return Err("Invalid update signature".into());
    }
    let data = verified(
        config,
        envelope.payload.as_bytes(),
        envelope.signature.as_bytes(),
    )?;
    if data["channel"] != CHANNEL || data["kind"] != "text" {
        return Err("Unexpected update channel".into());
    }
    if data["base"] != version {
        return Err("Text update is for another version".into());
    }
    let build = data["build"]
        .as_u64()
        .and_then(|build| u32::try_from(build).ok())
        .filter(|build| *build > 0)
        .ok_or("Invalid update manifest")?;
    Ok((build, data))
}

fn keep(root: &Path, bytes: &[u8]) -> io::Result<()> {
    fs::create_dir_all(root)?;
    let mut file = tempfile::NamedTempFile::new_in(root)?;
    file.write_all(bytes)?;
    file.persist(root.join(MANIFEST))
        .map_err(|error| error.error)?;
    Ok(())
}

/// The pack kept from an earlier run goes over the words again, checked against the keys
/// first. One for another version, or changed on disk, is removed.
pub(super) fn staged(config: &Config, root: &Path, version: &str) -> Option<u32> {
    let path = root.join(MANIFEST);
    let pack = (|| {
        let mut bytes = Vec::new();
        File::open(&path)
            .ok()?
            .take(MAX_TEXT + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        named(config, &bytes, version).ok()
    })();
    let Some((build, lines)) = pack else {
        let _ = fs::remove_file(path);
        return None;
    };
    i18n::overlay(Some(lines));
    Some(build)
}

/// Reads the feed once and brings the words in line with it. `have` is the build over them
/// now; the answer is the build over them afterwards.
pub(super) fn fetch(
    client: &Client,
    config: &Config,
    root: &Path,
    version: &str,
    have: Option<u32>,
) -> Result<Option<u32>, String> {
    let mut url = config.feed.clone();
    url.path_segments_mut()
        .map_err(|()| "Invalid update asset URL")?
        .pop()
        .push(&format!("v{version}"))
        .push(MANIFEST);
    let bytes = match limited(client, url, MAX_TEXT) {
        Err(error) if error == "Update server returned HTTP 404" => {
            // This version has no pack or its pack was taken down.
            if have.is_some() {
                let _ = fs::remove_file(root.join(MANIFEST));
                i18n::overlay(None);
            }
            return Ok(None);
        }
        bytes => bytes?,
    };
    let (build, lines) = named(config, &bytes, version)?;
    if have.is_some_and(|have| build <= have) {
        return Ok(have);
    }
    keep(root, &bytes).map_err(|_| "Could not stage update package")?;
    i18n::overlay(Some(lines));
    Ok(Some(build))
}

/// A phone installs its app from a store; the words are all it takes from the feed. The
/// pack kept from the last run goes on before the first frame, then the feed is read now and
/// every ten minutes the app is awake. Once per process: a new Activity or view makes a new
/// workbench, and `wake` reaches whichever is current.
#[cfg(any(target_os = "ios", target_os = "android"))]
pub fn watch(directory: &Path, wake: impl Fn() + Send + 'static) {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        // The same channel and keys as the desktop packages of this release.
        let Some(config) = Config::parse(include_bytes!("../../desktop-updates.json")) else {
            return;
        };
        let root = directory.join("updates");
        let version = option_env!("GENMUBOT_DESKTOP_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"));
        let mut have = staged(&config, &root, version);
        std::thread::spawn(move || {
            loop {
                match client().and_then(|client| fetch(&client, &config, &root, version, have)) {
                    Ok(now) if now != have => {
                        have = now;
                        CHANGED.store(true, std::sync::atomic::Ordering::SeqCst);
                        wake();
                    }
                    Ok(_) => {}
                    Err(error) => eprintln!("Text hot update check failed: {error}"),
                }
                std::thread::sleep(std::time::Duration::from_secs(600));
            }
        });
    });
}

#[cfg(any(target_os = "ios", target_os = "android"))]
static CHANGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the words changed since the last frame asked: the views are drawn again.
#[cfg(any(target_os = "ios", target_os = "android"))]
pub fn changed() -> bool {
    CHANGED.swap(false, std::sync::atomic::Ordering::SeqCst)
}
