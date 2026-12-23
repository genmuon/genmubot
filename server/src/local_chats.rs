//! Reads conversations from the CLIs on this computer. Read-only; nothing is copied or indexed.
use super::*;
use rusqlite::{OpenFlags, OptionalExtension};
use std::{
    collections::VecDeque,
    fs,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::{Path as FsPath, PathBuf},
};

mod sources;
use sources::{
    claude_file, claude_head, claude_title, codex_transcript, list_claude, list_codex, open_codex,
    read_claude, read_codex, NO_CODEX,
};

const SAMPLE_BYTES: u64 = 256 * 1024;
const LINE_LIMIT: usize = 4 * 1024 * 1024;
const TEXT_LIMIT: usize = 32 * 1024;
const LIST_LIMIT: usize = 300;
#[cfg(test)]
const MESSAGE_LIMIT: usize = 400;
const CODEX_NOISE: &[&str] = &[
    "<environment_c",
    "# AGENTS.md in",
    "<external_code",
    "<user_instructions",
    "<permissions",
    "<recommended_plugins",
    "<image",
    "</image",
];
const CLAUDE_NOISE: &[&str] = &[
    "<task-notifi",
    "<local-comma",
    "<command-nam",
    "<command-mes",
    "<artifact-",
    "[Request interrupted",
];

pub struct Roots {
    pub codex: PathBuf,
    claude: PathBuf,
}
impl Roots {
    pub fn from_profile(p: &crate::service::Profile) -> Result<Self, String> {
        // Only the process owner supplies `history`, at backend startup. It is never a client
        // request path and does not change any CLI execution home.
        if let Some(home) = &p.history {
            return Self::from_history_home(home);
        }
        if p.home.as_os_str().is_empty() {
            return Err("HOME is not set".into());
        }
        Ok(Self {
            codex: p.codex.clone(),
            claude: p.claude.clone(),
        })
    }

    fn from_history_home(home: &FsPath) -> Result<Self, String> {
        if !home.is_absolute() {
            return Err("The server's CLI history directory must be absolute".into());
        }
        let home = home
            .canonicalize()
            .map_err(|_| "The server's CLI history directory is unavailable")?;
        if !home.is_dir() {
            return Err("The server's CLI history directory must be a directory".into());
        }
        Ok(Self {
            codex: home.join(".codex"),
            claude: home.join(".claude"),
        })
    }
}
struct Chat {
    provider: &'static str,
    id: String,
    title: String,
    cwd: Option<String>,
    updated_at: i64,
    automated: bool,
}
fn normalize_lexical(path: &FsPath) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(part.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = out.pop();
            }
            Component::Normal(name) => out.push(name),
        }
    }
    out
}

/// Resolves symlinks (such as macOS `/var` -> `/private/var`) for `path` or its deepest existing
/// ancestor so deleted child directories under a symlinked workspace root still match `own`.
fn resolve_for_prefix(path: &FsPath) -> PathBuf {
    if let Ok(real) = path.canonicalize() {
        return real;
    }
    let clean = normalize_lexical(path);
    if let Ok(real) = clean.canonicalize() {
        return real;
    }
    let mut cur: &FsPath = &clean;
    let mut tail = Vec::new();
    while let Some(parent) = cur.parent() {
        if parent == cur {
            break;
        }
        let Some(name) = cur.file_name() else {
            break;
        };
        tail.push(name);
        cur = parent;
        if let Ok(mut real) = cur.canonicalize() {
            for part in tail.into_iter().rev() {
                real.push(part);
            }
            return real;
        }
    }
    clean
}

