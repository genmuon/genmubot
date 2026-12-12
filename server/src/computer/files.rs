//! Owner-only chunked file transfer into `~/Desktop` or `~/Downloads`.
//! Runs directly in Rust so macOS, Windows, and Linux share identical safety rules.
use base64::Engine;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_UPLOAD_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ACTIVE_UPLOADS: usize = 8;
const MAX_TOTAL_STAGED_BYTES: u64 = 128 * 1024 * 1024;
const MAX_UPLOAD_CHUNK_BYTES: usize = 1024 * 1024;
const MAX_DOWNLOAD_CHUNK_BYTES: usize = 256 * 1024;
const MAX_LIST_ENTRIES: usize = 200;
const STALE_UPLOAD_TTL: Duration = Duration::from_secs(10 * 60);
const STAGING_PREFIX: &str = ".genmubot-part-";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetDir {
    Desktop,
    Downloads,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum FileRequest {
    UploadChunk {
        transfer_id: String,
        name: String,
        target: TargetDir,
        offset: u64,
        #[serde(default)]
        total: Option<u64>,
        data: String,
        #[serde(default, alias = "final")]
        done: bool,
    },
    List {
        target: TargetDir,
    },
    DownloadChunk {
        target: TargetDir,
        name: String,
        #[serde(default)]
        offset: u64,
        #[serde(default)]
        limit: Option<usize>,
    },
}

struct ActiveUpload {
    target: TargetDir,
    name: String,
    staging_path: PathBuf,
    written: u64,
    expected_total: Option<u64>,
    updated: Instant,
}

fn uploads() -> &'static Mutex<HashMap<String, ActiveUpload>> {
    static UPLOADS: OnceLock<Mutex<HashMap<String, ActiveUpload>>> = OnceLock::new();
    UPLOADS.get_or_init(Default::default)
}

pub(super) async fn handle(arguments: Value) -> Result<Value, String> {
    tokio::task::spawn_blocking(move || {
        let req: FileRequest =
            serde_json::from_value(arguments).map_err(|_| "输入无效".to_owned())?;
        let roots = default_roots()?;
        let data = handle_sync(req, &roots)?;
        Ok(json!({
            "isError": false,
            "content": [{"type": "text", "text": data.to_string()}]
        }))
    })
    .await
    .map_err(|_| "电脑操作失败了。".to_owned())?
}

pub(super) async fn handle_json(arguments: Value) -> Result<Value, String> {
    tokio::task::spawn_blocking(move || {
        let req: FileRequest =
            serde_json::from_value(arguments).map_err(|_| "输入无效".to_owned())?;
        let roots = default_roots()?;
        handle_sync(req, &roots)
    })
    .await
    .map_err(|_| "电脑操作失败了。".to_owned())?
}

struct Roots {
    desktop: PathBuf,
    downloads: PathBuf,
}

impl Roots {
    fn get(&self, target: TargetDir) -> &Path {
        match target {
            TargetDir::Desktop => &self.desktop,
            TargetDir::Downloads => &self.downloads,
        }
    }
}

fn default_roots() -> Result<Roots, String> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| "路径无效".to_owned())?;
    Ok(Roots {
        desktop: home.join("Desktop"),
        downloads: home.join("Downloads"),
    })
}

fn valid_transfer_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn is_windows_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim();
    if stem.len() == 3 {
        stem.eq_ignore_ascii_case("CON")
            || stem.eq_ignore_ascii_case("PRN")
            || stem.eq_ignore_ascii_case("AUX")
            || stem.eq_ignore_ascii_case("NUL")
    } else if stem.len() == 4 {
        let bytes = stem.as_bytes();
        (b'1'..=b'9').contains(&bytes[3])
            && (bytes[..3].eq_ignore_ascii_case(b"COM") || bytes[..3].eq_ignore_ascii_case(b"LPT"))
    } else {
        false
    }
}

/// Strict single-segment filename validation rejecting traversal, separators, NUL, control chars,
/// trailing dots/spaces, Windows-invalid chars, and Windows reserved device names.
pub(super) fn valid_filename(name: &str) -> bool {
    if name.is_empty() || name.len() > 255 {
        return false;
    }
    if name == "." || name == ".." || name.starts_with(STAGING_PREFIX) {
        return false;
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return false;
    }
    if name.contains(['/', '\\', '\0', ':', '<', '>', '"', '|', '?', '*'])
        || name.chars().any(char::is_control)
    {
        return false;
    }
    if is_windows_reserved_name(name) {
        return false;
    }
    let mut components = Path::new(name).components();
    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

fn resolve_target_dir(dir: &Path) -> Result<PathBuf, String> {
    let meta = fs::symlink_metadata(dir).map_err(|_| "路径无效".to_owned())?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err("路径无效".to_owned());
    }
    fs::canonicalize(dir).map_err(|_| "路径无效".to_owned())
}

