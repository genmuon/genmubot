//! Transcript parsing and incremental file scans.
use super::*;

/// Milliseconds since the epoch for `2026-11-01T08:45:38.318Z`, or the same time in `+00:00`.
pub fn millis(text: &str) -> Option<i64> {
    let text = text
        .strip_suffix('Z')
        .or_else(|| text.strip_suffix("+00:00"))?;
    let (stamp, fraction) = text.split_once('.').unwrap_or((text, ""));
    if stamp.len() != 19 || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let number = |range: std::ops::Range<usize>| stamp.get(range)?.parse::<i64>().ok();
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    let (y, m) = if month <= 2 {
        (year - 1, month + 9)
    } else {
        (year, month - 3)
    };
    let era = y.div_euclid(400);
    let year_of_era = y - era * 400;
    let day_of_era =
        year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + (153 * m + 2) / 5 + day - 1;
    let days = era * 146_097 + day_of_era - 719_468;
    let seconds = days * 86_400 + hour * 3600 + minute * 60 + second;
    let milliseconds = fraction
        .bytes()
        .take(3)
        .zip([100, 10, 1])
        .map(|(digit, scale)| i64::from(digit - b'0') * scale)
        .sum::<i64>();
    Some(seconds * 1000 + milliseconds)
}

fn token(value: &Value) -> i64 {
    value.as_i64().unwrap_or(0).max(0)
}

