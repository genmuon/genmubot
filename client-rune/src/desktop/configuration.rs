//! Startup configuration without process-global environment mutation.
//! Rune's tooling arguments remain separate from the application's profile arguments.
use super::autostart::{BACKGROUND_ARG, HOME_ARG, PORT_ARG};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

use crate::profiles::{DEFAULT_PORT, PROFILE_DIRECTORY};

#[derive(Clone, Debug, Default)]
pub struct Arguments {
    home: Option<PathBuf>,
    port: Option<u16>,
    background: bool,
    /// A `genmubot://team?…` invite Windows handed over as an argument.
    link: Option<String>,
    rune_args: Vec<String>,
}

impl Arguments {
    /// Pass argv without the executable name. Profile paths retain their OsString;
    /// only the remaining Rune tooling arguments must be Unicode, as Rune requires.
    pub fn parse_from(args: impl IntoIterator<Item = OsString>) -> Result<Self, String> {
        let mut result = Self::default();
        let mut args = args.into_iter();
        let mut open_from_link = false;
        while let Some(argument) = args.next() {
            match argument.to_str() {
                Some("genmubot://open") => open_from_link = true,
                Some(value) if value.starts_with("genmubot://team?") => {
                    open_from_link = true;
                    result.link = Some(value.to_owned());
                }
                Some(HOME_ARG) => {
                    let value = args.next().ok_or("--rune-home 需要目录路径。")?;
                    result.set_home(value)?;
                }
                Some(PORT_ARG) => {
                    let value = args.next().ok_or("--rune-port 需要端口。")?;
                    result.set_port(value)?;
                }
                Some(BACKGROUND_ARG) => {
                    if result.background {
                        return Err("--rune-background 不能重复。".into());
                    }
                    result.background = true;
                }
                Some(value) if value.starts_with("--rune-home=") => {
                    result.set_home(OsString::from(&value[HOME_ARG.len() + 1..]))?;
                }
                Some(value) if value.starts_with("--rune-port=") => {
                    result.set_port(OsString::from(&value[PORT_ARG.len() + 1..]))?;
                }
                Some(value) if value.starts_with("--rune-") => {
                    return Err("不支持的 Rune 客户端启动参数。".into());
                }
                _ => result.rune_args.push(
                    argument
                        .into_string()
                        .map_err(|_| "Rune 界面工具参数必须是有效的 Unicode。")?,
                ),
            }
        }
        if open_from_link {
            result.background = false;
        }
        Ok(result)
    }

    fn set_home(&mut self, home: OsString) -> Result<(), String> {
        if self.home.is_some() {
            return Err("--rune-home 不能重复。".into());
        }
        if home.is_empty() {
            return Err("--rune-home 需要目录路径。".into());
        }
        self.home = Some(home.into());
        Ok(())
    }

    fn set_port(&mut self, port: OsString) -> Result<(), String> {
        if self.port.is_some() {
            return Err("--rune-port 不能重复。".into());
        }
        self.port = Some(parse_port(&port)?);
        Ok(())
    }

    /// Feed a clone of these exact strings to `.args(...)` and to Rune's `Args` parser.
    /// A named scene or headless run must skip Configuration, instance, tray and worker startup.
    pub fn rune_args(&self) -> &[String] {
        &self.rune_args
    }

    pub fn link(&self) -> Option<&str> {
        self.link.as_deref()
    }

    /// Launch Services doesn't preserve these overrides when reopening a moved app.
    #[cfg(any(target_os = "macos", test))]
    pub fn custom_location(&self, environment: &Environment) -> bool {
        self.home.is_some()
            || self.port.is_some()
            || environment.home.is_some()
            || environment.port.is_some()
    }
}

#[derive(Clone, Debug, Default)]
pub struct Environment {
    pub home: Option<OsString>,
    pub port: Option<OsString>,
    pub real_home: Option<PathBuf>,
    /// Set by the updater when the app it replaces had started in the tray at login.
    pub background: bool,
}

