//! Per-profile, current-user login startup. Construction and inspection never register a job.
//!
//! Only an explicit user choice can create a registration. An existing registration may
//! follow an upgraded executable after checking that it still belongs to this profile.
//! macOS uses a LaunchAgent for the next login (it does not bootstrap or launch it immediately).
//! Linux uses a per-user XDG desktop entry. Windows uses HKCU Run only.
//! No shell, AppleScript, administrator hive, or process launch is used.

use std::path::Path;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::path::PathBuf;

pub const HOME_ARG: &str = "--rune-home";
pub const PORT_ARG: &str = "--rune-port";
pub const BACKGROUND_ARG: &str = "--rune-background";

const MAX_REGISTRATION_BYTES: usize = 64 * 1024;

/// Disabled by default in fixtures and unsupported platforms. It owns no external resources.
pub struct Autostart {
    registration: Option<Registration>,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    config_dir: Option<PathBuf>,
}

struct Registration {
    identity: String,
    profile: String,
    executable: String,
    port: u16,
}

impl Autostart {
    /// A fixture-safe adapter: it never reads or changes system startup settings.
    pub fn disabled() -> Self {
        Self {
            registration: None,
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            config_dir: None,
        }
    }

    /// Capture the explicitly selected profile and port, without registering or launching anything.
    pub fn with_port(profile: &Path, executable: &Path, port: u16) -> Result<Self, String> {
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            let _ = (profile, executable, port);
            Ok(Self::disabled())
        }
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        {
            let registration = Registration::from_paths(profile, executable, port)?;
            Ok(Self {
                registration: Some(registration),
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                config_dir: Some(files::config_dir()?),
            })
        }
    }

    /// Whether there is a login item to switch at all.
    pub fn available(&self) -> bool {
        self.registration.is_some()
    }

    /// Read current registration state. This never creates a file or registry key.
    /// A conflicting or externally altered entry is an error, not permission to overwrite it.
    pub fn is_enabled(&self) -> Result<bool, String> {
        let Some(registration) = &self.registration else {
            return Ok(false);
        };
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            files::is_enabled(self.config_dir.as_deref().unwrap(), registration)
        }
        #[cfg(target_os = "windows")]
        {
            windows::is_enabled(registration)
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            let _ = registration;
            Ok(false)
        }
    }

    /// Persist the user's explicit choice. Success means a login registration was changed;
    /// it does not mean the OS has launched, approved, or displayed the application.
    /// Disabled fixture adapters reject enable and make disable a no-op.
    pub fn explicit_user_set_enabled(&self, enabled: bool) -> Result<(), String> {
        let Some(registration) = &self.registration else {
            return if enabled {
                Err("当前运行模式不能注册开机启动。".into())
            } else {
                Ok(())
            };
        };
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            files::set_enabled(self.config_dir.as_deref().unwrap(), registration, enabled)
        }
        #[cfg(target_os = "windows")]
        {
            windows::set_enabled(registration, enabled)
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            let _ = (registration, enabled);
            Err("当前系统尚不支持开机启动。".into())
        }
    }
}

impl Registration {
    fn from_paths(profile: &Path, executable: &Path, port: u16) -> Result<Self, String> {
        if !profile.is_absolute() || !executable.is_absolute() || !valid_port(port) {
            return Err("开机启动需要绝对路径与独立的后台端口。".into());
        }
        let profile = profile
            .canonicalize()
            .map_err(|_| "开机启动的用户目录不存在。")?;
        let executable = executable
            .canonicalize()
            .map_err(|_| "开机启动的程序不存在。")?;
        if !profile.is_dir() || !executable.is_file() {
            return Err("开机启动的目录或程序类型不正确。".into());
        }
        let profile = checked_text(&profile)?;
        let executable = checked_text(&executable)?;
        Ok(Self::from_validated(profile, executable, port))
    }

