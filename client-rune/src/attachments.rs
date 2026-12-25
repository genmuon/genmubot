//! Attachment IO following web/src/app/useChatAttachments.ts and web/src/fileKinds.ts.
//!
//! Blocking file/HTTP operations belong on the caller's upload worker, outside Rune frames.
//! A request ID belongs to one immutable upload attempt: retain it after an uncertain result,
//! compare `signature` before a manual retry, and inspect drafts before replacing the attempt.
//! This module never creates request IDs, retries writes, opens a preview, or sends a message.

use std::{
    collections::{HashMap, hash_map::DefaultHasher},
    fs::{self, File, Metadata},
    hash::{Hash, Hasher},
    io::Read,
    path::{Path, PathBuf},
};

use crate::composition::encode;
use genmubot_client_core::{Api, i18n::t};
use serde_json::{Map, Value, json};

pub const MAX_FILE_BYTES: usize = 25 * 1024 * 1024;
pub const MAX_DRAFT_FILES: usize = 10;

#[derive(Clone)]
pub struct UploadFile {
    pub path: PathBuf,
    pub request_id: String,
}

fn too_large() -> String {
    t("文件太大，单个不能超过 25 MB。", &[])
}

pub(crate) fn file_error() -> String {
    "无法读取所选文件，请重新选择一个普通文件。".into()
}

fn changed_file() -> String {
    "文件在读取时发生变化，请检查当前草稿并重新选择。".into()
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id != "."
        && id != ".."
        && !id
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '/' | '\\'))
}

fn valid_filename(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name != "."
        && name != ".."
        && !name
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '/' | '\\'))
}

fn filename(path: &Path) -> Result<&str, String> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if name.len() > 255 {
        return Err("文件名太长，改短一点再添加。".into());
    }
    if !valid_filename(name) {
        return Err("这个文件名不能用，改个名字再添加。".into());
    }
    Ok(name)
}

fn thread_query(thread: Option<&str>) -> String {
    thread
        .filter(|thread| !thread.is_empty())
        .map(|thread| format!("&thread={}", encode(thread)))
        .unwrap_or_default()
}

fn upload_path(
    bot: &str,
    thread: Option<&str>,
    name: &str,
    request_id: &str,
) -> Result<String, String> {
    if !valid_id(bot) {
        return Err("请先选择一个有效 Bot。".into());
    }
    if request_id.is_empty() || request_id.len() > 128 {
        return Err("上传请求编号必须是 1–128 字节；请保留原编号手动重试。".into());
    }
    if !valid_filename(name) {
        return Err(file_error());
    }
    Ok(format!(
        "/bots/{}/attachments?filename={}&request_id={}{}",
        encode(bot),
        encode(name),
        encode(request_id),
        thread_query(thread)
    ))
}

fn same_file(before: &Metadata, opened: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        before.dev() == opened.dev() && before.ino() == opened.ino()
    }
    #[cfg(not(unix))]
    {
        before.len() == opened.len() && before.modified().ok() == opened.modified().ok()
    }
}

fn regular_file(path: &Path) -> Result<(File, Metadata), String> {
    // Reject directories, symlinks and special nodes before opening: reading a pipe is not an
    // upload. Recheck the opened handle too, so a replacement cannot silently change its type.
    let before = fs::symlink_metadata(path).map_err(|_| file_error())?;
    if !before.is_file() || before.file_type().is_symlink() {
        return Err(file_error());
    }
    if before.len() > MAX_FILE_BYTES as u64 {
        return Err(too_large());
    }
    let file = File::open(path).map_err(|_| file_error())?;
    let opened = file.metadata().map_err(|_| file_error())?;
    if !opened.is_file() || opened.file_type().is_symlink() || !same_file(&before, &opened) {
        return Err(changed_file());
    }
    if opened.len() > MAX_FILE_BYTES as u64 {
        return Err(too_large());
    }
    let current = fs::symlink_metadata(path).map_err(|_| changed_file())?;
    if !current.is_file() || current.file_type().is_symlink() || !same_file(&current, &opened) {
        return Err(changed_file());
    }
    Ok((file, opened))
}