impl Environment {
    pub fn capture() -> Self {
        Self {
            home: std::env::var_os("GENMUBOT_RUNE_HOME"),
            port: std::env::var_os("GENMUBOT_PORT"),
            real_home: std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
                .map(PathBuf::from),
            background: std::env::var_os("GENMUBOT_RUNE_BACKGROUND").is_some(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Configuration {
    profile: PathBuf,
    local_chat_home: PathBuf,
    port: u16,
    background: bool,
}

impl Configuration {
    /// Use the controller's existing isolation validator here, then pass this exact
    /// configuration to `start_with`. Keeping that validator in one place prevents
    /// the command line and environment paths from acquiring different safety rules.
    pub fn resolve(
        arguments: &Arguments,
        environment: Environment,
        validate_profile: impl FnOnce(PathBuf, Option<PathBuf>) -> Result<PathBuf, String>,
    ) -> Result<Self, String> {
        let port = match (arguments.port, environment.port) {
            (Some(port), _) => port,
            (None, Some(port)) => parse_port(&port)?,
            (None, None) => DEFAULT_PORT,
        };
        let real_home = environment
            .real_home
            .filter(|home| home.is_absolute())
            .and_then(|home| home.canonicalize().ok())
            .filter(|home| home.is_dir())
            .ok_or("无法确认当前用户的 HOME/USERPROFILE，未启动客户端。")?;
        let profile = arguments
            .home
            .clone()
            .or_else(|| environment.home.map(PathBuf::from))
            .unwrap_or_else(|| real_home.join(PROFILE_DIRECTORY));
        if !profile.is_absolute() {
            return Err("资料目录需要绝对路径。".into());
        }
        let profile = validate_profile(profile, Some(real_home.clone()))?;
        if !profile.is_absolute() || !profile.is_dir() {
            return Err("Rune 资料目录没有通过隔离验证。".into());
        }
        if profile.parent() == Some(real_home.as_path())
            && profile
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(crate::profiles::number)
                .is_some_and(|number| number > 1)
        {
            return Err(
                "这个资料目录由 Genmubot 的账号切换管理，请正常打开应用后切换账号。".into(),
            );
        }
        Ok(Self {
            profile,
            local_chat_home: real_home,
            port,
            background: arguments.background || environment.background,
        })
    }

    pub fn profile(&self) -> &Path {
        &self.profile
    }
    /// The user's own home, where the accounts' folders are.
    pub fn home(&self) -> &Path {
        &self.local_chat_home
    }
    pub fn local_chat_home(&self) -> Option<&Path> {
        cfg!(any(
            target_os = "macos",
            target_os = "windows",
            target_os = "linux"
        ))
        .then_some(self.local_chat_home.as_path())
    }
    pub fn port(&self) -> u16 {
        self.port
    }
    pub fn background(&self) -> bool {
        self.background
    }
}

fn parse_port(port: &std::ffi::OsStr) -> Result<u16, String> {
    port.to_str()
        .and_then(|port| port.parse::<u16>().ok())
        .filter(|port| super::autostart::valid_port(*port))
        .ok_or_else(|| "端口不能是 0、4317 或 4399。".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn args(values: &[&str]) -> Result<Arguments, String> {
        Arguments::parse_from(values.iter().map(OsString::from))
    }

    #[test]
    fn application_flags_do_not_reach_runes_tooling_parser() {
        let parsed = args(&[
            "--scene",
            "chat",
            "--rune-home",
            "/tmp/资料 $(literal)",
            "--rune-port=52919",
            "--rune-background",
            "--native",
            "--script",
            "input.json",
        ])
        .unwrap();
        assert_eq!(parsed.home, Some(PathBuf::from("/tmp/资料 $(literal)")));
        assert_eq!(parsed.port, Some(52919));
        assert!(parsed.background);
        assert_eq!(
            parsed.rune_args(),
            ["--scene", "chat", "--native", "--script", "input.json"]
        );
        // An invite opens the window and never reaches the tooling parser.
        let invite = "genmubot://team?company=gen12345678&user=tanaka";
        let parsed = args(&[BACKGROUND_ARG, invite]).unwrap();
        assert!(!parsed.background && parsed.rune_args().is_empty());
        assert_eq!(parsed.link(), Some(invite));
    }

    #[test]
    fn malformed_duplicate_and_unknown_flags_are_visible_errors() {
        for values in [
            vec![HOME_ARG],
            vec![PORT_ARG],
            vec!["--rune-home="],
            vec![PORT_ARG, "4317"],
            vec![PORT_ARG, "4399"],
            vec![PORT_ARG, "0"],
            vec![PORT_ARG, "65536"],
            vec![PORT_ARG, "abc"],
            vec![HOME_ARG, "/a", HOME_ARG, "/b"],
            vec![PORT_ARG, "52919", "--rune-port=52920"],
            vec![BACKGROUND_ARG, BACKGROUND_ARG],
            vec!["--rune-run-command", "arbitrary"],
        ] {
            assert!(args(&values).is_err(), "{values:?}");
        }
    }

    #[test]
    fn custom_profile_or_port_skips_application_relocation() {
        let empty = Environment::default();
        assert!(!Arguments::default().custom_location(&empty));
        for values in [
            vec![HOME_ARG, "/tmp/profile"],
            vec!["--rune-home=/tmp/profile"],
            vec![PORT_ARG, "4438"],
            vec!["--rune-port=52919"],
        ] {
            assert!(args(&values).unwrap().custom_location(&empty));
        }
        for environment in [
            Environment {
                home: Some("/tmp/profile".into()),
                ..Default::default()
            },
            Environment {
                port: Some("4438".into()),
                ..Default::default()
            },
        ] {
            assert!(Arguments::default().custom_location(&environment));
        }
    }

    #[test]
    fn command_line_overrides_environment_without_mutating_it() {
        let home = tempfile::tempdir().unwrap();
        let real = tempfile::tempdir().unwrap();
        let real_home = real.path().canonicalize().unwrap();
        let parsed = Arguments::parse_from([
            OsString::from(HOME_ARG),
            home.path().as_os_str().to_owned(),
            OsString::from(PORT_ARG),
            OsString::from("52919"),
            OsString::from(BACKGROUND_ARG),
        ])
        .unwrap();
        let environment = Environment {
            home: Some("/unused".into()),
            port: Some("invalid-but-overridden".into()),
            real_home: Some(real_home.clone()),
            background: false,
        };
        let configuration = Configuration::resolve(&parsed, environment, |profile, real| {
            assert_eq!(real, Some(real_home));
            Ok(profile)
        })
        .unwrap();
        assert_eq!(configuration.profile(), home.path());
        assert_eq!(configuration.port(), 52919);
        assert!(configuration.background());
    }

    #[test]
    fn ordinary_launch_starts_with_a_new_rune_profile_and_independent_port() {
        let real = tempfile::tempdir().unwrap();
        let home = real.path().canonicalize().unwrap();
        let configuration = Configuration::resolve(
            &Arguments::default(),
            Environment {
                real_home: Some(home.clone()),
                ..Default::default()
            },
            |profile, original| {
                assert_eq!(original.as_deref(), Some(home.as_path()));
                assert_eq!(profile, home.join(".genmubot-rune"));
                std::fs::create_dir(&profile).unwrap();
                Ok(profile)
            },
        )
        .unwrap();
        assert_eq!(configuration.port(), 4438);
        assert!(!home.join(".genmubot").exists());
    }

    #[test]
    fn bad_port_or_missing_home_does_not_call_the_filesystem_validator() {
        for environment in [
            Environment::default(),
            Environment {
                home: Some("/unused".into()),
                port: Some("4317".into()),
                real_home: None,
                background: false,
            },
            Environment {
                home: None,
                port: Some("52919".into()),
                real_home: None,
                background: false,
            },
        ] {
            assert!(
                Configuration::resolve(&Arguments::default(), environment, |_, _| panic!(
                    "invalid config must not create directories"
                ))
                .is_err()
            );
        }
    }

    #[test]
    fn isolation_failure_cannot_construct_a_configuration() {
        let real = tempfile::tempdir().unwrap();
        let parsed = args(&[HOME_ARG, "/tmp/not-trusted", PORT_ARG, "52919"]).unwrap();
        assert!(
            Configuration::resolve(
                &parsed,
                Environment {
                    real_home: Some(real.path().to_owned()),
                    ..Default::default()
                },
                |_, _| Err("isolation rejected".into())
            )
            .is_err()
        );
    }

    #[test]
    fn managed_accounts_cannot_start_independent_clients_even_on_other_ports() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().canonicalize().unwrap();
        for number in [2, 3] {
            let profile = home.join(format!("{PROFILE_DIRECTORY}-{number}"));
            std::fs::create_dir(&profile).unwrap();
            std::fs::write(profile.join("keep"), "account data").unwrap();
            for port in [None, Some("52919")] {
                let mut values = vec![OsString::from(HOME_ARG), profile.clone().into_os_string()];
                if let Some(port) = port {
                    values.extend([OsString::from(PORT_ARG), OsString::from(port)]);
                }
                let arguments = Arguments::parse_from(values).unwrap();
                assert!(
                    Configuration::resolve(
                        &arguments,
                        Environment {
                            real_home: Some(home.clone()),
                            ..Default::default()
                        },
                        crate::controller::isolated_profile,
                    )
                    .is_err(),
                    "managed account {number} must stay in the existing application"
                );
            }
            assert!(
                Configuration::resolve(
                    &Arguments::default(),
                    Environment {
                        home: Some(profile.clone().into_os_string()),
                        port: Some("52919".into()),
                        real_home: Some(home.clone()),
                        ..Default::default()
                    },
                    crate::controller::isolated_profile,
                )
                .is_err()
            );
            assert_eq!(
                std::fs::read_to_string(profile.join("keep")).unwrap(),
                "account data"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn aliases_cannot_start_an_independent_managed_account() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().canonicalize().unwrap();
        let profile = home.join(format!("{PROFILE_DIRECTORY}-2"));
        std::fs::create_dir(&profile).unwrap();
        let alias = home.join("profile-alias");
        std::os::unix::fs::symlink(&profile, &alias).unwrap();
        for path in [
            alias,
            profile.join("..").join(format!("{PROFILE_DIRECTORY}-2")),
        ] {
            let arguments = Arguments::parse_from([
                OsString::from(HOME_ARG),
                path.into_os_string(),
                OsString::from(PORT_ARG),
                OsString::from("52919"),
            ])
            .unwrap();
            assert!(
                Configuration::resolve(
                    &arguments,
                    Environment {
                        real_home: Some(home.clone()),
                        ..Default::default()
                    },
                    crate::controller::isolated_profile,
                )
                .is_err()
            );
        }
    }

    #[test]
    fn custom_profiles_outside_the_managed_slots_remain_available() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().canonicalize().unwrap();
        let outside = tempfile::tempdir().unwrap();
        for profile in [
            home.join(PROFILE_DIRECTORY),
            home.join("trial"),
            home.join("tests").join(format!("{PROFILE_DIRECTORY}-2")),
            outside.path().join(format!("{PROFILE_DIRECTORY}-2")),
            home.join(format!("{PROFILE_DIRECTORY}-02")),
        ] {
            let arguments = Arguments::parse_from([
                OsString::from(HOME_ARG),
                profile.clone().into_os_string(),
                OsString::from(PORT_ARG),
                OsString::from("52919"),
            ])
            .unwrap();
            let config = Configuration::resolve(
                &arguments,
                Environment {
                    real_home: Some(home.clone()),
                    ..Default::default()
                },
                crate::controller::isolated_profile,
            )
            .unwrap();
            assert_eq!(config.profile(), profile.canonicalize().unwrap());
            assert_eq!(config.port(), 52919);
        }
    }

    #[test]
    fn missing_or_unresolvable_real_home_never_calls_isolation_validator() {
        let root = tempfile::tempdir().unwrap();
        let parsed = Arguments::parse_from([
            OsString::from(HOME_ARG),
            root.path().as_os_str().to_owned(),
            OsString::from(PORT_ARG),
            OsString::from("52919"),
        ])
        .unwrap();
        for real_home in [
            None,
            Some(root.path().join("does-not-exist")),
            Some(PathBuf::from("relative-home")),
        ] {
            let error = Configuration::resolve(
                &parsed,
                Environment {
                    real_home,
                    ..Default::default()
                },
                |_, _| panic!("unknown real HOME must not invoke validator"),
            )
            .unwrap_err();
            assert!(error.contains("HOME/USERPROFILE"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn non_unicode_profile_is_preserved_but_non_unicode_tooling_is_rejected() {
        use std::os::unix::ffi::OsStringExt;
        let path = OsString::from_vec(b"/tmp/profile-\xff".to_vec());
        let parsed = Arguments::parse_from([OsString::from(HOME_ARG), path.clone()]).unwrap();
        assert_eq!(parsed.home.unwrap().into_os_string(), path);
        assert!(Arguments::parse_from([OsString::from_vec(vec![0xff])]).is_err());
    }
}