/// Each content block is its own line repeating the message's whole usage; the id keeps it once.
fn claude_line(line: &str) -> Option<Vec<Call>> {
    if !line.contains("\"usage\"") {
        return None;
    }
    let record: Value = serde_json::from_str(line).ok()?;
    let (message, usage) = (&record["message"], &record["message"]["usage"]);
    if record["type"] != "assistant" || !usage.is_object() {
        return None;
    }
    let at = millis(record["timestamp"].as_str()?)?;
    let id = match (message["id"].as_str(), record["requestId"].as_str()) {
        (None, None) => record["uuid"].as_str()?.to_owned(),
        (message, request) => format!("{}:{}", message.unwrap_or(""), request.unwrap_or("")),
    };
    let speed = if usage["speed"] == "fast" { "fast" } else { "" };
    let call = |id: String, model: &Value, tokens: &Value| {
        Some(Call {
            id: format!("claude:{id}"),
            provider: "claude",
            model: model
                .as_str()
                .filter(|m| !m.is_empty() && *m != SYNTHETIC)?
                .to_owned(),
            speed: speed.to_owned(),
            at,
            input: token(&tokens["input_tokens"]),
            cached: token(&tokens["cache_read_input_tokens"]),
            write: token(&tokens["cache_creation_input_tokens"]),
            output: token(&tokens["output_tokens"]),
        })
    };
    let mut calls = vec![call(id.clone(), &message["model"], usage)?];
    // Advisor calls run on another model at its own rates and appear only here.
    let iterations = usage["iterations"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    for (index, advisor) in iterations.iter().enumerate() {
        if advisor["type"] == "advisor_message" {
            calls.extend(call(
                format!("{id}:advisor:{index}"),
                &advisor["model"],
                advisor,
            ));
        }
    }
    Some(calls)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Counters {
    input: i64,
    cached: i64,
    write: i64,
    output: i64,
    reasoning: i64,
    total: i64,
}
impl Counters {
    fn read(value: &Value) -> Option<Self> {
        let optional = |key: &str, missing: i64| match value.get(key) {
            None => Some(missing),
            Some(number) => number.as_i64(),
        };
        let (input, output) = (
            value.get("input_tokens")?.as_i64()?,
            value.get("output_tokens")?.as_i64()?,
        );
        Self {
            input,
            cached: optional("cached_input_tokens", 0)?,
            write: optional("cache_write_input_tokens", 0)?,
            output,
            reasoning: optional("reasoning_output_tokens", 0)?,
            total: optional("total_tokens", input.checked_add(output)?)?,
        }
        .valid()
    }
    fn valid(self) -> Option<Self> {
        let parts = [
            self.input,
            self.cached,
            self.write,
            self.output,
            self.reasoning,
            self.total,
        ];
        (parts.iter().all(|n| *n >= 0)
            && self
                .cached
                .checked_add(self.write)
                .is_some_and(|sum| sum <= self.input)
            && self.reasoning <= self.output
            && self
                .input
                .checked_add(self.output)
                .is_some_and(|sum| self.total >= sum))
        .then_some(self)
    }
    fn plus(self, sign: i64, other: Self) -> Self {
        Self {
            input: self.input + sign * other.input,
            cached: self.cached + sign * other.cached,
            write: self.write + sign * other.write,
            output: self.output + sign * other.output,
            reasoning: self.reasoning + sign * other.reasoning,
            total: self.total + sign * other.total,
        }
    }
}

/// `token_count` carries no model or tier, so both are carried forward from earlier lines.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct CodexState {
    model: String,
    speed: String,
    session: String,
    cumulative: Option<Counters>,
    sequence_start: Option<(i64, Counters)>,
    saw_meta: bool,
    suppressing: bool,
    anchor: i64,
    /// Run on a vendor's key (`model_provider` other than OpenAI's own), paid by the call.
    api: bool,
    /// Which of Genmubot's vendors, from the `genmu_<id>` it names them (`runner::vendor_args`);
    /// empty for a provider of the owner's own Codex settings.
    vendor: String,
}
impl CodexState {
    // A zeroed baseline rebases the counters, so the sequence start measured against it is forgotten.
    fn rebase(&mut self, cumulative: Counters) {
        self.cumulative = Some(cumulative);
        if cumulative.input + cumulative.output == 0 {
            self.sequence_start = None;
        }
    }
}

/// Current Codex events include cumulative counters to validate each request.
fn codex_line(line: &str, state: &mut CodexState) -> Option<Call> {
    const MARKERS: [&str; 4] = [
        "\"token_count\"",
        "\"turn_context\"",
        "\"thread_settings_applied\"",
        "\"session_meta\"",
    ];
    if !MARKERS.iter().any(|marker| line.contains(marker)) {
        return None;
    }
    let record: Value = serde_json::from_str(line).ok()?;
    let payload = record.get("payload").filter(|p| p.is_object())?;
    let at = record["timestamp"].as_str().and_then(millis);
    if record["type"] == "session_meta" {
        // Only the first meta identifies this session; copied ancestor metas would misattribute it.
        if !state.saw_meta {
            state.saw_meta = true;
            if let Some(id) = payload["id"].as_str() {
                state.session = id.to_owned();
            }
            let provider = payload["model_provider"].as_str();
            state.api = provider.is_some_and(|provider| provider != "openai");
            // Vendor ids have no underscore of their own: each one here stands for a hyphen.
            state.vendor = provider
                .and_then(|provider| provider.strip_prefix("genmu_"))
                .map_or_else(String::new, |id| id.replace('_', "-"));
            let forked = payload["forked_from_id"].is_string()
                || payload["source"]["subagent"]["thread_spawn"]["parent_thread_id"].is_string();
            if let (true, Some(at)) = (forked, at) {
                state.suppressing = true;
                state.anchor = at;
            }
        }
        return None;
    }
    if record["type"] == "turn_context" {
        if let Some(model) = payload["model"].as_str() {
            state.model = model.to_owned();
        }
        return None;
    }
    if payload["type"] == "thread_settings_applied" {
        if payload["thread_settings"].is_object() {
            state.speed = match payload["thread_settings"]["service_tier"].as_str() {
                Some("priority" | "fast") => "fast",
                Some("ultrafast") => "ultrafast",
                _ => "",
            }
            .to_owned();
        }
        return None;
    }
    if payload["type"] != "token_count" {
        return None;
    }
    let at = at?;
    let info = payload.get("info").filter(|i| i.is_object())?;
    if state.model.is_empty() {
        return None;
    }
    let cumulative = Counters::read(&info["total_token_usage"])?;
    if state.suppressing {
        if at - state.anchor < FORK_COPY_GAP_MS {
            // Copied history is already counted in the parent, but it sets the child's baseline.
            state.anchor = at;
            state.rebase(cumulative);
            return None;
        }
        state.suppressing = false;
    }
    let previous = state.cumulative;
    // A valid snapshot stays the next baseline even when its paired request is malformed.
    state.rebase(cumulative);
    let last = Counters::read(&info["last_token_usage"])?;
    // Zero-component counters report context size, not a request.
    if last.input + last.output == 0
        || Some(cumulative) == previous
        || last.total != last.input + last.output
    {
        return None;
    }
    // A session resumed in a new Codex process restarts its counters at this request.
    let restarted = cumulative == last;
    // Only the same event is a replay; a later request can restart with identical counters.
    if restarted && state.sequence_start == Some((at, last)) {
        state.cumulative = previous;
        return None;
    }
    // Forks can inherit totals without a snapshot, so the unseen prefix must be valid usage too.
    let reconciled = match previous {
        None => cumulative.plus(-1, last).valid().is_some(),
        Some(previous) => cumulative.plus(-1, previous) == last,
    };
    if !restarted && !reconciled {
        return None;
    }
    if restarted {
        state.sequence_start = Some((at, last));
    }
    Some(Call {
        id: format!(
            "codex:{}:{at}:{}:{}:{}:{}",
            state.session, last.input, last.cached, last.write, last.output
        ),
        provider: "codex",
        model: state.model.clone(),
        speed: state.speed.clone(),
        at,
        // Codex reports input inclusive of the cached part; reasoning sits inside output.
        input: last.input - last.cached - last.write,
        cached: last.cached,
        write: last.write,
        output: last.output,
    })
}

pub(super) fn transcripts(
    dir: &FsPath,
    provider: &'static str,
    found: &mut Vec<(&'static str, PathBuf)>,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => transcripts(&path, provider, found),
            Ok(kind) if kind.is_file() && path.extension().is_some_and(|e| e == "jsonl") => {
                found.push((provider, path))
            }
            _ => {}
        }
    }
}

