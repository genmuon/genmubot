use super::*;
use crate::{providers::windows_setup_cli, service::Profile};
use base64::Engine;
use sha2::{Digest, Sha256, Sha512};
use std::{
    io::Write,
    path::{Path, PathBuf},
};

const OPENCODE_RELEASES: &str = "https://api.github.com/repos/anomalyco/opencode/releases";
pub(super) const OPENCODE_TARGET: &str = "GENMUBOT_CLI_OPENCODE_TARGET";
const INSTALL_STAGE: &str = "GENMUBOT_CLI_INSTALL_STAGE";
const CLAUDE_PACKAGE: &str =
    "https://registry.npmjs.org/@anthropic-ai/claude-code-win32-x64/latest";
const CODEX_PACKAGE: &str = "https://registry.npmjs.org/@openai/codex/latest";
const CODEX_ROOT: &str = "package/vendor/x86_64-pc-windows-msvc";
const CURSOR_ROOT: &str = "dist-package";
/// Cursor's official Windows installer (`irm 'https://cursor.com/install?win32=true' | iex`)
/// names its release in `$version` and downloads from `$downloadUrl`.
const CURSOR_INSTALLER: &str = "https://cursor.com/install?win32=true";
/// What Google's official `install.ps1` (`irm https://antigravity.google/cli/install.ps1 | iex`)
/// reads for 64-bit Windows.
const ANTIGRAVITY_MANIFEST: &str =
    "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/windows_amd64.json";

pub(super) fn command(a: &App, operation: &str) -> Result<Command, String> {
    let server = std::env::current_exe().map_err(|_| "无法找到 Genmubot 服务程序")?;
    let mut command = providers::cli(a, server);
    // The contained worker starts before App initialization. Give it this App's CLI paths.
    command
        .args(["--internal-windows-cli-setup", operation])
        .env("HOME", &a.profile.home)
        .env("USERPROFILE", &a.profile.home)
        .env("CODEX_HOME", &a.profile.codex)
        .env("CLAUDE_CONFIG_DIR", &a.profile.claude);
    if let Some(home) = &a.profile.history {
        command.env("GENMUBOT_LOCAL_CHATS_HOME", home);
    }
    Ok(command)
}

async fn install_npm(profile: &Profile, provider: &str) -> Result<(), Box<dyn std::error::Error>> {
    let client = crate::http_client::https();
    let release: Value = client
        .get(if provider == "claude" {
            CLAUDE_PACKAGE
        } else {
            CODEX_PACKAGE
        })
        .timeout(INSTALL_LIMIT)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let selected = release["version"]
        .as_str()
        .and_then(updates::version)
        .ok_or("Invalid official native CLI version")?;
    let version = selected
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(".");
    let release = if provider == "codex" {
        let native_version = format!("{version}-win32-x64");
        if release["optionalDependencies"]["@openai/codex-win32-x64"]
            != format!("npm:@openai/codex@{native_version}")
        {
            return Err("Codex release has no matching official native package".into());
        }
        client
            .get(format!(
                "https://registry.npmjs.org/@openai/codex/{native_version}"
            ))
            .timeout(INSTALL_LIMIT)
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await?
    } else {
        release
    };
    let expected_name = if provider == "claude" {
        "@anthropic-ai/claude-code-win32-x64"
    } else {
        "@openai/codex"
    };
    if release["name"] != expected_name
        || release["os"] != json!(["win32"])
        || release["cpu"] != json!(["x64"])
    {
        return Err("The CLI release is not its official native Windows x64 package".into());
    }
    let prefix = format!("https://registry.npmjs.org/{expected_name}/-/");
    let archive_url = release["dist"]["tarball"]
        .as_str()
        .filter(|url| url.starts_with(&prefix))
        .ok_or("Invalid official native package URL")?;
    let checksum = release["dist"]["integrity"]
        .as_str()
        .and_then(|s| s.strip_prefix("sha512-"))
        .ok_or("CLI release has no SHA512 integrity")?;
    let expected = base64::engine::general_purpose::STANDARD.decode(checksum)?;
    if expected.len() != 64 {
        return Err("Invalid native CLI release integrity".into());
    }
    let stage = PathBuf::from(std::env::var_os(INSTALL_STAGE).ok_or("Missing CLI install stage")?);
    let mut response = client
        .get(archive_url)
        .timeout(INSTALL_LIMIT)
        .send()
        .await?
        .error_for_status()?;
    let mut file = tokio::fs::File::create(stage.join("native.tgz")).await?;
    let mut length = 0;
    let mut checksum = Sha512::new();
    while let Some(chunk) = response.chunk().await? {
        length += chunk.len();
        if length > 512 * 1024 * 1024 {
            return Err("Native CLI package is too large".into());
        }
        checksum.update(&chunk);
        file.write_all(&chunk).await?;
    }
    file.flush().await?;
    drop(file);
    if checksum.finalize().as_slice() != expected {
        return Err("Native CLI package integrity mismatch".into());
    }
    if provider == "claude" {
        extract_native(profile, &stage, "native.tgz", "package/claude.exe").await?;
        let candidate = stage.join("package/claude.exe");
        verify_version(profile, &candidate, &selected).await?;
        let destination =
            readiness::windows_claude_path().ok_or("Cannot find the Claude install directory")?;
        replace_native(&candidate, &destination).await?;
    } else {
        extract_codex(profile, &stage).await?;
        let candidate = stage.join(CODEX_ROOT);
        verify_codex(profile, &candidate, &selected).await?;
        let root = readiness::windows_managed_codex_root()
            .ok_or("Cannot find the managed Codex directory")?;
        activate_codex(profile, &candidate, &root, &version, &selected).await?;
    }
    println!("{provider} {version} installed");
    Ok(())
}