    fn from_validated(profile: String, executable: String, port: u16) -> Self {
        // A stable, filesystem-safe identifier. It is not an authentication token. Existing
        // registrations must also carry the full matching profile before any mutation.
        let mut hash = 0x6c62272e07bb014262b821756295c58du128;
        for byte in profile.as_bytes() {
            hash ^= u128::from(*byte);
            hash = hash.wrapping_mul(0x0000000001000000000000000000013bu128);
        }
        Self {
            identity: format!("com.genmubot.rune.{hash:032x}"),
            profile,
            executable,
            port,
        }
    }

    fn arguments(&self) -> Vec<String> {
        vec![
            self.executable.clone(),
            HOME_ARG.into(),
            self.profile.clone(),
            PORT_ARG.into(),
            self.port.to_string(),
            BACKGROUND_ARG.into(),
        ]
    }

    /// Permit an upgraded executable or port only when the old entry still belongs to this
    /// exact profile and has the complete known startup contract. Never accept extra commands.
    fn owns_arguments(&self, args: &[String]) -> bool {
        args.len() == 6
            && absolute_command_path(&args[0])
            && args[1] == HOME_ARG
            && args[2] == self.profile
            && args[3] == PORT_ARG
            && args[4].parse::<u16>().is_ok_and(valid_port)
            && args[5] == BACKGROUND_ARG
    }
}

pub(super) fn valid_port(port: u16) -> bool {
    port != 0 && port != 4317 && port != 4399
}

fn checked_text(path: &Path) -> Result<String, String> {
    let value = path
        .to_str()
        .ok_or("开机启动的路径必须是有效的 Unicode。")?;
    if value.is_empty() || value.len() > 16_384 || value.chars().any(char::is_control) {
        return Err("开机启动的路径包含不支持的字符。".into());
    }
    Ok(value.to_owned())
}

fn absolute_command_path(path: &str) -> bool {
    !path.is_empty() && !path.chars().any(char::is_control) && Path::new(path).is_absolute()
}

/// Standard Windows CRT quoting: every argument is quoted, and backslashes immediately before
/// a quote or the closing delimiter are doubled. This is a command line, never shell text.
#[cfg(any(target_os = "windows", test))]
fn quote_windows_argument(argument: &str) -> String {
    let mut quoted = String::from("\"");
    let mut slashes = 0;
    for ch in argument.chars() {
        if ch == '\\' {
            slashes += 1;
        } else {
            quoted.extend(std::iter::repeat_n(
                '\\',
                slashes * if ch == '"' { 2 } else { 1 },
            ));
            slashes = 0;
            if ch == '"' {
                quoted.push('\\');
            }
            quoted.push(ch);
        }
    }
    quoted.extend(std::iter::repeat_n('\\', slashes * 2));
    quoted.push('"');
    quoted
}

#[cfg(any(target_os = "windows", test))]
fn windows_command(arguments: &[String]) -> String {
    arguments
        .iter()
        .map(|arg| quote_windows_argument(arg))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(any(target_os = "windows", test))]
fn checked_windows_run_command(arguments: &[String]) -> Result<String, String> {
    let command = windows_command(arguments);
    // HKCU Run is more restrictive than CreateProcess. Count UTF-16 code units so non-BMP
    // profile names cannot pass the limit by using fewer Rust chars.
    // https://learn.microsoft.com/en-us/windows/win32/setupapi/run-and-runonce-registry-keys
    if command.encode_utf16().count() > 260 {
        return Err("开机启动命令超过 Windows 的 260 字符限制，请缩短程序或用户目录路径。".into());
    }
    Ok(command)
}

