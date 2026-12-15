//! Connector credentials: one private file beside the database, never returned to clients.
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Mutex,
    time::{Duration, Instant},
};

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Entry {
    #[serde(default)]
    pub fields: BTreeMap<String, String>,
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default)]
    pub verified_at: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

pub struct Store {
    path: Option<PathBuf>,
    entries: Mutex<BTreeMap<String, Entry>>,
    op_cache: Mutex<HashMap<String, (String, Instant)>>,
    rev: std::sync::atomic::AtomicU64,
}
impl Store {
    pub fn revision(&self) -> u64 {
        self.rev.load(std::sync::atomic::Ordering::SeqCst)
    }
    pub fn memory() -> Self {
        Self {
            path: None,
            entries: Default::default(),
            op_cache: Default::default(),
            rev: std::sync::atomic::AtomicU64::new(1),
        }
    }
    pub fn open(path: PathBuf) -> Result<Self, String> {
        let bytes = Self::read(&path)?;
        #[cfg(unix)]
        if bytes.is_some() {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
                .map_err(|_| "Cannot make credentials file private")?;
        }
        Ok(Self {
            path: Some(path),
            entries: Mutex::new(Self::decode(bytes)?),
            op_cache: Default::default(),
            rev: std::sync::atomic::AtomicU64::new(1),
        })
    }

    /// A memory-only view of persisted credentials, without starting a workbench or changing its files.
    #[cfg(unix)]
    pub fn snapshot(path: &Path) -> Result<Self, String> {
        Ok(Self {
            entries: Mutex::new(Self::decode(Self::read(path)?)?),
            ..Self::memory()
        })
    }

    fn read(path: &Path) -> Result<Option<Vec<u8>>, String> {
        match std::fs::read(path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err("Cannot read credentials file".into()),
        }
    }

    fn decode(bytes: Option<Vec<u8>>) -> Result<BTreeMap<String, Entry>, String> {
        bytes.map_or_else(
            || Ok(BTreeMap::new()),
            |bytes| {
                serde_json::from_slice(&bytes)
                    .map_err(|_| "Credentials file is not valid JSON".into())
            },
        )
    }
    pub fn get(&self, id: &str) -> Option<Entry> {
        self.with_entry(id, |entry| entry.cloned())
    }
    pub fn with_entry<T>(&self, id: &str, read: impl FnOnce(Option<&Entry>) -> T) -> T {
        read(self.entries.lock().unwrap().get(id))
    }
    pub fn ids(&self, prefix: &str) -> Vec<String> {
        let entries = self.entries.lock().unwrap();
        entries
            .keys()
            .filter(|k| k.starts_with(prefix))
            .cloned()
            .collect()
    }
    pub fn update(&self, id: &str, change: impl FnOnce(&mut Entry)) -> Result<(), String> {
        self.update_entries(id, |entries| {
            change(entries.entry(id.to_owned()).or_default());
            Ok(true)
        })
        .map(|_| ())
    }
    pub fn update_existing(
        &self,
        id: &str,
        change: impl FnOnce(&mut Entry) -> Result<bool, String>,
    ) -> Result<bool, String> {
        self.update_entries(id, |entries| match entries.get_mut(id) {
            Some(entry) => change(entry),
            None => Ok(false),
        })
    }
    pub fn update_entries(
        &self,
        id: &str,
        change: impl FnOnce(&mut BTreeMap<String, Entry>) -> Result<bool, String>,
    ) -> Result<bool, String> {
        let mut entries = self.entries.lock().unwrap();
        let mut next = entries.clone();
        if !change(&mut next)? {
            return Ok(false);
        }
        self.persist(&next)?;
        *entries = next;
        self.rev.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if id == "1password" {
            self.op_cache.lock().unwrap().clear();
        }
        Ok(true)
    }
    pub fn remove(&self, ids: &[&str]) -> Result<(), String> {
        let mut entries = self.entries.lock().unwrap();
        let mut next = entries.clone();
        for id in ids {
            next.remove(*id);
        }
        self.persist(&next)?;
        *entries = next;
        self.rev.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.op_cache.lock().unwrap().clear();
        Ok(())
    }
    fn persist(&self, entries: &BTreeMap<String, Entry>) -> Result<(), String> {
        use std::io::Write;
        let Some(path) = &self.path else {
            return Ok(());
        };
        let dir = path.parent().ok_or("Credentials path has no directory")?;
        // NamedTempFile is created 0600, and rename keeps a crash from leaving half a file.
        let mut file = tempfile::NamedTempFile::new_in(dir)
            .map_err(|_| "Cannot create private credentials file")?;
        file.write_all(&serde_json::to_vec_pretty(entries).unwrap())
            .and_then(|_| file.as_file().sync_all())
            .map_err(|_| "Cannot write credentials")?;
        file.persist(path).map_err(|_| "Cannot save credentials")?;
        Ok(())
    }
    /// Stored values may be `op://` references; those are read when a request needs them.
    pub async fn resolve(&self, a: &crate::App, value: &str) -> Result<String, String> {
        if !value.starts_with("op://") {
            return Ok(value.to_owned());
        }
        if let Some((cached, at)) = self.op_cache.lock().unwrap().get(value) {
            if at.elapsed() < Duration::from_secs(300) {
                return Ok(cached.clone());
            }
        }
        let saved = self
            .get("1password")
            .filter(|e| !e.fields.is_empty())
            .ok_or("Connect 1Password before using op:// references")?;
        let token = saved.fields.get("service_account_token");
        let bytes = op(
            a,
            token.map(String::as_str),
            &["read", "--no-newline", value],
        )
        .await?;
        let secret = String::from_utf8(bytes).map_err(|_| "1Password value is not text")?;
        // A read started before disconnecting or changing accounts must not refill the cache.
        let entries = self.entries.lock().unwrap();
        if !entries
            .get("1password")
            .is_some_and(|current| current.fields == saved.fields)
        {
            return Err("1Password 设置已更改，请重试".into());
        }
        self.op_cache
            .lock()
            .unwrap()
            .insert(value.to_owned(), (secret.clone(), Instant::now()));
        Ok(secret)
    }
}

