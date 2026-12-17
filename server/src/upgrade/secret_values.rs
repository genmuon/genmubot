//! Secret detection, display redaction and explicitly retained values.
use super::*;
use crate::attachments::workspace_files as workspace_fs;
use crate::chat_secrets::vendor_token;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    ffi::OsStr,
    fs::File,
    io::{self, Read, Write},
};

const STRING_LIMIT: usize = 256 * 1024;

/// Last words of a name that holds a secret. `token_count` and `secret_ref` don't end in one.
const SECRET_NAMES: &[&str] = &[
    "apikey",
    "accesskey",
    "privatekey",
    "secretkey",
    "secret",
    "token",
    "password",
    "passwd",
];
const PLACEHOLDERS: &[&str] = &["xxx", "your", "example", "placeholder", "changeme", "..."];

fn add(found: &mut Found, value: &str, name: &str) {
    found
        .entry(value.to_owned())
        .or_insert_with(|| name.to_owned());
}
pub(super) fn secret_name(key: &str) -> bool {
    let mut words = vec![String::new()];
    let mut lower = false;
    for c in key.chars() {
        if !(c.is_ascii_alphanumeric() || "_-.".contains(c)) {
            return false;
        }
        if !c.is_ascii_alphanumeric() || (lower && c.is_ascii_uppercase()) {
            words.push(String::new());
        }
        lower = c.is_ascii_lowercase();
        if c.is_ascii_alphanumeric() {
            words.last_mut().unwrap().push(c.to_ascii_lowercase());
        }
    }
    let tail = words
        .iter()
        .rev()
        .take(2)
        .rev()
        .cloned()
        .collect::<String>();
    // Also becomes a shell variable, which can't start with a digit: "1Password:" is prose.
    key.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && SECRET_NAMES
            .iter()
            .any(|name| words.last().is_some_and(|last| last == name) || tail == *name)
}
fn secret_value(value: &str) -> bool {
    let lower = value.to_lowercase();
    (8..=512).contains(&value.len())
        && value.bytes().all(|b| b.is_ascii_graphic())
        && !value.starts_with(['$', '%', '/', '.', '*', '<', '#'])
        && !value.contains("://")
        && value.bytes().any(|b| b.is_ascii_alphabetic())
        && value
            .bytes()
            .any(|b| b.is_ascii_digit() || !(b.is_ascii_alphabetic() || b"._-".contains(&b)))
        && !PLACEHOLDERS.iter().any(|p| lower.contains(p))
}
fn env_name(key: &str) -> String {
    key.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect()
}
fn private_keys(text: &str, found: &mut Found) {
    let mut rest = text;
    while let Some(start) = rest.find("-----BEGIN ") {
        rest = &rest[start..];
        let Some(end) = rest.find("-----END ") else {
            return;
        };
        let close = rest[end + 9..].find("-----").map(|i| end + 9 + i + 5);
        let close = close.unwrap_or(rest.len());
        if rest[..end].contains("PRIVATE KEY") {
            add(found, &rest[..close], "PRIVATE_KEY");
        }
        rest = &rest[close..];
    }
}
/// Known limit: known vendor prefixes and NAME=value shapes only. A password said in plain words
/// stays in the export and goes to the model; that is the ceiling of a text scan.
pub(super) fn scan(text: &str, found: &mut Found) {
    private_keys(text, found);
    let words: Vec<&str> = text
        .split(|c: char| !c.is_ascii_graphic() || "\"'`,;()[]{}<>|\\".contains(c))
        .filter(|w| !w.is_empty())
        .collect();
    for (i, word) in words.iter().enumerate() {
        let bare = word.trim_matches(['.', ':']);
        if let Some(name) = vendor_token(bare) {
            add(found, bare, name);
            continue;
        }
        if word.eq_ignore_ascii_case("bearer") {
            if let Some(value) = words.get(i + 1).filter(|v| secret_value(v)) {
                add(found, value, "BEARER_TOKEN");
            }
            continue;
        }
        let pair = match word.split_once(['=', ':']) {
            Some(("", "")) => i
                .checked_sub(1)
                .map(|p| words[p])
                .zip(words.get(i + 1).copied()),
            Some((key, "")) => words.get(i + 1).map(|value| (key, *value)),
            pair => pair,
        };
        if let Some((key, value)) = pair.filter(|(k, v)| secret_name(k) && secret_value(v)) {
            add(found, value, &env_name(key));
        }
    }
}
/// The kinds of secret in a text, for a package that must not carry any.
pub fn secret_names(text: &str) -> Vec<String> {
    let mut found = Found::default();
    scan(text, &mut found);
    found.into_values().collect()
}
/// The text with every secret this scan knows replaced by a marker naming it (`redact`), for words
/// about to leave the computer.
pub fn without_secrets(text: &str) -> String {
    let mut found = Found::default();
    scan(text, &mut found);
    redact(text, &secrets(&found))
}
pub(super) fn walk(value: &Value, found: &mut Found) {
    match value {
        Value::String(text) if text.len() <= STRING_LIMIT => scan(text, found),
        Value::Array(items) => items.iter().for_each(|v| walk(v, found)),
        Value::Object(fields) => fields.values().for_each(|v| walk(v, found)),
        _ => {}
    }
}