fn open_nofollow_read(path: &Path) -> std::io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    opts.open(path)
}

fn open_nofollow_write(path: &Path, create_new: bool) -> std::io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.write(true);
    if create_new {
        opts.create_new(true);
    } else {
        opts.create(false);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    opts.open(path)
}

fn total_staged_bytes(map: &HashMap<String, ActiveUpload>) -> u64 {
    map.values()
        .fold(0u64, |acc, entry| acc.saturating_add(entry.written))
}

fn sweep_stale_staging_files(dir: &Path, map: &HashMap<String, ActiveUpload>, ttl: Duration) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if !name.starts_with(STAGING_PREFIX) || !name.ends_with(".part") {
            continue;
        }
        let path = entry.path();
        if map.values().any(|active| active.staging_path == path) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        let expired = meta
            .modified()
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age >= ttl);
        if expired {
            let _ = fs::remove_file(&path);
        }
    }
}

fn prune_stale_uploads(map: &mut HashMap<String, ActiveUpload>, dir: Option<&Path>) {
    let now = Instant::now();
    let stale: Vec<String> = map
        .iter()
        .filter(|(_, entry)| now.duration_since(entry.updated) > STALE_UPLOAD_TTL)
        .map(|(id, _)| id.clone())
        .collect();
    for id in stale {
        if let Some(entry) = map.remove(&id) {
            let _ = fs::remove_file(&entry.staging_path);
        }
    }
    if let Some(dir) = dir {
        sweep_stale_staging_files(dir, map, STALE_UPLOAD_TTL);
    }
}

fn split_stem_ext(name: &str) -> (&str, &str) {
    // Keep leading dot on dotfiles (e.g. ".gitignore") as stem without extension.
    if let Some(dot) = name.rfind('.') {
        if dot > 0 && dot + 1 < name.len() {
            return (&name[..dot], &name[dot..]);
        }
    }
    (name, "")
}

/// Atomically moves `staging` into `dir` under `name`, or `stem (1).ext`, `stem (2).ext`, ...
/// without overwriting any existing file or symlink.
fn finalize_unique(staging: &Path, dir: &Path, name: &str) -> Result<PathBuf, String> {
    let (stem, ext) = split_stem_ext(name);
    for index in 0..=1000u32 {
        let candidate_name = if index == 0 {
            name.to_owned()
        } else {
            format!("{stem} ({index}){ext}")
        };
        if !valid_filename(&candidate_name) {
            continue;
        }
        let candidate = dir.join(&candidate_name);
        match fs::hard_link(staging, &candidate) {
            Ok(()) => {
                let _ = fs::remove_file(staging);
                // Double-check the destination remained inside the canonical target dir.
                let canonical =
                    fs::canonicalize(&candidate).map_err(|_| "写入文件失败".to_owned())?;
                if canonical.parent() != Some(dir) {
                    let _ = fs::remove_file(&candidate);
                    return Err("路径无效".to_owned());
                }
                return Ok(canonical);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) if err.kind() == std::io::ErrorKind::Unsupported => {
                // Fallback for filesystems without hard links (e.g. FAT32/exFAT).
                if fs::symlink_metadata(&candidate).is_ok() {
                    continue;
                }
                fs::rename(staging, &candidate).map_err(|_| "写入文件失败".to_owned())?;
                let canonical =
                    fs::canonicalize(&candidate).map_err(|_| "写入文件失败".to_owned())?;
                if canonical.parent() != Some(dir) {
                    let _ = fs::remove_file(&candidate);
                    return Err("路径无效".to_owned());
                }
                return Ok(canonical);
            }
            Err(_) => return Err("写入文件失败".to_owned()),
        }
    }
    Err("写入文件失败".to_owned())
}

fn handle_sync(req: FileRequest, roots: &Roots) -> Result<Value, String> {
    handle_sync_with_limits(
        req,
        roots,
        uploads(),
        MAX_ACTIVE_UPLOADS,
        MAX_TOTAL_STAGED_BYTES,
    )
}

