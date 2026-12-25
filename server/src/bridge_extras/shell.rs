//! Sensitive env stripping, memory zeroization, secret redaction, HTTP response capping,
//! and bounded workspace shell execution.
use super::fs::FileVersions;
use super::positive_argument;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    process::Stdio,
    sync::atomic::{compiler_fence, Ordering},
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncReadExt};

struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

impl<T> AbortOnDrop<T> {
    fn abort(&self) {
        self.0.abort();
    }
}

impl<T> std::future::Future for AbortOnDrop<T> {
    type Output = Result<T, tokio::task::JoinError>;

    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        std::pin::Pin::new(&mut self.0).poll(cx)
    }
}

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Reads an async stream in bounded RAM while keeping BOTH the first `head_cap` bytes AND the
/// rolling last `tail_cap` bytes, so long build/test logs never drop their final error summary.
pub async fn read_stream_head_tail<R: AsyncRead + Unpin>(
    mut reader: R,
    head_cap: usize,
    tail_cap: usize,
) -> std::io::Result<(Vec<u8>, bool)> {
    let mut head = Vec::new();
    let mut tail = VecDeque::new();
    let mut dropped: usize = 0;
    let mut buf = [0u8; 8192];

    loop {
        let n = reader.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        let mut slice = &buf[..n];
        if head.len() < head_cap {
            let take = (head_cap - head.len()).min(slice.len());
            head.extend_from_slice(&slice[..take]);
            slice = &slice[take..];
        }
        if slice.is_empty() {
            continue;
        }
        if tail_cap == 0 {
            dropped = dropped.saturating_add(slice.len());
            continue;
        }
        if slice.len() >= tail_cap {
            dropped = dropped
                .saturating_add(tail.len())
                .saturating_add(slice.len() - tail_cap);
            tail.clear();
            tail.extend(&slice[slice.len() - tail_cap..]);
        } else {
            let overflow = tail
                .len()
                .saturating_add(slice.len())
                .saturating_sub(tail_cap);
            if overflow > 0 {
                tail.drain(..overflow);
                dropped = dropped.saturating_add(overflow);
            }
            tail.extend(slice);
        }
    }

    if dropped == 0 {
        head.reserve(tail.len());
        let (a, b) = tail.as_slices();
        head.extend_from_slice(a);
        head.extend_from_slice(b);
        Ok((head, false))
    } else {
        let marker = format!("\n\n[... stream omitted {dropped} bytes ...]\n\n");
        head.reserve(marker.len() + tail.len());
        head.extend_from_slice(marker.as_bytes());
        let (a, b) = tail.as_slices();
        head.extend_from_slice(a);
        head.extend_from_slice(b);
        Ok((head, true))
    }
}

pub const SENSITIVE_ENV_VARS: [&str; 22] = [
    "GENMUBOT_GEMINI_CREDENTIAL",
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "OPENAI_API_KEY",
    "CODEX_API_KEY",
    "CODEX_ACCESS_TOKEN",
    "OPENROUTER_API_KEY",
    "DEEPSEEK_API_KEY",
    "GOOGLE_API_KEY",
    "GEMINI_API_KEY",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "CLOUDSDK_AUTH_ACCESS_TOKEN",
    "XAI_API_KEY",
    "DASHSCOPE_API_KEY",
    "MOONSHOT_API_KEY",
    "ZHIPU_API_KEY",
    "MINIMAX_API_KEY",
    "SILICONFLOW_API_KEY",
    "ARK_API_KEY",
    "TAVILY_API_KEY",
    "BRAVE_API_KEY",
];

pub fn is_sensitive_env_key(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper.starts_with("GENMUBOT_") || SENSITIVE_ENV_VARS.contains(&upper.as_str())
}

pub fn strip_sensitive_env(command: &mut tokio::process::Command) {
    for &key in &SENSITIVE_ENV_VARS {
        command.env_remove(key);
    }
    for (key, _) in std::env::vars_os() {
        if is_sensitive_env_key(&key.to_string_lossy()) {
            command.env_remove(key);
        }
    }
}