const OP: &str = if cfg!(windows) { "op.exe" } else { "op" };
const OP_ARCHIVE_LIMIT: usize = 128 << 20;
const OP_META_LIMIT: usize = 64 << 10;

/// Only 1Password's own HTTPS download hosts may serve the release check or archive.
fn op_host_allowed(url: &reqwest::Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(
            url.host_str(),
            Some("app-updates.agilebits.com" | "cache.agilebits.com")
        )
}

/// Where Genmubot keeps the copy it installed: the member's own CLI home in a team container,
/// whose runs see nothing else of the data.
fn own_tools(a: &crate::App) -> PathBuf {
    match a.hooks.execution().cli_home(a) {
        Some(home) => home.join(".local/bin"),
        None => crate::service::home().join(".genmubot/tools"),
    }
}

/// The machine's own copy first; ours only when it has none.
fn find_op(a: &crate::App) -> Option<PathBuf> {
    let path = crate::service::resolved_path().unwrap_or_default();
    std::env::split_paths(&path)
        .chain([
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
            own_tools(a),
        ])
        .map(|dir| dir.join(OP))
        .find(|p| p.is_file())
}

const OP_MISSING_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(5);

type OpMissingKey = (Option<std::ffi::OsString>, PathBuf);

fn op_missing_cache(
) -> &'static Mutex<std::collections::HashMap<OpMissingKey, (std::time::Instant, bool)>> {
    static CACHE: std::sync::OnceLock<
        Mutex<std::collections::HashMap<OpMissingKey, (std::time::Instant, bool)>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