/// In value order, so the preview and the upgrade give the same names.
pub(super) fn secrets(found: &Found) -> Vec<Secret> {
    let mut used = HashMap::<&str, usize>::new();
    found
        .iter()
        .map(|(value, name)| {
            let seen = used.entry(name).or_default();
            *seen += 1;
            Secret {
                id: format!("{:x}", Sha256::digest(value.as_bytes()))[..16].to_owned(),
                name: match seen {
                    1 => name.clone(),
                    n => format!("{name}_{n}"),
                },
                value: value.clone(),
            }
        })
        .collect()
}
pub(super) fn mask(value: &str) -> String {
    if value.len() < 16 {
        return "••••••••".into();
    }
    let last: String = value.chars().rev().take(4).collect();
    let first: String = value.chars().take(4).collect();
    format!("{first}…{}", last.chars().rev().collect::<String>())
}
pub(super) fn redact(text: &str, all: &[Secret]) -> String {
    let mut longest: Vec<&Secret> = all.iter().collect();
    longest.sort_by_key(|s| std::cmp::Reverse(s.value.len()));
    longest.iter().fold(text.to_owned(), |text, secret| {
        text.replace(&secret.value, &format!("[密钥 {}]", secret.name))
    })
}
fn serialize(kept: &[&Secret]) -> String {
    kept.iter()
        .map(|s| format!("export {}='{}'\n", s.name, s.value.replace('\'', "'\\''")))
        .collect()
}
// Parse the entire UTF-8 file before setting variables. Quoted values may span lines.
pub(super) const POWERSHELL_LOAD: &str = r#"$raw = [string](Get-Content -LiteralPath .genmubot/secrets.env -Encoding UTF8 -Raw -ErrorAction Stop); $keys = [regex]::Match($raw, "\A\s*(?:export (?<name>[A-Za-z_][A-Za-z0-9_]*)='(?<value>(?>[^']+|'\\'')*)'[ \t\r]*(?:\n|\z)\s*)*\z"); if (!$keys.Success) { throw 'Invalid secrets file format' }; $names = $keys.Groups['name'].Captures; $values = $keys.Groups['value'].Captures; for ($i = 0; $i -lt $names.Count; $i++) { [Environment]::SetEnvironmentVariable($names[$i].Value, $values[$i].Value.Replace("'\''", "'")) }"#;