async fn verify_version(
    profile: &Profile,
    executable: &Path,
    selected: &[u64],
) -> Result<(), Box<dyn std::error::Error>> {
    let output = windows_setup_cli(profile, executable)
        .arg("--version")
        .output()
        .await?;
    if !output.status.success()
        || updates::version(&String::from_utf8_lossy(&output.stdout)).as_deref() != Some(selected)
    {
        return Err("The native CLI executable does not match the selected release".into());
    }
    Ok(())
}

fn regular_tree(listing: &str, prefix: &str) -> bool {
    let mut names = std::collections::BTreeSet::new();
    listing
        .lines()
        .filter(|line| !line.trim().is_empty())
        .all(|line| {
            let Some(name) = line
                .split_whitespace()
                .last()
                .map(|name| name.trim_end_matches('/'))
            else {
                return false;
            };
            (line.starts_with('-') || line.starts_with('d'))
                && (name == prefix || name.starts_with(&format!("{prefix}/")))
                && !name.contains('\\')
                && !name.split('/').any(|part| part == ".." || part == ".")
                && names.insert(name.to_owned())
        })
        && !names.is_empty()
}

async fn extract_codex(profile: &Profile, stage: &Path) -> Result<(), Box<dyn std::error::Error>> {
    extract_tree(profile, stage, "native.tgz", CODEX_ROOT).await
}

async fn extract_tree(
    profile: &Profile,
    stage: &Path,
    archive: &str,
    root: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let tar = system_program(r"System32\tar.exe")?;
    let listing = windows_setup_cli(profile, &tar)
        .current_dir(stage)
        .args(["-tvf", archive, root])
        .output()
        .await?;
    if !listing.status.success() || !regular_tree(&String::from_utf8_lossy(&listing.stdout), root) {
        return Err("CLI bundle contains links, duplicate members or unsafe paths".into());
    }
    let status = windows_setup_cli(profile, tar)
        .current_dir(stage)
        .args(["-xf", archive, root])
        .stderr(Stdio::inherit())
        .status()
        .await?;
    if !status.success() {
        return Err("Windows could not extract the CLI bundle".into());
    }
    Ok(())
}

const CODEX_REQUIRED: &[&str] = &[
    "codex-package.json",
    "bin/codex.exe",
    "bin/codex-code-mode-host.exe",
    "codex-path/rg.exe",
    "codex-resources/codex-command-runner.exe",
    "codex-resources/codex-windows-sandbox-setup.exe",
];