pub fn zeroize_bytes(bytes: &mut [u8]) {
    for b in bytes.iter_mut() {
        // SAFETY: `b` is a valid mutable reference to an initialized byte inside the slice.
        unsafe {
            std::ptr::write_volatile(b, 0);
        }
    }
    compiler_fence(Ordering::SeqCst);
}

pub fn zeroize_string(s: &mut String) {
    // SAFETY: writing all zeroes produces valid UTF-8 (`\0` bytes) and `s` is cleared right after.
    unsafe {
        zeroize_bytes(s.as_bytes_mut());
    }
    s.clear();
}

pub fn classify_reqwest_error(err: &reqwest::Error) -> String {
    if err.is_timeout() {
        "Upstream request timed out".into()
    } else if err.is_connect() {
        "Upstream connection failed".into()
    } else if err.is_redirect() {
        "Upstream redirect blocked".into()
    } else if let Some(status) = err.status() {
        format!("Upstream HTTP {}", status.as_u16())
    } else if err.is_decode() || err.is_body() {
        "Upstream response stream interrupted".into()
    } else {
        "Upstream network request failed".into()
    }
}

pub async fn read_response_capped(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, reqwest::Error> {
    let mut out = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        let remaining = max_bytes.saturating_sub(out.len());
        if remaining == 0 {
            break;
        }
        let take = remaining.min(chunk.len());
        out.extend_from_slice(&chunk[..take]);
        if out.len() >= max_bytes {
            break;
        }
    }
    Ok(out)
}

pub fn redact_bearer_and_oauth_tokens(input: &str) -> String {
    // 1. Redact accidental `Bearer <token>` echoed by proxies/errors (case-insensitive). Source
    // code and prose after the word stay whole: a Bot edits files from what it is shown here.
    const BEARER: &[u8] = b"bearer ";
    let mut after_bearer = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest
        .as_bytes()
        .windows(BEARER.len())
        .position(|w| w.eq_ignore_ascii_case(BEARER))
    {
        let after_start = pos + BEARER.len();
        after_bearer.push_str(&rest[..after_start]);
        let after = &rest[after_start..];
        let token_len = after
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || b"-._~+/=|:".contains(b))
            .count();
        let has_digit = after[..token_len].bytes().any(|b| b.is_ascii_digit());
        if token_len >= 20 || (token_len >= 8 && has_digit) {
            after_bearer.push_str("[REDACTED]");
            rest = &after[token_len..];
        } else {
            rest = after;
        }
    }
    after_bearer.push_str(rest);

    // 2. Redact raw Google OAuth2 access tokens (`ya29.<token>`).
    const YA29: &str = "ya29.";
    let mut out = String::with_capacity(after_bearer.len());
    let mut rest2 = after_bearer.as_str();
    while let Some(pos) = rest2.find(YA29) {
        out.push_str(&rest2[..pos]);
        let after = &rest2[pos + YA29.len()..];
        let token_len = after
            .bytes()
            .take_while(|b| {
                !b.is_ascii_whitespace() && !matches!(b, b'"' | b'\'' | b',' | b')' | b']' | b'}')
            })
            .count();
        if token_len > 0 {
            out.push_str("[REDACTED]");
            rest2 = &after[token_len..];
        } else {
            out.push_str(YA29);
            rest2 = after;
        }
    }
    out.push_str(rest2);
    out
}

pub fn scrub_secrets(text: &str, secrets: &[&str]) -> String {
    let mut clean = text.to_owned();
    for &secret in secrets {
        if !secret.is_empty() && clean.contains(secret) {
            clean = clean.replace(secret, "[REDACTED]");
        }
    }
    redact_bearer_and_oauth_tokens(&clean)
}

pub(crate) const SHELL_DESCRIPTION: &str =
    "Run a workspace command (60s hard timeout). Set yield_ms to get a job_id if still running. Pass only job_id to wait for that result, or job_id with cancel=true to stop it. Do not start the command again. Jobs end with this turn.";

pub(crate) fn shell_parameters() -> Value {
    json!({"type":"object","properties":{
        "command":{"type":"string","description":"Shell command, for a new job only"},
        "workdir":{"type":"string","description":"Optional directory relative to the workspace"},
        "yield_ms":{"type":"integer","minimum":1,"maximum":60000},
        "job_id":{"type":"string"},
        "cancel":{"type":"boolean"}
    }})
}