/// How a bot's shell reads the kept keys in, in the same command that uses them.
pub fn load_instructions() -> String {
    let shell = ". .genmubot/secrets.env";
    if cfg!(windows) {
        format!("如果用 PowerShell，先 `{POWERSHELL_LOAD}`；如果用 bash，先 `{shell}`")
    } else {
        format!("先 `{shell}`")
    }
}
pub(super) fn write_secrets(
    a: &crate::App,
    project: &FsPath,
    kept: &[&Secret],
) -> std::io::Result<()> {
    replace_file(a, &project.join(SECRET_FILE), &serialize(kept), None)
}
/// Reads back what `serialize` wrote. A value can hold anything, `export ` and line breaks
/// included, so it ends only at a quote that is not the `'\''` escape.
fn parse(text: &str) -> io::Result<Vec<(String, String)>> {
    let mut found = Vec::new();
    let mut rest = text.trim_start();
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "Invalid secrets file format");
    while !rest.is_empty() {
        let assignment = rest.strip_prefix("export ").ok_or_else(invalid)?;
        let (name, after) = assignment.split_once("='").ok_or_else(invalid)?;
        if !valid_env_name(name) {
            return Err(invalid());
        }
        let mut value = String::new();
        let mut chars = after.char_indices();
        let mut end = None;
        while let Some((i, ch)) = chars.next() {
            if ch != '\'' {
                value.push(ch);
            } else if after[i..].starts_with("'\\''") {
                value.push('\'');
                chars.nth(2);
            } else {
                end = Some(i + 1);
                break;
            }
        }
        let tail = after[end.ok_or_else(invalid)?..].trim_start_matches([' ', '\t', '\r']);
        if !tail.is_empty() && !tail.starts_with('\n') {
            return Err(invalid());
        }
        found.push((name.to_owned(), value));
        rest = tail.trim_start();
    }
    Ok(found)
}
fn valid_env_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}
fn contents(project: &FsPath) -> io::Result<Option<String>> {
    let path = project.join(SECRET_FILE);
    #[cfg(target_os = "linux")]
    if workspace_fs::shared_fs() {
        return match workspace_fs::read_bytes_no_follow(&path, 1 << 20) {
            Ok(bytes) => String::from_utf8(bytes)
                .map(Some)
                .map_err(|_| io::ErrorKind::InvalidData.into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        };
    }
    match path.symlink_metadata() {
        Ok(_) => crate::attachments::read_text_no_follow(&path, 1 << 20)
            .map(Some)
            .ok_or_else(|| io::ErrorKind::InvalidData.into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}
fn entries(project: &FsPath) -> io::Result<Vec<(String, String)>> {
    parse(contents(project)?.as_deref().unwrap_or(""))
}
/// The keys saved for the Bot in `project`, by name.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub fn kept_entries(project: &std::path::Path) -> Vec<(String, String)> {
    entries(project).unwrap_or_default()
}
/// What a run must keep out of its stored output.
pub fn kept_values(project: &str) -> Vec<String> {
    entries(FsPath::new(project))
        .unwrap_or_default()
        .into_iter()
        .map(|(_, value)| value)
        .collect()
}
const SECRET_TEMP_PREFIX: &str = ".secrets.env.tmp-";

/// Keep both paths out of ordinary staging before writing any secret bytes.
fn protect_from_git(
    a: &crate::App,
    file: &FsPath,
    temporary: &FsPath,
    create_missing_ignore: bool,
) -> io::Result<()> {
    let dir = file.parent().unwrap();
    let project = dir.parent().unwrap();
    let pinned = workspace_fs::PinnedPath::directory(dir)?;
    let ignore = pinned.as_path().join(".gitignore");
    let needs_ignore = match fs::symlink_metadata(&ignore) {
        Ok(metadata) if metadata.is_file() => false,
        Ok(_) => {
            return Err(io::Error::other(
                "Secret directory .gitignore is not a file",
            ))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => true,
        Err(error) => return Err(error),
    };
    let create_ignore = || -> io::Result<()> {
        if needs_ignore {
            if !create_missing_ignore {
                return Err(io::Error::other(
                    "Cannot verify the existing workspace ignore rules",
                ));
            }
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&ignore)?
                .write_all(b"*\n")?;
        }
        Ok(())
    };
    let missing_rule = || {
        io::Error::other(
            "Before saving a key, ignore /secrets.env and /.secrets.env.tmp-* in .genmubot/.gitignore",
        )
    };
    for root in project.ancestors() {
        let git = root.join(".git");
        let metadata = match fs::symlink_metadata(&git) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        let git_command = || -> io::Result<std::process::Command> {
            let member = a.hooks.execution().cli_home(a).is_some();
            let git = if member { "/usr/bin/git" } else { "git" };
            let mut cmd = a
                .hooks
                .execution()
                .workload_command(a, git, Some(project))?;
            if !member {
                cmd.env_clear();
                if let Some(path) = crate::service::resolved_path() {
                    cmd.env("PATH", path);
                }
                if let Some(value) = std::env::var_os("SYSTEMROOT") {
                    cmd.env("SYSTEMROOT", value);
                }
            } else if root == project && metadata.is_dir() {
                // The service can own .git inside the sandbox user's managed Bot workspace.
                let mut safe = std::ffi::OsString::from("safe.directory=");
                safe.push(project);
                cmd.arg("-c").arg(safe);
            }
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
            }
            cmd.current_dir(project)
                .args(["-c", "core.fsmonitor=false"])
                .stdin(std::process::Stdio::null());
            Ok(cmd)
        };
        let mut cmd = git_command()?;
        cmd.args([
            "ls-files",
            "--cached",
            "--",
            ":(icase,literal).genmubot/secrets.env",
        ]);
        if needs_ignore {
            cmd.arg(":(icase,literal).genmubot/.gitignore");
        }
        let tracked = cmd.output();
        match tracked {
            Ok(output) if output.status.success() && output.stdout.is_empty() => {}
            Ok(output) if output.status.success() => {
                return Err(io::Error::other(
                    "Git tracks the project key file or its missing .gitignore",
                ));
            }
            // Genmubot can initialize a Windows workspace without Git or an index.
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    && metadata.is_dir()
                    && !git.join("index").try_exists()? =>
            {
                break;
            }
            _ => return Err(io::Error::other("Cannot check the workspace Git index")),
        }
        create_ignore()?;
        let output = git_command()?
            .args(["check-ignore", "--", SECRET_FILE])
            .arg(FsPath::new(".genmubot").join(temporary.file_name().unwrap()))
            .output()?;
        return if output.status.success() && output.stdout.split(|b| *b == b'\n').count() == 3 {
            Ok(())
        } else {
            Err(missing_rule())
        };
    }
    // Without a Git worktree to check, accept the standard ignore file or explicit final rules.
    create_ignore()?;
    #[cfg(target_os = "linux")]
    let contents = if workspace_fs::shared_fs() {
        String::from_utf8(workspace_fs::read_pinned_bytes(&ignore, 1 << 20)?)
            .map_err(|_| io::ErrorKind::InvalidData)?
    } else {
        fs::read_to_string(ignore)?
    };
    #[cfg(not(target_os = "linux"))]
    let contents = fs::read_to_string(ignore)?;
    let mut rules = contents.lines().rev();
    let last = rules.next();
    if (last == Some("*") && rules.next().is_none())
        || (last == Some("/.secrets.env.tmp-*") && rules.next() == Some("/secrets.env"))
    {
        Ok(())
    } else {
        Err(missing_rule())
    }
}

/// The new file is private from creation and atomically replaces the destination. In a team the
/// person's sandbox, which runs as their own user in the service's group, reads it too.
fn replace_file(
    a: &crate::App,
    file: &FsPath,
    text: &str,
    mode: Option<fs::Permissions>,
) -> io::Result<()> {
    let pinned = workspace_fs::PinnedPath::entry(file)?;
    let target = pinned.as_path();
    let dir = target.parent().unwrap();
    let mut builder = tempfile::Builder::new();
    builder.prefix(SECRET_TEMP_PREFIX);
    #[cfg(windows)]
    let mut fresh = {
        let _ = mode;
        builder.make_in(dir, private::create)?
    };
    #[cfg(not(windows))]
    let mut fresh = builder.tempfile_in(dir)?;
    protect_from_git(a, file, fresh.path(), true)?;
    fresh.write_all(text.as_bytes())?;
    #[cfg(unix)]
    fresh.as_file().set_permissions(mode.unwrap_or_else(|| {
        std::os::unix::fs::PermissionsExt::from_mode(if a.hooks.policy().in_team(a) {
            0o640
        } else {
            0o600
        })
    }))?;
    fresh
        .into_temp_path()
        .persist(target)
        .map_err(|e| e.error)?;
    Ok(())
}
#[cfg(windows)]
mod private {
    use std::{
        fs::File,
        io,
        os::windows::{ffi::OsStrExt, io::FromRawHandle},
        path::Path,
    };
    use windows_sys::Win32::{
        Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE},
        Security::{
            AddAccessAllowedAce, GetTokenInformation, InitializeAcl, InitializeSecurityDescriptor,
            SetSecurityDescriptorControl, SetSecurityDescriptorDacl, SetSecurityDescriptorOwner,
            TokenUser, ACL, ACL_REVISION, SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR,
            SE_DACL_PROTECTED, TOKEN_QUERY, TOKEN_USER,
        },
        Storage::FileSystem::{
            CreateFileW, GetVolumeInformationByHandleW, CREATE_NEW, FILE_ALL_ACCESS,
            FILE_ATTRIBUTE_NORMAL, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        },
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };
    const SECURITY_DESCRIPTOR_REVISION: u32 = 1;
    const FILE_PERSISTENT_ACLS: u32 = 8;

    fn check(ok: i32) -> io::Result<()> {
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    /// A new file whose access list is protected (nothing inherited from the folder) and holds one
    /// entry: full access for the account this server runs as. Created that way, so there is no
    /// moment when someone else could open it.
    pub(super) fn create(path: &Path) -> io::Result<File> {
        let file = with_descriptor(|descriptor| {
            let attributes = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: std::ptr::from_ref(descriptor).cast_mut().cast(),
                bInheritHandle: 0,
            };
            let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
            // SAFETY: the file name and security descriptor live through the call.
            let handle = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    &attributes,
                    CREATE_NEW,
                    FILE_ATTRIBUTE_NORMAL,
                    std::ptr::null_mut(),
                )
            };
            if handle == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: CreateFileW returned a new owned handle.
            Ok(unsafe { File::from_raw_handle(handle) })
        })?;
        if let Err(error) = ensure_acl(&file) {
            drop(file);
            let _ = std::fs::remove_file(path);
            return Err(error);
        }
        Ok(file)
    }

    pub(super) fn with_descriptor<T>(
        make: impl FnOnce(&SECURITY_DESCRIPTOR) -> io::Result<T>,
    ) -> io::Result<T> {
        // Word-aligned room for a TOKEN_USER and its SID, and for a one-entry ACL.
        let mut user = [0u64; 64];
        let mut acl = [0u32; 64];
        // SAFETY: every pointer is to a local buffer that outlives the calls using it.
        unsafe {
            let mut token = std::ptr::null_mut();
            check(OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_QUERY,
                &mut token,
            ))?;
            let mut needed = 0;
            let got = check(GetTokenInformation(
                token,
                TokenUser,
                user.as_mut_ptr().cast(),
                std::mem::size_of_val(&user) as u32,
                &mut needed,
            ));
            CloseHandle(token);
            got?;
            let sid = (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid;
            let acl = acl.as_mut_ptr().cast::<ACL>();
            check(InitializeAcl(acl, 256, ACL_REVISION))?;
            check(AddAccessAllowedAce(acl, ACL_REVISION, FILE_ALL_ACCESS, sid))?;
            let mut descriptor: SECURITY_DESCRIPTOR = std::mem::zeroed();
            let buffer = std::ptr::addr_of_mut!(descriptor).cast();
            check(InitializeSecurityDescriptor(
                buffer,
                SECURITY_DESCRIPTOR_REVISION,
            ))?;
            check(SetSecurityDescriptorOwner(buffer, sid, 0))?;
            check(SetSecurityDescriptorDacl(buffer, 1, acl, 0))?;
            check(SetSecurityDescriptorControl(
                buffer,
                SE_DACL_PROTECTED,
                SE_DACL_PROTECTED,
            ))?;
            make(&descriptor)
        }
    }

    // FAT and exFAT take the access list and ignore it. Refuse before writing secret bytes.
    pub(super) fn ensure_acl(file: &File) -> io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        let mut flags = 0;
        // SAFETY: the file handle and flags buffer live through the call.
        let enforced = unsafe {
            GetVolumeInformationByHandleW(
                file.as_raw_handle(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut flags,
                std::ptr::null_mut(),
                0,
            )
        } != 0
            && flags & FILE_PERSISTENT_ACLS != 0;
        if !enforced {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "This drive cannot keep the key private; move the bot's folder to an NTFS drive",
            ));
        }
        Ok(())
    }
}
/// Write a historical in-workspace card value using the original safeguards.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub fn keep_value(a: &crate::App, project: &str, name: &str, value: &str) -> io::Result<()> {
    let project = FsPath::new(project);
    let project = if workspace_fs::shared_fs() {
        workspace_fs::PinnedPath::directory(project)?;
        project.to_owned()
    } else {
        project.canonicalize()?
    };
    let file = project.join(SECRET_FILE);
    let dir = file.parent().unwrap();
    // The bot owns this folder and can plant a link here; the server must not read or write
    // the owner's own files through it.
    for path in [dir, file.as_path()] {
        if fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(std::io::Error::other(format!(
                "{} is a link",
                path.display()
            )));
        }
    }
    let previous = contents(&project)?;
    let mut all: Vec<Secret> = parse(previous.as_deref().unwrap_or(""))?
        .into_iter()
        .filter(|(kept, _)| kept != name)
        .map(|(name, value)| Secret {
            id: String::new(),
            name,
            value,
        })
        .collect();
    all.push(Secret {
        id: String::new(),
        name: name.to_owned(),
        value: value.to_owned(),
    });
    workspace_fs::create_dir_no_follow(dir)?;
    // A new file renamed into place replaces a link planted meanwhile instead of following it.
    replace_file(a, &file, &serialize(&all.iter().collect::<Vec<_>>()), None)
}