fn codex_files(bundle: &Path) -> Result<Vec<u64>, Box<dyn std::error::Error>> {
    // Required files in the published native Windows npm bundle. Extract and
    // retain its complete tree, including resources not needed for validation.
    for name in ["bin", "codex-path", "codex-resources"] {
        if !std::fs::symlink_metadata(bundle.join(name))?
            .file_type()
            .is_dir()
        {
            return Err("Codex package directory is missing or is a link".into());
        }
    }
    for name in CODEX_REQUIRED {
        if !std::fs::symlink_metadata(bundle.join(name))?
            .file_type()
            .is_file()
        {
            return Err("Codex package file is missing or is a link".into());
        }
    }
    let metadata: Value =
        serde_json::from_slice(&std::fs::read(bundle.join("codex-package.json"))?)?;
    for (key, value) in [
        ("layoutVersion", json!(1)),
        ("target", json!("x86_64-pc-windows-msvc")),
        ("variant", json!("codex")),
        ("entrypoint", json!("bin/codex.exe")),
        ("resourcesDir", json!("codex-resources")),
        ("pathDir", json!("codex-path")),
    ] {
        if metadata[key] != value {
            return Err(
                "Codex package manifest does not match the official Windows CLI layout".into(),
            );
        }
    }
    metadata["version"]
        .as_str()
        .and_then(updates::version)
        .ok_or_else(|| "Codex manifest has no valid version".into())
}

async fn verify_codex(
    profile: &Profile,
    bundle: &Path,
    selected: &[u64],
) -> Result<(), Box<dyn std::error::Error>> {
    if codex_files(bundle)?.as_slice() != selected {
        return Err("Codex manifest version does not match the selected release".into());
    }
    verify_version(profile, &bundle.join("bin/codex.exe"), selected).await?;
    // Verify a real bundled tool operation, not just the launcher's version string.
    let search = tempfile::tempdir()?;
    tokio::fs::write(
        search.path().join("probe.txt"),
        b"genmubot-cli-toolchain-check",
    )
    .await?;
    let output = windows_setup_cli(profile, bundle.join("codex-path/rg.exe"))
        .current_dir(search.path())
        .args([
            "--fixed-strings",
            "--files-with-matches",
            "genmubot-cli-toolchain-check",
            ".",
        ])
        .output()
        .await?;
    if !output.status.success() || !String::from_utf8_lossy(&output.stdout).contains("probe.txt") {
        return Err("Codex bundled ripgrep cannot search its isolated test file".into());
    }
    Ok(())
}

async fn write_marker(
    root: &Path,
    version: &str,
    valid: fn(&str) -> bool,
) -> Result<(), Box<dyn std::error::Error>> {
    if !valid(version) {
        return Err("Invalid CLI bundle version".into());
    }
    let mut marker = tempfile::NamedTempFile::new_in(root)?;
    writeln!(marker, "{version}")?;
    marker.flush()?;
    let marker = marker.into_temp_path(); // Close the writer before Windows opens/replaces it.
    tokio::fs::rename(&marker, root.join("active-version")).await?;
    Ok(())
}

async fn activate_codex(
    profile: &Profile,
    candidate: &Path,
    root: &Path,
    version: &str,
    selected: &[u64],
) -> Result<(), Box<dyn std::error::Error>> {
    if !readiness::codex_bundle_version(version) {
        return Err("Invalid Codex bundle version".into());
    }
    let versions = root.join("versions");
    tokio::fs::create_dir_all(&versions).await?;
    let destination = versions.join(version);
    if destination.exists() {
        // A killed installer may have left a complete, inactive version. Recheck it,
        // never overwrite a possibly active directory or disturb the current marker.
        verify_codex(profile, &destination, selected).await?;
    } else {
        tokio::fs::rename(candidate, &destination).await?;
    }
    write_marker(root, version, readiness::codex_bundle_version).await?;
    // Cleanup is after activation only. Windows may retain a bundle still used by
    // an external process; that does not invalidate the successfully selected CLI.
    if let Ok(entries) = std::fs::read_dir(&versions) {
        for entry in entries.flatten() {
            if entry.path() != destination
                && entry
                    .file_name()
                    .to_str()
                    .is_some_and(readiness::codex_bundle_version)
            {
                let _ = tokio::fs::remove_dir_all(entry.path()).await;
            }
        }
    }
    Ok(())
}