pub(crate) enum CommandReply {
    State(Value),
    Finished(ShellCommandOutput),
}

type CommandJob = tokio::task::JoinHandle<Result<ShellCommandOutput, String>>;

#[derive(Default)]
pub(crate) struct WorkspaceTools {
    pub files: FileVersions,
    jobs: tokio::sync::Mutex<HashMap<uuid::Uuid, CommandJob>>,
}

impl Drop for WorkspaceTools {
    fn drop(&mut self) {
        for (_, job) in self.jobs.get_mut().drain() {
            job.abort();
        }
    }
}

impl WorkspaceTools {
    // Commands are ordered barriers in the model's tool list. Only an explicit short wait
    // leaves a handle in this turn. A timeout or a cancelled job is never resubmitted.
    pub(crate) async fn command(
        &self,
        args: &Value,
        root: &Path,
        resolve: impl FnOnce(&str) -> Result<PathBuf, String>,
    ) -> Result<CommandReply, String> {
        let mut jobs = self.jobs.lock().await;
        let cancel = match args.get("cancel") {
            None => false,
            Some(v) => v.as_bool().ok_or("cancel must be a boolean")?,
        };
        if let Some(value) = args.get("job_id") {
            if ["command", "workdir", "yield_ms"]
                .iter()
                .any(|k| args.get(*k).is_some())
            {
                return Err("Pass only job_id and optionally cancel when joining a command".into());
            }
            let id = value
                .as_str()
                .and_then(|s| uuid::Uuid::parse_str(s).ok())
                .ok_or("Invalid command job_id")?;
            let job = jobs
                .get_mut(&id)
                .ok_or("Unknown or already collected command in this turn")?;
            if cancel {
                job.abort();
            }
            let result = job.await;
            jobs.remove(&id);
            return match result {
                Err(err) if cancel && err.is_cancelled() => Ok(CommandReply::State(
                    json!({"status":"cancelled","job_id":id}),
                )),
                Err(_) => {
                    Err("Command result unavailable. Check the outcome before retrying.".into())
                }
                Ok(result) => result.map(CommandReply::Finished),
            };
        }
        if cancel {
            return Err("A command job_id is required to cancel".into());
        }
        if jobs.len() >= crate::fleet::background::LIMIT as usize {
            return Err("Collect or cancel an outstanding command before starting another".into());
        }
        let wait = positive_argument(args, "yield_ms", 60_000)?;
        let cmd = args["command"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or("Missing required non-empty string parameter 'command'")?
            .to_owned();
        let dir = match args.get("workdir") {
            Some(v) => resolve(
                v.as_str()
                    .filter(|d| !d.trim().is_empty())
                    .ok_or("Invalid command workdir")?,
            )?,
            None => root
                .canonicalize()
                .map_err(|_| "Workspace directory is unavailable")?,
        };
        if !dir.is_dir() {
            return Err("workdir is not a directory".into());
        }
        let run =
            async move { run_shell_command(&cmd, &dir, Duration::from_secs(60), 128 * 1024).await };
        let Some(wait) = wait else {
            return run.await.map(CommandReply::Finished);
        };
        let id = uuid::Uuid::new_v4();
        let job = jobs.entry(id).or_insert_with(|| tokio::spawn(run));
        match tokio::time::timeout(Duration::from_millis(wait as u64), job).await {
            Err(_) => Ok(CommandReply::State(
                json!({"status":"running","job_id":id,"next":"Wait using only job_id. Do not repeat the command."}),
            )),
            Ok(result) => {
                jobs.remove(&id);
                result
                    .map_err(|_| "Command result unavailable. Check the outcome before retrying.")?
                    .map(CommandReply::Finished)
            }
        }
    }
}

#[derive(Debug)]
pub struct ShellCommandOutput {
    pub exit_code: Option<i32>,
    pub truncated: bool,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

pub async fn run_shell_command(
    cmd_str: &str,
    workdir: &Path,
    timeout: Duration,
    max_stream_half_bytes: usize,
) -> Result<ShellCommandOutput, String> {
    #[cfg(windows)]
    let mut command = {
        let mut c = tokio::process::Command::new("cmd");
        // `args` would write each quote as `\"`, which cmd.exe does not understand. `/S` strips
        // only the outer pair added here.
        c.raw_arg(format!("/S /C \"{cmd_str}\""));
        c.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        c
    };
    #[cfg(not(windows))]
    let mut command = {
        let mut c = tokio::process::Command::new("/bin/sh");
        c.args(["-c", cmd_str]);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            c.as_std_mut().process_group(0);
        }
        c
    };
    crate::runner::remove_private_env(&mut command);
    strip_sensitive_env(&mut command);
    command
        .current_dir(workdir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command
        .spawn()
        .map_err(|e| format!("Failed to execute command: {e}"))?;
    // Dropped at every end, a cancelled job included, it takes down what the command started.
    #[cfg(unix)]
    let tree = crate::runner::ProcessTreeGuard(crate::runner::ProcessGroupGuard(child.id()));
    // Without a job the command still runs, and its end reaches only `cmd`.
    #[cfg(windows)]
    let tree =
        crate::runner::windows::attach_kill_on_close_job(&child, "Missing command process handle")
            .ok();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let mut out_task = AbortOnDrop(tokio::spawn(async move {
        match stdout {
            Some(stream) => {
                read_stream_head_tail(stream, max_stream_half_bytes, max_stream_half_bytes)
                    .await
                    .unwrap_or_else(|_| (Vec::new(), true))
            }
            None => (Vec::new(), true),
        }
    }));
    let mut err_task = AbortOnDrop(tokio::spawn(async move {
        match stderr {
            Some(stream) => {
                read_stream_head_tail(stream, max_stream_half_bytes, max_stream_half_bytes)
                    .await
                    .unwrap_or_else(|_| (Vec::new(), true))
            }
            None => (Vec::new(), true),
        }
    }));
    let status = match tokio::time::timeout(timeout, child.wait()).await {
        Ok(Ok(status)) => status,
        Ok(Err(e)) => {
            drop(tree);
            let _ = child.kill().await;
            let _ = child.wait().await;
            out_task.abort();
            err_task.abort();
            return Err(format!("Failed to wait for command: {e}"));
        }
        Err(_) => {
            drop(tree);
            let _ = child.kill().await;
            let _ = child.wait().await;
            out_task.abort();
            err_task.abort();
            return Err(format!(
                "Command timed out after {} seconds",
                timeout.as_secs()
            ));
        }
    };
    let mut stdout_bytes = None;
    let mut stderr_bytes = None;
    let drain_ok = tokio::time::timeout(Duration::from_secs(2), async {
        let out_fut = async {
            stdout_bytes = Some((&mut out_task).await.unwrap_or_else(|_| (Vec::new(), true)));
        };
        let err_fut = async {
            stderr_bytes = Some((&mut err_task).await.unwrap_or_else(|_| (Vec::new(), true)));
        };
        tokio::join!(out_fut, err_fut);
    })
    .await
    .is_ok();
    drop(tree);
    if !drain_ok {
        // A background grandchild kept stdout/stderr open after the shell exited.
        // Wait briefly after terminating the process tree so buffered pipe bytes
        // written before exit drain to EOF instead of being silently discarded.
        let _ = tokio::time::timeout(Duration::from_millis(250), async {
            let out_fut = async {
                if stdout_bytes.is_none() {
                    stdout_bytes =
                        Some((&mut out_task).await.unwrap_or_else(|_| (Vec::new(), true)));
                }
            };
            let err_fut = async {
                if stderr_bytes.is_none() {
                    stderr_bytes =
                        Some((&mut err_task).await.unwrap_or_else(|_| (Vec::new(), true)));
                }
            };
            tokio::join!(out_fut, err_fut);
        })
        .await;
        if stdout_bytes.is_none() {
            out_task.abort();
        }
        if stderr_bytes.is_none() {
            err_task.abort();
        }
    }
    let (stdout, out_cut) = stdout_bytes.unwrap_or_else(|| (Vec::new(), true));
    let (stderr, err_cut) = stderr_bytes.unwrap_or_else(|| (Vec::new(), true));
    Ok(ShellCommandOutput {
        exit_code: status.code(),
        truncated: out_cut || err_cut,
        stdout,
        stderr,
    })
}