fn under(own: &FsPath, cwd: Option<&str>) -> bool {
    let Some(c) = cwd.filter(|c| !c.is_empty()) else {
        return false;
    };
    let own_real = resolve_for_prefix(own);
    resolve_for_prefix(FsPath::new(c)).starts_with(&own_real)
}
fn modified(path: &FsPath) -> i64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}
fn first_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .chars()
        .take(120)
        .collect()
}
/// The CLIs put their own blocks in front of what the person typed, inside the same message.
fn words(text: &str) -> &str {
    let mut rest = text.trim_start();
    while let Some(after) = rest.strip_prefix("<system-reminder>") {
        rest = after
            .split_once("</system-reminder>")
            .map_or("", |(_, tail)| tail.trim_start());
    }
    match rest.split_once("## My request:") {
        Some((_, request)) if rest.starts_with("# Files mentioned") => request.trim_start(),
        _ => rest,
    }
}
fn answers(reply: &str) -> Option<String> {
    let (body, _) = reply.split_once("</send_user_message_question_reply>")?;
    let items: Vec<Value> = serde_json::from_str(body).ok()?;
    let picked: Vec<_> = items.iter().filter_map(|i| i["answer"].as_str()).collect();
    Some(picked.join("\n"))
}
fn spoken(parts: &[&str], noise: &[&str]) -> String {
    parts
        .iter()
        .filter_map(|part| {
            let text = words(part).trim_end();
            match text.strip_prefix("<send_user_message_question_reply>") {
                Some(reply) => answers(reply),
                None => (!noise.iter().any(|n| text.starts_with(n))).then(|| text.to_owned()),
            }
        })
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}
fn clip(text: &str) -> String {
    if text.len() <= TEXT_LIMIT {
        return text.to_owned();
    }
    format!("{}…", &text[..text.floor_char_boundary(TEXT_LIMIT)])
}

pub fn each_line(path: &FsPath, mut visit: impl FnMut(&[u8])) -> std::io::Result<()> {
    let mut reader = BufReader::with_capacity(1 << 20, fs::File::open(path)?);
    let mut line = Vec::new();
    let mut oversized = false;
    loop {
        let chunk = reader.fill_buf()?;
        if chunk.is_empty() {
            break;
        }
        let end = chunk.iter().position(|b| *b == b'\n');
        let take = end.unwrap_or(chunk.len());
        // Lines beyond the limit are pasted payloads, not conversation text.
        if line.len() + take > LINE_LIMIT {
            oversized = true;
            line.clear();
        } else if !oversized {
            line.extend_from_slice(&chunk[..take]);
        }
        reader.consume(take + usize::from(end.is_some()));
        if end.is_some() {
            if !oversized {
                visit(&line);
            }
            line.clear();
            oversized = false;
        }
    }
    if !oversized && !line.is_empty() {
        visit(&line);
    }
    Ok(())
}
fn has(line: &[u8], needle: &[u8]) -> bool {
    line.windows(needle.len()).any(|w| w == needle)
}
/// When a transcript line was written, to the minute, as the CLI recorded it (UTC).
fn when(line: &Value) -> String {
    let stamp = line["timestamp"].as_str().unwrap_or("");
    stamp.get(..16).unwrap_or("").replace('T', " ")
}
struct Transcript {
    /// Who spoke, what, and when the turn began.
    messages: VecDeque<(String, String, String)>,
    truncated: bool,
    limit: usize,
}
impl Transcript {
    fn new(limit: usize) -> Self {
        Self {
            messages: VecDeque::new(),
            truncated: false,
            limit,
        }
    }
    fn push(&mut self, role: &str, text: String, at: String) {
        if let Some((last, body, _)) = self.messages.back_mut() {
            if last == role {
                if body.len() < TEXT_LIMIT {
                    body.push_str("\n\n");
                    body.push_str(&text);
                    *body = clip(body);
                }
                return;
            }
        }
        self.messages.push_back((role.to_owned(), clip(&text), at));
        if self.messages.len() > self.limit {
            self.messages.pop_front();
            self.truncated = true;
        }
    }
    fn json(self) -> (Vec<Value>, bool) {
        let messages = self
            .messages
            .into_iter()
            .map(|(role, text, at)| json!({"role":role,"text":text,"at":at}))
            .collect();
        (messages, self.truncated)
    }
}