/// Parse only the canonical form emitted above. Reject arbitrary external command-line syntax
/// rather than guessing whether a registry value belongs to us.
#[cfg(any(target_os = "windows", test))]
fn parse_windows_command(command: &str) -> Option<Vec<String>> {
    if command.len() > MAX_REGISTRATION_BYTES || command.contains('\0') {
        return None;
    }
    let mut arguments = vec![];
    let mut input = command.chars().peekable();
    loop {
        match input.next() {
            Some('"') => {}
            None => break,
            _ => return None,
        }
        let mut value = String::new();
        loop {
            match input.next()? {
                '"' => break,
                '\\' => {
                    let mut count = 1;
                    while input.peek() == Some(&'\\') {
                        input.next();
                        count += 1;
                    }
                    if input.peek() == Some(&'"') {
                        value.extend(std::iter::repeat_n('\\', count / 2));
                        if count % 2 == 1 {
                            input.next();
                            value.push('"');
                        }
                    } else {
                        value.extend(std::iter::repeat_n('\\', count));
                    }
                }
                ch => value.push(ch),
            }
        }
        arguments.push(value);
        match input.next() {
            None => break,
            Some(' ') if input.peek().is_some() => {}
            _ => return None,
        }
    }
    if windows_command(&arguments) == command {
        Some(arguments)
    } else {
        None
    }
}

