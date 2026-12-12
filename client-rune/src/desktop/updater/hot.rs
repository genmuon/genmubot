//! Hot updates of the backend and the UI library. Beside the package feed a second signed
//! manifest, `hot.json`, names a backend built for exactly one app version, and may name a UI
//! library of the same build. Both download while the app runs. The backend starts in place of
//! the bundled one once no task is running; the window never restarts. The UI library is run by
//! the bundled one at the next launch. UI library staging and activation are currently
//! exercised in tests. The bytes are trusted because the pinned keys signed their hash,
//! the same way a package is.

use super::*;

const MANIFEST: &str = "hot.json";
const SIGNATURE: &str = "hot.json.sig";
/// `updates/backend-refused`: the staged folder whose backend did not start on this computer.
pub(crate) const REFUSED: &str = "backend-refused";
/// `updates/client-trying`: the staged UI library this launch runs. Still there at the next
/// launch, it never got going, and becomes `client-refused`.
#[cfg(target_os = "macos")]
pub(super) const TRYING: &str = "client-trying";
pub(super) const EVERY: Duration = Duration::from_secs(600);
/// While one check runs, which a slow download can stretch well past EVERY.
const BUSY: Duration = Duration::from_secs(24 * 3600);
/// This build's manifest key and file name.
#[cfg(target_os = "macos")]
pub(super) const PLATFORM: (&str, &str) = ("darwin-aarch64", "genmubot");
#[cfg(not(target_os = "macos"))]
pub(super) const PLATFORM: (&str, &str) = ("windows-x86_64", "genmubot.exe");

/// One file a hot build can carry, and where it is staged.
pub(super) struct Part {
    /// This computer's entry in the manifest.
    key: &'static str,
    /// The file's name in the feed and in its staged folder.
    pub file: &'static str,
    /// `updates/<stage><version>-<build>/`
    stage: &'static str,
    pub refused: &'static str,
}

pub(super) const BACKEND: Part = Part {
    key: PLATFORM.0,
    file: PLATFORM.1,
    stage: "backend-",
    refused: REFUSED,
};

#[cfg(target_os = "macos")]
pub(super) const CLIENT: Part = Part {
    key: "darwin-aarch64-ui",
    file: "libgenmubot_rune.dylib",
    stage: "client-",
    refused: "client-refused",
};
const MAX_FILE: u64 = 300 * 1024 * 1024;

/// A verified backend or UI library under `updates/`, and which build for this app version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Backend {
    pub build: u32,
    pub file: PathBuf,
}

pub(super) fn stage(part: &Part, version: &str, build: u32) -> String {
    format!("{}{version}-{build}", part.stage)
}

/// Whether this computer gave up on the staged folder `name`.
fn refused(root: &Path, part: &Part, name: &str) -> bool {
    fs::read_to_string(root.join(part.refused)).is_ok_and(|refused| refused.trim() == name)
}

fn small(path: &Path) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(MAX_METADATA)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(bytes)
}

/// The file a signed manifest names for this app version and computer, if it names one.
pub(super) fn named(
    config: &Config,
    bytes: &[u8],
    sig: &[u8],
    version: &str,
    part: &Part,
) -> Result<Option<(u32, Asset)>, String> {
    let data = verified(config, bytes, sig)?;
    if data["channel"] != CHANNEL || data["kind"] != "backend" {
        return Err("Unexpected update channel".into());
    }
    let file = &data[part.key];
    if data["base"] != version || file.is_null() {
        return Ok(None);
    }
    let build = data["build"]
        .as_u64()
        .and_then(|build| u32::try_from(build).ok())
        .filter(|build| *build > 0)
        .ok_or("Invalid update version")?;
    let url = config
        .feed
        .join(&format!("v{version}/backend-{build}/{}", part.file))
        .map_err(|_| "Invalid update asset URL")?;
    if file["url"].as_str() != Some(url.as_str()) {
        return Err("Invalid update asset URL".into());
    }
    let hash = file["sha256"]
        .as_str()
        .filter(|s| hex_string(s))
        .ok_or("Invalid update hash")?;
    let size = file["size"]
        .as_u64()
        .filter(|size| (1..=MAX_FILE).contains(size))
        .ok_or("Invalid update size")?;
    Ok(Some((
        build,
        Asset {
            version: stage(part, version, build),
            name: part.file.into(),
            url,
            hash: hash.into(),
            size,
        },
    )))
}