#[cfg(target_os = "linux")]
pub(super) fn worker_transcripts(
    dir: &FsPath,
    provider: &'static str,
    found: &mut Vec<(&'static str, PathBuf)>,
    depth: usize,
) {
    use std::os::fd::AsRawFd;

    if depth >= 16 {
        return;
    }
    let Some(handle) = crate::attachments::open_directory_no_follow(dir) else {
        return;
    };
    // The retained descriptor selects which directory is listed even if its name is replaced.
    let Ok(entries) = std::fs::read_dir(format!("/proc/self/fd/{}", handle.as_raw_fd())) else {
        return;
    };
    for entry in entries.flatten() {
        let child = dir.join(entry.file_name());
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => worker_transcripts(&child, provider, found, depth + 1),
            Ok(kind) if kind.is_file() && child.extension().is_some_and(|ext| ext == "jsonl") => {
                found.push((provider, child));
            }
            _ => {}
        }
    }
}

pub(super) fn read_worker_file(
    c: &mut Connection,
    provider: &str,
    path: &FsPath,
) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        let file = crate::attachments::open_bounded_regular_file(path, 256 * 1024 * 1024)
            .ok_or_else(|| path.display().to_string())?;
        read_transcript(c, provider, path, file, Some(8 * 1024 * 1024))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (c, provider);
        Err(path.display().to_string())
    }
}

pub(super) fn read_file(c: &mut Connection, provider: &str, path: &FsPath) -> Result<(), String> {
    let file = File::open(path).map_err(|_| path.display().to_string())?;
    read_transcript(c, provider, path, file, None)
}