#[cfg(any(target_os = "linux", all(test, target_os = "macos")))]
mod linux;

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod files {
    #[cfg(target_os = "linux")]
    use super::linux::{entry_bytes, owns_entry};
    use super::*;
    use std::{
        fs::{self, File, OpenOptions},
        io::{Read, Write},
        os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
        sync::atomic::{AtomicU64, Ordering},
    };

    static TEMP_ID: AtomicU64 = AtomicU64::new(0);
    #[cfg(target_os = "macos")]
    const PROFILE_KEY: &str = "GenmubotRuneProfile";
    #[cfg(target_os = "macos")]
    const VERSION_KEY: &str = "GenmubotRuneAutostartVersion";

    #[cfg(target_os = "macos")]
    const LOGIN_DIR: &str = "LaunchAgents";
    #[cfg(target_os = "linux")]
    const LOGIN_DIR: &str = "autostart";

    pub(super) fn config_dir() -> Result<PathBuf, String> {
        #[cfg(target_os = "linux")]
        if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
        {
            // Drop trailing slashes before checking the directory itself for symlinks.
            return Ok(dir.components().collect());
        }
        let path = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or("无法确认当前用户的登录目录。")?;
        let home = path.canonicalize().map_err(|e| e.to_string())?;
        check_directory(&home)?;
        Ok(home.join(if cfg!(target_os = "macos") {
            "Library"
        } else {
            ".config"
        }))
    }

    fn check_directory(path: &Path) -> Result<(), String> {
        let metadata = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        // SAFETY: geteuid takes no arguments and cannot fail.
        if !metadata.is_dir()
            || metadata.file_type().is_symlink()
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.mode() & 0o022 != 0
        {
            return Err("登录项目录不是当前用户的安全目录。".into());
        }
        Ok(())
    }

    fn agent_directory(config: &Path, create: bool) -> Result<Option<PathBuf>, String> {
        #[cfg(target_os = "macos")]
        check_directory(config.parent().unwrap())?;
        let directory = config.join(LOGIN_DIR);
        for path in [config, &directory] {
            match fs::symlink_metadata(path) {
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    if !create {
                        return Ok(None);
                    }
                    fs::DirBuilder::new()
                        .recursive(true)
                        .mode(0o700)
                        .create(path)
                        .map_err(|e| e.to_string())?;
                }
                Err(error) => return Err(error.to_string()),
            }
            check_directory(path)?;
        }
        Ok(Some(directory))
    }

    fn agent_path(directory: &Path, registration: &Registration) -> PathBuf {
        let extension = if cfg!(target_os = "macos") {
            "plist"
        } else {
            "desktop"
        };
        directory.join(format!("{}.{extension}", registration.identity))
    }

    fn read_owned(path: &Path, registration: &Registration) -> Result<Option<Vec<u8>>, String> {
        let mut file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.to_string()),
        };
        let metadata = file.metadata().map_err(|e| e.to_string())?;
        // SAFETY: geteuid takes no arguments and cannot fail.
        if !metadata.is_file()
            || metadata.nlink() != 1
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.mode() & 0o022 != 0
            || metadata.len() > MAX_REGISTRATION_BYTES as u64
        {
            return Err("登录项文件的链接、权限或大小不安全。".into());
        }
        let mut bytes = vec![];
        Read::by_ref(&mut file)
            .take(MAX_REGISTRATION_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() > MAX_REGISTRATION_BYTES || !owns_entry(&bytes, registration) {
            return Err(genmubot_client_core::i18n::t(
                "已有的登录项不属于这份 Genmubot 资料，未做修改。",
                &[],
            ));
        }
        Ok(Some(bytes))
    }

    #[cfg(target_os = "macos")]
    fn owns_entry(bytes: &[u8], registration: &Registration) -> bool {
        let Ok(value) = plist::Value::from_reader_xml(bytes) else {
            return false;
        };
        let Some(dict) = value.as_dictionary() else {
            return false;
        };
        let args = dict
            .get("ProgramArguments")
            .and_then(plist::Value::as_array)
            .and_then(|array| {
                array
                    .iter()
                    .map(|value| value.as_string().map(str::to_owned))
                    .collect::<Option<Vec<_>>>()
            });
        dict.len() == 5
            && dict.get("Label").and_then(plist::Value::as_string)
                == Some(registration.identity.as_str())
            && dict.get(PROFILE_KEY).and_then(plist::Value::as_string)
                == Some(registration.profile.as_str())
            && dict
                .get(VERSION_KEY)
                .and_then(plist::Value::as_unsigned_integer)
                == Some(1)
            && dict.get("RunAtLoad").and_then(plist::Value::as_boolean) == Some(true)
            && args.is_some_and(|args| registration.owns_arguments(&args))
    }

    #[cfg(target_os = "macos")]
    fn entry_bytes(registration: &Registration) -> Result<Vec<u8>, String> {
        let mut dict = plist::Dictionary::new();
        dict.insert("Label".into(), registration.identity.clone().into());
        dict.insert(PROFILE_KEY.into(), registration.profile.clone().into());
        dict.insert(VERSION_KEY.into(), 1u64.into());
        dict.insert("RunAtLoad".into(), true.into());
        dict.insert(
            "ProgramArguments".into(),
            plist::Value::Array(
                registration
                    .arguments()
                    .into_iter()
                    .map(plist::Value::String)
                    .collect(),
            ),
        );
        let mut bytes = vec![];
        plist::Value::Dictionary(dict)
            .to_writer_xml(&mut bytes)
            .map_err(|e| e.to_string())?;
        Ok(bytes)
    }

    pub(super) fn is_enabled(config: &Path, registration: &Registration) -> Result<bool, String> {
        let Some(directory) = agent_directory(config, false)? else {
            return Ok(false);
        };
        Ok(read_owned(&agent_path(&directory, registration), registration)?.is_some())
    }

    pub(super) fn set_enabled(
        config: &Path,
        registration: &Registration,
        enabled: bool,
    ) -> Result<(), String> {
        let Some(directory) = agent_directory(config, enabled)? else {
            return Ok(());
        };
        let path = agent_path(&directory, registration);
        let existing = read_owned(&path, registration)?;
        if !enabled {
            if existing.is_some() {
                fs::remove_file(path).map_err(|e| e.to_string())?;
                File::open(directory)
                    .and_then(|directory| directory.sync_all())
                    .map_err(|e| e.to_string())?;
            }
            return Ok(());
        }
        let bytes = entry_bytes(registration)?;
        if existing.as_deref() == Some(bytes.as_slice()) {
            return Ok(());
        }
        let temporary = directory.join(format!(
            ".{}.{}-{}.tmp",
            registration.identity,
            std::process::id(),
            TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let result = (|| {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&temporary)
                .map_err(|e| e.to_string())?;
            file.write_all(&bytes).map_err(|e| e.to_string())?;
            file.sync_all().map_err(|e| e.to_string())?;
            // Check ownership again before replacing an older version's registration. A new
            // registration uses a no-clobber link so an unexpected destination is never lost.
            let latest = read_owned(&path, registration)?;
            if latest != existing {
                return Err("登录项在修改期间发生变化，请重试。".into());
            }
            if existing.is_some() {
                fs::rename(&temporary, &path).map_err(|e| e.to_string())?;
            } else {
                fs::hard_link(&temporary, &path).map_err(|e| e.to_string())?;
                fs::remove_file(&temporary).map_err(|e| e.to_string())?;
            }
            File::open(&directory)
                .and_then(|directory| directory.sync_all())
                .map_err(|e| e.to_string())?;
            Ok(())
        })();
        let _ = fs::remove_file(&temporary);
        result
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn temporary_file_adapter_registers_upgrades_and_removes_only_owned_profile() {
            let home = tempfile::tempdir().unwrap();
            let config = home.path().join("config");
            let original = Registration::from_validated(
                "/tmp/isolated & 资料".into(),
                "/tmp/old-app".into(),
                52801,
            );
            assert!(!is_enabled(&config, &original).unwrap());
            assert!(!config.exists());
            set_enabled(&config, &original, true).unwrap();
            assert!(is_enabled(&config, &original).unwrap());
            let upgraded = Registration::from_validated(
                original.profile.clone(),
                "/tmp/new-app".into(),
                52802,
            );
            set_enabled(&config, &upgraded, true).unwrap();
            let path = agent_path(&config.join(LOGIN_DIR), &upgraded);
            assert_eq!(fs::read(&path).unwrap(), entry_bytes(&upgraded).unwrap());
            #[cfg(target_os = "linux")]
            assert_eq!(
                path,
                config
                    .join("autostart")
                    .join(format!("{}.desktop", upgraded.identity))
            );
            let unrelated = path.with_file_name("unrelated");
            fs::write(&unrelated, b"other application").unwrap();
            set_enabled(&config, &upgraded, false).unwrap();
            assert!(!path.exists());
            assert_eq!(fs::read(unrelated).unwrap(), b"other application");
            set_enabled(&config, &upgraded, false).unwrap();
        }

        #[test]
        fn temporary_file_adapter_refuses_directory_symlink_file_hardlink_and_foreign_data() {
            use std::os::unix::fs::symlink;
            let home = tempfile::tempdir().unwrap();
            let config = home.path().join("config");
            let outside = tempfile::tempdir().unwrap();
            let registration =
                Registration::from_validated("/tmp/isolated".into(), "/tmp/Genmubot".into(), 52801);
            symlink(outside.path(), &config).unwrap();
            assert!(set_enabled(&config, &registration, true).is_err());
            assert!(!outside.path().join(LOGIN_DIR).exists());
            fs::remove_file(&config).unwrap();
            set_enabled(&config, &registration, true).unwrap();
            let path = agent_path(&config.join(LOGIN_DIR), &registration);
            let link = outside.path().join("shared");
            fs::hard_link(&path, &link).unwrap();
            assert!(set_enabled(&config, &registration, false).is_err());
            assert!(path.exists());
            fs::remove_file(link).unwrap();
            fs::write(&path, b"unrelated registration").unwrap();
            assert!(set_enabled(&config, &registration, false).is_err());
            assert!(set_enabled(&config, &registration, true).is_err());
            assert_eq!(fs::read(path).unwrap(), b"unrelated registration");
        }

        #[cfg(target_os = "macos")]
        #[test]
        fn plist_escapes_paths_and_accepts_our_upgraded_executable() {
            let original = Registration::from_validated(
                "/tmp/用户 & <profile>".into(),
                "/Applications/Genmu & <old>/Genmubot".into(),
                52801,
            );
            let bytes = entry_bytes(&original).unwrap();
            let text = std::str::from_utf8(&bytes).unwrap();
            assert!(text.contains("&amp;"));
            assert!(text.contains("&lt;"));
            assert!(owns_entry(&bytes, &original));
            let upgraded = Registration::from_validated(
                original.profile.clone(),
                "/Applications/Genmubot.app/Contents/MacOS/Genmubot".into(),
                52802,
            );
            assert!(owns_entry(&bytes, &upgraded));
            let other =
                Registration::from_validated("/tmp/other".into(), upgraded.executable, 52802);
            assert!(!owns_entry(&bytes, &other));
        }

        #[cfg(target_os = "macos")]
        #[test]
        fn plist_rejects_extra_launch_keys_and_command_arguments() {
            let registration =
                Registration::from_validated("/tmp/isolated".into(), "/tmp/Genmubot".into(), 52801);
            let bytes = entry_bytes(&registration).unwrap();
            let mut value = plist::Value::from_reader_xml(bytes.as_slice()).unwrap();
            value
                .as_dictionary_mut()
                .unwrap()
                .insert("Program".into(), "/bin/sh".into());
            let mut altered = vec![];
            value.to_writer_xml(&mut altered).unwrap();
            assert!(!owns_entry(&altered, &registration));
            value.as_dictionary_mut().unwrap().remove("Program");
            value
                .as_dictionary_mut()
                .unwrap()
                .get_mut("ProgramArguments")
                .unwrap()
                .as_array_mut()
                .unwrap()
                .push("--unexpected-command".into());
            altered.clear();
            value.to_writer_xml(&mut altered).unwrap();
            assert!(!owns_entry(&altered, &registration));
            assert!(!owns_entry(b"not a plist", &registration));
        }
    }
}

