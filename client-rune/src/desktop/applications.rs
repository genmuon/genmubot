//! A downloaded Genmubot opened where it was unzipped isn't in Launchpad or the app list, and
//! macOS runs it from a read-only copy that can't update itself. The first time it opens like
//! that it offers to move itself into Applications and reopen from there.
use std::{
    ffi::CString,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use genmubot_client_core::i18n::t;

/// Marks the question asked, whatever the answer: it comes once per profile.
const ASKED: &str = "applications-asked";

/// Where the app moved itself to, when it did: open that with `reopen` and exit.
pub fn offer(profile: &Path) -> Option<PathBuf> {
    if profile.join(ASKED).exists() {
        return None;
    }
    let bundle = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.canonicalize().ok())
        .and_then(|exe| exe.ancestors().nth(3).map(Path::to_owned))
        .filter(|bundle| bundle.extension().is_some_and(|ext| ext == "app"))?;
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let folders: Vec<_> = std::iter::once(PathBuf::from("/Applications"))
        .chain(home.as_ref().map(|home| home.join("Applications")))
        .collect();
    if existing_installation(&bundle, &folders)
        || !should_offer(&bundle, home.as_deref(), downloaded(&bundle))
    {
        return None;
    }
    // Before the worker starts, as it does: the system's language (a first open has no saved
    // one yet). It sets the words once, so the worker's own call keeps these.
    genmubot_client_core::i18n::init(None);
    let choice = rfd::MessageDialog::new()
        .set_title("Genmubot")
        .set_description(t("把 Genmubot 移到「应用程序」文件夹？", &[]))
        .set_buttons(rfd::MessageButtons::OkCancelCustom(
            t("移动", &[]),
            t("不用", &[]),
        ))
        .show();
    let _ = std::fs::write(profile.join(ASKED), b"");
    if choice != rfd::MessageDialogResult::Custom(t("移动", &[])) {
        return None;
    }
    move_to_applications(&bundle, &folders)
        .inspect_err(|error| {
            let _ = rfd::MessageDialog::new()
                .set_title("Genmubot")
                .set_description(error)
                .set_level(rfd::MessageLevel::Warning)
                .show();
        })
        .ok()
}

