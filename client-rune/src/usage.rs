//! Local usage-statistics consent preference and version
//! upgrade transition tracking. Open-source builds (`crashes::default_enabled() == false`) count
//! nothing, get no folder for it and show no switch.
use crate::model::State;
use serde_json::Value;
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
};

static IO: Mutex<()> = Mutex::new(());
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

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

/// The EU and EEA, the UK, Switzerland, GDPR territories, and a system that does not report a region.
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

/// Persists the usage-statistics switch. Turning it off purges any local usage/state files in `dir`
/// except `choice`, and leaves `reset` for the local server: it may not see the switch off before
/// it is on again, and drops what it counted until then.
pub fn set_enabled(dir: &Path, on: bool) -> io::Result<()> {
    let _io = io_lock();
    fs::create_dir_all(dir)?;
    atomic_write(&dir.join("choice"), if on { b"on" } else { b"off" })?;
    if !on {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            if entry.file_name() != "choice" {
                let _ = fs::remove_file(entry.path());
            }
        }
        let _ = fs::write(dir.join("reset"), b"");
    }
    Ok(())
}

/// The switch in General Settings and first-run setup.
pub fn toggle(s: &mut State) {
    let Some(dir) = s.usage_dir.clone() else {
        return;
    };
    let next = !s.usage_stats;
    if set_enabled(&dir, next).is_ok() {
        s.onboarding.clear_telemetry();
        s.usage_stats = next;
    }
}

pub(crate) fn can_track_ui(s: &State) -> bool {
    !s.fixture && s.usage_stats && s.team().is_none() && !s.onboarding.on_team_page()
}

/// Emits a UI lifecycle telemetry event through `SessionHooks` when usage statistics are enabled
/// on a personal (non-team, non-fixture) workbench.
pub fn track_ui(s: &State, event: &'static str, properties: Value) {
    if can_track_ui(s) {
        s.hooks.session().track_ui_event(s, event, properties);
    }
}

/// Records the launched app version in `dir/last_version` and returns an upgrade or rollback
/// transition `(channel, from_version, to_version, result)` when the version changed since the
/// previous launch or a rollback marker was recorded.
pub fn note_launch_version(
    dir: &Path,
    profile_root: &Path,
    current_version: &str,
) -> Option<(&'static str, String, String, &'static str)> {
    let _io = io_lock();
    if !enabled(dir) || current_version.trim().is_empty() {
        return None;
    }
    let _ = fs::create_dir_all(dir);
    let last_path = dir.join("last_version");
    let previous = fs::read_to_string(&last_path)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let _ = atomic_write(&last_path, current_version.as_bytes());

    let failed_marker = profile_root.join("updates").join("failed");
    if let Ok(raw) = fs::read_to_string(&failed_marker) {
        let failed_version = raw
            .lines()
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if let Some(failed_to) = failed_version {
            let reported_path = dir.join("last_failed_version");
            let already = fs::read_to_string(&reported_path)
                .ok()
                .is_some_and(|s| s.trim() == failed_to);
            let numbers = |version: &str| -> Vec<u32> {
                version.split('.').map(|n| n.parse().unwrap_or(0)).collect()
            };
            // Retry takes the marker away and tries the same version again. Put in by hand, that
            // version may run after all, and going on from it to a newer one is an update.
            let again = previous.as_deref() == Some(failed_to.as_str())
                && numbers(current_version) < numbers(&failed_to);
            if !already || again {
                let _ = atomic_write(&reported_path, failed_to.as_bytes());
                return Some((
                    "full_package",
                    current_version.to_owned(),
                    failed_to,
                    "rolled_back",
                ));
            }
        }
    }

    match previous {
        Some(from) if from != current_version => {
            Some(("full_package", from, current_version.to_owned(), "ok"))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_that_want_a_yes_first_start_off_and_turning_off_purges_files() {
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
        fs::write(dir.join("last_version"), "1.0.10").unwrap();
        set_enabled(&dir, false).unwrap();
        assert!(!enabled(&dir));
        let mut left: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        left.sort();
        assert_eq!(left, ["choice", "reset"]);
    }

    #[cfg(unix)]
    #[test]
    fn turning_off_leaves_the_mark_in_a_folder_that_cannot_be_listed() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let dir = dir(home.path());
        set_enabled(&dir, true).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o300)).unwrap();
        let turned_off = set_enabled(&dir, false);
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        turned_off.unwrap();
        assert!(dir.join("reset").exists());
    }

    #[test]
    fn version_transitions_report_upgrades_and_rollbacks_once() {
        let home = tempfile::tempdir().unwrap();
        let dir = dir(home.path());
        set_enabled(&dir, true).unwrap();
        assert_eq!(note_launch_version(&dir, home.path(), "1.0.11"), None);
        assert_eq!(note_launch_version(&dir, home.path(), "1.0.11"), None);
        assert_eq!(
            note_launch_version(&dir, home.path(), "1.0.12"),
            Some(("full_package", "1.0.11".into(), "1.0.12".into(), "ok"))
        );
        fs::create_dir_all(home.path().join("updates")).unwrap();
        fs::write(
            home.path().join("updates").join("failed"),
            "1.0.13\nStart failed",
        )
        .unwrap();
        assert_eq!(
            note_launch_version(&dir, home.path(), "1.0.12"),
            Some((
                "full_package",
                "1.0.12".into(),
                "1.0.13".into(),
                "rolled_back"
            ))
        );
        assert_eq!(note_launch_version(&dir, home.path(), "1.0.12"), None);
        // Retry takes the marker away and tries the same version, which fails once more.
        let failed = home.path().join("updates").join("failed");
        fs::remove_file(&failed).unwrap();
        assert_eq!(
            note_launch_version(&dir, home.path(), "1.0.13"),
            Some(("full_package", "1.0.12".into(), "1.0.13".into(), "ok"))
        );
        fs::write(&failed, "1.0.13\nStart failed").unwrap();
        assert_eq!(
            note_launch_version(&dir, home.path(), "1.0.12"),
            Some((
                "full_package",
                "1.0.12".into(),
                "1.0.13".into(),
                "rolled_back"
            ))
        );
        assert_eq!(note_launch_version(&dir, home.path(), "1.0.12"), None);
        // Put in by hand it runs, with the marker still there, and is then updated.
        assert_eq!(
            note_launch_version(&dir, home.path(), "1.0.13"),
            Some(("full_package", "1.0.12".into(), "1.0.13".into(), "ok"))
        );
        assert_eq!(
            note_launch_version(&dir, home.path(), "1.0.14"),
            Some(("full_package", "1.0.13".into(), "1.0.14".into(), "ok"))
        );
    }
}
