//! Native CLI conversation discovery and transcript readers.
use super::*;

pub(super) const NO_CODEX: &str = "No Codex history on this computer";
pub(super) fn open_codex(root: &FsPath) -> Result<Connection, String> {
    let version = |p: &PathBuf| -> Option<u32> {
        p.file_name()?
            .to_str()?
            .strip_prefix("state_")?
            .strip_suffix(".sqlite")?
            .parse()
            .ok()
    };
    let db = fs::read_dir(root)
        .map_err(|_| NO_CODEX)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| version(p).is_some())
        .max_by_key(|p| version(p))
        .ok_or(NO_CODEX)?;
    let c = Connection::open_with_flags(
        db,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|_| "Cannot open Codex history")?;
    c.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF;")
        .map_err(|_| "Cannot secure Codex reader")?;
    c.busy_timeout(std::time::Duration::from_secs(2))
        .map_err(|_| "Cannot configure Codex reader")?;
    Ok(c)
}
/// `name` is what Codex itself shows; `title` can be the injected block rather than the request.
fn codex_title(name: &str, title: &str, first: &str) -> String {
    [name, words(first), title]
        .into_iter()
        .map(first_line)
        .find(|t| !t.is_empty())
        .unwrap_or_default()
}
pub(super) fn list_codex(root: &FsPath, own: &FsPath) -> Result<Vec<Chat>, String> {
    let c = open_codex(root)?;
    let mut q = c
        .prepare("SELECT id,COALESCE(name,''),COALESCE(title,''),COALESCE(first_user_message,''),cwd,updated_at,COALESCE(source,''),COALESCE(thread_source,''),archived,COALESCE(originator,'') FROM threads ORDER BY updated_at DESC LIMIT 3000")
        .map_err(|_| "Unknown Codex history format")?;
    let rows = q
        .query_map([], |r| {
            let source: String = r.get(6)?;
            let origin: String = r.get(7)?;
            let cwd: Option<String> = r.get(4)?;
            Ok(Chat {
                provider: "codex",
                id: r.get(0)?,
                title: codex_title(
                    &r.get::<_, String>(1)?,
                    &r.get::<_, String>(2)?,
                    &r.get::<_, String>(3)?,
                ),
                updated_at: r.get(5)?,
                automated: source == "exec"
                    || source.starts_with('{')
                    || origin == "subagent"
                    || r.get::<_, i64>(8)? != 0
                    || r.get::<_, String>(9)? == "openbot"
                    || under(own, cwd.as_deref()),
                cwd,
            })
        })
        .map_err(|_| "Unknown Codex history format")?;
    Ok(rows.flatten().collect())
}
/// The database names the transcript file; it still has to sit inside the Codex folder.
pub(super) fn codex_transcript(
    root: &FsPath,
    id: &str,
) -> Result<(PathBuf, String, Option<String>), String> {
    let c = open_codex(root)?;
    let (path, name, title, first, cwd): (String, String, String, String, Option<String>) = c
        .query_row(
            "SELECT rollout_path,COALESCE(name,''),COALESCE(title,''),COALESCE(first_user_message,''),cwd FROM threads WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()
        .map_err(|_| "Unknown Codex history format")?
        .ok_or("Unknown conversation")?;
    let path = FsPath::new(&path)
        .canonicalize()
        .map_err(|_| "This conversation's transcript is no longer on disk")?;
    let root = root
        .canonicalize()
        .map_err(|_| "Cannot resolve Codex folder")?;
    if !path.starts_with(root) || path.extension().and_then(|s| s.to_str()) != Some("jsonl") {
        return Err("Transcript path is outside the Codex folder".into());
    }
    Ok((path, codex_title(&name, &title, &first), cwd))
}
fn claude_files(root: &FsPath) -> Vec<PathBuf> {
    // `projects` itself may be a link, to another disk say; nothing inside may lead out of it.
    let Ok(canonical_root) = root.join("projects").canonicalize() else {
        return Vec::new();
    };
    let Ok(projects) = fs::read_dir(&canonical_root) else {
        return Vec::new();
    };
    projects
        .flatten()
        .filter_map(|dir| fs::read_dir(dir.path()).ok())
        .flat_map(|files| files.flatten())
        .filter(|f| f.file_type().is_ok_and(|t| t.is_file()))
        .map(|f| f.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("jsonl"))
        .filter_map(|p| p.canonicalize().ok())
        .filter(|p| p.starts_with(&canonical_root))
        .collect()
}
fn claude_user_text(v: &Value) -> Option<String> {
    if v["isMeta"] == true || v["isCompactSummary"] == true || v["isSidechain"] == true {
        return None;
    }
    let content = &v["message"]["content"];
    let parts: Vec<&str> = match content.as_str() {
        Some(text) => vec![text],
        None => content
            .as_array()?
            .iter()
            .filter(|p| p["type"] == "text")
            .filter_map(|p| p["text"].as_str())
            .collect(),
    };
    let text = spoken(&parts, CLAUDE_NOISE);
    (!text.is_empty()).then_some(text)
}
fn claude_assistant_text(v: &Value) -> Option<String> {
    if v["isSidechain"] == true {
        return None;
    }
    let text = v["message"]["content"]
        .as_array()?
        .iter()
        .filter(|p| p["type"] == "text")
        .filter_map(|p| p["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    (!text.trim().is_empty()).then_some(text)
}
/// Sessions can reach gigabytes, so listing reads only each file's two ends.
fn sample(path: &FsPath) -> std::io::Result<(Vec<u8>, Vec<u8>)> {
    let mut file = fs::File::open(path)?;
    let size = file.metadata()?.len();
    let mut head = Vec::new();
    Read::by_ref(&mut file)
        .take(SAMPLE_BYTES)
        .read_to_end(&mut head)?;
    let mut tail = Vec::new();
    if size > SAMPLE_BYTES {
        file.seek(SeekFrom::Start(size - SAMPLE_BYTES.min(size)))?;
        file.read_to_end(&mut tail)?;
    }
    Ok((head, tail))
}
#[derive(Default, Clone)]
pub(super) struct ClaudeHead {
    pub(super) cwd: Option<String>,
    entrypoint: Option<String>,
    first: Option<String>,
    custom: Option<String>,
    ai: Option<String>,
    last: Option<String>,
}
/// A list needs every transcript's head, and most haven't changed since the last list.
fn known_head(path: &FsPath) -> ClaudeHead {
    const MAX_HEADS: usize = 256;
    type Stamp = Option<(u64, Option<std::time::SystemTime>)>;
    type HeadEntry = (Stamp, ClaudeHead, std::time::Instant);
    static HEADS: std::sync::LazyLock<Mutex<HashMap<PathBuf, HeadEntry>>> =
        std::sync::LazyLock::new(Default::default);
    let stamp = fs::metadata(path)
        .ok()
        .map(|file| (file.len(), file.modified().ok()));
    {
        let mut heads = HEADS.lock().unwrap();
        if let Some(entry) = heads.get_mut(path).filter(|h| h.0 == stamp) {
            entry.2 = std::time::Instant::now();
            return entry.1.clone();
        }
    }
    let head = claude_head(path);
    let mut heads = HEADS.lock().unwrap();
    if heads.len() >= MAX_HEADS && !heads.contains_key(path) {
        if let Some(oldest) = heads
            .iter()
            .min_by_key(|(_, (_, _, at))| *at)
            .map(|(k, _)| k.clone())
        {
            heads.remove(&oldest);
        }
    }
    heads.insert(
        path.to_owned(),
        (stamp, head.clone(), std::time::Instant::now()),
    );
    head
}
const HEAD_SCAN_LINES: usize = 10;
const HEAD_SCAN_BYTES: u64 = 2 * 1024 * 1024;

fn apply_claude_head_line(info: &mut ClaudeHead, v: &Value) {
    if info.cwd.is_none() {
        info.cwd = v["cwd"].as_str().map(str::to_owned);
    }
    if info.entrypoint.is_none() {
        info.entrypoint = v["entrypoint"].as_str().map(str::to_owned);
    }
    match v["type"].as_str() {
        Some("user") if info.first.is_none() => info.first = claude_user_text(v),
        Some("custom-title") => info.custom = v["customTitle"].as_str().map(str::to_owned),
        Some("ai-title") => info.ai = v["aiTitle"].as_str().map(str::to_owned),
        Some("last-prompt") => info.last = v["lastPrompt"].as_str().map(str::to_owned),
        Some("relocated") => info.cwd = v["relocatedCwd"].as_str().map(str::to_owned),
        _ => {}
    }
}

fn scan_claude_head_for_cwd(path: &FsPath, info: &mut ClaudeHead) {
    let Ok(file) = fs::File::open(path) else {
        return;
    };
    let mut reader = BufReader::with_capacity(64 * 1024, file.take(HEAD_SCAN_BYTES));
    let mut buf = Vec::new();
    for _ in 0..HEAD_SCAN_LINES {
        buf.clear();
        let Ok(read) = reader.read_until(b'\n', &mut buf) else {
            break;
        };
        if read == 0 {
            break;
        }
        if let Ok(v) = serde_json::from_slice::<Value>(&buf) {
            apply_claude_head_line(info, &v);
            if info.cwd.is_some() {
                break;
            }
        }
    }
}

pub(super) fn claude_head(path: &FsPath) -> ClaudeHead {
    let mut info = ClaudeHead::default();
    let Ok((head, tail)) = sample(path) else {
        return info;
    };
    for line in head.split(|b| *b == b'\n') {
        if let Ok(v) = serde_json::from_slice::<Value>(line) {
            apply_claude_head_line(&mut info, &v);
        }
    }
    if info.cwd.is_none() {
        scan_claude_head_for_cwd(path, &mut info);
    }
    for line in tail.split(|b| *b == b'\n') {
        if let Ok(v) = serde_json::from_slice::<Value>(line) {
            apply_claude_head_line(&mut info, &v);
        }
    }
    info
}
pub(super) fn claude_title(info: &ClaudeHead) -> String {
    [&info.custom, &info.ai, &info.first, &info.last]
        .into_iter()
        .flatten()
        .map(|t| first_line(&spoken(&[t], CLAUDE_NOISE)))
        .find(|t| !t.is_empty())
        .unwrap_or_default()
}
pub(super) fn list_claude(root: &FsPath, own: &FsPath) -> Vec<Chat> {
    claude_files(root)
        .into_iter()
        .filter_map(|path| {
            let id = path.file_stem()?.to_str()?.to_owned();
            if !runner::valid_session_id(&id) {
                return None;
            }
            let info = known_head(&path);
            Some(Chat {
                provider: "claude",
                title: claude_title(&info),
                updated_at: modified(&path),
                automated: info
                    .entrypoint
                    .as_deref()
                    .is_some_and(|e| e.starts_with("sdk"))
                    || under(own, info.cwd.as_deref()),
                cwd: info.cwd,
                id,
            })
        })
        .collect()
}
pub(super) fn read_codex(path: &FsPath, limit: usize) -> Result<Transcript, String> {
    let mut transcript = Transcript::new(limit);
    each_line(path, |line| {
        if !has(line, b"\"response_item\"") {
            return;
        }
        let Ok(v) = serde_json::from_slice::<Value>(line) else {
            return;
        };
        let payload = &v["payload"];
        let role = payload["role"].as_str().unwrap_or("");
        if v["type"] != "response_item"
            || payload["type"] != "message"
            || !["user", "assistant"].contains(&role)
        {
            return;
        }
        let parts: Vec<&str> = payload["content"]
            .as_array()
            .map(|parts| parts.iter().filter_map(|p| p["text"].as_str()).collect())
            .unwrap_or_default();
        let text = spoken(&parts, CODEX_NOISE);
        if !text.is_empty() {
            transcript.push(role, text, when(&v));
        }
    })
    .map_err(|_| "Cannot read the transcript")?;
    Ok(transcript)
}
pub(super) fn read_claude(path: &FsPath, limit: usize) -> Result<Transcript, String> {
    let mut transcript = Transcript::new(limit);
    each_line(path, |line| {
        if !has(line, b"\"user\"") && !has(line, b"\"assistant\"") {
            return;
        }
        let Ok(v) = serde_json::from_slice::<Value>(line) else {
            return;
        };
        if v["type"] == "user" {
            if let Some(text) = claude_user_text(&v) {
                transcript.push("user", text, when(&v));
            }
        } else if v["type"] == "assistant" {
            if let Some(text) = claude_assistant_text(&v) {
                transcript.push("assistant", text, when(&v));
            }
        }
    })
    .map_err(|_| "Cannot read the transcript")?;
    Ok(transcript)
}
pub(super) fn claude_file(root: &FsPath, id: &str) -> Result<PathBuf, String> {
    let name = format!("{id}.jsonl");
    claude_files(root)
        .into_iter()
        .find(|p| p.file_name().and_then(|n| n.to_str()) == Some(name.as_str()))
        .ok_or_else(|| "Unknown conversation".to_string())
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