const SAVED_FILE: &str = "secrets.env";
const SAVED_LIMIT: u64 = 1 << 20;

fn old_secret_dir(project: &str) -> io::Result<Option<File>> {
    let project = FsPath::new(project);
    let root = match workspace_fs::open_workspace_root(project) {
        Ok(root) => root,
        Err(_)
            if fs::symlink_metadata(project)
                .is_err_and(|e| e.kind() == io::ErrorKind::NotFound) =>
        {
            return Ok(None);
        }
        Err(_) => return Err(io::Error::other("Invalid workspace directory")),
    };
    match workspace_fs::open_existing_workspace_child(&root, OsStr::new(".genmubot"), true) {
        Ok(dir) => Ok(Some(dir)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn old_secret_text(dir: &File, name: &str) -> io::Result<Option<String>> {
    let file = match workspace_fs::open_existing_workspace_child(dir, OsStr::new(name), false) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    // Another name must not give a Bot access to the same secret file.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if file.metadata()?.nlink() != 1 {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the file handle and information buffer live through the call.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
            || info.nNumberOfLinks != 1
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    let mut value = String::new();
    file.take(SAVED_LIMIT + 1).read_to_string(&mut value)?;
    if value.len() as u64 > SAVED_LIMIT || value.contains('\0') {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(value))
}

/// The work computer treats an empty list as removal. Only a missing mirror is empty.
pub fn workspace_values(project: &FsPath) -> io::Result<Vec<(String, String)>> {
    let project = project.to_str().ok_or(io::ErrorKind::InvalidInput)?;
    let Some(dir) = old_secret_dir(project)? else {
        return Ok(Vec::new());
    };
    parse(old_secret_text(&dir, SAVED_FILE)?.as_deref().unwrap_or(""))
}

#[cfg(windows)]
pub fn create_private_file(path: &FsPath) -> io::Result<File> {
    private::create(path)
}

pub fn has_matching_value(project: &str, name: &str, value: &str) -> io::Result<bool> {
    let Some(dir) = old_secret_dir(project)? else {
        return Ok(false);
    };
    let Some(text) = old_secret_text(&dir, SAVED_FILE)? else {
        return Ok(false);
    };
    Ok(parse(&text)?.iter().any(|(n, v)| n == name && v == value))
}

/// The vault holds the backend's DB lock across this change. Other app-managed writes take
/// that same lock. Stay in the directory used for comparison and refuse a changed snapshot.
pub fn remove_matching_value(
    a: &crate::App,
    project: &str,
    name: &str,
    value: &str,
) -> io::Result<()> {
    let Some(dir) = old_secret_dir(project)? else {
        return Ok(());
    };
    let Some(before) = old_secret_text(&dir, SAVED_FILE)? else {
        return Ok(());
    };
    let mut saved = parse(&before)?;
    let count = saved.len();
    saved.retain(|(kept_name, kept_value)| kept_name != name || kept_value != value);
    if saved.len() == count {
        return Ok(());
    }
    let kept = saved
        .into_iter()
        .map(|(name, value)| Secret {
            id: String::new(),
            name,
            value,
        })
        .collect::<Vec<_>>();
    replace_workspace_secret(
        a,
        project,
        &dir,
        Some(&before),
        &serialize(&kept.iter().collect::<Vec<_>>()),
        false,
    )
}

fn verify_secret_directory(project: &str, dir: &File) -> io::Result<()> {
    let current = old_secret_dir(project)?.ok_or(io::ErrorKind::NotFound)?;
    #[cfg(unix)]
    let same = {
        use std::os::unix::fs::MetadataExt;
        let original = dir.metadata()?;
        let current = current.metadata()?;
        (original.dev(), original.ino()) == (current.dev(), current.ino())
    };
    #[cfg(windows)]
    let same = workspace_fs::workspace_file_id(dir)? == workspace_fs::workspace_file_id(&current)?;
    if !same {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "Workspace key directory changed",
        ));
    }
    Ok(())
}

fn replace_workspace_secret(
    a: &crate::App,
    project: &str,
    dir: &File,
    before: Option<&str>,
    after: &str,
    create_missing_ignore: bool,
) -> io::Result<()> {
    if after.len() as u64 > SAVED_LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let confirm = || {
        verify_secret_directory(project, dir)?;
        if old_secret_text(dir, SAVED_FILE)?.as_deref() != before {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Workspace key file changed",
            ));
        }
        Ok(())
    };
    confirm()?;
    let ignore_before = old_secret_text(dir, ".gitignore")?;
    if !create_missing_ignore && ignore_before.is_none() {
        return Err(io::Error::other(
            "Cannot verify the existing workspace ignore rules",
        ));
    }
    let name = OsStr::new(SAVED_FILE);
    let part = format!("{SECRET_TEMP_PREFIX}{}", uuid::Uuid::new_v4());
    protect_from_git(
        a,
        &FsPath::new(project).join(SECRET_FILE),
        FsPath::new(&part),
        create_missing_ignore,
    )?;
    let ignore = old_secret_text(dir, ".gitignore")?
        .ok_or_else(|| io::Error::other("Cannot verify the existing workspace ignore rules"))?;
    let changed_ignore =
        || io::Error::new(io::ErrorKind::WouldBlock, "Workspace ignore rules changed");
    if ignore_before.is_some_and(|previous| previous != ignore) {
        return Err(changed_ignore());
    }
    let before_commit = || {
        confirm()?;
        if old_secret_text(dir, ".gitignore")?.as_deref() != Some(ignore.as_str()) {
            return Err(changed_ignore());
        }
        Ok(())
    };
    before_commit()?;
    #[cfg(unix)]
    return workspace_fs::replace_workspace_file_unix(
        dir,
        name,
        &part,
        after.as_bytes(),
        if a.hooks.policy().in_team(a) {
            0o640
        } else {
            0o600
        },
        before_commit,
    );
    #[cfg(windows)]
    {
        use windows_sys::Wdk::Storage::FileSystem::{FILE_CREATE, FILE_NON_DIRECTORY_FILE};
        use windows_sys::Win32::Storage::FileSystem::{
            DELETE, FILE_READ_ATTRIBUTES, FILE_WRITE_DATA, SYNCHRONIZE,
        };
        workspace_fs::replace_workspace_file_windows(
            dir,
            name,
            after.as_bytes(),
            || {
                private::with_descriptor(|descriptor| {
                    workspace_fs::nt_workspace_child_secured(
                        dir,
                        OsStr::new(&part),
                        DELETE | FILE_READ_ATTRIBUTES | FILE_WRITE_DATA | SYNCHRONIZE,
                        FILE_NON_DIRECTORY_FILE,
                        FILE_CREATE,
                        0,
                        Some(descriptor),
                    )
                })
            },
            private::ensure_acl,
            before_commit,
        )
    }
}