fn clear_op_missing_cache() {
    op_missing_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

pub fn op_missing(a: &crate::App) -> bool {
    let key = (crate::service::resolved_path(), own_tools(a));
    let now = std::time::Instant::now();
    {
        let cache = op_missing_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, missing)) = cache.get(&key) {
            if now.saturating_duration_since(*at) < OP_MISSING_CACHE_TTL {
                return *missing;
            }
        }
    }
    let missing = find_op(a).is_none();
    let mut cache = op_missing_cache().lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= 32 {
        cache.retain(|_, (at, _)| now.saturating_duration_since(*at) < OP_MISSING_CACHE_TTL);
        if cache.len() >= 32 {
            cache.clear();
        }
    }
    cache.insert(key, (now, missing));
    missing
}

/// One member of a zip, by its exact name: enough for 1Password's archive of `op` and `op.sig`.
fn unzip(zip: &[u8], name: &str) -> Option<Vec<u8>> {
    use std::io::Read;
    let le = |at: usize, bytes: usize| {
        let field = zip.get(at..at.checked_add(bytes)?)?;
        Some(field.iter().rev().fold(0usize, |n, b| n << 8 | *b as usize))
    };
    let last = zip.len().checked_sub(22)?;
    let end = (last.saturating_sub(65_535)..=last)
        .rev()
        .find(|&at| zip[at..at + 4] == *b"PK\x05\x06")?;
    let mut at = le(end + 16, 4)?;
    for _ in 0..le(end + 10, 2)? {
        if zip.get(at..at.checked_add(4)?)? != b"PK\x01\x02" {
            return None;
        }
        let (method, crc) = (le(at.checked_add(10)?, 2)?, le(at.checked_add(16)?, 4)?);
        let (packed, size) = (le(at.checked_add(20)?, 4)?, le(at.checked_add(24)?, 4)?);
        let (named, extra, comment) = (
            le(at.checked_add(28)?, 2)?,
            le(at.checked_add(30)?, 2)?,
            le(at.checked_add(32)?, 2)?,
        );
        let name_start = at.checked_add(46)?;
        let name_end = name_start.checked_add(named)?;
        if zip.get(name_start..name_end)? == name.as_bytes() {
            if size > OP_ARCHIVE_LIMIT {
                return None;
            }
            let local = le(at.checked_add(42)?, 4)?;
            if zip.get(local..local.checked_add(4)?)? != b"PK\x03\x04" {
                return None;
            }
            let data = local
                .checked_add(30)?
                .checked_add(le(local.checked_add(26)?, 2)?)?
                .checked_add(le(local.checked_add(28)?, 2)?)?;
            let packed = zip.get(data..data.checked_add(packed)?)?;
            let mut out = Vec::new();
            match method {
                0 => out.extend_from_slice(packed),
                8 => {
                    let inflate = flate2::read::DeflateDecoder::new(packed);
                    inflate.take(size as u64 + 1).read_to_end(&mut out).ok()?;
                }
                _ => return None,
            }
            let mut sum = flate2::Crc::new();
            sum.update(&out);
            return (out.len() == size && sum.sum() as usize == crc).then_some(out);
        }
        at = name_end.checked_add(extra)?.checked_add(comment)?;
    }
    None
}

/// 1Password's official Linux code-signing PGP primary fingerprint (`codesign@1password.com`).
#[cfg_attr(any(target_os = "macos", windows), allow(dead_code))]
const OP_GPG_FINGERPRINT: &str = "3FEF9748469ADBE15DA7CA80AC2D62742012EA22";
#[cfg(not(any(target_os = "macos", windows)))]
const OP_GPG_KEY: &[u8] = include_bytes!("../assets/1password.asc");

/// Checks `gpg --status-fd 1 --verify` output for a valid signature bound to `fingerprint`.
#[cfg_attr(any(target_os = "macos", windows), allow(dead_code))]
fn gpg_validsig_matches(status: &str, fingerprint: &str) -> bool {
    status.lines().any(|line| {
        let mut fields = line.split_whitespace();
        if fields.next() != Some("[GNUPG:]") || fields.next() != Some("VALIDSIG") {
            return false;
        }
        let tokens: Vec<&str> = fields.collect();
        // VALIDSIG <sig-fpr> <date> <timestamp> <expire> <sig-version> <reserved>
        //          <pubkey-algo> <hash-algo> <sig-class> [<primary-key-fpr>]
        let sig_fpr = tokens.first().copied();
        let primary_fpr = tokens.get(9).copied().or(sig_fpr);
        primary_fpr.is_some_and(|fpr| fpr.eq_ignore_ascii_case(fingerprint))
    })
}