fn bounded_read(reader: impl Read) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    // Metadata is not a bound: a file can grow while being read. Never consume more than the
    // first excessive byte and never let read_to_end grow to an unbounded source's size.
    reader
        .take(MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| file_error())?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(too_large());
    }
    Ok(bytes)
}

/// Read one regular file through the same size and identity checks as an attachment.
pub fn read_file(path: &Path) -> Result<Vec<u8>, String> {
    let (mut file, before) = regular_file(path)?;
    let bytes = bounded_read(&mut file)?;
    let after = file.metadata().map_err(|_| changed_file())?;
    if bytes.len() as u64 != before.len()
        || before.len() != after.len()
        || before.modified().ok() != after.modified().ok()
    {
        return Err(changed_file());
    }
    Ok(bytes)
}

/// An opaque path/size/mtime fingerprint for the caller's attempt table. This is not a file
/// integrity claim: the backend binds request IDs to SHA-256 and refuses changed bytes.
/// Returning a hash avoids putting a local path into an error, UI label or attempt log.
pub fn signature(path: impl AsRef<Path>) -> Result<String, String> {
    let path = path.as_ref();
    filename(path)?;
    let (_, metadata) = regular_file(path)?;
    let canonical = path.canonicalize().map_err(|_| file_error())?;
    let modified = metadata.modified().map_err(|_| file_error())?;
    let mut hash = DefaultHasher::new();
    canonical.hash(&mut hash);
    metadata.len().hash(&mut hash);
    modified.hash(&mut hash);
    Ok(format!("upload-file-v1-{:016x}", hash.finish()))
}

/// Only metadata is returned to the UI; server storage paths and arbitrary response fields
/// never cross this boundary. `thread` is local context when the current server schema omits
/// it: scope then comes from the exact authenticated query, not an independent echoed claim.
fn draft_metadata(file: &Value, bot: &str, thread: Option<&str>) -> Result<Option<Value>, String> {
    if file["bot_id"] != bot || file["status"] != "draft" {
        return Ok(None);
    }
    let thread = thread.unwrap_or("");
    for field in ["thread", "thread_id"] {
        if let Some(echoed) = file.get(field)
            && echoed.as_str().unwrap_or("") != thread
        {
            return Ok(None);
        }
    }
    let id = file["id"]
        .as_str()
        .filter(|id| valid_id(id) && !id.contains(['/', '\\']))
        .ok_or_else(|| "附件信息不完整，请重新读取当前会话的附件草稿。".to_owned())?;
    let name = file["filename"]
        .as_str()
        .filter(|name| valid_filename(name))
        .ok_or_else(|| "附件信息不完整，请重新读取当前会话的附件草稿。".to_owned())?;
    let size = file["size_bytes"]
        .as_u64()
        .filter(|size| *size <= MAX_FILE_BYTES as u64)
        .ok_or_else(|| "附件大小信息无效，请重新读取当前会话的附件草稿。".to_owned())?;
    let mut metadata = Map::from_iter([
        ("id".into(), json!(id)),
        ("bot_id".into(), json!(bot)),
        ("filename".into(), json!(name)),
        ("size_bytes".into(), json!(size)),
        ("status".into(), json!("draft")),
        ("thread".into(), json!(thread)),
    ]);
    if attachment_kind(name) == Some("mail") && file["mail"].is_object() {
        let mail = &file["mail"];
        let field = |key: &str| {
            mail[key]
                .as_str()
                .filter(|v| v.len() <= 1024 && !v.contains(char::is_control))
        };
        metadata.insert(
            "mail".into(),
            json!({"from":field("from"),"subject":field("subject"),"date":field("date")}),
        );
    }
    if let Some(sha) = file["sha256"]
        .as_str()
        .filter(|sha| sha.len() == 64 && sha.bytes().all(|byte| byte.is_ascii_hexdigit()))
    {
        metadata.insert("sha256".into(), json!(sha));
    }
    if let Some(date) = file["created_at"].as_str().filter(|date| {
        date.len() <= 64
            && !date
                .chars()
                .any(|ch| ch.is_control() || matches!(ch, '/' | '\\'))
    }) {
        metadata.insert("created_at".into(), json!(date));
    }
    if let Some(from) = file["from"]
        .as_str()
        .filter(|from| matches!(*from, "owner" | "bot"))
    {
        metadata.insert("from".into(), json!(from));
    }
    Ok(Some(Value::Object(metadata)))
}