/// Opens the moved copy, once this one has let go of the profile.
pub fn reopen(moved: &Path) -> Result<(), String> {
    Command::new("/usr/bin/open")
        .arg("-n")
        .arg(moved)
        .stdin(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
        .then_some(())
        .ok_or_else(move_error)
}

/// Only a download is asked about: a build run where it was made (no quarantine) is a
/// developer's or a reviewer's, and one already in an Applications folder is home.
fn should_offer(bundle: &Path, home: Option<&Path>, downloaded: bool) -> bool {
    let translocated = bundle.to_string_lossy().contains("/AppTranslocation/");
    let installed = bundle.parent().is_some_and(|folder| {
        folder == Path::new("/Applications")
            || home.is_some_and(|home| folder == home.join("Applications"))
    });
    !installed && (translocated || downloaded)
}

fn downloaded(bundle: &Path) -> bool {
    Command::new("/usr/bin/xattr")
        .args(["-p", "com.apple.quarantine"])
        .arg(bundle)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// The Personal Edition is an app of its own, so both can be installed. A numbered download, such
/// as "Genmubot 2.app", still gets the plain name.
fn destination(bundle: &Path, folder: &Path) -> PathBuf {
    let personal = bundle
        .file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with("Genmubot Personal"));
    folder.join(if personal {
        "Genmubot Personal.app"
    } else {
        "Genmubot.app"
    })
}

/// Never replace an installation in either Applications folder, including a dangling link.
fn existing_installation(bundle: &Path, folders: &[PathBuf]) -> bool {
    folders
        .iter()
        .any(|folder| destination(bundle, folder).symlink_metadata().is_ok())
}

/// Try the system folder, then the user's. Keep the original download even if reopening fails.
fn move_to_applications(bundle: &Path, folders: &[PathBuf]) -> Result<PathBuf, String> {
    for folder in folders {
        if existing_installation(bundle, folders) {
            break;
        }
        if let Some(installed) = install(bundle, folder) {
            return Ok(installed);
        }
    }
    Err(move_error())
}

fn move_error() -> String {
    t(
        "没能移到「应用程序」文件夹，请在访达里把 Genmubot 拖进去。",
        &[],
    )
}

/// Copy beside the destination first, then publish it without replacing any existing item.
fn install(bundle: &Path, folder: &Path) -> Option<PathBuf> {
    let target = destination(bundle, folder);
    if target.symlink_metadata().is_ok() {
        return None;
    }
    std::fs::create_dir_all(folder).ok()?;
    let staging = tempfile::Builder::new()
        .prefix(".genmubot-move-")
        .tempdir_in(folder)
        .ok()?;
    let staged = staging.path().join("Genmubot.app");
    let copied = Command::new("/usr/bin/ditto")
        .arg(bundle)
        .arg(&staged)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if !copied {
        return None;
    }
    let source = CString::new(staged.as_os_str().as_bytes()).ok()?;
    let destination = CString::new(target.as_os_str().as_bytes()).ok()?;
    // RENAME_EXCL also refuses a destination created while ditto was copying.
    // SAFETY: both CStrings are NUL terminated and outlive the call.
    let renamed =
        unsafe { libc::renamex_np(source.as_ptr(), destination.as_ptr(), libc::RENAME_EXCL) };
    (renamed == 0).then_some(target)
}

#[cfg(test)]
mod tests {
    use super::{install, move_to_applications, reopen, should_offer};
    use std::{path::Path, process::Command};

    #[test]
    fn an_existing_installation_is_never_replaced_by_a_download() {
        let root = tempfile::tempdir().unwrap();
        let (home, folder) = (root.path().join("home"), root.path().join("Applications"));
        let app = |at: &Path, version: &str| {
            std::fs::create_dir_all(at.join("Contents")).unwrap();
            std::fs::write(at.join("Contents/version"), version).unwrap();
        };
        std::fs::create_dir_all(home.join(".Trash")).unwrap();
        app(&folder.join("Genmubot.app"), "installed-newer");
        let download = root.path().join("Downloads/Genmubot.app");
        app(&download, "download-older");
        assert!(install(&download, &folder).is_none());
        assert_eq!(
            std::fs::read_to_string(folder.join("Genmubot.app/Contents/version")).unwrap(),
            "installed-newer"
        );
        assert_eq!(
            std::fs::read_to_string(download.join("Contents/version")).unwrap(),
            "download-older"
        );
        assert!(
            std::fs::read_dir(home.join(".Trash"))
                .unwrap()
                .next()
                .is_none()
        );
    }

    #[test]
    fn either_applications_folder_blocks_installing_another_copy() {
        for existing in [vec![0], vec![1], vec![0, 1]] {
            let root = tempfile::tempdir().unwrap();
            let folders = [
                root.path().join("Applications"),
                root.path().join("home/Applications"),
            ];
            let download = root.path().join("Downloads/Genmubot.app");
            std::fs::create_dir_all(download.join("Contents")).unwrap();
            std::fs::write(download.join("Contents/version"), "older").unwrap();
            for &index in &existing {
                let app = folders[index].join("Genmubot.app/Contents");
                std::fs::create_dir_all(&app).unwrap();
                std::fs::write(app.join("version"), "newer").unwrap();
            }
            assert!(move_to_applications(&download, &folders).is_err());
            assert_eq!(
                std::fs::read_to_string(download.join("Contents/version")).unwrap(),
                "older"
            );
            for (index, folder) in folders.iter().enumerate() {
                let app = folder.join("Genmubot.app");
                assert_eq!(app.exists(), existing.contains(&index));
                if app.exists() {
                    assert_eq!(
                        std::fs::read_to_string(app.join("Contents/version")).unwrap(),
                        "newer"
                    );
                }
            }
        }
    }

    #[test]
    fn the_personal_edition_installs_under_its_own_name_beside_the_official_app() {
        let root = tempfile::tempdir().unwrap();
        let folders = [root.path().join("Applications")];
        // Finder numbers a second download.
        for (download, name) in [
            ("Genmubot 2.app", "Genmubot.app"),
            ("Genmubot Personal 2.app", "Genmubot Personal.app"),
        ] {
            let bundle = root.path().join("Downloads").join(download);
            std::fs::create_dir_all(bundle.join("Contents")).unwrap();
            let installed = folders[0].join(name);
            assert_eq!(
                move_to_applications(&bundle, &folders),
                Ok(installed.clone())
            );
            assert!(installed.join("Contents").is_dir());
            assert!(
                move_to_applications(&bundle, &folders).is_err(),
                "a second copy of {name}"
            );
        }
    }

    #[test]
    fn failed_copy_and_failed_reopen_keep_the_download_usable() {
        let root = tempfile::tempdir().unwrap();
        let folders = [
            root.path().join("Applications"),
            root.path().join("home/Applications"),
        ];
        let download = root.path().join("Downloads/Genmubot.app");
        std::fs::create_dir_all(download.join("Contents")).unwrap();
        std::fs::write(download.join("Contents/version"), "download").unwrap();
        for folder in &folders {
            std::fs::create_dir_all(folder.parent().unwrap()).unwrap();
            std::fs::write(folder, "not a directory").unwrap();
        }
        assert!(move_to_applications(&download, &folders).is_err());
        assert_eq!(
            std::fs::read_to_string(download.join("Contents/version")).unwrap(),
            "download"
        );
        std::fs::remove_file(&folders[0]).unwrap();
        let installed = move_to_applications(&download, &folders).unwrap();
        assert!(
            reopen(&installed).is_err(),
            "synthetic bundle has no executable"
        );
        for app in [&download, &installed] {
            assert_eq!(
                std::fs::read_to_string(app.join("Contents/version")).unwrap(),
                "download"
            );
        }
    }

    #[test]
    fn personal_folder_fallback_reopens_a_synthetic_bundle_and_keeps_the_source() {
        use std::{
            ffi::OsStr,
            net::UdpSocket,
            os::unix::{ffi::OsStrExt, fs::PermissionsExt},
        };
        let root = tempfile::Builder::new()
            .prefix("genmubot-install-test-")
            .tempdir()
            .unwrap();
        let path = root.path().canonicalize().unwrap();
        let fixture_id = path.file_name().unwrap().to_str().unwrap();
        let folders = [path.join("Applications"), path.join("home/Applications")];
        std::fs::write(&folders[0], "not writable as a folder").unwrap();
        let download = path.join("Downloads/Genmubot.app");
        let executable = download.join("Contents/MacOS/probe");
        std::fs::create_dir_all(executable.parent().unwrap()).unwrap();

        // LaunchServices can run the probe even when macOS denies writes to the external volume.
        let signal = UdpSocket::bind("127.0.0.1:0").unwrap();
        signal
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let port = signal.local_addr().unwrap().port();
        let script =
            format!("#!/bin/sh\nprintf '%s' \"$0\" | /usr/bin/nc -nu -w 1 127.0.0.1 {port}\n");
        std::fs::write(&executable, &script).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(
            download.join("Contents/Info.plist"),
            format!(
                r#"<?xml version="1.0"?><plist version="1.0"><dict><key>CFBundleExecutable</key><string>probe</string><key>CFBundleIdentifier</key><string>com.genmubot.{fixture_id}</string><key>CFBundlePackageType</key><string>APPL</string></dict></plist>"#
            ),
        )
        .unwrap();
        let assert_launched_from = |expected: &Path| {
            let mut received = [0; 4096];
            let (count, _) = signal.recv_from(&mut received).unwrap_or_else(|error| {
                panic!("no launch signal from {}: {error}", expected.display())
            });
            assert_eq!(Path::new(OsStr::from_bytes(&received[..count])), expected);
        };

        let installed = move_to_applications(&download, &folders).unwrap();
        assert_eq!(installed, folders[1].join("Genmubot.app"));
        reopen(&installed).unwrap();
        assert_launched_from(&installed.join("Contents/MacOS/probe"));
        assert_eq!(std::fs::read(&executable).unwrap(), script.as_bytes());
        assert!(Command::new(&executable).status().unwrap().success());
        assert_launched_from(&executable);
    }

    #[test]
    fn missing_source_leaves_no_partial_app_and_dangling_targets_are_preserved() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("Applications");
        let missing = root.path().join("missing.app");
        assert!(install(&missing, &folder).is_none());
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
        let target = folder.join("Genmubot.app");
        std::os::unix::fs::symlink(&missing, &target).unwrap();
        assert!(move_to_applications(&missing, &[folder]).is_err());
        assert_eq!(std::fs::read_link(target).unwrap(), missing);
    }

    #[test]
    fn only_a_download_outside_applications_is_asked_to_move() {
        let home = Some(Path::new("/Users/me"));
        let at = |path: &str, downloaded| should_offer(Path::new(path), home, downloaded);
        assert!(at("/Users/me/Downloads/Genmubot.app", true));
        assert!(at(
            "/private/var/folders/x/T/AppTranslocation/ABC/d/Genmubot.app",
            false
        ));
        assert!(!at("/Applications/Genmubot.app", true));
        assert!(!at("/Users/me/Applications/Genmubot.app", true));
        assert!(
            !at("/Users/me/work/outputs/Genmubot.app", false),
            "a build where it was made"
        );
    }
}