/// Whether the system (or pinned 1Password PGP key on Linux) vouches that 1Password signed `file`.
async fn signed_by_1password(file: &std::path::Path, sig: Option<&[u8]>) -> bool {
    #[cfg(target_os = "macos")]
    {
        let _ = sig;
        let mut check = tokio::process::Command::new("/usr/bin/codesign");
        check
            .args([
                "--verify",
                "--strict",
                r#"-R=anchor apple generic and certificate leaf[subject.OU] = "2BUA8C4S2C""#,
            ])
            .arg(file)
            .stdin(Stdio::null())
            .kill_on_drop(true);
        matches!(check.output().await, Ok(output) if output.status.success())
    }
    #[cfg(windows)]
    {
        let _ = sig;
        let ps = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let mut check = tokio::process::Command::new(ps);
        check
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                r#"$s = Get-AuthenticodeSignature -LiteralPath $env:GENMUBOT_OP; if ($s.Status -ne 'Valid' -or $s.SignerCertificate.Subject -notmatch '(^|,\s*)O="?AgileBits Inc\."?(,|$)') { exit 1 }"#,
            ])
            .env("GENMUBOT_OP", file)
            .creation_flags(0x0800_0000)
            .stdin(Stdio::null())
            .kill_on_drop(true);
        matches!(check.output().await, Ok(output) if output.status.success())
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        use std::os::unix::fs::PermissionsExt;
        use tokio::io::AsyncWriteExt;

        let Some(sig_bytes) = sig else {
            return false;
        };
        let Ok(gpg_home) = tempfile::tempdir() else {
            return false;
        };
        if std::fs::set_permissions(gpg_home.path(), std::fs::Permissions::from_mode(0o700))
            .is_err()
        {
            return false;
        }
        let sig_path = gpg_home.path().join("op.sig");
        if std::fs::write(&sig_path, sig_bytes).is_err() {
            return false;
        }
        let mut import = tokio::process::Command::new("gpg");
        import
            .args(["--batch", "--quiet", "--homedir"])
            .arg(gpg_home.path())
            .arg("--import")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let Ok(mut child) = import.spawn() else {
            return false;
        };
        if let Some(mut stdin) = child.stdin.take() {
            if stdin.write_all(OP_GPG_KEY).await.is_err() {
                return false;
            }
        }
        if !matches!(child.wait().await, Ok(status) if status.success()) {
            return false;
        }
        let mut verify = tokio::process::Command::new("gpg");
        verify
            .args(["--batch", "--homedir"])
            .arg(gpg_home.path())
            .args(["--status-fd", "1", "--verify"])
            .arg(&sig_path)
            .arg(file)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        match verify.output().await {
            Ok(output) if output.status.success() => {
                let status = String::from_utf8_lossy(&output.stdout);
                gpg_validsig_matches(&status, OP_GPG_FINGERPRINT)
            }
            _ => false,
        }
    }
}

const OP_INSTALL_FAILED: &str = "没能安装 1Password CLI，请检查网络后再试";

pub async fn install_op(a: &crate::App, one: &tokio::sync::Mutex<()>) -> Result<(), String> {
    let _one = one.lock().await;
    if find_op(a).is_some() {
        clear_op_missing_cache();
        return Ok(());
    }
    let result = fetch_op(&own_tools(a)).await;
    if result.is_ok() {
        clear_op_missing_cache();
        a.sync.bump_boot();
    }
    result
}