pub(super) fn managed_install(
    a: &App,
    provider: &str,
) -> Result<(Command, tempfile::TempDir), String> {
    let operation = windows_install_operation(provider).ok_or("Unknown managed CLI")?;
    if readiness::external_provider(provider) {
        return Err("这个 CLI 已经装好了".into());
    }
    let destination = match provider {
        "claude" => readiness::windows_claude_path(),
        "codex" => readiness::windows_managed_codex_root().map(|root| root.join("active-version")),
        "cursor" => {
            readiness::windows_managed_cursor_root().map(|root| root.join("active-version"))
        }
        "antigravity" => readiness::windows_antigravity_path(),
        _ => readiness::windows_opencode_path(),
    };
    let destination = destination.ok_or("找不到 Windows 本地应用目录")?;
    let directory = destination.parent().ok_or("找不到 CLI 安装目录")?;
    std::fs::create_dir_all(directory)
        .map_err(|error| format!("无法创建 CLI 安装目录：{error}"))?;
    let stage = tempfile::tempdir_in(directory)
        .map_err(|error| format!("无法创建 CLI 临时安装目录：{error}"))?;
    let mut command = command(a, operation)?;
    command
        .env(INSTALL_STAGE, stage.path())
        .env_remove(OPENCODE_TARGET);
    Ok((command, stage))
}

fn system_program(path: &str) -> Result<PathBuf, &'static str> {
    std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .filter(|root| root.is_absolute())
        .map(|root| root.join(path))
        .ok_or("Cannot find the Windows system directory")
}

async fn download_opencode(
    archive: &Path,
    target: Option<&[u64]>,
) -> Result<Vec<u64>, Box<dyn std::error::Error>> {
    let client = crate::http_client::https();
    let user_agent = "Genmubot CLI installer";
    // New Windows installs use the same major as the team image and the native installer.
    let target = match target {
        Some(target) => target.to_vec(),
        None => updates::newest(client, INSTALL_LIMIT, user_agent, "opencode", &[1])
            .await
            .filter(|version| version.first() == Some(&1))
            .ok_or("Cannot find the latest OpenCode 1 release")?,
    };
    let release: Value = client
        .get(format!(
            "{OPENCODE_RELEASES}/tags/v{}",
            updates::shown(&target)
        ))
        .timeout(INSTALL_LIMIT)
        .header(reqwest::header::USER_AGENT, user_agent)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let selected = release["tag_name"]
        .as_str()
        .and_then(updates::version)
        .ok_or("Invalid OpenCode release version")?;
    if selected != target {
        return Err("OpenCode release does not match the requested version".into());
    }
    let asset = release["assets"]
        .as_array()
        .and_then(|assets| {
            assets
                .iter()
                .find(|asset| asset["name"] == "opencode-windows-x64-baseline.zip")
        })
        .ok_or("OpenCode release has no Windows x64 baseline package")?;
    let url = asset["browser_download_url"]
        .as_str()
        .filter(|url| url.starts_with("https://github.com/anomalyco/opencode/releases/download/"))
        .ok_or("Invalid official OpenCode release URL")?;
    let expected_bytes = asset["size"]
        .as_u64()
        .filter(|n| *n > 0 && *n <= 512 * 1024 * 1024)
        .ok_or("Invalid OpenCode release size")?;
    let expected_hash = asset["digest"]
        .as_str()
        .and_then(|s| s.strip_prefix("sha256:"))
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("OpenCode release has no SHA256 digest")?;
    let mut response = client
        .get(url)
        .timeout(INSTALL_LIMIT)
        .header(reqwest::header::USER_AGENT, user_agent)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(reqwest::Error::without_url)?;
    let mut file = tokio::fs::File::create(archive).await?;
    let mut length = 0;
    let mut sha256 = Sha256::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        length += chunk.len();
        if length as u64 > expected_bytes {
            return Err("OpenCode archive is larger than the official release".into());
        }
        sha256.update(&chunk);
        file.write_all(&chunk).await?;
    }
    file.flush().await?;
    if length as u64 != expected_bytes
        || format!("{:x}", sha256.finalize()) != expected_hash.to_ascii_lowercase()
    {
        return Err("OpenCode archive does not match the official release".into());
    }
    Ok(selected)
}

