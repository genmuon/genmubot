//! Resolve an installation from the executable that actually won the PATH lookup.
//! The client never supplies a path, a package name or a manager command.
use super::*;
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
};

#[derive(Debug, PartialEq)]
pub(super) enum Package {
    Npm {
        prefix: PathBuf,
        name: &'static str,
    },
    #[cfg(not(windows))]
    Brew {
        brew: PathBuf,
        token: &'static str,
        cask: bool,
    },
    #[cfg(windows)]
    WinGet(&'static str),
}

pub(super) fn identify(provider: &str, link: &Path, real: &Path) -> Option<Package> {
    #[cfg(not(windows))]
    {
        let bin = link.parent()?.canonicalize().ok()?;
        if !bin.ends_with("bin") {
            return None;
        }
        let prefix = bin.parent()?.to_owned();
        let modules = prefix.join("lib/node_modules");
        if let Some(name) = npm_name(provider, real, &modules) {
            return Some(Package::Npm { prefix, name });
        }
        let relative = real.strip_prefix(&prefix).ok()?;
        let (token, cask) = match provider {
            "claude" if relative.starts_with("Caskroom/claude-code@latest") => {
                ("claude-code@latest", true)
            }
            "claude" if relative.starts_with("Caskroom/claude-code") => ("claude-code", true),
            "codex" if relative.starts_with("Caskroom/codex") => ("codex", true),
            "opencode" if relative.starts_with("Cellar/opencode") => ("opencode", false),
            _ => return None,
        };
        let brew = prefix.join("bin/brew");
        Some(Package::Brew { brew, token, cask })
    }
    #[cfg(windows)]
    {
        if let Some(id) = winget_id(provider, real) {
            return Some(Package::WinGet(id));
        }
        let binary = runner::ENGINES
            .iter()
            .find(|&&(id, _, _)| id == provider)?
            .2;
        let modules = link.ancestors().find(|p| {
            p.ends_with("node_modules")
                && p.parent()
                    .is_some_and(|dir| dir.join(format!("{binary}.cmd")).is_file())
        })?;
        let root = modules.canonicalize().ok()?;
        let name = npm_name(provider, real, &root).or_else(|| {
            (provider == "codex"
                && real.starts_with(root.join("@openai/codex-win32-x64"))
                && modules.join("@openai/codex").is_dir())
            .then_some("@openai/codex")
        })?;
        Some(Package::Npm {
            prefix: modules.parent()?.to_owned(),
            name,
        })
    }
}

fn npm_name(provider: &str, real: &Path, modules: &Path) -> Option<&'static str> {
    let package = updates::package(provider)?;
    [
        Some(package),
        (provider == "opencode").then_some("@opencode/cli"),
    ]
    .into_iter()
    .flatten()
    .find(|name| real.starts_with(modules.join(name)))
}

#[cfg(any(windows, test))]
fn winget_id(provider: &str, real: &Path) -> Option<&'static str> {
    let id = match provider {
        "claude" => "Anthropic.ClaudeCode",
        "codex" => "OpenAI.Codex",
        _ => return None,
    };
    let package = real.ancestors().find(|p| {
        p.parent()
            .is_some_and(|root| root.ends_with("WinGet/Packages"))
    })?;
    let (name, source) = package.file_name()?.to_str()?.split_once('_')?;
    (id.eq_ignore_ascii_case(name) && source.starts_with("Microsoft.Winget.Source_")).then_some(id)
}

impl Package {
    /// None selects uninstall. Upgrades stay with the same manager and prefix.
    pub(super) fn command(
        &self,
        a: &App,
        path: Option<&OsStr>,
        version: Option<&[u64]>,
    ) -> Option<Command> {
        let mut cmd = match self {
            Self::Npm { prefix, name } => {
                let mut cmd = npm(a, prefix, path)?;
                cmd.args([
                    if version.is_some() {
                        "install"
                    } else {
                        "uninstall"
                    },
                    "--global",
                    "--prefix",
                ])
                .arg(prefix);
                if let Some(version) = version {
                    cmd.arg(format!("{name}@{}", updates::shown(version)));
                } else {
                    cmd.args(["--ignore-scripts", name]);
                }
                cmd
            }
            #[cfg(not(windows))]
            Self::Brew { brew, token, cask } => {
                if !brew.is_file() {
                    return None;
                }
                let mut cmd = providers::cli(a, brew);
                cmd.args([
                    if version.is_some() {
                        "upgrade"
                    } else {
                        "uninstall"
                    },
                    if *cask { "--cask" } else { "--formula" },
                    token,
                ])
                .env("HOMEBREW_NO_AUTOREMOVE", "1")
                .env("HOMEBREW_NO_INSTALL_CLEANUP", "1");
                cmd
            }
            #[cfg(windows)]
            Self::WinGet(id) => {
                let winget = readiness::executable_on_path("winget", path)?;
                let mut cmd = providers::cli(a, winget);
                cmd.args([
                    if version.is_some() {
                        "upgrade"
                    } else {
                        "uninstall"
                    },
                    "--id",
                    id,
                    "--exact",
                    "--source",
                    "winget",
                    "--disable-interactivity",
                ]);
                cmd
            }
        };
        cmd.env("NO_COLOR", "1");
        Some(cmd)
    }
}