/// The work computer holds a mirror of the primary's app-managed workspace credentials.
pub fn sync_workspace_values(
    a: &crate::App,
    project: &str,
    values: &[(String, String)],
) -> io::Result<()> {
    if values
        .iter()
        .any(|(name, value)| !valid_env_name(name) || value.contains('\0'))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid secrets file format",
        ));
    }
    // The vault holds the same lock while removing a legacy workspace copy.
    let _db = a.db();
    let dir = match old_secret_dir(project)? {
        Some(dir) => dir,
        None if values.is_empty() => return Ok(()),
        None => {
            let root = workspace_fs::open_workspace_root(FsPath::new(project))
                .map_err(|_| io::Error::other("Invalid workspace directory"))?;
            workspace_fs::ensure_workspace_child_directory(&root, OsStr::new(".genmubot"))?
        }
    };
    let previous = old_secret_text(&dir, SAVED_FILE)?;
    if let Some(previous) = previous.as_deref() {
        parse(previous)?;
    }
    if values.is_empty() {
        if previous.is_some() {
            verify_secret_directory(project, &dir)?;
            if old_secret_text(&dir, SAVED_FILE)? != previous {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "Workspace key file changed",
                ));
            }
            workspace_fs::remove_workspace_file(&dir, OsStr::new(SAVED_FILE))?;
        }
        return Ok(());
    }
    let wanted = values
        .iter()
        .map(|(name, value)| Secret {
            id: String::new(),
            name: name.clone(),
            value: value.clone(),
        })
        .collect::<Vec<_>>();
    let desired = serialize(&wanted.iter().collect::<Vec<_>>());
    if previous.as_deref() != Some(desired.as_str()) {
        replace_workspace_secret(a, project, &dir, previous.as_deref(), &desired, true)?;
    }
    Ok(())
}