async fn extract_native(
    profile: &Profile,
    stage: &Path,
    archive: &str,
    member: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let tar = system_program(r"System32\tar.exe")?;
    let listing = windows_setup_cli(profile, &tar)
        .current_dir(stage)
        .args(["-tvf", archive, member])
        .output()
        .await?;
    let text = String::from_utf8_lossy(&listing.stdout);
    if !listing.status.success() || !regular_member(&text, member) {
        return Err("CLI archive must contain exactly one regular executable, not a link".into());
    }
    let status = windows_setup_cli(profile, &tar)
        .current_dir(stage)
        .args(["-xf", archive, member])
        .stderr(Stdio::inherit())
        .status()
        .await?;
    if !status.success()
        || !tokio::fs::symlink_metadata(stage.join(member))
            .await?
            .file_type()
            .is_file()
    {
        return Err("Windows could not extract a regular CLI executable".into());
    }
    Ok(())
}

fn regular_member(listing: &str, member: &str) -> bool {
    let entries: Vec<_> = listing
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    entries.len() == 1
        && entries[0].starts_with('-')
        && entries[0].split_whitespace().last() == Some(member)
}

async fn replace_native(
    candidate: &Path,
    destination: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    // The verified candidate is staged on the same volume. Rust's Windows rename
    // uses MoveFileExW(REPLACE_EXISTING): replacement is one operation, and a locked
    // destination fails while retaining the old executable. Never delete it first.
    tokio::fs::rename(candidate, destination)
        .await
        .map_err(|error| {
            format!("Cannot replace CLI; the existing version was retained: {error}").into()
        })
}

/// Streams one download to `file`, refusing it unless its digest is `expected` (lowercase hex).
async fn download_checked<D: Digest>(
    url: &str,
    file: &Path,
    expected: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut response = crate::http_client::https()
        .get(url)
        .timeout(INSTALL_LIMIT)
        .send()
        .await?
        .error_for_status()?;
    let mut out = tokio::fs::File::create(file).await?;
    let mut length = 0;
    let mut digest = D::new();
    while let Some(chunk) = response.chunk().await? {
        length += chunk.len();
        if length > 512 * 1024 * 1024 {
            return Err("CLI download is too large".into());
        }
        digest.update(&chunk);
        out.write_all(&chunk).await?;
    }
    out.flush().await?;
    let actual: String = digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if actual != expected {
        return Err("CLI download does not match its published checksum".into());
    }
    Ok(())
}

async fn text(url: &str) -> Result<String, Box<dyn std::error::Error>> {
    Ok(crate::http_client::https()
        .get(url)
        .timeout(INSTALL_LIMIT)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?)
}

/// The release Cursor's official Windows installer names, from the same files it downloads, with
/// the SHA256 Cursor publishes beside the package. Its `.cmd`/PowerShell launchers are not used.
async fn install_cursor(profile: &Profile) -> Result<(), Box<dyn std::error::Error>> {
    let version = cursor_windows_release(&text(CURSOR_INSTALLER).await?)
        .ok_or("Cursor's Windows installer names no valid release")?;
    let package = cursor_windows_package(&version);
    let checksum = cursor_checksum(&text(&format!("{package}.sha256")).await?)
        .ok_or("Cursor's Windows release has no SHA256 checksum")?;
    let stage = PathBuf::from(std::env::var_os(INSTALL_STAGE).ok_or("Missing CLI install stage")?);
    download_checked::<Sha256>(&package, &stage.join("cursor.zip"), &checksum).await?;
    extract_tree(profile, &stage, "cursor.zip", CURSOR_ROOT).await?;
    let candidate = stage.join(CURSOR_ROOT);
    verify_cursor(profile, &candidate, &version).await?;
    let root = readiness::windows_managed_cursor_root()
        .ok_or("Cannot find the managed Cursor directory")?;
    let versions = root.join("versions");
    tokio::fs::create_dir_all(&versions).await?;
    let destination = versions.join(&version);
    if destination.exists() {
        // A killed installer may have left this complete version. Recheck it, never overwrite it.
        verify_cursor(profile, &destination, &version).await?;
    } else {
        tokio::fs::rename(&candidate, &destination).await?;
    }
    write_marker(&root, &version, readiness::cursor_bundle_version).await?;
    println!("cursor {version} installed");
    Ok(())
}