#[cfg(target_os = "windows")]
mod windows {
    use super::*;
    use windows_registry::{CURRENT_USER, Key};

    const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

    fn missing(code: u32) -> bool {
        code == 0x80070002
    }

    fn read_owned(registration: &Registration) -> Result<Option<String>, String> {
        let key = match CURRENT_USER.open(RUN_KEY) {
            Ok(key) => key,
            Err(error) if missing(error.code().0 as u32) => return Ok(None),
            Err(error) => return Err(error.to_string()),
        };
        match key.get_string(&registration.identity) {
            Ok(command) => {
                if parse_windows_command(&command)
                    .is_some_and(|args| registration.owns_arguments(&args))
                {
                    Ok(Some(command))
                } else {
                    Err(genmubot_client_core::i18n::t(
                        "已有的登录项不属于这份 Genmubot 资料，未做修改。",
                        &[],
                    ))
                }
            }
            Err(error) if missing(error.code().0 as u32) => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    }

    pub(super) fn is_enabled(registration: &Registration) -> Result<bool, String> {
        // This reports our HKCU registration only. Windows Startup Apps policy or the user can
        // still suppress execution, so UI must not describe this as a launch guarantee.
        Ok(read_owned(registration)?.is_some())
    }

    pub(super) fn set_enabled(registration: &Registration, enabled: bool) -> Result<(), String> {
        // Validate before opening or creating any registry key. Keep reads and removal able
        // to handle an older overlong entry so the user can still turn it off.
        let command = enabled
            .then(|| checked_windows_run_command(&registration.arguments()))
            .transpose()?;
        let existing = read_owned(registration)?;
        if !enabled && existing.is_none() {
            return Ok(());
        }
        let key: Key = if enabled {
            CURRENT_USER.create(RUN_KEY)
        } else {
            CURRENT_USER.options().write().open(RUN_KEY)
        }
        .map_err(|e| e.to_string())?;
        // Only this current user's value is touched. Never use HKLM or change StartupApproved
        // policy; an OS-level startup disable remains the user's choice.
        if read_owned(registration)? != existing {
            return Err("登录项在修改期间发生变化，请重试。".into());
        }
        if let Some(command) = command {
            key.set_string(&registration.identity, command)
                .map_err(|e| e.to_string())
        } else {
            key.remove_value(&registration.identity)
                .map_err(|e| e.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_adapter_is_disabled_without_native_calls() {
        let adapter = Autostart::disabled();
        assert!(adapter.registration.is_none());
        assert_eq!(adapter.is_enabled(), Ok(false));
        assert!(adapter.explicit_user_set_enabled(true).is_err());
        assert_eq!(adapter.explicit_user_set_enabled(false), Ok(()));
    }

    #[test]
    fn profile_identity_is_stable_and_upgrade_independent() {
        let a = Registration::from_validated("/tmp/资料".into(), "/app/old".into(), 52001);
        let b = Registration::from_validated("/tmp/资料".into(), "/app/new".into(), 52002);
        let c = Registration::from_validated("/tmp/other".into(), "/app/new".into(), 52002);
        assert_eq!(a.identity, b.identity);
        assert_ne!(a.identity, c.identity);
        assert!(
            a.identity
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.')
        );
        assert!(!valid_port(0));
        assert!(!valid_port(4317));
        assert!(!valid_port(4399));
        assert!(valid_port(52001));
    }

    #[test]
    fn argument_contract_never_accepts_extra_commands_or_other_profiles() {
        let a = Registration::from_validated(
            if cfg!(windows) {
                r"C:\profiles\one"
            } else {
                "/profiles/one"
            }
            .into(),
            if cfg!(windows) {
                r"C:\apps\Genmubot.exe"
            } else {
                "/apps/Genmubot"
            }
            .into(),
            52001,
        );
        assert!(a.owns_arguments(&a.arguments()));
        let mut extra = a.arguments();
        extra.push("--exec=anything".into());
        assert!(!a.owns_arguments(&extra));
        let mut other = a.arguments();
        other[2] = "another profile".into();
        assert!(!a.owns_arguments(&other));
        let mut installed_port = a.arguments();
        installed_port[4] = "4317".into();
        assert!(!a.owns_arguments(&installed_port));
    }

    #[test]
    fn windows_quote_roundtrip_preserves_spaces_quotes_backslashes_and_unicode() {
        let args = vec![
            r"C:\Program Files\Genmubot\Genmubot.exe".into(),
            "--rune-home".into(),
            "C:\\用户资料\\a & b\\tail\\".into(),
            "a\\\"quoted\"value".into(),
            "".into(),
        ];
        let command = windows_command(&args);
        assert_eq!(parse_windows_command(&command), Some(args));
        assert!(command.starts_with("\"C:\\Program Files\\"));
        assert!(parse_windows_command("unquoted.exe --anything").is_none());
        assert!(parse_windows_command("\"unterminated").is_none());
        assert!(parse_windows_command("\"ok\" & \"evil\"").is_none());
        assert!(parse_windows_command("\"ok\"\0").is_none());
    }

    #[test]
    fn windows_run_enable_checks_utf16_limit_without_native_writes() {
        assert!(checked_windows_run_command(&["x".repeat(258)]).is_ok());
        assert!(checked_windows_run_command(&["x".repeat(259)]).is_err());
        assert!(checked_windows_run_command(&["😀".repeat(129)]).is_ok());
        assert!(checked_windows_run_command(&["😀".repeat(130)]).is_err());

        let registration = Registration::from_validated(
            format!(r"C:\profiles\{}", "资料😀".repeat(70)),
            format!(r"C:\applications\{}\Genmubot.exe", "a".repeat(180)),
            52001,
        );
        assert!(checked_windows_run_command(&registration.arguments()).is_err());
        // Inspection/removal has no enable-length gate; old values remain parseable.
        let old_command = windows_command(&registration.arguments());
        assert_eq!(
            parse_windows_command(&old_command),
            Some(registration.arguments())
        );
    }
}