async fn fetch_op(tools: &std::path::Path) -> Result<(), String> {
    use std::io::Write;
    let build = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "darwin_arm64",
        ("macos", "x86_64") => "darwin_amd64",
        ("linux", "aarch64") => "linux_arm64",
        ("linux", "x86_64") => "linux_amd64",
        ("windows", "x86_64") => "windows_amd64",
        _ => return Err("这个系统不能自动安装 1Password CLI".into()),
    };
    fn failed<E>(_: E) -> String {
        OP_INSTALL_FAILED.into()
    }
    static OP_CLIENT: std::sync::LazyLock<Option<reqwest::Client>> =
        std::sync::LazyLock::new(|| {
            reqwest::Client::builder()
                .https_only(true)
                .redirect(reqwest::redirect::Policy::custom(|attempt| {
                    if attempt.previous().len() >= 5 {
                        attempt.error("too many redirects")
                    } else if op_host_allowed(attempt.url()) {
                        attempt.follow()
                    } else {
                        attempt.error("unexpected redirect host")
                    }
                }))
                .timeout(Duration::from_secs(150))
                .user_agent("Genmubot")
                .build()
                .ok()
        });
    let client = OP_CLIENT
        .as_ref()
        .ok_or_else(|| OP_INSTALL_FAILED.to_string())?;
    // 1Password's own install steps read the latest version here.
    let latest_resp = client
        .get("https://app-updates.agilebits.com/check/1/0/CLI2/en/2.0.0/N")
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(failed)?;
    let (latest_bytes, latest_cut) = crate::connectors::capped(latest_resp, OP_META_LIMIT)
        .await
        .map_err(failed)?;
    if latest_cut {
        return Err(OP_INSTALL_FAILED.into());
    }
    let latest: serde_json::Value = serde_json::from_slice(&latest_bytes).map_err(failed)?;
    let version = latest["version"]
        .as_str()
        .filter(|v| v.len() <= 16 && v.split('.').all(|n| n.parse::<u16>().is_ok()))
        .ok_or(OP_INSTALL_FAILED)?;
    let archive = client
        .get(format!(
            "https://cache.agilebits.com/dist/1P/op2/pkg/v{version}/op_{build}_v{version}.zip"
        ))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(failed)?;
    if archive
        .content_length()
        .is_some_and(|n| n > OP_ARCHIVE_LIMIT as u64)
    {
        return Err(OP_INSTALL_FAILED.into());
    }
    let (archive, cut) = crate::connectors::capped(archive, OP_ARCHIVE_LIMIT)
        .await
        .map_err(failed)?;
    if cut {
        return Err(OP_INSTALL_FAILED.into());
    }
    let (program, sig) = tokio::task::spawn_blocking(move || {
        let program = unzip(&archive, OP)?;
        let sig = unzip(&archive, "op.sig");
        Some((program, sig))
    })
    .await
    .ok()
    .flatten()
    .ok_or(OP_INSTALL_FAILED)?;
    std::fs::create_dir_all(tools).map_err(failed)?;
    // Windows tells a program's signature by its extension.
    let mut staged = tempfile::Builder::new()
        .suffix(".exe")
        .tempfile_in(tools)
        .map_err(failed)?;
    staged.write_all(&program).map_err(failed)?;
    staged.as_file().sync_all().map_err(failed)?;
    if !signed_by_1password(staged.path(), sig.as_deref()).await {
        return Err("下载到的 1Password CLI 没有通过签名检查，没有安装".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(staged.path(), std::fs::Permissions::from_mode(0o755))
            .map_err(failed)?;
    }
    staged
        .persist(tools.join(OP))
        .map_err(|_| OP_INSTALL_FAILED)?;
    Ok(())
}