async fn verify_cursor(
    profile: &Profile,
    package: &Path,
    version: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    // Both the stage and `versions` are under the managed root, so `windows_setup_cli` already
    // runs this package's `index.js` with its `node.exe`.
    let output = windows_setup_cli(profile, package.join("node.exe"))
        .arg("--version")
        .output()
        .await?;
    if !output.status.success() || String::from_utf8_lossy(&output.stdout).trim() != version {
        return Err("The Cursor package does not match the selected release".into());
    }
    Ok(())
}

/// The manifest Google's official `install.ps1` reads, and the SHA512 it checks.
async fn install_antigravity(profile: &Profile) -> Result<(), Box<dyn std::error::Error>> {
    let manifest: Value = serde_json::from_str(&text(ANTIGRAVITY_MANIFEST).await?)?;
    let (selected, url, sha512) =
        antigravity_windows_release(&manifest).ok_or("Invalid Antigravity release manifest")?;
    let stage = PathBuf::from(std::env::var_os(INSTALL_STAGE).ok_or("Missing CLI install stage")?);
    let candidate = stage.join("agy.exe");
    download_checked::<Sha512>(&url, &candidate, &sha512).await?;
    verify_version(profile, &candidate, &selected).await?;
    let destination = readiness::windows_antigravity_path()
        .ok_or("Cannot find the Antigravity install directory")?;
    replace_native(&candidate, &destination).await?;
    println!("antigravity {} installed", updates::shown(&selected));
    Ok(())
}

async fn install_opencode(profile: &Profile) -> Result<(), Box<dyn std::error::Error>> {
    let stage =
        PathBuf::from(std::env::var_os(INSTALL_STAGE).ok_or("Missing OpenCode install stage")?);
    let destination =
        readiness::windows_opencode_path().ok_or("Cannot find the OpenCode install directory")?;
    let archive = stage.join("opencode.zip");
    let target = std::env::var(OPENCODE_TARGET)
        .ok()
        .map(|target| updates::version(&target).ok_or("Invalid OpenCode target version"))
        .transpose()?;
    let selected = download_opencode(&archive, target.as_deref()).await?;
    extract_native(profile, &stage, "opencode.zip", "opencode.exe").await?;
    let candidate = stage.join("opencode.exe");
    let output = windows_setup_cli(profile, &candidate)
        .arg("--version")
        .output()
        .await?;
    if !output.status.success()
        || updates::version(&String::from_utf8_lossy(&output.stdout)) != Some(selected)
    {
        return Err("OpenCode executable does not match the selected release".into());
    }
    // The staging directory is on the same filesystem, so discovery never sees a partial binary.
    replace_native(&candidate, &destination).await?;
    Ok(())
}