/// The newest staged file for this version that still matches its signed manifest. Every
/// other one goes: another version's, an older build, a refused or damaged one.
pub(super) fn staged(config: &Config, root: &Path, version: &str, part: &Part) -> Option<Backend> {
    let refused = fs::read_to_string(root.join(part.refused)).unwrap_or_default();
    let mut found = Vec::new();
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with(part.stage) || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let build = name
            .strip_prefix(&format!("{}{version}-", part.stage))
            .and_then(|build| build.parse::<u32>().ok())
            .filter(|_| name != refused.trim());
        found.push((build, entry.path()));
    }
    found.sort();
    let mut kept = None;
    for (build, dir) in found.into_iter().rev() {
        let intact = || {
            let (named_build, asset) = named(
                config,
                &small(&dir.join(MANIFEST))?,
                &small(&dir.join(SIGNATURE))?,
                version,
                part,
            )
            .ok()??;
            let file = dir.join(part.file);
            (Some(named_build) == build
                && File::open(&file)
                    .is_ok_and(|input| checked_copy(input, std::io::sink(), &asset).is_ok()))
            .then_some(Backend {
                build: named_build,
                file,
            })
        };
        match kept.is_none().then(intact).flatten() {
            Some(backend) => kept = Some(backend),
            None => {
                let _ = fs::remove_dir_all(dir);
            }
        }
    }
    kept
}

/// What the feed says about this version's backend.
#[derive(Debug, PartialEq)]
pub(super) enum Offer {
    /// No manifest, or one for another version: never published, or taken down.
    Nothing,
    /// The one already here, or one this computer gave up on.
    Unchanged,
    New(Backend),
}

/// Nothing staged is started any more: not by the worker, not at the next start, which also
/// removes the folders. Only the manifest goes now: a backend already running from one keeps
/// its file, because it starts its own program again for every agent run, and a UI library
/// running from one is loaded from it.
fn unstage(root: &Path) {
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let tagged = name.starts_with(BACKEND.stage);
        #[cfg(target_os = "macos")]
        let tagged = tagged || name.starts_with(CLIENT.stage);
        if tagged && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            let _ = fs::remove_file(entry.path().join(MANIFEST));
        }
    }
}

impl Updater {
    /// The backend to run in place of the bundled one: staged at startup or downloaded since.
    pub fn backend(&self) -> Option<Backend> {
        self.state.lock().unwrap().backend.clone()
    }

    pub(super) fn version(&self) -> String {
        let [major, minor, patch] = self.current;
        format!("{major}.{minor}.{patch}")
    }

    /// Runs after a check found no newer package, at most every ten minutes. A failure here
    /// never fails that check: the backend already running keeps running.
    /// Runs after a package check found nothing newer, on that check's thread.
    pub(super) fn check_backend(&self, config: &Config) {
        {
            let mut state = self.state.lock().unwrap();
            let now = std::time::Instant::now();
            if state.next_backend.is_some_and(|next| now < next) {
                return;
            }
            // A later package check may start while this one still downloads: it stays out
            // until this one is done.
            state.next_backend = Some(now + BUSY);
        }
        let fetched = super::client().and_then(|client| {
            if let Err(error) = self.fetch_text(&client, config) {
                eprintln!("Text hot update check failed: {error}");
            }
            self.fetch_backend(&client, config)
        });
        self.state.lock().unwrap().next_backend = Some(std::time::Instant::now() + EVERY);
        self.settle(fetched);
    }

    /// Words first: they are small and show at once, a backend may download for minutes.
    pub(super) fn fetch_text(&self, client: &Client, config: &Config) -> Result<(), String> {
        let have = self.state.lock().unwrap().text;
        let root = self.profile.join("updates");
        let now = text::fetch(client, config, &root, &self.version(), have)?;
        if now != have {
            self.state.lock().unwrap().text = now;
            (self.wake)();
        }
        Ok(())
    }