/// No shell, stdin or inherited credentials. Without a service account the desktop app asks on the Mac.
pub async fn op(a: &crate::App, token: Option<&str>, args: &[&str]) -> Result<Vec<u8>, String> {
    let executable = find_op(a).ok_or("这台服务器上没有装 1Password CLI（op）")?;
    let mut command = a
        .hooks
        .execution()
        .workload_command(a, executable, None)
        .map(tokio::process::Command::from)
        .map_err(|_| "Cannot prepare the 1Password CLI")?;
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    if a.hooks.execution().cli_home(a).is_none() {
        command.env_clear();
    }
    command
        .args(args)
        .env("OP_CACHE", "false")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if let Some(token) = token {
        command.env("OP_SERVICE_ACCOUNT_TOKEN", token);
    }
    if a.hooks.execution().cli_home(a).is_none() {
        #[cfg(windows)]
        let keep: &[&str] = &[
            "SystemRoot",
            "USERPROFILE",
            "LOCALAPPDATA",
            "APPDATA",
            "TEMP",
            "TMP",
            "HOME",
        ];
        #[cfg(not(windows))]
        let keep: &[&str] = &["HOME"];
        for key in keep {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
    }
    // Long enough for someone at the Mac to answer the desktop prompt.
    let seconds = if token.is_some() { 20 } else { 45 };
    let output = tokio::time::timeout(Duration::from_secs(seconds), command.output())
        .await
        .map_err(|_| "1Password 没有回应。请在 Mac 上批准后再试。")?
        .map_err(|_| "Cannot run 1Password CLI")?;
    if !output.status.success() {
        return Err(
            "1Password 没有批准。确认 1Password 设置的开发者页面打开了「与 1Password CLI 集成」，再点连接并在 Mac 上批准。"
                .into(),
        );
    }
    Ok(output.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_program_comes_out_of_1passwords_archive_whole_or_not_at_all() {
        // `op.sig` then `op`, deflated, as Python's zipfile writes them.
        let hex = "504b03041400000008005185785d410188ae0b00000009000000060000006f702e7369672bce4ccf4b2c292d4a0500504b03041400000008005185785db127b2251b0000007a000000020000006f705356d44fcaccd32fcee04a4dcec857484fcdcb2d4dca2fa1030f00504b010214031400000008005185785d410188ae0b000000090000000600000000000000000000008001000000006f702e736967504b010214031400000008005185785db127b2251b0000007a00000002000000000000000000000080012f0000006f70504b05060000000002000200640000006a0000000000";
        let mut zip: Vec<u8> = (0..hex.len() / 2)
            .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap())
            .collect();
        let program = unzip(&zip, "op").unwrap();
        assert_eq!(
            program,
            format!("#!/bin/sh\n{}", "echo genmubot\n".repeat(8)).into_bytes()
        );
        assert_eq!(unzip(&zip, "op.sig").unwrap(), b"signature");
        assert!(unzip(&zip, "op.exe").is_none());
        // A damaged member is refused, and so is anything cut short.
        let mut oversized = zip.clone();
        // Central directory entry for `op` starts at 0x6a + 0x34 = 0x9e; uncompressed size at +24.
        let op_cd = 0x6a + 46 + 6;
        assert_eq!(&oversized[op_cd..op_cd + 4], b"PK\x01\x02");
        oversized[op_cd + 24..op_cd + 28]
            .copy_from_slice(&((OP_ARCHIVE_LIMIT as u32) + 1).to_le_bytes());
        assert!(unzip(&oversized, "op").is_none());
        let mut bad_local = zip.clone();
        bad_local[0x2f] = b'X';
        assert!(unzip(&bad_local, "op").is_none());
        zip[0x52] ^= 1;
        assert!(unzip(&zip, "op").is_none());
        assert!(unzip(&zip[..zip.len() - 1], "op").is_none());
        assert!(unzip(b"", "op").is_none());
    }
    #[test]
    fn op_redirects_stay_on_1password_https_hosts() {
        for ok in [
            "https://app-updates.agilebits.com/check/1/0/CLI2/en/2.0.0/N",
            "https://cache.agilebits.com/dist/1P/op2/pkg/v2.30.0/op_darwin_arm64_v2.30.0.zip",
        ] {
            assert!(op_host_allowed(&reqwest::Url::parse(ok).unwrap()), "{ok}");
        }
        for bad in [
            "http://cache.agilebits.com/dist/op.zip",
            "https://cache.agilebits.com:8443/dist/op.zip",
            "https://user@cache.agilebits.com/dist/op.zip",
            "https://evil.example/op.zip",
            "https://cache.agilebits.com.evil.example/op.zip",
        ] {
            assert!(
                !op_host_allowed(&reqwest::Url::parse(bad).unwrap()),
                "{bad}"
            );
        }
    }
    /// Downloads 1Password's real release: `cargo test -p genmubot -- --ignored the_real_release`.
    #[tokio::test]
    #[ignore]
    async fn the_real_release_installs_and_passes_its_signature() {
        let d = tempfile::tempdir().unwrap();
        fetch_op(d.path()).await.unwrap();
        let version = std::process::Command::new(d.path().join(OP))
            .arg("--version")
            .output()
            .unwrap();
        assert!(version.status.success());
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
        // Something 1Password did not sign is not installed.
        assert!(
            !signed_by_1password(std::path::Path::new("/bin/ls"), None).await
                || cfg!(target_os = "linux")
        );
    }
    #[test]
    fn file_is_private_atomic_and_survives_reopen() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("credentials.json");
        let store = Store::open(path.clone()).unwrap();
        store
            .update("github", |e| {
                e.fields.insert("token".into(), "value".into());
            })
            .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        let store = Store::open(path.clone()).unwrap();
        assert_eq!(store.get("github").unwrap().fields["token"], "value");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        store.remove(&["github"]).unwrap();
        assert!(Store::open(path).unwrap().get("github").is_none());
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
    }
    #[test]
    fn a_failed_save_keeps_the_previous_in_memory_credentials() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("store");
        std::fs::create_dir(&dir).unwrap();
        let store = Store::open(dir.join("credentials.json")).unwrap();
        store
            .update("test", |entry| {
                entry.account = Some("original".into());
            })
            .unwrap();
        std::fs::rename(&dir, d.path().join("saved")).unwrap();
        std::fs::write(&dir, "not a directory").unwrap();
        assert!(store
            .update("test", |entry| {
                entry.account = Some("changed".into());
            })
            .is_err());
        assert_eq!(
            store.get("test").unwrap().account.as_deref(),
            Some("original")
        );
        assert!(store.remove(&["test"]).is_err());
        assert!(store.get("test").is_some());
    }
    #[test]
    fn corrupt_file_is_never_overwritten() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("credentials.json");
        std::fs::write(&path, "not json").unwrap();
        assert!(Store::open(path.clone()).is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "not json");
    }
    #[tokio::test]
    async fn plain_values_pass_through_and_references_need_1password() {
        let a = crate::solo_app();
        let store = Store::memory();
        assert_eq!(store.resolve(&a, "plain").await.unwrap(), "plain");
        assert!(store.resolve(&a, "op://vault/item/field").await.is_err());
    }
    #[test]
    fn gpg_validsig_accepts_only_pinned_1password_fingerprint() {
        let valid = "[GNUPG:] NEWSIG\n[GNUPG:] VALIDSIG 3FEF9748469ADBE15DA7CA80AC2D62742012EA22 2026-01-01 1767225600 0 4 0 1 8 00 3FEF9748469ADBE15DA7CA80AC2D62742012EA22\n";
        let subkey_valid = "[GNUPG:] VALIDSIG AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA 2026-01-01 1767225600 0 4 0 1 8 00 3FEF9748469ADBE15DA7CA80AC2D62742012EA22\n";
        let wrong_key = "[GNUPG:] VALIDSIG BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB 2026-01-01 1767225600 0 4 0 1 8 00 BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB\n";
        let bad_sig = "[GNUPG:] BADSIG AC2D62742012EA22 Code signing for 1Password\n";
        assert!(gpg_validsig_matches(valid, OP_GPG_FINGERPRINT));
        assert!(gpg_validsig_matches(subkey_valid, OP_GPG_FINGERPRINT));
        assert!(!gpg_validsig_matches(wrong_key, OP_GPG_FINGERPRINT));
        assert!(!gpg_validsig_matches(bad_sig, OP_GPG_FINGERPRINT));
    }
}