pub async fn setup(operation: &str) -> Result<(), Box<dyn std::error::Error>> {
    // The parent puts this worker in a Windows Job Object before it can launch children.
    let input = runner::windows::await_launch().await?;
    let profile = Profile::from_env();
    if operation == "install-opencode" {
        return install_opencode(&profile).await;
    }
    if operation == "install-claude" {
        return install_npm(&profile, "claude").await;
    }
    if operation == "install-codex" {
        return install_npm(&profile, "codex").await;
    }
    if operation == "install-cursor" {
        return install_cursor(&profile).await;
    }
    if operation == "install-antigravity" {
        return install_antigravity(&profile).await;
    }
    let mut command = match operation {
        "login" | "login-codex-device" => {
            let codex = readiness::windows_codex().ok_or("Cannot find the native codex.exe")?;
            let mut command = windows_setup_cli(&profile, codex);
            command.arg("login").env("NO_COLOR", "1");
            if operation == "login-codex-device" {
                command.arg("--device-auth");
            }
            command
        }
        "login-claude" => {
            let mut command = windows_setup_cli(&profile, "claude");
            command
                .args(["auth", "login"])
                .env("NO_COLOR", "1")
                .stdin(Stdio::from(input.into_std().await));
            command
        }
        // As on macOS, the link goes to whoever pressed the button, not to a browser here.
        "login-cursor" => {
            let mut command = windows_setup_cli(&profile, "agent");
            command
                .arg("login")
                .env("NO_OPEN_BROWSER", "1")
                .env("NO_BROWSER", "true")
                .env("NO_COLOR", "1");
            command
        }
        "login-antigravity" => {
            let mut command = windows_setup_cli(&profile, "agy");
            command
                .args(["acp", "--login"])
                .env("NO_OPEN_BROWSER", "1")
                .env("NO_BROWSER", "true")
                .env("NO_COLOR", "1")
                .stdin(Stdio::from(input.into_std().await));
            command
        }
        _ => return Err("Unknown Windows CLI setup operation".into()),
    };
    let status = command
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .await?;
    if !status.success() {
        return Err(format!("CLI {operation} exited with {status}").into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Exact manifest from the SHA512-verified official
    // @openai/codex@0.167.0-win32-x64 npm archive, not the newer repository layout.
    const PUBLISHED_CODEX_MANIFEST: &str = r#"{
  "layoutVersion": 1,
  "version": "0.167.0",
  "target": "x86_64-pc-windows-msvc",
  "variant": "codex",
  "entrypoint": "bin/codex.exe",
  "resourcesDir": "codex-resources",
  "pathDir": "codex-path"
}"#;

    #[test]
    fn setup_worker_receives_the_initiating_apps_cli_paths() {
        let mut app = crate::solo_app();
        let fixture = tempfile::tempdir().unwrap();
        let account = fixture.path().join("account");
        let home = account.join(".genmubot-rune-2");
        let codex = home.join("codex-profile");
        app.profile = std::sync::Arc::new(Profile {
            home: home.clone(),
            codex: codex.clone(),
            claude: home.join(".claude"),
            history: Some(account.clone()),
        });

        let worker = command(&app, "login-claude").unwrap();
        let environment: std::collections::HashMap<_, _> = worker.as_std().get_envs().collect();
        for (key, path) in [
            ("HOME", &home),
            ("USERPROFILE", &home),
            ("CODEX_HOME", &codex),
            ("GENMUBOT_LOCAL_CHATS_HOME", &account),
        ] {
            assert_eq!(
                environment[std::ffi::OsStr::new(key)],
                Some(path.as_os_str())
            );
        }

        let executable = home.join("claude.exe");
        for claude in [
            providers::cli(&app, &executable),
            windows_setup_cli(&app.profile, &executable),
        ] {
            assert!(claude.as_std().get_envs().any(|(key, value)| {
                key == "CLAUDE_CONFIG_DIR" && value == Some(app.profile.claude.as_os_str())
            }));
        }
    }

    #[test]
    fn archive_listing_refuses_links_duplicates_and_unexpected_paths() {
        let regular = "-rwxr-xr-x 0 user group 344807072 Nov 7 2026 package/claude.exe";
        assert!(regular_member(regular, "package/claude.exe"));
        for listing in [
            regular.replace("-rwxr-xr-x", "lrwxrwxrwx") + " -> ../../other.exe",
            regular.replace("-rwxr-xr-x", "hrwxr-xr-x") + " link to other.exe",
            format!("{regular}\n{regular}"),
            regular.replace("package/claude.exe", "../claude.exe"),
            String::new(),
        ] {
            assert!(!regular_member(&listing, "package/claude.exe"));
        }
    }

    #[test]
    fn codex_bundle_refuses_links_duplicates_and_paths_outside_its_layout() {
        let file = format!("-rwxr-xr-x 0 user group 1 Nov 7 2026 {CODEX_ROOT}/bin/codex.exe");
        let directory = format!("drwxr-xr-x 0 user group 0 Nov 7 2026 {CODEX_ROOT}/bin/");
        assert!(regular_tree(&format!("{directory}\n{file}"), CODEX_ROOT));
        for listing in [
            file.replace("-rwxr-xr-x", "lrwxrwxrwx") + " -> ../../owner",
            format!("{file}\n{file}"),
            file.replace("/bin/codex.exe", "/../owner.exe"),
            file.replace(CODEX_ROOT, "package/outside"),
        ] {
            assert!(!regular_tree(&listing, CODEX_ROOT));
        }
    }

    #[test]
    fn codex_bundle_requires_its_official_helpers_ripgrep_and_manifest() {
        let directory = tempfile::tempdir().unwrap();
        for name in CODEX_REQUIRED {
            let path = directory.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"synthetic regular fixture").unwrap();
        }
        let manifest = directory.path().join("codex-package.json");
        std::fs::write(&manifest, PUBLISHED_CODEX_MANIFEST).unwrap();
        assert_eq!(codex_files(directory.path()).unwrap(), vec![0, 167, 0]);
        for (key, invalid) in [
            ("layoutVersion", json!(2)),
            ("target", json!("x86_64-unknown-linux-musl")),
            ("variant", json!("codex-app-server")),
            ("entrypoint", json!("../codex.exe")),
            ("resourcesDir", json!("../resources")),
            ("pathDir", json!("../bin")),
            ("version", json!("invalid")),
        ] {
            let mut modified: Value = serde_json::from_str(PUBLISHED_CODEX_MANIFEST).unwrap();
            modified[key] = invalid;
            std::fs::write(&manifest, modified.to_string()).unwrap();
            assert!(codex_files(directory.path()).is_err(), "accepted {key}");
        }
        std::fs::write(&manifest, PUBLISHED_CODEX_MANIFEST).unwrap();
        std::fs::remove_file(directory.path().join("codex-path/rg.exe")).unwrap();
        assert!(codex_files(directory.path()).is_err());
    }

    #[test]
    #[ignore = "requires a SHA512-verified official Windows npm bundle"]
    fn codex_published_windows_bundle_matches_its_manifest() {
        let bundle = PathBuf::from(
            std::env::var_os("GENMUBOT_CODEX_BUNDLE_FIXTURE")
                .expect("point at the verified official Windows npm bundle"),
        );
        assert_eq!(codex_files(&bundle).unwrap(), vec![0, 167, 0]);
        let published: Value = serde_json::from_str(PUBLISHED_CODEX_MANIFEST).unwrap();
        let actual: Value =
            serde_json::from_slice(&std::fs::read(bundle.join("codex-package.json")).unwrap())
                .unwrap();
        assert_eq!(actual, published);
    }

    #[tokio::test]
    async fn codex_marker_failure_retains_the_active_bundle_and_rejects_paths() {
        use std::os::windows::fs::OpenOptionsExt;
        let directory = tempfile::tempdir().unwrap();
        let marker = directory.path().join("active-version");
        std::fs::write(&marker, "0.166.0\n").unwrap();
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&marker)
            .unwrap();
        assert!(
            write_marker(directory.path(), "0.167.0", readiness::codex_bundle_version)
                .await
                .is_err()
        );
        drop(held);
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), "0.166.0\n");
        assert!(write_marker(
            directory.path(),
            "../owner",
            readiness::codex_bundle_version
        )
        .await
        .is_err());
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), "0.166.0\n");
        write_marker(directory.path(), "0.167.0", readiness::codex_bundle_version)
            .await
            .unwrap();
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), "0.167.0\n");
    }

    #[tokio::test]
    async fn replacing_a_locked_cli_retains_the_previous_executable() {
        use std::os::windows::fs::OpenOptionsExt;
        let directory = tempfile::tempdir().unwrap();
        let installed = directory.path().join("claude.exe");
        let candidate = directory.path().join("new.exe");
        std::fs::write(&installed, b"previous-working-version").unwrap();
        std::fs::write(&candidate, b"verified-new-version").unwrap();
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&installed)
            .unwrap();
        assert!(replace_native(&candidate, &installed).await.is_err());
        drop(held);
        assert_eq!(
            std::fs::read(installed).unwrap(),
            b"previous-working-version"
        );
        assert_eq!(std::fs::read(candidate).unwrap(), b"verified-new-version");
    }
}