/// Resumes after the last complete line. Calls and the new offset commit together.
fn read_transcript(
    c: &mut Connection,
    provider: &str,
    path: &FsPath,
    file: File,
    line_limit: Option<u64>,
) -> Result<(), String> {
    let meta = file.metadata().map_err(|_| path.display().to_string())?;
    let size = meta.len() as i64;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |t| t.as_millis() as i64);
    let name = path.to_string_lossy();
    let saved = c
        .query_row(
            "SELECT size,mtime,offset,state FROM files WHERE path=?1",
            [&name],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                ))
            },
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let (mut offset, mut state) = (0, CodexState::default());
    if let Some((old_size, old_mtime, old_offset, text)) = saved {
        if old_size == size && old_mtime == mtime {
            return Ok(());
        }
        // A shorter file was rewritten: read it again, the ids keep calls from counting twice.
        if let (true, Ok(saved)) = (old_size <= size, serde_json::from_str(&text)) {
            (offset, state) = (old_offset, saved);
        }
    }
    let mut reader = BufReader::with_capacity(1 << 20, file);
    reader
        .seek(SeekFrom::Start(offset as u64))
        .map_err(|e| e.to_string())?;
    // Each vendor has a Claude profile of its own, `vendor-claude/<vendor>/projects` (a member's
    // sandbox: `.vendor-claude/…`), so the folder says whose key paid (`runner::claude_vendor_environment`).
    let own_profile = path
        .components()
        .skip_while(|part| {
            !matches!(
                part.as_os_str().to_str(),
                Some("vendor-claude" | ".vendor-claude")
            )
        })
        .nth(1)
        .and_then(|part| part.as_os_str().to_str())
        .filter(|vendor| *vendor != "projects")
        .unwrap_or_default();
    let tx = c.transaction().map_err(|e| e.to_string())?;
    {
        let mut insert = tx
            .prepare_cached(
                "INSERT OR IGNORE INTO calls VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            )
            .map_err(|e| e.to_string())?;
        let mut line = Vec::new();
        loop {
            line.clear();
            let read = if let Some(limit) = line_limit {
                let remaining = size.saturating_sub(offset).max(0) as u64;
                let read = reader
                    .by_ref()
                    .take(remaining.min(limit + 1))
                    .read_until(b'\n', &mut line)
                    .map_err(|error| error.to_string())?;
                if read as u64 > limit {
                    // Too long to be parsed. What follows it in the file still counts.
                    offset += read as i64;
                    if line.last() != Some(&b'\n') {
                        offset += reader
                            .by_ref()
                            .take(remaining - read as u64)
                            .skip_until(b'\n')
                            .map_err(|error| error.to_string())?
                            as i64;
                    }
                    continue;
                }
                read
            } else {
                reader
                    .read_until(b'\n', &mut line)
                    .map_err(|error| error.to_string())?
            };
            // The CLI may be halfway through this line; it is read when it is finished.
            if read == 0 || line.last() != Some(&b'\n') {
                break;
            }
            offset += read as i64;
            let Ok(text) = std::str::from_utf8(&line) else {
                continue;
            };
            let calls = if provider.starts_with("claude") {
                claude_line(text).unwrap_or_default()
            } else {
                codex_line(text, &mut state).into_iter().collect()
            };
            let api = provider == super::CLAUDE_API || state.api;
            for call in calls {
                if [call.input, call.cached, call.write, call.output]
                    .into_iter()
                    .any(|tokens| tokens > 0)
                {
                    let vendor = if provider == super::CLAUDE_API {
                        own_profile
                    } else {
                        state.vendor.as_str()
                    };
                    insert
                        .execute(params![
                            call.id,
                            call.provider,
                            call.model,
                            call.speed,
                            call.at,
                            call.input,
                            call.cached,
                            call.write,
                            call.output,
                            api,
                            vendor
                        ])
                        .map_err(|e| e.to_string())?;
                }
            }
        }
    }
    tx.execute(
        "INSERT OR REPLACE INTO files VALUES(?1,?2,?3,?4,?5)",
        params![name, size, mtime, offset, json!(state).to_string()],
    )
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())
}

type OpenCodeRow = (String, i64, String);

fn opencode_offset(c: &Connection, path: &FsPath) -> Result<i64, String> {
    c.query_row(
        "SELECT offset FROM files WHERE path=?1",
        [path.to_string_lossy()],
        |row| row.get(0),
    )
    .optional()
    .map(|offset| offset.unwrap_or(0))
    .map_err(|error| error.to_string())
}

fn opencode_database(path: &FsPath, extra: rusqlite::OpenFlags) -> rusqlite::Result<Connection> {
    use rusqlite::OpenFlags;
    let source = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX | extra,
    )?;
    source.busy_timeout(Duration::from_secs(5))?;
    Ok(source)
}

fn opencode_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<OpenCodeRow> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
}

/// OpenCode replies may change while running. Their IDs let the next scan replace their tokens.
pub(super) fn read_opencode(c: &mut Connection, path: &FsPath) -> Result<(), String> {
    let failed = |e: rusqlite::Error| format!("{} ({e})", path.display());
    let since = opencode_offset(c, path)?;
    let source = opencode_database(path, rusqlite::OpenFlags::empty()).map_err(failed)?;
    let mut statement = source
        .prepare(
            "SELECT id,time_updated,data FROM session_message WHERE type='assistant' AND time_updated>=?1 ORDER BY time_updated",
        )
        .map_err(failed)?;
    let rows = statement.query_map([since], opencode_row).map_err(failed)?;
    store_opencode(c, path, since, "", rows.map(|row| row.map_err(failed)))
}

#[cfg(target_os = "linux")]
const OPENCODE_WORKER_OUTPUT: usize = 8 * 1024 * 1024;

#[cfg(target_os = "linux")]
fn worker_opencode_path(home: &FsPath) -> PathBuf {
    home.join(".local/share/opencode/opencode.db")
}