fn listing(roots: &Roots, own: &FsPath, provider: &str, q: &str, automated: bool) -> Value {
    let wanted = |p: &str| provider.is_empty() || provider == p;
    let mut chats = Vec::new();
    let mut errors = Vec::new();
    if wanted("codex") {
        match list_codex(&roots.codex, own) {
            Ok(found) => chats.extend(found),
            // Nothing is wrong with a computer that never ran Codex.
            Err(message) if message == NO_CODEX => {}
            Err(message) => errors.push(json!({"provider":"codex","message":message})),
        }
    }
    if wanted("claude") {
        chats.extend(list_claude(&roots.claude, own));
    }
    let needle = q.trim().to_lowercase();
    chats.retain(|c| {
        needle.is_empty()
            || c.title.to_lowercase().contains(&needle)
            || c.cwd
                .as_deref()
                .is_some_and(|p| p.to_lowercase().contains(&needle))
    });
    let hidden = chats.iter().filter(|c| c.automated).count();
    if !automated {
        chats.retain(|c| !c.automated);
    }
    chats.sort_by_key(|c| std::cmp::Reverse(c.updated_at));
    chats.truncate(LIST_LIMIT);
    let chats = chats
        .into_iter()
        .map(|c| json!({"provider":c.provider,"id":c.id,"title":c.title,"cwd":c.cwd,"updated_at":c.updated_at,"automated":c.automated}))
        .collect::<Vec<_>>();
    json!({"chats":chats,"hidden_automated":hidden,"errors":errors})
}
/// The file behind a conversation.
pub fn transcript_file(roots: &Roots, provider: &str, id: &str) -> Result<Option<PathBuf>, String> {
    match provider {
        "codex" => codex_transcript(&roots.codex, id).map(|t| Some(t.0)),
        "claude" => claude_file(&roots.claude, id).map(Some),
        _ => Ok(None),
    }
}
pub fn codex_sandbox(roots: &Roots, id: &str) -> Option<String> {
    open_codex(&roots.codex)
        .ok()?
        .query_row(
            "SELECT sandbox_policy FROM threads WHERE id=?1",
            [id],
            |r| r.get(0),
        )
        .ok()
}
pub fn transcript(roots: &Roots, provider: &str, id: &str, limit: usize) -> Result<Value, String> {
    if !runner::valid_session_id(id) {
        return Err("Invalid conversation ID".into());
    }
    let (title, cwd, read) = match provider {
        "codex" => {
            let (path, title, cwd) = codex_transcript(&roots.codex, id)?;
            (title, cwd, read_codex(&path, limit)?)
        }
        "claude" => {
            let path = claude_file(&roots.claude, id)?;
            let info = claude_head(&path);
            (claude_title(&info), info.cwd, read_claude(&path, limit)?)
        }
        _ => return Err("Unknown provider".into()),
    };
    let (messages, truncated) = read.json();
    Ok(
        json!({"provider":provider,"id":id,"title":title,"cwd":cwd,"messages":messages,"truncated":truncated}),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListQuery {
    #[serde(default)]
    provider: String,
    #[serde(default)]
    q: String,
    #[serde(default)]
    include_automated: bool,
}
pub async fn list(State(a): State<App>, Query(query): Query<ListQuery>) -> ApiResult {
    if a.hooks.policy().in_team(&a) {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "团队版不支持迁移导入".into(),
        ));
    }
    let own = a
        .workspace_root
        .canonicalize()
        .unwrap_or_else(|_| (*a.workspace_root).clone());
    tokio::task::spawn_blocking(move || {
        Roots::from_profile(&a.profile).map(|roots| {
            listing(
                &roots,
                &own,
                &query.provider,
                &query.q,
                query.include_automated,
            )
        })
    })
    .await
    .map_err(|_| bad("没能读取本设备上的对话"))?
    .map(Json)
    .map_err(bad)
}