#[cfg(not(windows))]
fn npm(a: &App, prefix: &Path, path: Option<&OsStr>) -> Option<Command> {
    let path = std::env::join_paths(
        std::iter::once(prefix.join("bin")).chain(path.into_iter().flat_map(std::env::split_paths)),
    )
    .ok()?;
    let mut cmd = providers::cli(a, readiness::executable_on_path("npm", Some(&path))?);
    cmd.env("PATH", path);
    Some(cmd)
}

#[cfg(windows)]
fn npm(a: &App, prefix: &Path, path: Option<&OsStr>) -> Option<Command> {
    let path = std::env::join_paths(
        std::iter::once(prefix.to_owned()).chain(path.into_iter().flat_map(std::env::split_paths)),
    )
    .ok()?;
    let node = readiness::executable_on_path("node", Some(&path))?;
    let script = std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("node_modules/npm/bin/npm-cli.js"))
        .find(|p| p.is_file())?;
    let mut cmd = providers::cli(a, node);
    cmd.arg(script).env("PATH", path);
    Some(cmd)
}

pub(super) async fn uninstall(mut cmd: Command) -> Result<(), ApiError> {
    cmd.stdout(Stdio::null());
    if matches!(timeout(Duration::from_secs(90), cmd.status()).await, Ok(Ok(status)) if status.success())
    {
        Ok(())
    } else {
        Err(conflict(
            "软件包管理器未能卸载此 CLI。请检查所选电脑的安装权限。",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn winget_needs_the_selected_providers_exact_package() {
        let real = Path::new("Microsoft/WinGet/Packages/Anthropic.ClaudeCode_Microsoft.Winget.Source_8wekyb3d8bbwe/claude.exe");
        assert_eq!(winget_id("claude", real), Some("Anthropic.ClaudeCode"));
        assert_eq!(winget_id("codex", real), None);
        assert_eq!(
            winget_id(
                "claude",
                Path::new("other/Anthropic.ClaudeCode_Microsoft.Winget.Source_1/claude.exe")
            ),
            None
        );
    }

    #[cfg(unix)]
    fn executable(path: &Path, script: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn global_managers_update_and_remove_the_active_install_without_signing_out() {
        use std::{fs, os::unix::fs::symlink};
        let a = crate::solo_app();
        for (target, manager, expected) in [
            (
                "lib/node_modules/@anthropic-ai/claude-code/cli.js",
                "npm",
                "uninstall --global --prefix",
            ),
            (
                "Caskroom/claude-code/2.1.1/claude",
                "brew",
                "uninstall --cask claude-code",
            ),
            (
                "Caskroom/claude-code@latest/2.1.2/claude",
                "brew",
                "uninstall --cask claude-code@latest",
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            let prefix = root.join("a separate prefix");
            let bin = prefix.join("bin");
            let home = root.join("home");
            let other = home.join("bin/claude");
            let real = prefix.join(target);
            let link = bin.join("claude");
            let tool = bin.join(manager);
            let path = std::env::join_paths([&bin, &home.join("bin")]).unwrap();
            executable(&other, "exit 1");
            executable(&real, "exit 1");
            executable(&tool, "exit 1");
            symlink(&real, &link).unwrap();
            let package = identify("claude", &link, &real).unwrap();
            assert!(identify("codex", &link, &real).is_none());
            let cmd = package.command(&a, Some(&path), Some(&[2, 1, 3])).unwrap();
            assert_eq!(cmd.as_std().get_program(), tool);
            assert_eq!(
                cmd.as_std().get_args().next().unwrap(),
                if manager == "brew" {
                    "upgrade"
                } else {
                    "install"
                }
            );
            let remove = || {
                super::super::uninstall_unix_in(&a, &home, Some(&path), "claude", "claude", &|| {
                    Ok(())
                })
            };
            assert!(remove().await.is_err());
            assert!(link.exists());
            executable(&tool, "exit 0");
            assert!(
                remove().await.is_err(),
                "a successful exit alone is insufficient"
            );
            executable(
                &tool,
                r#"echo "$*" > "$0.record"
                /bin/rm -- "$(/usr/bin/dirname "$0")/claude""#,
            );
            remove().await.unwrap();
            let record = fs::read_to_string(tool.with_extension("record")).unwrap();
            assert!(record.trim().starts_with(expected), "{record}");
            if manager == "npm" {
                assert_eq!(
                    record.trim(),
                    format!(
                        "{expected} {} --ignore-scripts @anthropic-ai/claude-code",
                        prefix.display()
                    )
                );
            }
            assert_eq!(
                readiness::executable_on_path("claude", Some(&path)),
                Some(other)
            );
        }
    }
}