#[cfg(target_os = "linux")]
pub(super) fn read_worker_opencode(
    c: &mut Connection,
    worker: &crate::hooks::TeamWorker,
    home: &FsPath,
) -> Result<(), String> {
    let path = worker_opencode_path(home);
    if crate::attachments::open_bounded_regular_file(&path, u64::MAX).is_none() {
        return Ok(());
    }
    let since = opencode_offset(c, &path)?;
    let output = worker
        .home_job(home, "/usr/bin/timeout")
        .map_err(|error| error.to_string())?
        .args(["--signal=KILL", "12s"])
        .arg(crate::runner::TEAM_RUN_PROGRAM)
        .arg("team-usage-opencode")
        .arg(since.to_string())
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() || output.stdout.len() > OPENCODE_WORKER_OUTPUT {
        return Err("Cannot read OpenCode usage in the member sandbox".into());
    }
    store_worker_opencode(c, &path, since, &output.stdout)
}

#[cfg(any(target_os = "linux", test))]
fn store_worker_opencode(
    c: &mut Connection,
    path: &FsPath,
    since: i64,
    output: &[u8],
) -> Result<(), String> {
    let rows = output
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_slice::<OpenCodeRow>(line).map_err(|error| error.to_string()));
    // A team's OpenCode runs only on the company's Console key (`providers::validate_for`).
    store_opencode(c, path, since, providers::OPENCODE_CONSOLE, rows)
}

#[cfg(target_os = "linux")]
pub(super) fn emit_worker_opencode(since: i64) -> Result<(), Box<dyn std::error::Error>> {
    let path = worker_opencode_path(&crate::service::home());
    write_worker_opencode(&path, since, std::io::stdout().lock())
}

#[cfg(target_os = "linux")]
fn write_worker_opencode(
    path: &FsPath,
    since: i64,
    mut output: impl std::io::Write,
) -> Result<(), Box<dyn std::error::Error>> {
    let source = opencode_database(path, rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW)?;
    let mut statement = source.prepare(
        "SELECT id,time_updated,data FROM session_message WHERE type='assistant' AND time_updated>=?1 AND length(data)<=1048576 AND length(id)<=1024 ORDER BY time_updated,id",
    )?;
    let rows = statement.query_map([since], opencode_row)?;
    let mut remaining = OPENCODE_WORKER_OUTPUT;
    for row in rows {
        let line = serde_json::to_vec(&row?)?;
        if line.len() + 1 > remaining {
            break;
        }
        output.write_all(&line)?;
        output.write_all(b"\n")?;
        remaining -= line.len() + 1;
    }
    Ok(())
}

/// `vendor` is whose key paid for every reply: empty on the CLI's own account.
fn store_opencode(
    c: &mut Connection,
    path: &FsPath,
    since: i64,
    vendor: &str,
    rows: impl IntoIterator<Item = Result<OpenCodeRow, String>>,
) -> Result<(), String> {
    let failed = |e: rusqlite::Error| format!("{} ({e})", path.display());
    let name = path.to_string_lossy();
    let tx = c.transaction().map_err(failed)?;
    let mut newest = since;
    {
        let mut insert = tx
            .prepare_cached(
                "INSERT OR REPLACE INTO calls VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            )
            .map_err(failed)?;
        for row in rows {
            let (id, updated, data) = row?;
            newest = newest.max(updated);
            if let Some(call) = opencode_call(&id, &data) {
                insert
                    .execute(params![
                        call.id,
                        call.provider,
                        call.model,
                        call.speed,
                        call.at,
                        call.input,
                        call.cached,
                        call.write,
                        call.output,
                        !vendor.is_empty(),
                        vendor
                    ])
                    .map_err(failed)?;
            }
        }
    }
    tx.execute(
        "INSERT OR REPLACE INTO files VALUES(?1,0,0,?2,'')",
        params![name, newest],
    )
    .map_err(failed)?;
    tx.commit().map_err(failed)
}

/// One OpenCode reply as a call: reasoning is billed as output, as Codex's is.
fn opencode_call(id: &str, data: &str) -> Option<Call> {
    let message: Value = serde_json::from_str(data).ok()?;
    let tokens = &message["tokens"];
    let call = Call {
        id: format!("opencode:{id}"),
        provider: "opencode",
        model: message["model"]["id"]
            .as_str()
            .filter(|model| !model.is_empty())?
            .to_owned(),
        speed: String::new(),
        at: message["time"]["created"].as_i64()?,
        input: token(&tokens["input"]),
        cached: token(&tokens["cache"]["read"]),
        write: token(&tokens["cache"]["write"]),
        output: token(&tokens["output"]).checked_add(token(&tokens["reasoning"]))?,
    };
    [call.input, call.cached, call.write, call.output]
        .into_iter()
        .any(|tokens| tokens > 0)
        .then_some(call)
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