#[cfg(test)]
mod cleanup_tests {
    use super::*;

    #[test]
    fn legacy_cleanup_preserves_other_keys_and_newer_values() {
        let a = crate::solo_app();
        let project = tempfile::tempdir().unwrap();
        let project = project.path().canonicalize().unwrap();
        let path = project.to_str().unwrap();
        keep_value(&a, path, "MATCH", "fixture-old\r\n").unwrap();
        keep_value(&a, path, "OTHER", "fixture-other").unwrap();
        assert!(has_matching_value(path, "MATCH", "fixture-old\r\n").unwrap());
        assert!(!has_matching_value(path, "MATCH", "fixture-old").unwrap());
        keep_value(&a, path, "MATCH", "fixture-new").unwrap();
        remove_matching_value(&a, path, "MATCH", "fixture-old\r\n").unwrap();
        assert!(has_matching_value(path, "MATCH", "fixture-new").unwrap());
        remove_matching_value(&a, path, "MATCH", "fixture-new").unwrap();
        assert_eq!(
            kept_entries(&project),
            [("OTHER".to_owned(), "fixture-other".to_owned())]
        );
    }

    #[test]
    fn workspace_mirror_preserves_bytes_and_clears_an_empty_refresh() {
        let a = crate::solo_app();
        let project = tempfile::tempdir().unwrap();
        let project = project.path().canonicalize().unwrap();
        let path = project.to_str().unwrap();
        let primary = [("IMPORTED_KEY".into(), "fixture 'value'\r\nnext\r\n".into())];
        sync_workspace_values(&a, path, &primary).unwrap();
        sync_workspace_values(&a, path, &primary).unwrap();
        assert_eq!(kept_entries(&project), primary);
        sync_workspace_values(&a, path, &[]).unwrap();
        assert!(!project.join(SECRET_FILE).exists());
    }