fn handle_sync_with_limits(
    req: FileRequest,
    roots: &Roots,
    active_uploads: &Mutex<HashMap<String, ActiveUpload>>,
    max_active_uploads: usize,
    max_total_staged_bytes: u64,
) -> Result<Value, String> {
    match req {
        FileRequest::UploadChunk {
            transfer_id,
            name,
            target,
            offset,
            total,
            data,
            done,
        } => {
            if !valid_transfer_id(&transfer_id) || !valid_filename(&name) {
                return Err("路径无效".to_owned());
            }
            if total.is_some_and(|t| t > MAX_UPLOAD_BYTES) {
                return Err("附件过大".to_owned());
            }
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(data.as_bytes())
                .map_err(|_| "输入无效".to_owned())?;
            if decoded.len() > MAX_UPLOAD_CHUNK_BYTES {
                return Err("附件过大".to_owned());
            }
            let new_end = offset
                .checked_add(decoded.len() as u64)
                .ok_or_else(|| "附件过大".to_owned())?;
            if new_end > MAX_UPLOAD_BYTES {
                // Abort and clean up any active upload for this transfer.
                if let Some(removed) = active_uploads.lock().unwrap().remove(&transfer_id) {
                    let _ = fs::remove_file(&removed.staging_path);
                }
                return Err("附件过大".to_owned());
            }
            let dir = resolve_target_dir(roots.get(target))?;
            let staging_name = format!("{STAGING_PREFIX}{transfer_id}.part");
            let staging_path = dir.join(&staging_name);

            let mut map = active_uploads.lock().unwrap();
            prune_stale_uploads(&mut map, Some(&dir));

            if offset == 0 {
                if let Some(prev) = map.remove(&transfer_id) {
                    let _ = fs::remove_file(&prev.staging_path);
                }
                if fs::symlink_metadata(&staging_path).is_ok() {
                    let _ = fs::remove_file(&staging_path);
                }
                if let Some(expected) = total {
                    if new_end > expected || (done && new_end != expected) {
                        return Err("输入无效".to_owned());
                    }
                }
                if map.len() >= max_active_uploads {
                    return Err("请求无效".to_owned());
                }
                if total_staged_bytes(&map).saturating_add(new_end) > max_total_staged_bytes {
                    return Err("附件过大".to_owned());
                }
                let write_res = (|| -> Result<(), String> {
                    let mut file = open_nofollow_write(&staging_path, true)
                        .map_err(|_| "写入文件失败".to_owned())?;
                    if !decoded.is_empty() {
                        file.write_all(&decoded)
                            .map_err(|_| "写入文件失败".to_owned())?;
                    }
                    file.flush().map_err(|_| "写入文件失败".to_owned())?;
                    Ok(())
                })();
                if let Err(err) = write_res {
                    let _ = fs::remove_file(&staging_path);
                    return Err(err);
                }
                if done {
                    let saved = match finalize_unique(&staging_path, &dir, &name) {
                        Ok(saved) => saved,
                        Err(err) => {
                            let _ = fs::remove_file(&staging_path);
                            return Err(err);
                        }
                    };
                    return Ok(json!({
                        "ok": true,
                        "saved_path": saved.to_string_lossy()
                    }));
                }
                map.insert(
                    transfer_id,
                    ActiveUpload {
                        target,
                        name,
                        staging_path,
                        written: new_end,
                        expected_total: total,
                        updated: Instant::now(),
                    },
                );
                Ok(json!({ "ok": true }))
            } else {
                let Some(entry) = map.get(&transfer_id) else {
                    return Err("请求无效".to_owned());
                };
                if entry.target != target || entry.name != name || entry.written != offset {
                    return Err("请求无效".to_owned());
                }
                if let (Some(prev_total), Some(cur_total)) = (entry.expected_total, total) {
                    if prev_total != cur_total {
                        if let Some(removed) = map.remove(&transfer_id) {
                            let _ = fs::remove_file(&removed.staging_path);
                        }
                        return Err("输入无效".to_owned());
                    }
                }
                let expected_total = total.or(entry.expected_total);
                if let Some(expected) = expected_total {
                    if new_end > expected || (done && new_end != expected) {
                        if let Some(removed) = map.remove(&transfer_id) {
                            let _ = fs::remove_file(&removed.staging_path);
                        }
                        return Err("输入无效".to_owned());
                    }
                }
                let delta = decoded.len() as u64;
                if total_staged_bytes(&map).saturating_add(delta) > max_total_staged_bytes {
                    if let Some(removed) = map.remove(&transfer_id) {
                        let _ = fs::remove_file(&removed.staging_path);
                    }
                    return Err("附件过大".to_owned());
                }
                let staging_ref = entry.staging_path.clone();
                if fs::symlink_metadata(&staging_ref)
                    .map(|m| m.file_type().is_symlink())
                    .unwrap_or(true)
                {
                    if let Some(removed) = map.remove(&transfer_id) {
                        let _ = fs::remove_file(&removed.staging_path);
                    }
                    return Err("路径无效".to_owned());
                }
                let write_res = (|| -> Result<(), String> {
                    let mut file = open_nofollow_write(&staging_ref, false)
                        .map_err(|_| "写入文件失败".to_owned())?;
                    file.seek(SeekFrom::Start(offset))
                        .map_err(|_| "写入文件失败".to_owned())?;
                    if !decoded.is_empty() {
                        file.write_all(&decoded)
                            .map_err(|_| "写入文件失败".to_owned())?;
                    }
                    file.flush().map_err(|_| "写入文件失败".to_owned())?;
                    Ok(())
                })();
                if let Err(err) = write_res {
                    if let Some(removed) = map.remove(&transfer_id) {
                        let _ = fs::remove_file(&removed.staging_path);
                    } else {
                        let _ = fs::remove_file(&staging_ref);
                    }
                    return Err(err);
                }
                if let Some(entry) = map.get_mut(&transfer_id) {
                    entry.written = new_end;
                    entry.expected_total = expected_total;
                    entry.updated = Instant::now();
                }
                if done {
                    let removed = map.remove(&transfer_id).unwrap();
                    let saved = match finalize_unique(&removed.staging_path, &dir, &removed.name) {
                        Ok(saved) => saved,
                        Err(err) => {
                            let _ = fs::remove_file(&removed.staging_path);
                            return Err(err);
                        }
                    };
                    Ok(json!({
                        "ok": true,
                        "saved_path": saved.to_string_lossy()
                    }))
                } else {
                    Ok(json!({ "ok": true }))
                }
            }
        }
        FileRequest::List { target } => {
            let dir = resolve_target_dir(roots.get(target))?;
            let entries = fs::read_dir(&dir).map_err(|_| "路径无效".to_owned())?;
            let mut items = Vec::new();
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    continue;
                }
                let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                    continue;
                };
                if meta.file_type().is_symlink() {
                    continue;
                }
                let modified = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                items.push(json!({
                    "name": name,
                    "size": if meta.is_dir() { 0 } else { meta.len() },
                    "is_dir": meta.is_dir(),
                    "modified": modified,
                }));
                if items.len() >= MAX_LIST_ENTRIES {
                    break;
                }
            }
            items.sort_by(|a, b| {
                let dir_a = a["is_dir"].as_bool().unwrap_or(false);
                let dir_b = b["is_dir"].as_bool().unwrap_or(false);
                dir_b.cmp(&dir_a).then_with(|| {
                    a["name"]
                        .as_str()
                        .unwrap_or("")
                        .to_ascii_lowercase()
                        .cmp(&b["name"].as_str().unwrap_or("").to_ascii_lowercase())
                })
            });
            Ok(json!({ "files": items }))
        }
        FileRequest::DownloadChunk {
            target,
            name,
            offset,
            limit,
        } => {
            if !valid_filename(&name) {
                return Err("路径无效".to_owned());
            }
            let dir = resolve_target_dir(roots.get(target))?;
            let path = dir.join(&name);
            let meta =
                fs::symlink_metadata(&path).map_err(|_| format!("这台电脑上没有文件 {name}"))?;
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err("路径无效".to_owned());
            }
            let canonical = fs::canonicalize(&path).map_err(|_| "路径无效".to_owned())?;
            if canonical.parent() != Some(dir.as_path()) {
                return Err("路径无效".to_owned());
            }
            let mut file = open_nofollow_read(&canonical).map_err(|_| "路径无效".to_owned())?;
            let file_meta = file.metadata().map_err(|_| "路径无效".to_owned())?;
            if !file_meta.is_file() {
                return Err("路径无效".to_owned());
            }
            let total = file_meta.len();
            if offset > total {
                return Err("请求无效".to_owned());
            }
            let max_read = limit
                .unwrap_or(MAX_DOWNLOAD_CHUNK_BYTES)
                .clamp(1, MAX_DOWNLOAD_CHUNK_BYTES);
            file.seek(SeekFrom::Start(offset))
                .map_err(|_| "电脑操作失败了。".to_owned())?;
            let mut buf = vec![0u8; max_read];
            let mut filled = 0usize;
            while filled < max_read {
                match file.read(&mut buf[filled..]) {
                    Ok(0) => break,
                    Ok(n) => filled += n,
                    Err(_) => return Err("电脑操作失败了。".to_owned()),
                }
            }
            buf.truncate(filled);
            let eof = offset.saturating_add(filled as u64) >= total;
            let encoded = base64::engine::general_purpose::STANDARD.encode(&buf);
            Ok(json!({
                "data": encoded,
                "offset": offset,
                "total": total,
                "eof": eof,
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_roots() -> (tempfile::TempDir, Roots) {
        let dir = tempfile::tempdir().unwrap();
        let desktop = dir.path().join("Desktop");
        let downloads = dir.path().join("Downloads");
        fs::create_dir_all(&desktop).unwrap();
        fs::create_dir_all(&downloads).unwrap();
        (dir, Roots { desktop, downloads })
    }

    fn b64(data: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(data)
    }

    #[test]
    fn chunked_upload_deduplicates_filenames_and_preserves_content() {
        let (_dir, roots) = test_roots();
        let tid1 = format!("t-{}", uuid::Uuid::new_v4());
        let first = handle_sync(
            FileRequest::UploadChunk {
                transfer_id: tid1.clone(),
                name: "report.pdf".into(),
                target: TargetDir::Desktop,
                offset: 0,
                total: Some(11),
                data: b64(b"hello "),
                done: false,
            },
            &roots,
        )
        .unwrap();
        assert_eq!(first, json!({ "ok": true }));

        let second = handle_sync(
            FileRequest::UploadChunk {
                transfer_id: tid1,
                name: "report.pdf".into(),
                target: TargetDir::Desktop,
                offset: 6,
                total: Some(11),
                data: b64(b"world"),
                done: true,
            },
            &roots,
        )
        .unwrap();
        assert_eq!(second["ok"], true);
        let saved1 = PathBuf::from(second["saved_path"].as_str().unwrap());
        assert_eq!(saved1.file_name().unwrap(), "report.pdf");
        assert_eq!(fs::read(&saved1).unwrap(), b"hello world");

        // Uploading a second file with the same name produces "report (1).pdf" without overwriting,
        // and accepts wire alias `"final"` + `"total"` from Rune clients.
        let tid2 = format!("t-{}", uuid::Uuid::new_v4());
        let dup_req: FileRequest = serde_json::from_value(json!({
            "action": "upload_chunk",
            "transfer_id": tid2,
            "name": "report.pdf",
            "target": "desktop",
            "offset": 0,
            "total": 11,
            "data": b64(b"second copy"),
            "final": true,
        }))
        .unwrap();
        let dup = handle_sync(dup_req, &roots).unwrap();
        let saved2 = PathBuf::from(dup["saved_path"].as_str().unwrap());
        assert_eq!(saved2.file_name().unwrap(), "report (1).pdf");
        assert_eq!(fs::read(&saved2).unwrap(), b"second copy");
        assert_eq!(fs::read(&saved1).unwrap(), b"hello world");
    }

    #[test]
    fn path_traversal_symlinks_and_oversized_uploads_are_rejected() {
        let (_dir, roots) = test_roots();
        for bad_name in [
            "",
            ".",
            "..",
            "../evil.txt",
            "sub/file.txt",
            "sub\\file.txt",
            "bad\0name.txt",
            "C:evil.txt",
            ".genmubot-part-hack",
        ] {
            assert!(!valid_filename(bad_name), "should reject {bad_name:?}");
            let res = handle_sync(
                FileRequest::UploadChunk {
                    transfer_id: format!("t-{}", uuid::Uuid::new_v4()),
                    name: bad_name.into(),
                    target: TargetDir::Downloads,
                    offset: 0,
                    total: None,
                    data: b64(b"x"),
                    done: true,
                },
                &roots,
            );
            assert!(res.is_err(), "upload should reject {bad_name:?}");
        }

        // Size cap enforcement (> 64 MiB).
        let oversize = handle_sync(
            FileRequest::UploadChunk {
                transfer_id: format!("t-{}", uuid::Uuid::new_v4()),
                name: "big.bin".into(),
                target: TargetDir::Downloads,
                offset: MAX_UPLOAD_BYTES,
                total: None,
                data: b64(b"x"),
                done: true,
            },
            &roots,
        );
        assert!(oversize.is_err());

        // Symlink download is rejected on Unix.
        #[cfg(unix)]
        {
            let secret = _dir.path().join("secret.txt");
            fs::write(&secret, b"top-secret").unwrap();
            std::os::unix::fs::symlink(&secret, roots.downloads.join("link.txt")).unwrap();
            let dl = handle_sync(
                FileRequest::DownloadChunk {
                    target: TargetDir::Downloads,
                    name: "link.txt".into(),
                    offset: 0,
                    limit: Some(1024),
                },
                &roots,
            );
            assert!(dl.is_err());
        }
    }

    #[test]
    fn list_skips_hidden_and_symlinks_and_download_chunks_reconstruct_file() {
        let (_dir, roots) = test_roots();
        fs::write(roots.downloads.join(".hidden"), b"secret").unwrap();
        fs::write(roots.downloads.join("notes.txt"), b"0123456789abcdef").unwrap();
        fs::create_dir(roots.downloads.join("folder")).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                roots.downloads.join("notes.txt"),
                roots.downloads.join("sym.txt"),
            )
            .unwrap();
        }

        let listed = handle_sync(
            FileRequest::List {
                target: TargetDir::Downloads,
            },
            &roots,
        )
        .unwrap();
        let files = listed["files"].as_array().unwrap();
        let names: Vec<&str> = files.iter().map(|f| f["name"].as_str().unwrap()).collect();
        assert_eq!(names, vec!["folder", "notes.txt"]);
        assert_eq!(files[0]["is_dir"], true);
        assert_eq!(files[1]["size"], 16);

        // Chunked download with small limit.
        let mut out = Vec::new();
        let mut offset = 0u64;
        loop {
            let chunk = handle_sync(
                FileRequest::DownloadChunk {
                    target: TargetDir::Downloads,
                    name: "notes.txt".into(),
                    offset,
                    limit: Some(5),
                },
                &roots,
            )
            .unwrap();
            assert_eq!(chunk["total"], 16);
            assert_eq!(chunk["offset"], offset);
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(chunk["data"].as_str().unwrap())
                .unwrap();
            offset += bytes.len() as u64;
            out.extend_from_slice(&bytes);
            if chunk["eof"] == true {
                break;
            }
        }
        assert_eq!(out, b"0123456789abcdef");
    }

    #[test]
    fn windows_reserved_names_trailing_dots_spaces_and_bad_chars_are_rejected() {
        for bad_name in [
            "CON",
            "con",
            "PRN",
            "aux.txt",
            "NUL.tar.gz",
            "COM1",
            "com9.log",
            "LPT1",
            "lpt9.pdf",
            "CON .txt",
            "file.",
            "file ",
            "file. ",
            "a<b.txt",
            "a>b.txt",
            "a\"b.txt",
            "a|b.txt",
            "a?b.txt",
            "a*b.txt",
        ] {
            assert!(!valid_filename(bad_name), "should reject {bad_name:?}");
        }
        for ok_name in [
            "console.txt",
            "null.bin",
            "COM0.txt",
            "COM10.txt",
            "LPT0.txt",
            ".gitignore",
            "report (1).pdf",
        ] {
            assert!(valid_filename(ok_name), "should allow {ok_name:?}");
        }
    }

    #[test]
    fn total_mismatch_and_concurrent_or_aggregate_caps_reject_and_clean_staging() {
        let (_dir, roots) = test_roots();
        let active: Mutex<HashMap<String, ActiveUpload>> = Mutex::new(HashMap::new());

        // Single-chunk total mismatch is rejected without leaving a staging file.
        let single_mismatch = handle_sync_with_limits(
            FileRequest::UploadChunk {
                transfer_id: "mismatch-1".into(),
                name: "one.txt".into(),
                target: TargetDir::Downloads,
                offset: 0,
                total: Some(10),
                data: b64(b"short"),
                done: true,
            },
            &roots,
            &active,
            MAX_ACTIVE_UPLOADS,
            MAX_TOTAL_STAGED_BYTES,
        );
        assert!(single_mismatch.is_err());
        assert!(!roots
            .downloads
            .join(".genmubot-part-mismatch-1.part")
            .exists());

        // Multi-chunk total mismatch removes staging file and map entry.
        handle_sync_with_limits(
            FileRequest::UploadChunk {
                transfer_id: "mismatch-2".into(),
                name: "two.txt".into(),
                target: TargetDir::Downloads,
                offset: 0,
                total: Some(10),
                data: b64(b"hello"),
                done: false,
            },
            &roots,
            &active,
            MAX_ACTIVE_UPLOADS,
            MAX_TOTAL_STAGED_BYTES,
        )
        .unwrap();
        let multi_mismatch = handle_sync_with_limits(
            FileRequest::UploadChunk {
                transfer_id: "mismatch-2".into(),
                name: "two.txt".into(),
                target: TargetDir::Downloads,
                offset: 5,
                total: Some(10),
                data: b64(b"!!"),
                done: true,
            },
            &roots,
            &active,
            MAX_ACTIVE_UPLOADS,
            MAX_TOTAL_STAGED_BYTES,
        );
        assert!(multi_mismatch.is_err());
        assert!(!roots
            .downloads
            .join(".genmubot-part-mismatch-2.part")
            .exists());
        assert!(active.lock().unwrap().is_empty());

        // Concurrent upload cap rejects the (N+1)th upload until one finishes.
        for i in 0..MAX_ACTIVE_UPLOADS {
            handle_sync_with_limits(
                FileRequest::UploadChunk {
                    transfer_id: format!("slot-{i}"),
                    name: format!("f{i}.bin"),
                    target: TargetDir::Downloads,
                    offset: 0,
                    total: Some(4),
                    data: b64(b"ab"),
                    done: false,
                },
                &roots,
                &active,
                MAX_ACTIVE_UPLOADS,
                MAX_TOTAL_STAGED_BYTES,
            )
            .unwrap();
        }
        let over_slots = handle_sync_with_limits(
            FileRequest::UploadChunk {
                transfer_id: "slot-extra".into(),
                name: "extra.bin".into(),
                target: TargetDir::Downloads,
                offset: 0,
                total: Some(2),
                data: b64(b"xy"),
                done: false,
            },
            &roots,
            &active,
            MAX_ACTIVE_UPLOADS,
            MAX_TOTAL_STAGED_BYTES,
        );
        assert!(over_slots.is_err());
        assert!(!roots
            .downloads
            .join(".genmubot-part-slot-extra.part")
            .exists());

        // Aggregate in-flight staged bytes cap rejects uploads that exceed the total cap.
        let capped: Mutex<HashMap<String, ActiveUpload>> = Mutex::new(HashMap::new());
        handle_sync_with_limits(
            FileRequest::UploadChunk {
                transfer_id: "agg-1".into(),
                name: "a.bin".into(),
                target: TargetDir::Desktop,
                offset: 0,
                total: None,
                data: b64(b"123456"),
                done: false,
            },
            &roots,
            &capped,
            MAX_ACTIVE_UPLOADS,
            10,
        )
        .unwrap();
        let over_agg = handle_sync_with_limits(
            FileRequest::UploadChunk {
                transfer_id: "agg-2".into(),
                name: "b.bin".into(),
                target: TargetDir::Desktop,
                offset: 0,
                total: None,
                data: b64(b"12345"),
                done: false,
            },
            &roots,
            &capped,
            MAX_ACTIVE_UPLOADS,
            10,
        );
        assert!(over_agg.is_err());
        assert!(!roots.desktop.join(".genmubot-part-agg-2.part").exists());

        // Stale orphan .genmubot-part-*.part files are swept without touching active ones.
        let orphan = roots.desktop.join(".genmubot-part-orphan.part");
        fs::write(&orphan, b"stale").unwrap();
        std::thread::sleep(Duration::from_millis(10));
        // The resolved folder, as uploads use (macOS's /var is a symlink to /private/var).
        sweep_stale_staging_files(
            &resolve_target_dir(&roots.desktop).unwrap(),
            &capped.lock().unwrap(),
            Duration::from_millis(1),
        );
        assert!(!orphan.exists());
        assert!(roots.desktop.join(".genmubot-part-agg-1.part").exists());
    }
}