pub fn upload(
    api: &Api,
    bot: &str,
    thread: Option<&str>,
    file: &UploadFile,
) -> Result<Value, String> {
    let name = filename(&file.path)?;
    let bytes = read_file(&file.path)?;
    upload_bytes(api, bot, thread, name, &file.request_id, bytes)
}

/// Clipboard images follow the same bounded, authenticated upload protocol as disk files.
pub fn upload_bytes(
    api: &Api,
    bot: &str,
    thread: Option<&str>,
    name: &str,
    request_id: &str,
    bytes: Vec<u8>,
) -> Result<Value, String> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(too_large());
    }
    let path = upload_path(bot, thread, name, request_id)?;
    // Api.upload owns the session/CSRF checks and deliberately disables redirects/retries.
    let response = api.upload(&path, bytes)?;
    draft_metadata(&response, bot, thread)?.ok_or_else(|| {
        "上传结果不属于当前附件草稿。结果可能已保存，请先重新读取，再保持原内容手动重试。".into()
    })
}

pub fn load_drafts(api: &Api, bot: &str, thread: Option<&str>) -> Result<Vec<Value>, String> {
    if !valid_id(bot) {
        return Err("请先选择一个有效 Bot。".into());
    }
    let path = format!(
        "/bots/{}/attachments?status=draft{}",
        encode(bot),
        thread_query(thread)
    );
    drafts_from_response(api.get(&path)?, bot, thread)
}

fn drafts_from_response(
    response: Value,
    bot: &str,
    thread: Option<&str>,
) -> Result<Vec<Value>, String> {
    let files = response["attachments"]
        .as_array()
        .ok_or("无法恢复附件草稿：服务未返回有效附件列表。")?;
    let mut drafts = Vec::new();
    let mut positions = HashMap::<String, usize>::new();
    for file in files {
        let Some(metadata) = draft_metadata(file, bot, thread)? else {
            continue;
        };
        let id = metadata["id"]
            .as_str()
            .expect("checked metadata id")
            .to_owned();
        if let Some(position) = positions.get(&id) {
            drafts[*position] = metadata;
        } else {
            positions.insert(id, drafts.len());
            drafts.push(metadata);
        }
    }
    if drafts.len() > MAX_DRAFT_FILES {
        return Err("附件草稿超过 10 个，请检查当前会话后重新读取。".into());
    }
    Ok(drafts)
}

/// Delete one draft. Do not clear local selection until this succeeds; an uncertain response
/// must be followed by a fresh draft read. Sent files are retained by the backend.
pub fn remove(api: &Api, bot: &str, id: &str) -> Result<Value, String> {
    if !valid_id(bot) || !valid_id(id) {
        return Err("附件编号无效，请重新读取当前会话。".into());
    }
    let response = api.delete(
        &format!("/bots/{}/attachments/{}", encode(bot), encode(id)),
        None,
    )?;
    if response["deleted"] != true || response["id"] != id {
        return Err("删除结果尚不确定，请重新读取附件草稿。".into());
    }
    Ok(json!({"deleted":true,"id":id}))
}