    #[test]
    fn workspace_mirror_rejects_malformed_existing_data_without_replacing_it() {
        let a = crate::solo_app();
        let project = tempfile::tempdir().unwrap();
        let project = project.path().canonicalize().unwrap();
        let path = project.to_str().unwrap();
        let file = project.join(SECRET_FILE);
        fs::create_dir(file.parent().unwrap()).unwrap();
        let old = "invalid fixture format\n";
        fs::write(&file, old).unwrap();
        assert!(workspace_values(&project).is_err());
        assert!(sync_workspace_values(&a, path, &[]).is_err());
        assert!(sync_workspace_values(&a, path, &[("KEY".into(), "fixture-new".into())]).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), old);
    }

    mod multiline_env_properties {
        use super::*;
        use proptest::prelude::*;

        fn env_name_strategy() -> impl Strategy<Value = String> {
            "[A-Z_][A-Z0-9_]{0,20}"
        }

        fn multiline_value_strategy() -> impl Strategy<Value = String> {
            prop_oneof![
                any::<String>(),
                "[A-Za-z0-9+/=]{8,32}".prop_map(|b| format!(
                    "-----BEGIN PRIVATE KEY-----\n{b}\r\n'quoted' '\\''\nexport INJECT='1'\n-----END PRIVATE KEY-----\n"
                )),
                prop::collection::vec(
                    prop_oneof![
                        any::<String>(),
                        Just("'".to_owned()),
                        Just("'\\''".to_owned()),
                        Just("  spaces  ".to_owned()),
                        Just("export FOO='bar'".to_owned()),
                    ],
                    1..=5,
                )
                .prop_map(|parts| parts.join("\n")),
            ]
        }

        proptest! {
            #[test]
            fn secret_env_serialize_parse_roundtrips_arbitrary_multiline_secrets(
                entries in prop::collection::vec((env_name_strategy(), multiline_value_strategy()), 1..=6),
            ) {
                let secrets: Vec<Secret> = entries
                    .iter()
                    .enumerate()
                    .map(|(i, (name, value))| Secret {
                        id: format!("id-{i}"),
                        name: name.clone(),
                        value: value.clone(),
                    })
                    .collect();
                let refs: Vec<&Secret> = secrets.iter().collect();
                let serialized = serialize(&refs);
                let parsed = parse(&serialized).unwrap();
                prop_assert_eq!(parsed, entries);
            }
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod shared_tests {
    use super::*;
    #[test]
    fn shared_secret_save_refuses_a_linked_workspace_root() {
        let disk = tempfile::tempdir().unwrap();
        let workspace = disk.path().join("bot");
        let outside = disk.path().join("unrelated");
        std::fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, &workspace).unwrap();
        let a = crate::solo_app();
        workspace_fs::with_shared_fs(|| {
            assert!(keep_value(&a, workspace.to_str().unwrap(), "EXAMPLE_KEY", "fixture").is_err());
        });
        assert!(!outside.join(".genmubot").exists());
    }
}