    pub(super) fn settle(&self, fetched: Result<Offer, String>) {
        let mut state = self.state.lock().unwrap();
        match fetched {
            Ok(Offer::New(backend)) => {
                state.backend = Some(backend);
                drop(state);
                (self.wake)();
            }
            Ok(Offer::Nothing) => {
                // Taken down: what was downloaded for it is given up, even while it waits
                // for the backend to go idle or the app to open again.
                let backend = state.backend.take().is_some();
                #[cfg(target_os = "macos")]
                let client = state.client.take().is_some();
                #[cfg(not(target_os = "macos"))]
                let client = false;
                if backend || client {
                    drop(state);
                    unstage(&self.profile.join("updates"));
                    (self.wake)();
                }
            }
            Ok(Offer::Unchanged) => {}
            Err(error) => eprintln!("Backend hot update check failed: {error}"),
        }
    }

    pub(super) fn fetch_backend(&self, client: &Client, config: &Config) -> Result<Offer, String> {
        let root = self.profile.join("updates");
        let version = self.version();
        let url = config
            .feed
            .join(MANIFEST)
            .map_err(|_| "Invalid update asset URL")?;
        let bytes = match metadata(client, url.clone()) {
            // Nothing published for any version is the usual case.
            Err(error) if error.ends_with("HTTP 404") => return Ok(Offer::Nothing),
            other => other?,
        };
        let mut signature = url.clone();
        signature.set_path(&format!("{}.sig", url.path()));
        let signature = metadata(client, signature)?;
        let Some((build, asset)) = named(config, &bytes, &signature, &version, &BACKEND)? else {
            return Ok(Offer::Nothing);
        };
        let name = stage(&BACKEND, &version, build);
        if refused(&root, &BACKEND, &name) {
            return Ok(Offer::Unchanged);
        }
        let offer = if self.backend().is_some_and(|have| build <= have.build) {
            Offer::Unchanged
        } else {
            let file = self.stage_file(client, &root.join(name), &asset, &bytes, &signature)?;
            Offer::New(Backend { build, file })
        };
        // Stage the matching backend before offering a restart onto its UI.
        #[cfg(target_os = "macos")]
        if CLIENT_HOT_PREVIEW
            && let Err(error) = self.fetch_client(client, config, &bytes, &signature, &version)
        {
            eprintln!("UI library hot update check failed: {error}");
        }
        Ok(offer)
    }

    /// The UI library the manifest names, staged for the app's next launch.
    #[cfg(target_os = "macos")]
    fn fetch_client(
        &self,
        client: &Client,
        config: &Config,
        bytes: &[u8],
        signature: &[u8],
        version: &str,
    ) -> Result<(), String> {
        let Some((build, asset)) = named(config, bytes, signature, version, &CLIENT)? else {
            return Ok(());
        };
        let root = self.profile.join("updates");
        let name = stage(&CLIENT, version, build);
        let have = self.state.lock().unwrap().client.clone();
        if have.is_some_and(|have| build <= have.build) || refused(&root, &CLIENT, &name) {
            return Ok(());
        }
        let file = self.stage_file(client, &root.join(name), &asset, bytes, signature)?;
        self.state.lock().unwrap().client = Some(Backend { build, file });
        (self.wake)();
        Ok(())
    }

    /// Downloads `asset` into `directory`, its manifest last: a folder without one is not
    /// staged.
    fn stage_file(
        &self,
        client: &Client,
        directory: &Path,
        asset: &Asset,
        bytes: &[u8],
        signature: &[u8],
    ) -> Result<PathBuf, String> {
        fs::create_dir_all(directory).map_err(|_| "Could not stage update package")?;
        let part = directory.join(format!("{}.part", asset.name));
        self.download(client, asset, &part)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&part, fs::Permissions::from_mode(0o755))
                .map_err(|_| "Could not stage update package")?;
        }
        let file = directory.join(&asset.name);
        fs::rename(&part, &file)
            .and_then(|()| fs::write(directory.join(SIGNATURE), signature))
            .and_then(|()| fs::write(directory.join(MANIFEST), bytes))
            .map_err(|_| "Could not stage update package")?;
        Ok(file)
    }
}