/// Only chat files have an authenticated attachment route for the native mail card.
pub fn attachment_kind(name: &str) -> Option<&'static str> {
    if name
        .rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("eml"))
    {
        Some("mail")
    } else {
        file_kind(name)
    }
}

/// How a file opens, by its name alone. An "image" may stand in a message as its own thumbnail; a
/// "picture" opens only in the isolated preview page. Unknown formats offer a download only.
pub fn file_kind(name: &str) -> Option<&'static str> {
    let Some((_, extension)) = name.rsplit_once('.') else {
        // Files that go by one name everywhere.
        return matches!(
            name.to_ascii_lowercase().as_str(),
            "readme"
                | "license"
                | "licence"
                | "copying"
                | "notice"
                | "changelog"
                | "authors"
                | "contributing"
                | "makefile"
                | "dockerfile"
                | "containerfile"
                | "justfile"
                | "procfile"
                | "gemfile"
                | "rakefile"
                | "jenkinsfile"
        )
        .then_some("text");
    };
    Some(match extension.to_ascii_lowercase().as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" => "image",
        "svg" | "bmp" | "ico" | "avif" => "picture",
        // Windows' web view cannot decode these.
        "heic" | "heif" | "tif" | "tiff" if cfg!(target_os = "macos") => "picture",
        "pdf" => "pdf",
        "docx" | "docm" | "dotx" | "dotm" | "doc" | "dot" | "odt" | "ott" | "rtf" => "word",
        "xlsx" | "xlsm" | "xltx" | "xltm" | "xls" | "ods" | "csv" | "tsv" => "sheet",
        "pptx" | "pptm" | "ppsx" | "potx" | "ppt" | "pps" | "odp" => "slides",
        "epub" => "book",
        "ipynb" => "notebook",
        "zip" => "archive",
        "mp3" | "wav" | "m4a" | "ogg" | "oga" | "opus" | "flac" | "aac" => "audio",
        "aif" | "aiff" if cfg!(target_os = "macos") => "audio",
        "mp4" | "m4v" | "webm" | "mov" => "video",
        "txt" | "md" | "markdown" | "log" | "json" | "jsonl" | "yaml" | "yml" | "toml" | "ini"
        | "xml" | "htm" | "html" | "css" | "js" | "jsx" | "ts" | "tsx" | "py" | "rs" | "go"
        | "java" | "c" | "h" | "cpp" | "sh" | "sql" => "text",
        // More code, settings, subtitles, calendars and address cards.
        "text" | "rst" | "tex" | "bib" | "nfo" | "diff" | "patch" | "mjs" | "cjs" | "mts"
        | "cts" | "vue" | "svelte" | "astro" | "scss" | "sass" | "less" | "swift" | "kt"
        | "kts" | "m" | "mm" | "cs" | "cc" | "cxx" | "hpp" | "hh" | "rb" | "php" | "pl" | "lua"
        | "r" | "jl" | "dart" | "scala" | "groovy" | "gradle" | "ex" | "exs" | "erl" | "hs"
        | "clj" | "zig" | "nim" | "vb" | "bash" | "zsh" | "fish" | "ps1" | "bat" | "cmd"
        | "json5" | "jsonc" | "ndjson" | "geojson" | "conf" | "cfg" | "config" | "env"
        | "properties" | "editorconfig" | "gitignore" | "gitattributes" | "dockerignore"
        | "npmrc" | "plist" | "tf" | "hcl" | "proto" | "graphql" | "gql" | "cmake" | "mk"
        | "dockerfile" | "lock" | "srt" | "vtt" | "ass" | "lrc" | "ics" | "vcf" => "text",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use tempfile::tempdir;

    fn metadata(id: &str, bot: &str, status: &str) -> Value {
        json!({"id":id,"bot_id":bot,"filename":"测试.pdf","size_bytes":4,"status":status,"sha256":"a".repeat(64),"stored_path":"/private/fixture-only","created_at":"2026-11-06T05:00:00Z"})
    }

    #[test]
    fn file_boundary_and_empty_files_are_read_without_truncation() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("edge.bin");
        File::create(&path)
            .unwrap()
            .set_len(MAX_FILE_BYTES as u64)
            .unwrap();
        assert_eq!(read_file(&path).unwrap().len(), MAX_FILE_BYTES);
        File::create(&path)
            .unwrap()
            .set_len(MAX_FILE_BYTES as u64 + 1)
            .unwrap();
        assert_eq!(read_file(&path).unwrap_err(), too_large());
        File::create(&path).unwrap();
        assert!(read_file(&path).unwrap().is_empty());
    }

    #[test]
    fn a_growing_or_unbounded_reader_consumes_only_one_excess_byte() {
        struct Endless {
            consumed: usize,
        }
        impl Read for Endless {
            fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
                bytes.fill(1);
                self.consumed += bytes.len();
                Ok(bytes.len())
            }
        }
        let mut reader = Endless { consumed: 0 };
        assert_eq!(bounded_read(&mut reader).unwrap_err(), too_large());
        assert_eq!(reader.consumed, MAX_FILE_BYTES + 1);
        assert_eq!(bounded_read(Cursor::new([1, 2, 3])).unwrap(), vec![1, 2, 3]);
    }

    #[test]
    fn directories_missing_files_and_special_nodes_are_not_uploads_and_errors_hide_paths() {
        let dir = tempdir().unwrap();
        for path in [
            dir.path().to_owned(),
            dir.path().join("missing-private-fixture"),
        ] {
            let error = read_file(&path).unwrap_err();
            assert!(!error.contains(&path.display().to_string()));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let actual = dir.path().join("real");
            fs::write(&actual, b"test").unwrap();
            let link = dir.path().join("link");
            symlink(&actual, &link).unwrap();
            assert!(read_file(&link).is_err());
            assert!(signature(&link).is_err());
            // Inspecting an existing special node does not require opening a socket/listener
            // in restricted test environments. regular_file refuses it before any read.
            assert!(read_file(Path::new("/dev/null")).is_err());
        }
    }

    #[test]
    fn signatures_are_opaque_stable_and_change_when_path_or_size_changes() {
        let dir = tempdir().unwrap();
        let first = dir.path().join("私密路径-fixture.txt");
        let second = dir.path().join("different.txt");
        fs::write(&first, b"one").unwrap();
        fs::write(&second, b"one").unwrap();
        let signature_before = signature(&first).unwrap();
        assert_eq!(signature_before, signature(&first).unwrap());
        assert_ne!(signature_before, signature(&second).unwrap());
        assert!(!signature_before.contains("私密路径"));
        File::options()
            .append(true)
            .open(&first)
            .unwrap()
            .write_all(b"two")
            .unwrap();
        assert_ne!(signature_before, signature(&first).unwrap());
        let signature_size = signature(&first).unwrap();
        let times = std::fs::FileTimes::new()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(10));
        File::options()
            .write(true)
            .open(&first)
            .unwrap()
            .set_times(times)
            .unwrap();
        assert_ne!(signature_size, signature(&first).unwrap());
    }

    #[test]
    fn special_filename_and_query_values_are_encoded_without_changing_the_request_id() {
        let dir = tempdir().unwrap();
        let name = "中文 +#&%.PDF";
        let path = dir.path().join(name);
        fs::write(&path, b"file").unwrap();
        assert_eq!(filename(&path).unwrap(), name);
        let long = filename(Path::new(&"长".repeat(90))).unwrap_err();
        assert_eq!(long, "文件名太长，改短一点再添加。");
        assert_eq!(read_file(&path).unwrap(), b"file");
        let path = upload_path(
            "bot",
            Some("thread&x=1/#"),
            "中文 +#&%?.PDF",
            "attempt +&?#",
        )
        .unwrap();
        assert_eq!(
            path,
            "/bots/bot/attachments?filename=%E4%B8%AD%E6%96%87%20%2B%23%26%25%3F.PDF&request_id=attempt%20%2B%26%3F%23&thread=thread%26x%3D1%2F%23"
        );
        assert_eq!(
            upload_path("bot", None, "a.txt", "fixed").unwrap(),
            upload_path("bot", Some(""), "a.txt", "fixed").unwrap()
        );
        assert!(upload_path("bot", None, "a.txt", "").is_err());
        assert!(upload_path("..", None, "a.txt", "fixed").is_err());
        assert!(upload_path("bot", None, "path\\file", "fixed").is_err());
    }

    #[test]
    fn drafts_only_recover_the_requested_scope_and_strip_all_storage_fields() {
        let mut matching = metadata("yes", "bot", "draft");
        matching["thread"] = json!("tab");
        matching["secret"] = json!("synthetic-secret");
        let mut other_tab = metadata("wrong-tab", "bot", "draft");
        other_tab["thread"] = json!("other");
        let response = json!({"attachments":[matching,metadata("other-bot","elsewhere","draft"),metadata("sent","bot","sent"),other_tab,metadata("legacy-no-thread","bot","draft")]});
        let drafts = drafts_from_response(response, "bot", Some("tab")).unwrap();
        assert_eq!(drafts.len(), 2);
        assert_eq!(drafts[0]["id"], "yes");
        assert_eq!(drafts[1]["thread"], "tab");
        let shown = serde_json::to_string(&drafts).unwrap();
        assert!(
            !shown.contains("stored_path")
                && !shown.contains("/private/")
                && !shown.contains("synthetic-secret")
        );
    }

    #[test]
    fn malformed_or_excessive_draft_lists_fail_without_silently_discarding_files() {
        assert!(drafts_from_response(json!({}), "bot", None).is_err());
        let mut invalid = metadata("invalid", "bot", "draft");
        invalid["filename"] = json!("/private/file");
        assert!(drafts_from_response(json!({"attachments":[invalid]}), "bot", None).is_err());
        let files = (0..=MAX_DRAFT_FILES)
            .map(|i| metadata(&format!("f{i}"), "bot", "draft"))
            .collect::<Vec<_>>();
        assert!(drafts_from_response(json!({"attachments":files}), "bot", None).is_err());
        let files = (0..MAX_DRAFT_FILES)
            .map(|i| metadata(&format!("f{i}"), "bot", "draft"))
            .collect::<Vec<_>>();
        assert_eq!(
            drafts_from_response(json!({"attachments":files}), "bot", None)
                .unwrap()
                .len(),
            MAX_DRAFT_FILES
        );
    }

    #[test]
    fn a_name_tells_how_a_file_opens_and_only_a_plain_image_stands_in_a_message() {
        for (name, kind) in [
            ("A.JPEG", "image"),
            ("a.pdf", "pdf"),
            ("a.docx", "word"),
            ("a.TSV", "sheet"),
            ("a.pptx", "slides"),
            ("a.m4a", "audio"),
            ("a.WEBM", "video"),
            ("a.tsx", "text"),
            ("a.htm", "text"),
            ("a.yml", "text"),
            ("a.SVG", "picture"),
            ("a.doc", "word"),
            ("a.xlsm", "sheet"),
            ("a.ppt", "slides"),
            ("a.epub", "book"),
            ("a.ipynb", "notebook"),
            ("a.zip", "archive"),
            (".gitignore", "text"),
            ("README", "text"),
            ("Dockerfile", "text"),
        ] {
            assert_eq!(file_kind(name), Some(kind));
        }
        for name in ["unknown.exe", "unknown", "x.png.exe", "a.rar"] {
            assert_eq!(file_kind(name), None);
        }
    }
}
