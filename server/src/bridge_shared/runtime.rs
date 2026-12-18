//! Shared SSE framing, `stream_event` block state machine, CLI launch/credential bootstrap,
//! secret scrubbing, 5-stage subagent quota enforcement, `Turn`/`Step` compaction, and the
//! provider-agnostic agentic turn loop shared by `api_bridge` and `gemini_bridge`.
use super::{
    BuiltinSchemaStyle, BuiltinToolSpec, GrepOpts, ReadFileOpts, SecretString, BUILTIN_TOOL_NAMES,
};
use crate::bridge_extras::progress::{self, ModelCall, Progress};
use crate::bridge_extras::{
    self, classify_reqwest_error, finish_conversation_summary, finish_summary, remember_tool_name,
    start_conversation_summary, start_summary, utf8_prefix, zeroize_bytes, zeroize_string,
    CommandReply, InlineAttachment, LaunchEnvelope, SubagentTask, WorkspaceTools,
    COMPACT_STEPS_CONTINUE, COMPACT_STEP_SUMMARY_PREFIX, COMPACT_SUMMARY_MAX_BYTES,
    COMPACT_SUMMARY_PREFIX, NO_HISTORY,
};
use crate::runner::Access;
use crate::tool_proxy::ProxyConfig;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashSet},
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::io::{AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub(crate) const MAX_SSE_LINE_BYTES: usize = 4 * 1024 * 1024;
pub(crate) const MAX_SSE_EVENT_DATA_BYTES: usize = 4 * 1024 * 1024;
const COMPACT_TOOL_INPUT_THRESHOLD_BYTES: usize = 1024;
const COMPACT_TOOL_RESULT_EXCERPT_BYTES: usize = 240;

// ============================================================================
// SSE raw byte-line buffer & HTML5 event/data decoder
// ============================================================================

/// UTF-8-safe bounded byte-line buffer shared by HTML5 `SseDecoder` and line-framed Gemini SSE.
#[derive(Default)]
pub(crate) struct SseLineBuffer {
    buf: Vec<u8>,
}

impl SseLineBuffer {
    pub(crate) fn feed_bytes(
        &mut self,
        bytes: &[u8],
        limit_msg: &'static str,
        mut on_line: impl FnMut(&str) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut rest = bytes;
        while !rest.is_empty() {
            if let Some(pos) = rest.iter().position(|&b| b == b'\n') {
                let piece = &rest[..pos];
                if self.buf.len().saturating_add(piece.len()) > MAX_SSE_LINE_BYTES {
                    self.buf.clear();
                    return Err(limit_msg.into());
                }
                self.buf.extend_from_slice(piece);
                self.flush_current(&mut on_line)?;
                rest = &rest[pos + 1..];
            } else {
                if self.buf.len().saturating_add(rest.len()) > MAX_SSE_LINE_BYTES {
                    self.buf.clear();
                    return Err(limit_msg.into());
                }
                self.buf.extend_from_slice(rest);
                break;
            }
        }
        Ok(())
    }

    pub(crate) fn flush_remaining(
        &mut self,
        mut on_line: impl FnMut(&str) -> Result<(), String>,
    ) -> Result<(), String> {
        if !self.buf.is_empty() {
            self.flush_current(&mut on_line)?;
        }
        Ok(())
    }

    fn flush_current(
        &mut self,
        on_line: &mut impl FnMut(&str) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut line = std::mem::take(&mut self.buf);
        while line.last() == Some(&b'\r') {
            line.pop();
        }
        let res = match std::str::from_utf8(&line) {
            Ok(valid) => on_line(valid),
            Err(_) => {
                let lossy = String::from_utf8_lossy(&line);
                on_line(&lossy)
            }
        };
        line.clear();
        self.buf = line;
        res
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SseEvent {
    pub(crate) event: String,
    pub(crate) data: String,
}

/// UTF-8-safe raw byte-line Server-Sent Events decoder.
#[derive(Default)]
pub(crate) struct SseDecoder {
    lines: SseLineBuffer,
    event: String,
    data_lines: Vec<String>,
    data_bytes: usize,
}

impl SseDecoder {
    pub(crate) async fn read_batch(
        &mut self,
        response: &mut reqwest::Response,
        chunk_timeout: Duration,
    ) -> Result<(Vec<SseEvent>, bool), CallError> {
        let chunk = tokio::time::timeout(chunk_timeout, response.chunk())
            .await
            .map_err(|_| CallError::Interrupted("API Error: stream timed out".to_owned()))?
            .map_err(|e| {
                CallError::Interrupted(format!("API Error: stream {}", classify_reqwest_error(&e)))
            })?;
        Ok(match chunk {
            Some(bytes) => (self.push_chunk(&bytes)?, false),
            None => (self.finish()?, true),
        })
    }

    pub(crate) fn push_chunk(&mut self, bytes: &[u8]) -> Result<Vec<SseEvent>, String> {
        let mut events = Vec::new();
        let mut lines = std::mem::take(&mut self.lines);
        let res = lines.feed_bytes(bytes, "SSE line exceeded maximum size", |line| {
            self.process_line(line, &mut events)
        });
        self.lines = lines;
        res?;
        Ok(events)
    }

    pub(crate) fn finish(&mut self) -> Result<Vec<SseEvent>, String> {
        let mut events = Vec::new();
        let mut lines = std::mem::take(&mut self.lines);
        let res = lines.flush_remaining(|line| self.process_line(line, &mut events));
        self.lines = lines;
        res?;
        if !self.data_lines.is_empty() {
            events.push(SseEvent {
                event: std::mem::take(&mut self.event),
                data: self.data_lines.join("\n"),
            });
            self.data_lines.clear();
            self.data_bytes = 0;
        }
        Ok(events)
    }

    fn process_line(&mut self, line: &str, events: &mut Vec<SseEvent>) -> Result<(), String> {
        if line.is_empty() {
            if !self.data_lines.is_empty() {
                events.push(SseEvent {
                    event: std::mem::take(&mut self.event),
                    data: self.data_lines.join("\n"),
                });
                self.data_lines.clear();
                self.data_bytes = 0;
            } else {
                self.event.clear();
            }
            return Ok(());
        }
        if line.starts_with(':') {
            return Ok(());
        }
        if let Some(rest) = line.strip_prefix("event:") {
            self.event = rest.strip_prefix(' ').unwrap_or(rest).to_owned();
        } else if let Some(rest) = line.strip_prefix("data:") {
            let piece = rest.strip_prefix(' ').unwrap_or(rest);
            let added = piece
                .len()
                .saturating_add(usize::from(!self.data_lines.is_empty()));
            if self.data_bytes.saturating_add(added) > MAX_SSE_EVENT_DATA_BYTES {
                self.data_lines.clear();
                self.data_bytes = 0;
                return Err("SSE event data exceeded maximum size".into());
            }
            self.data_bytes += added;
            self.data_lines.push(piece.to_owned());
        }
        Ok(())
    }
}

// ============================================================================
// Claude-compatible `stream_event` block state machine
// ============================================================================

/// Emits `message_start`, `content_block_start`, `content_block_delta`, `content_block_stop`,
/// and `message_stop` envelopes for `thinking` and `text` blocks across OpenAI, Responses,
/// and Gemini SSE streams.
#[derive(Default)]
pub(crate) struct StreamBlockEmitter {
    next_index: usize,
    open: Option<(usize, &'static str)>,
    msg_id: Option<String>,
    started_message: bool,
}

impl StreamBlockEmitter {
    pub(crate) fn with_message_id(msg_id: String) -> Self {
        Self {
            msg_id: Some(msg_id),
            ..Default::default()
        }
    }

    pub(crate) fn push_delta(
        &mut self,
        kind: &'static str,
        piece: &str,
        skip_empty: bool,
        out: &mut Vec<Value>,
    ) {
        if skip_empty && piece.is_empty() {
            return;
        }
        if !self.started_message {
            if let Some(id) = &self.msg_id {
                self.started_message = true;
                out.push(json!({
                    "type": "stream_event",
                    "event": {
                        "type": "message_start",
                        "message": {"id": id, "role": "assistant"}
                    }
                }));
            }
        }
        let index = match self.open {
            Some((idx, current)) if current == kind => idx,
            _ => {
                self.push_close(out);
                let idx = self.next_index;
                self.next_index += 1;
                let content_block = if kind == "thinking" {
                    json!({"type": "thinking", "thinking": ""})
                } else {
                    json!({"type": "text", "text": ""})
                };
                out.push(json!({
                    "type": "stream_event",
                    "event": {
                        "type": "content_block_start",
                        "index": idx,
                        "content_block": content_block,
                    }
                }));
                self.open = Some((idx, kind));
                idx
            }
        };
        let delta = if kind == "thinking" {
            json!({"type": "thinking_delta", "thinking": piece})
        } else {
            json!({"type": "text_delta", "text": piece})
        };
        out.push(json!({
            "type": "stream_event",
            "event": {
                "type": "content_block_delta",
                "index": index,
                "delta": delta,
            }
        }));
    }

    pub(crate) fn push_close(&mut self, out: &mut Vec<Value>) {
        if let Some((idx, _)) = self.open.take() {
            out.push(json!({
                "type": "stream_event",
                "event": {"type": "content_block_stop", "index": idx}
            }));
        }
    }

    pub(crate) fn push_finish(&mut self, out: &mut Vec<Value>) {
        self.push_close(out);
        if self.started_message {
            out.push(json!({
                "type": "stream_event",
                "event": {"type": "message_stop"}
            }));
            self.started_message = false;
        }
    }
}

// ============================================================================
// CLI LaunchEnvelope + `--key-file` + MCP lease & secret scrubbing helpers
// ============================================================================

pub(crate) struct BridgeLaunch {
    pub(crate) prompt: String,
    pub(crate) credential: SecretString,
    pub(crate) lease_config: Option<ProxyConfig>,
}

pub(crate) fn load_credential_with_fallbacks(
    key_file: Option<&Path>,
    key_file_err: &'static str,
    env_fallback: Option<&str>,
    missing_err: Option<&'static str>,
) -> Result<SecretString, String> {
    if let Some(path) = key_file {
        let mut raw = std::fs::read_to_string(path).map_err(|_| key_file_err.to_owned())?;
        let _ = std::fs::remove_file(path);
        let trimmed = raw.trim().to_owned();
        zeroize_string(&mut raw);
        if missing_err.is_none() || (!trimmed.is_empty() && trimmed != "none") {
            return Ok(SecretString(trimmed));
        }
    }
    if let Some(var) = env_fallback {
        if let Ok(mut env_val) = std::env::var(var) {
            let trimmed = env_val.trim().to_owned();
            zeroize_string(&mut env_val);
            if !trimmed.is_empty() && trimmed != "none" {
                return Ok(SecretString(trimmed));
            }
        }
    }
    match missing_err {
        Some(err) => Err(err.to_owned()),
        None => Ok(SecretString(String::new())),
    }
}

pub(crate) async fn read_bridge_launch(
    prefix: &str,
    runtime: &str,
    key_file: Option<&Path>,
    key_file_err: &'static str,
    env_fallback: Option<&str>,
    missing_err: Option<&'static str>,
) -> Result<BridgeLaunch, String> {
    let mut raw_bytes = Vec::new();
    #[cfg(windows)]
    {
        let mut stdin = crate::runner::windows::await_launch()
            .await
            .map_err(|e| e.to_string())?;
        stdin
            .read_to_end(&mut raw_bytes)
            .await
            .map_err(|e| e.to_string())?;
    }
    #[cfg(not(windows))]
    {
        tokio::io::stdin()
            .read_to_end(&mut raw_bytes)
            .await
            .map_err(|e| e.to_string())?;
    }
    let raw_stdin = String::from_utf8_lossy(&raw_bytes).into_owned();
    zeroize_bytes(&mut raw_bytes);
    let mut envelope = LaunchEnvelope::decode(raw_stdin, prefix, runtime)?;
    let credential = match envelope
        .credential
        .take()
        .map(|mut c| {
            let trimmed = c.trim().to_owned();
            zeroize_string(&mut c);
            trimmed
        })
        .filter(|c| !c.is_empty() && c != "none")
    {
        Some(cred) => SecretString(cred),
        None => load_credential_with_fallbacks(key_file, key_file_err, env_fallback, missing_err)?,
    };
    let lease_config = envelope
        .lease_endpoint
        .take()
        .zip(envelope.lease_token.take())
        .filter(|(ep, tok)| !ep.is_empty() && !tok.is_empty())
        .map(|(endpoint, token)| ProxyConfig { endpoint, token });
    let prompt = std::mem::take(&mut envelope.prompt);
    drop(envelope);
    Ok(BridgeLaunch {
        prompt,
        credential,
        lease_config,
    })
}

/// Resolves an MCP tool proxy lease (strictly disabled inside subagents) and fetches declared
/// Genmubot MCP tools plus follow-up capability.
pub(crate) async fn resolve_mcp_lease(
    subagent_depth: u8,
    lease_config: Option<ProxyConfig>,
    lease_path: Option<&Path>,
    warn_prefix: Option<&str>,
) -> (Option<ProxyConfig>, Vec<Value>, bool) {
    if subagent_depth > 0 {
        return (None, Vec::new(), false);
    }
    let proxy = match lease_config {
        Some(proxy) => Some(proxy),
        None => match lease_path {
            Some(path) => match ProxyConfig::from_lease(path) {
                Ok(proxy) => Some(proxy),
                Err(err) => {
                    if let Some(prefix) = warn_prefix {
                        eprintln!("{prefix}: could not open tool lease: {err}");
                    }
                    None
                }
            },
            None => None,
        },
    };
    let mut tools = Vec::new();
    let mut can_follow_up = false;
    if let Some(p) = &proxy {
        if let Ok((listed, supported)) = p.bridge_tools().await {
            can_follow_up = supported;
            if let Value::Array(arr) = listed {
                tools = arr;
            }
        }
    }
    (proxy, tools, can_follow_up)
}

pub(crate) fn scrub_with_secrets(raw: &str, primary: &str, extra_secrets: &[String]) -> String {
    let mut secrets: Vec<&str> = Vec::with_capacity(extra_secrets.len() + 1);
    if !primary.is_empty() {
        secrets.push(primary);
    }
    for s in extra_secrets {
        if !s.is_empty() {
            secrets.push(s.as_str());
        }
    }
    bridge_extras::scrub_secrets(raw, &secrets)
}

pub(crate) fn scrub_with_env_secrets(raw: &str, primary: &str) -> String {
    let extra = bridge_extras::web_search_secret_values();
    scrub_with_secrets(raw, primary, &extra)
}

pub(crate) fn scrub_json_value(value: &mut Value, secrets: &[String]) {
    match value {
        Value::String(s) => {
            *s = scrub_with_secrets(s, "", secrets);
        }
        Value::Array(items) => {
            for item in items {
                scrub_json_value(item, secrets);
            }
        }
        Value::Object(map) => {
            for v in map.values_mut() {
                scrub_json_value(v, secrets);
            }
        }
        _ => {}
    }
}

pub(crate) fn scrub_single_line_error(text: &str, secrets: &[String], max_bytes: usize) -> String {
    let clean = scrub_with_secrets(text, "", secrets);
    let single_line: String = clean
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    utf8_prefix(single_line.trim(), max_bytes).to_owned()
}

pub(crate) fn invalid_gemini_api_key(error: &Value) -> bool {
    error["details"]
        .as_array()
        .is_some_and(|details| details.iter().any(|d| d["reason"] == "API_KEY_INVALID"))
}

pub(crate) fn extract_upstream_error_message(
    body: &str,
    primary_secret: &str,
    extra_secrets: &[String],
    max_bytes: usize,
    single_line: bool,
    default_if_empty: Option<&str>,
) -> String {
    let parsed = serde_json::from_str::<Value>(body).ok();
    let root = parsed.as_ref().and_then(|v| v.get(0).or(Some(v)));
    if root
        .and_then(|r| r.get("error"))
        .is_some_and(invalid_gemini_api_key)
    {
        return "invalid_api_key".into();
    }
    let scrubbed = if single_line {
        let msg = root
            .and_then(|r| r.pointer("/error/message").and_then(Value::as_str))
            .unwrap_or(body);
        scrub_single_line_error(msg, extra_secrets, max_bytes)
    } else {
        let msg = root
            .and_then(|v| {
                v.pointer("/error/message")
                    .or_else(|| v.get("message"))
                    .or_else(|| v.get("error"))
            })
            .and_then(|v| match v {
                Value::String(s) => Some(s.clone()),
                other if !other.is_null() => Some(other.to_string()),
                _ => None,
            })
            .unwrap_or_else(|| body.trim().to_owned());
        super::truncate_utf8(
            &scrub_with_secrets(&msg, primary_secret, extra_secrets),
            max_bytes,
        )
    };
    if scrubbed.is_empty() {
        if let Some(fallback) = default_if_empty {
            return fallback.to_owned();
        }
    }
    scrubbed
}

// ============================================================================
// Unified `UsageTotals` & `BridgeToolset`
// ============================================================================

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct UsageTotals {
    pub(crate) input_tokens: u64,
    pub(crate) output_tokens: u64,
    pub(crate) cache_read_input_tokens: u64,
    pub(crate) cache_creation_input_tokens: u64,
}

impl UsageTotals {
    pub(crate) fn add_from(&mut self, other: &Self) {
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        self.cache_read_input_tokens = self
            .cache_read_input_tokens
            .saturating_add(other.cache_read_input_tokens);
        self.cache_creation_input_tokens = self
            .cache_creation_input_tokens
            .saturating_add(other.cache_creation_input_tokens);
    }

    pub(crate) fn add_metadata(&mut self, meta: &Value) {
        let prompt = meta["promptTokenCount"].as_i64().unwrap_or(0).max(0) as u64;
        let cached =
            (meta["cachedContentTokenCount"].as_i64().unwrap_or(0).max(0) as u64).min(prompt);
        let candidates = meta["candidatesTokenCount"].as_i64().unwrap_or(0).max(0) as u64;
        let thoughts = meta["thoughtsTokenCount"].as_i64().unwrap_or(0).max(0) as u64;
        self.input_tokens = self.input_tokens.saturating_add(prompt - cached);
        self.cache_read_input_tokens = self.cache_read_input_tokens.saturating_add(cached);
        self.output_tokens = self
            .output_tokens
            .saturating_add(candidates.saturating_add(thoughts));
    }

    pub(crate) fn to_json(self, api_bridge: bool) -> Value {
        if api_bridge {
            json!({
                "input_tokens": self.input_tokens,
                "output_tokens": self.output_tokens,
                "cache_read_input_tokens": self.cache_read_input_tokens,
                "cache_creation_input_tokens": self.cache_creation_input_tokens,
                "api_bridge": true,
            })
        } else {
            json!({
                "input_tokens": self.input_tokens,
                "output_tokens": self.output_tokens,
                "cache_read_input_tokens": self.cache_read_input_tokens,
            })
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct BridgeToolDef {
    pub(crate) name: String,
    pub(crate) mcp_name: Option<String>,
    pub(crate) description: String,
    pub(crate) parameters: Value,
    pub(crate) raw_schema: Option<Value>,
}

pub(crate) enum BuiltinOutput {
    ReadFile(super::ReadFileOutcome),
    ListFiles {
        entries: Vec<String>,
        truncated: bool,
    },
    Grep {
        matches: Vec<super::GrepMatch>,
        truncated: bool,
    },
    Web(String),
    WriteFile {
        path: String,
        bytes: usize,
    },
    EditFile {
        path: String,
        replacements: usize,
    },
    Command(CommandReply),
}

pub(crate) struct BridgeToolset {
    pub(crate) workspace: PathBuf,
    pub(crate) access: Access,
    pub(crate) offline_commands: bool,
    pub(crate) no_builtin_tools: bool,
    pub(crate) allow_web: bool,
    pub(crate) subagent_depth: u8,
    pub(crate) proxy: Option<ProxyConfig>,
    pub(crate) can_follow_up: bool,
    pub(crate) tools: Vec<BridgeToolDef>,
    pub(crate) mcp_names: HashSet<String>,
    pub(crate) local: WorkspaceTools,
}

impl Drop for BridgeToolset {
    fn drop(&mut self) {
        if let Some(proxy) = self.proxy.as_mut() {
            zeroize_string(&mut proxy.token);
        }
    }
}

impl BridgeToolset {
    pub(crate) fn builtin_defs(
        access: Access,
        offline_commands: bool,
        no_builtin_tools: bool,
        subagent_depth: u8,
        style: BuiltinSchemaStyle,
    ) -> Vec<BridgeToolDef> {
        if no_builtin_tools {
            return Vec::new();
        }
        super::builtin_tool_specs(access, offline_commands, subagent_depth, style)
            .into_iter()
            .map(
                |BuiltinToolSpec {
                     name,
                     description,
                     parameters,
                 }| BridgeToolDef {
                    name: name.into(),
                    mcp_name: None,
                    description,
                    parameters,
                    raw_schema: None,
                },
            )
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn init(
        workspace: PathBuf,
        access: Access,
        offline_commands: bool,
        no_builtin_tools: bool,
        subagent_depth: u8,
        style: BuiltinSchemaStyle,
        lease_config: Option<ProxyConfig>,
        lease: Option<&Path>,
        warn_prefix: Option<&str>,
    ) -> Self {
        let allow_web = access != Access::ReadOnly && !offline_commands;
        let mut tools = Self::builtin_defs(
            access,
            offline_commands,
            no_builtin_tools,
            subagent_depth,
            style,
        );
        let mut declared_names: HashSet<String> = tools.iter().map(|t| t.name.clone()).collect();
        let mut mcp_names = HashSet::new();
        let (proxy, listed, can_follow_up) =
            resolve_mcp_lease(subagent_depth, lease_config, lease, warn_prefix).await;

        for entry in listed {
            let Some(orig_name) = entry["name"].as_str().filter(|s| !s.is_empty()) else {
                continue;
            };
            if orig_name == crate::approvals::permission::TOOL {
                continue;
            }
            let is_api = style == BuiltinSchemaStyle::Api;
            let exposed = if is_api && !no_builtin_tools && BUILTIN_TOOL_NAMES.contains(&orig_name)
            {
                format!("mcp__genmubot__{orig_name}")
            } else {
                orig_name.to_owned()
            };
            if !declared_names.insert(exposed.clone()) {
                continue;
            }
            let raw_schema = entry
                .get("inputSchema")
                .or_else(|| entry.get("parameters"))
                .cloned();
            let description = entry["description"]
                .as_str()
                .unwrap_or(if is_api { "Genmubot MCP tool" } else { "" })
                .to_owned();
            let parameters = entry
                .get("inputSchema")
                .filter(|v| v.is_object())
                .cloned()
                .unwrap_or_else(|| json!({"type":"object","properties":{}}));
            mcp_names.insert(orig_name.to_owned());
            tools.push(BridgeToolDef {
                name: exposed,
                mcp_name: Some(orig_name.to_owned()),
                description,
                parameters,
                raw_schema,
            });
        }

        Self {
            workspace,
            access,
            offline_commands,
            no_builtin_tools,
            allow_web,
            subagent_depth,
            proxy,
            can_follow_up,
            tools,
            mcp_names,
            local: WorkspaceTools::default(),
        }
    }

    pub(crate) fn resolve_mcp_name(&self, name: &str) -> Option<String> {
        if let Some(def) = self
            .tools
            .iter()
            .find(|t| t.name == name && t.mcp_name.is_some())
        {
            return def.mcp_name.clone();
        }
        if let Some(stripped) = name.strip_prefix("mcp__genmubot__") {
            if self.mcp_names.contains(stripped) {
                return Some(stripped.to_owned());
            }
        }
        None
    }

    pub(crate) fn is_mcp(&self, name: &str) -> bool {
        self.resolve_mcp_name(name).is_some()
    }

    pub(crate) fn can_batch_builtin_read(&self, call: &AdapterToolCall) -> Option<String> {
        (!self.no_builtin_tools && call.malformed_error.is_none() && !self.is_mcp(&call.name))
            .then(|| call.name.clone())
    }

    pub(crate) fn is_builtin_subagent(&self, name: &str) -> bool {
        !self.no_builtin_tools && name == "spawn_subagent" && !self.is_mcp(name)
    }

    pub(crate) async fn call_mcp(
        &self,
        mcp_target: &str,
        called_name: &str,
        input: &Value,
    ) -> Result<Value, String> {
        let Some(proxy) = &self.proxy else {
            return Err("Genmubot MCP tool lease is unavailable".into());
        };
        if !input.is_object() {
            return Err(format!(
                "Arguments for tool '{called_name}' must be a JSON object"
            ));
        }
        proxy.call(mcp_target, input.clone()).await
    }

    pub(crate) async fn run_builtin(
        &self,
        name: &str,
        input: &Value,
        style: BuiltinSchemaStyle,
    ) -> Result<BuiltinOutput, String> {
        if self.no_builtin_tools && BUILTIN_TOOL_NAMES.contains(&name) {
            return Err(format!("Built-in tool {name} is disabled"));
        }
        let is_api = style == BuiltinSchemaStyle::Api;
        match name {
            "read_file" | "list_files" | "grep_search" => {
                let workspace = self.workspace.clone();
                let access = self.access;
                let input = input.clone();
                let files = self.local.files.clone();
                let name_owned = name.to_owned();
                tokio::task::spawn_blocking(move || match name_owned.as_str() {
                    "read_file" => super::read_file_sync(
                        &workspace,
                        access,
                        &input,
                        &files,
                        if is_api {
                            ReadFileOpts {
                                max_file_bytes: 64 * 1024,
                                max_scan_bytes: 2 * 1024 * 1024,
                                max_output_bytes: 64 * 1024,
                                always_numbered: false,
                                strict_plain_cap: false,
                                scan_limit_label: "\n...[truncated at 2 MiB scan limit]",
                            }
                        } else {
                            ReadFileOpts {
                                max_file_bytes: 4 * 1024 * 1024,
                                max_scan_bytes: 4 * 1024 * 1024,
                                max_output_bytes: 64 * 1024,
                                always_numbered: true,
                                strict_plain_cap: true,
                                scan_limit_label: "...[truncated at 4 MiB]",
                            }
                        },
                    )
                    .map(BuiltinOutput::ReadFile),
                    "list_files" => {
                        let (default_depth, max_cap, max_entries) =
                            if is_api { (3, 10, 200) } else { (4, 8, 500) };
                        super::list_files_sync(
                            &workspace,
                            access,
                            &input,
                            default_depth,
                            max_cap,
                            max_entries,
                            is_api,
                            is_api,
                        )
                        .map(|(entries, truncated)| BuiltinOutput::ListFiles { entries, truncated })
                    }
                    _ => super::grep_search_sync(
                        &workspace,
                        access,
                        &input,
                        if is_api {
                            GrepOpts {
                                default_max_matches: 100,
                                max_matches_cap: 100,
                                max_output_bytes: Some(64 * 1024),
                                rel_to_workspace: false,
                                clip_bytes: 500,
                                skip_node_modules_target: true,
                                skip_all_symlinks: true,
                                strict_utf8: true,
                            }
                        } else {
                            GrepOpts {
                                default_max_matches: 50,
                                max_matches_cap: 200,
                                max_output_bytes: None,
                                rel_to_workspace: true,
                                clip_bytes: 512,
                                skip_node_modules_target: false,
                                skip_all_symlinks: false,
                                strict_utf8: false,
                            }
                        },
                    )
                    .map(|(matches, truncated)| BuiltinOutput::Grep { matches, truncated }),
                })
                .await
                .unwrap_or_else(|_| Err(format!("{name} task failed")))
            }
            "fetch_url" | "web_search" => {
                super::run_web_tool(name, input, self.access, self.offline_commands)
                    .await
                    .map(BuiltinOutput::Web)
            }
            "spawn_subagent" => {
                if self.subagent_depth > 0 {
                    Err("spawn_subagent is not allowed inside a subagent".into())
                } else {
                    Err("spawn_subagent requires an active bridge runtime".into())
                }
            }
            "write_file" => {
                super::write_file_sync(&self.workspace, self.access, input, &self.local.files)
                    .map(|(path, bytes)| BuiltinOutput::WriteFile { path, bytes })
            }
            "edit_file" => super::edit_file_sync(
                &self.workspace,
                self.access,
                input,
                &self.local.files,
                is_api,
            )
            .map(|(path, replacements)| BuiltinOutput::EditFile { path, replacements }),
            "run_command" => super::run_command_raw(
                &self.workspace,
                self.access,
                self.offline_commands,
                input,
                &self.local,
                is_api,
            )
            .await
            .map(BuiltinOutput::Command),
            _ => Err(format!("Unknown tool: {name}")),
        }
    }
}

/// Shared 5-stage `spawn_subagent` depth, per-turn call, per-run call, and per-run task quota guard.
#[derive(Default)]
pub(crate) struct SubagentQuota {
    calls_total: usize,
    tasks_total: usize,
    calls_this_turn: usize,
}

impl SubagentQuota {
    pub(crate) fn begin_turn(&mut self) {
        self.calls_this_turn = 0;
    }

    pub(crate) fn authorize(
        &mut self,
        no_builtin_tools: bool,
        subagent_depth: u8,
        input: &Value,
    ) -> Result<Vec<SubagentTask>, String> {
        if no_builtin_tools {
            return Err("Built-in tool spawn_subagent is disabled".into());
        }
        if subagent_depth > 0 {
            return Err("spawn_subagent is not allowed inside a subagent".into());
        }
        if self.calls_this_turn >= bridge_extras::SUBAGENT_MAX_CALLS_PER_TURN {
            return Err(format!(
                "At most {} spawn_subagent call is allowed per assistant turn. Combine independent research tasks into a single spawn_subagent call using the 'tasks' array (up to {} tasks).",
                bridge_extras::SUBAGENT_MAX_CALLS_PER_TURN,
                bridge_extras::SUBAGENT_MAX_TASKS
            ));
        }
        if self.calls_total >= bridge_extras::SUBAGENT_MAX_CALLS_PER_RUN {
            return Err(format!(
                "Per-run spawn_subagent limit reached ({} calls max per run).",
                bridge_extras::SUBAGENT_MAX_CALLS_PER_RUN
            ));
        }
        let tasks = bridge_extras::parse_subagent_tasks(input)?;
        if self.tasks_total.saturating_add(tasks.len()) > bridge_extras::SUBAGENT_MAX_TASKS_PER_RUN
        {
            return Err(format!(
                "Per-run spawn_subagent task budget exceeded ({} used + {} requested > {} max tasks per run).",
                self.tasks_total,
                tasks.len(),
                bridge_extras::SUBAGENT_MAX_TASKS_PER_RUN
            ));
        }
        self.calls_this_turn += 1;
        self.calls_total += 1;
        self.tasks_total += tasks.len();
        Ok(tasks)
    }
}

// ============================================================================
// Shared `Turn` / `Step` model, session I/O, and 2-pass compaction engine
// ============================================================================

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
struct SessionFile<T = Vec<Turn>> {
    version: u32,
    turns: T,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct Turn {
    pub(crate) user: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) attachments: Vec<String>,
    pub(crate) steps: Vec<Step>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct Step {
    pub(crate) assistant: Vec<ContentBlock>,
    #[serde(default)]
    pub(crate) tool_results: Vec<ToolResultBlock>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum ContentBlock {
    Thinking {
        thinking: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
    },
    Text {
        text: String,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct ToolResultBlock {
    pub(crate) tool_use_id: String,
    pub(crate) content: String,
    pub(crate) is_error: bool,
}

pub(crate) enum CallError {
    Interrupted(String),
    ContextLength(String),
    NotFound(String),
    Other(String),
}

impl CallError {
    pub(crate) fn into_message(self) -> String {
        match self {
            Self::ContextLength(msg)
            | Self::Interrupted(msg)
            | Self::NotFound(msg)
            | Self::Other(msg) => msg,
        }
    }
}

impl From<String> for CallError {
    fn from(msg: String) -> Self {
        Self::Other(msg)
    }
}

impl From<&str> for CallError {
    fn from(msg: &str) -> Self {
        Self::Other(msg.to_owned())
    }
}

#[derive(Default)]
pub(crate) struct StepOutcome<U> {
    pub(crate) blocks: Vec<ContentBlock>,
    pub(crate) usage: U,
    pub(crate) malformed_tools: BTreeMap<String, String>,
    /// The reply stopped at the output limit: its last tool input may be cut, and a final text
    /// answer is marked with `stop_reason: "max_tokens"` on the run's result.
    pub(crate) truncated: bool,
}

impl<U> StepOutcome<U> {
    pub(crate) fn tool(&mut self, id: String, name: String, raw: &str, initial: Option<Value>) {
        let parsed = if raw.trim().is_empty() {
            Ok(initial.unwrap_or_else(|| json!({})))
        } else {
            serde_json::from_str::<Value>(raw)
        };
        let input = match parsed {
            Ok(value) if value.is_object() => value,
            other => {
                let reason = match other {
                    Ok(_) => format!("Invalid tool arguments for '{name}': expected a JSON object"),
                    Err(_) if self.truncated => "Output limit reached before the tool input \
                        finished; write it in smaller parts."
                        .to_owned(),
                    Err(err) => format!("Invalid JSON arguments for tool '{name}': {err}"),
                };
                self.malformed_tools.insert(id.clone(), reason);
                json!({})
            }
        };
        self.blocks.push(ContentBlock::ToolUse { id, name, input });
    }

    pub(crate) fn checked(self) -> Result<Self, CallError> {
        if self.blocks.len() > 1 {
            let mut ids = HashSet::new();
            for block in &self.blocks {
                if let ContentBlock::ToolUse { id, .. } = block {
                    if !ids.insert(id) {
                        return Err(CallError::Other("API Error: duplicate tool call ID".into()));
                    }
                }
            }
        }
        Ok(self)
    }
}

pub(crate) fn assistant_event_blocks(blocks: &[ContentBlock]) -> Vec<Value> {
    blocks
        .iter()
        .map(|b| match b {
            ContentBlock::Thinking {
                thinking,
                signature,
            } => {
                let mut obj = json!({"type": "thinking", "thinking": thinking});
                if let Some(sig) = signature {
                    obj["signature"] = json!(sig);
                }
                obj
            }
            ContentBlock::Text { text } => json!({"type": "text", "text": text}),
            ContentBlock::ToolUse { id, name, input } => json!({
                "type": "tool_use",
                "id": id,
                "name": name,
                "input": input,
            }),
        })
        .collect()
}

pub(crate) fn load_turn_session(dir: Option<&Path>, id: &str) -> Result<Vec<Turn>, String> {
    let saved: SessionFile = bridge_extras::read_session(dir.ok_or(NO_HISTORY)?, id)?;
    if saved.version != 1
        || saved.turns.is_empty()
        || saved.turns.iter().any(|t| t.steps.is_empty())
    {
        return Err(NO_HISTORY.into());
    }
    Ok(saved.turns)
}

pub(crate) fn save_turn_session(
    dir: Option<&Path>,
    id: &str,
    turns: &[Turn],
    max_saved_turns: usize,
) -> Result<(), String> {
    let Some(dir) = dir else { return Ok(()) };
    let mut turns = std::borrow::Cow::Borrowed(turns);
    if turns.len() > max_saved_turns {
        fold_saved_turns(turns.to_mut(), max_saved_turns / 2);
    }
    let turns = &*turns;
    bridge_extras::persist_session(dir, id, &SessionFile { version: 1, turns })
}

/// Folds all but the newest `keep` turns into one leading summary turn, so the saved prefix
/// changes once per fold instead of on every turn. Memory notes are sent once per session, so
/// the newest of each kind stays whole in the summary. Kept thinking was signed against the
/// old prefix, so it is dropped from every step that has other content.
/// Known limit: only memory notes stay whole; other once-per-session notes shrink to the
/// summary's 1 KB snippets, as in the in-loop fold.
fn fold_saved_turns(turns: &mut Vec<Turn>, keep: usize) {
    let mut split = turns.len() - keep;
    if is_steps_continue_turn(&turns[split]) {
        split -= 1;
    }
    let notes = lift_notes(
        turns[..split]
            .iter_mut()
            .rev()
            .filter(|turn| !is_steps_continue_turn(turn))
            .map(|turn| &mut turn.user),
    );
    let mut summary = summarize_folded_turns_inner(&turns[..split]);
    summary.user.push_str(&notes);
    turns.splice(..split, [summary]);
    for step in turns[1..].iter_mut().flat_map(|turn| &mut turn.steps) {
        if step
            .assistant
            .iter()
            .any(|b| !matches!(b, ContentBlock::Thinking { .. }))
        {
            step.assistant
                .retain(|b| !matches!(b, ContentBlock::Thinking { .. }));
        }
    }
}

/// `fold_saved_turns` for Gemini `contents`: everything before the newest `keep` real user
/// turns becomes one summary pair. Gemini checks thought signatures only in the current turn,
/// so kept entries stay as they are.
pub(crate) fn fold_saved_gemini_contents(contents: &mut Vec<Value>, keep: usize) {
    let Some(split) = (0..contents.len())
        .rev()
        .filter(|&i| is_real_gemini_user_turn(&contents[i]))
        .nth(keep - 1)
    else {
        return;
    };
    let notes = lift_notes(
        contents[..split]
            .iter_mut()
            .rev()
            .filter(|entry| is_real_gemini_user_turn(entry))
            .filter_map(|entry| match entry.pointer_mut("/parts/0/text")? {
                Value::String(text) => Some(text),
                _ => None,
            }),
    );
    let (user, model) = summarize_gemini_prefix(&contents[..split]);
    contents.splice(
        ..split,
        [
            json!({"role": "user", "parts": [{"text": user + &notes}]}),
            json!({"role": "model", "parts": [{"text": model}]}),
        ],
    );
}

/// Takes the newest generated note of each kind out of `prompts` (newest first) for a fold
/// summary, on lines of its own so that the next fold lifts it again.
fn lift_notes<'a>(prompts: impl Iterator<Item = &'a mut String>) -> String {
    let mut notes = String::new();
    crate::memory::compact_notes(std::iter::once(&mut notes).chain(prompts.map(|p| &mut *p)));
    if !notes.is_empty() {
        notes.insert(0, '\n');
    }
    notes
}

fn is_summary_turn(turn: &Turn) -> bool {
    turn.user.starts_with(COMPACT_SUMMARY_PREFIX)
}

fn is_steps_continue_turn(turn: &Turn) -> bool {
    turn.user == COMPACT_STEPS_CONTINUE
}

#[cfg(test)]
pub(crate) fn step_summary_text(step: &Step) -> Option<&str> {
    step_summary_text_inner(step)
}

fn step_summary_text_inner(step: &Step) -> Option<&str> {
    match step.assistant.as_slice() {
        [ContentBlock::Text { text }]
            if step.tool_results.is_empty() && text.starts_with(COMPACT_STEP_SUMMARY_PREFIX) =>
        {
            Some(text)
        }
        _ => None,
    }
}

/// Providers bill an image by its pixels and scale a large one down, to about 1,600 tokens on
/// Claude, so its encoded size says little. The byte estimate counts three bytes per token.
/// Known limit: Gemini's in-loop estimate still counts `inlineData` by its encoded size.
const INLINE_IMAGE_BYTES: usize = 1_600 * 3;

fn estimate_attachments_bytes(active_attachments: &[InlineAttachment]) -> usize {
    active_attachments
        .iter()
        .map(|a| {
            let data = if a.kind == bridge_extras::AttachmentKind::Image {
                INLINE_IMAGE_BYTES
            } else {
                a.base64_data.len()
            };
            data.saturating_add(a.filename.len())
                .saturating_add(a.mime_type.len())
                .saturating_add(64)
        })
        .fold(0usize, usize::saturating_add)
}

pub(crate) fn estimate_turns_bytes(
    turns: &[Turn],
    system_bytes: usize,
    active_attachments: &[InlineAttachment],
) -> usize {
    let mut total = system_bytes.saturating_add(estimate_attachments_bytes(active_attachments));
    for turn in turns {
        total = total.saturating_add(turn.user.len());
        for att in &turn.attachments {
            total = total.saturating_add(att.len().saturating_add(16));
        }
        for step in &turn.steps {
            for block in &step.assistant {
                match block {
                    ContentBlock::Thinking {
                        thinking,
                        signature,
                    } => {
                        total = total.saturating_add(thinking.len());
                        if let Some(sig) = signature {
                            total = total.saturating_add(sig.len());
                        }
                    }
                    ContentBlock::Text { text } => {
                        total = total.saturating_add(text.len());
                    }
                    ContentBlock::ToolUse { id, name, input } => {
                        total = total
                            .saturating_add(id.len())
                            .saturating_add(name.len())
                            .saturating_add(input.to_string().len());
                    }
                }
            }
            for r in &step.tool_results {
                total = total
                    .saturating_add(r.tool_use_id.len())
                    .saturating_add(r.content.len());
            }
        }
    }
    total
}

fn append_folded_steps(summary: &mut String, steps: &[Step], turn: Option<usize>) {
    use std::fmt::Write;
    let mut tools = Vec::new();
    let mut last_text = "";
    for block in steps.iter().flat_map(|s| &s.assistant) {
        match block {
            ContentBlock::Text { text } => {
                let text = text.trim();
                if !text.is_empty() {
                    last_text = text;
                }
            }
            ContentBlock::ToolUse { name, .. } => remember_tool_name(&mut tools, name),
            ContentBlock::Thinking { .. } => {}
        }
    }
    if tools.is_empty() && last_text.is_empty() {
        return;
    }
    if !summary.is_empty() {
        summary.push('\n');
    }
    if let Some(number) = turn {
        let _ = write!(summary, "- Turn {number} assistant: ");
    } else {
        summary.push_str("- Step: ");
    }
    if !tools.is_empty() {
        let _ = write!(summary, "[tools: {}]", tools.join(", "));
        if turn.is_none() {
            let errors = steps
                .iter()
                .flat_map(|s| &s.tool_results)
                .filter(|r| r.is_error)
                .count();
            if errors > 0 {
                let _ = write!(summary, " ({errors} error)");
            }
        }
        if turn.is_some() || !last_text.is_empty() {
            summary.push(' ');
        }
    }
    summary.push_str(utf8_prefix(
        last_text,
        if turn.is_some() { 300 } else { 240 },
    ));
    for step in steps {
        for result in step.tool_results.iter().filter(|r| !r.is_error) {
            progress::observation(summary, &result.content);
        }
    }
}

fn latest_plan<'a>(steps: impl DoubleEndedIterator<Item = &'a Step>) -> Option<Value> {
    steps
        .flat_map(|s| &s.assistant)
        .rev()
        .find_map(|block| match block {
            ContentBlock::ToolUse { name, input, .. } => {
                crate::bot_workbench::reported_plan(name, input)
            }
            _ => None,
        })
}

fn compose_conversation_summary(
    prev_user: Option<&str>,
    prev_model: Option<&str>,
    plan: Option<Value>,
    fill: impl FnOnce(&mut String, &mut String),
) -> (String, String) {
    let (mut user, mut model) = start_conversation_summary(prev_user, prev_model);
    fill(&mut user, &mut model);
    progress::pin_plan(&mut model, plan);
    finish_conversation_summary(user, model)
}

fn compose_step_summary(
    existing_summary: Option<&str>,
    max_bytes: usize,
    plan: Option<Value>,
    fill: impl FnOnce(&mut String),
) -> String {
    let mut summary = start_summary(COMPACT_STEP_SUMMARY_PREFIX, existing_summary);
    fill(&mut summary);
    progress::pin_plan(&mut summary, plan);
    finish_summary(summary, COMPACT_STEP_SUMMARY_PREFIX, max_bytes)
}

#[cfg(test)]
pub(crate) fn summarize_folded_turns(folded: &[Turn]) -> Turn {
    summarize_folded_turns_inner(folded)
}

fn summarize_folded_turns_inner(folded: &[Turn]) -> Turn {
    use std::fmt::Write;
    let (prev_user, prev_assistant, turns) = match folded {
        [prev, rest @ ..] if is_summary_turn(prev) => {
            let assistant = match prev.steps.first().and_then(|s| s.assistant.first()) {
                Some(ContentBlock::Text { text }) => Some(text.as_str()),
                _ => None,
            };
            (Some(prev.user.as_str()), assistant, rest)
        }
        _ => (None, None, folded),
    };
    let (user, text) = compose_conversation_summary(
        prev_user,
        prev_assistant,
        latest_plan(turns.iter().flat_map(|turn| &turn.steps)),
        |user, assistant| {
            for (idx, turn) in turns.iter().enumerate() {
                let number = idx + 1;
                if !is_steps_continue_turn(turn) {
                    let snippet = bridge_extras::compact_tool_output(turn.user.trim(), 1024);
                    if !snippet.is_empty() {
                        let _ = write!(user, "\n- Turn {number} user: {snippet}");
                    }
                }
                append_folded_steps(assistant, &turn.steps, Some(number));
            }
        },
    );
    Turn {
        user,
        attachments: Vec::new(),
        steps: vec![Step {
            assistant: vec![ContentBlock::Text { text }],
            tool_results: Vec::new(),
        }],
    }
}

#[cfg(test)]
pub(crate) fn summarize_folded_steps(steps: &[Step], existing_summary: Option<&str>) -> String {
    summarize_folded_steps_inner(steps, existing_summary)
}

fn summarize_folded_steps_inner(steps: &[Step], existing_summary: Option<&str>) -> String {
    compose_step_summary(
        existing_summary,
        COMPACT_SUMMARY_MAX_BYTES / 2,
        latest_plan(steps.iter()),
        |summary| {
            for step in steps {
                append_folded_steps(summary, std::slice::from_ref(step), None);
            }
        },
    )
}

/// Automatic in-loop context window compaction for `Turn`/`Step` histories.
pub(crate) fn compact_turns_for_budget(
    turns: &mut Vec<Turn>,
    system_bytes: usize,
    active_attachments: &[InlineAttachment],
    budget_tokens: u64,
) -> bool {
    compact_turns_inner(
        turns,
        system_bytes,
        active_attachments,
        budget_tokens,
        false,
    )
}

/// Aggressive single-shot compaction triggered reactively on HTTP 400 context-length errors.
pub(crate) fn compact_turns_emergency(
    turns: &mut Vec<Turn>,
    system_bytes: usize,
    active_attachments: &[InlineAttachment],
) -> bool {
    compact_turns_inner(turns, system_bytes, active_attachments, 0, true)
}

fn compact_turns_inner(
    turns: &mut Vec<Turn>,
    system_bytes: usize,
    active_attachments: &[InlineAttachment],
    budget_tokens: u64,
    emergency: bool,
) -> bool {
    if turns.is_empty()
        || !super::should_start_compaction(
            estimate_turns_bytes(turns, system_bytes, active_attachments),
            budget_tokens,
            emergency,
        )
    {
        return false;
    }

    let mut compacted = crate::memory::compact_notes(
        turns
            .iter_mut()
            .rev()
            .filter(|turn| !is_steps_continue_turn(turn))
            .map(|turn| &mut turn.user),
    );
    let turn_count = turns.len();
    let keep_recent_steps = if emergency { 1 } else { 2 };

    for (t_idx, turn) in turns.iter_mut().enumerate() {
        let is_current = t_idx + 1 == turn_count;
        let compact_step_limit = if is_current {
            turn.steps.len().saturating_sub(keep_recent_steps)
        } else {
            turn.steps.len()
        };
        for step in &mut turn.steps[..compact_step_limit] {
            for r in &mut step.tool_results {
                if !r.content.starts_with("[compacted earlier tool result (")
                    && r.content.len() > super::COMPACT_TOOL_RESULT_THRESHOLD_BYTES
                {
                    let orig_len = r.content.len();
                    let excerpt = progress::excerpt(&r.content);
                    r.content = format!(
                        "[compacted earlier tool result ({orig_len} bytes): {excerpt} ...]"
                    );
                    compacted = true;
                }
            }
            for block in &mut step.assistant {
                if let ContentBlock::ToolUse { name, input, .. } = block {
                    if input.get("_compacted").and_then(Value::as_bool) != Some(true) {
                        let serialized = input.to_string();
                        if serialized.len() > COMPACT_TOOL_INPUT_THRESHOLD_BYTES {
                            if let Some(plan) = crate::bot_workbench::reported_plan(name, input) {
                                let field = if input["todos"].is_array() {
                                    "todos"
                                } else {
                                    "steps"
                                };
                                let short = json!({(field):plan["steps"]});
                                if *input != short {
                                    *input = short;
                                    compacted = true;
                                }
                                continue;
                            }
                            let excerpt =
                                utf8_prefix(&serialized, COMPACT_TOOL_RESULT_EXCERPT_BYTES);
                            let mut obj = serde_json::Map::new();
                            obj.insert("_compacted".into(), json!(true));
                            obj.insert("original_bytes".into(), json!(serialized.len()));
                            if let Some(path) = input.get("path").and_then(Value::as_str) {
                                obj.insert("path".into(), json!(utf8_prefix(path, 200)));
                            }
                            obj.insert("excerpt".into(), json!(excerpt));
                            *input = Value::Object(obj);
                            compacted = true;
                        }
                    }
                }
            }
            let has_non_thinking = step
                .assistant
                .iter()
                .any(|b| !matches!(b, ContentBlock::Thinking { .. }));
            if has_non_thinking {
                let before = step.assistant.len();
                step.assistant
                    .retain(|b| !matches!(b, ContentBlock::Thinking { .. }));
                if step.assistant.len() < before {
                    compacted = true;
                }
            }
        }
    }

    let over_pass2 = |ts: &[Turn]| -> bool {
        super::exceeds_pass2_budget(
            estimate_turns_bytes(ts, system_bytes, active_attachments),
            budget_tokens,
            emergency,
        )
    };

    if !over_pass2(turns) {
        return compacted;
    }
    let keep_turns = if emergency && !turns.last().is_some_and(is_steps_continue_turn) {
        1
    } else {
        2
    };
    let fold_end = turns.len().saturating_sub(keep_turns);
    if fold_end > 1 || (fold_end == 1 && !is_summary_turn(&turns[0])) {
        let summary_turn = summarize_folded_turns_inner(&turns[..fold_end]);
        if fold_end > 1
            || estimate_turns_bytes(std::slice::from_ref(&summary_turn), 0, &[])
                < estimate_turns_bytes(&turns[..1], 0, &[])
        {
            turns.splice(0..fold_end, std::iter::once(summary_turn));
            compacted = true;
            if !over_pass2(turns) {
                return true;
            }
        }
    }

    let previous = match turns.as_slice() {
        [.., head, tail] if is_steps_continue_turn(tail) => {
            head.steps.first().and_then(step_summary_text_inner)
        }
        _ => None,
    };
    let active = turns.len() - 1;
    let steps = &turns[active].steps;
    let minimum = if emergency || previous.is_some() {
        keep_recent_steps + 1
    } else {
        5
    };
    if steps.len() < minimum {
        return compacted;
    }
    let fold_count = steps.len() - keep_recent_steps;
    let text = summarize_folded_steps_inner(&steps[..fold_count], previous);
    let summary = Step {
        assistant: vec![ContentBlock::Text { text }],
        tool_results: Vec::new(),
    };
    if previous.is_some() {
        turns[active - 1].steps[0] = summary;
        turns[active].steps.drain(..fold_count);
    } else {
        let remaining = turns[active].steps.split_off(fold_count);
        turns[active].steps = vec![summary];
        turns.push(Turn {
            user: COMPACT_STEPS_CONTINUE.to_owned(),
            attachments: Vec::new(),
            steps: remaining,
        });
    }
    true
}

// ============================================================================
// Alternating `contents` (`user` / `model` parts with `thoughtSignature` &
// `functionCall`/`functionResponse` pairing) compaction on the shared pipeline
// ============================================================================

pub(crate) fn gemini_entry_first_text(entry: &Value) -> Option<&str> {
    entry
        .get("parts")
        .and_then(Value::as_array)?
        .iter()
        .find_map(|p| {
            if p["thought"] == true {
                None
            } else {
                p.get("text").and_then(Value::as_str)
            }
        })
}

fn is_plain_gemini_user_turn(entry: &Value) -> bool {
    entry["role"] == "user"
        && !entry["parts"]
            .as_array()
            .is_some_and(|parts| parts.iter().any(|p| p.get("functionResponse").is_some()))
}

pub(crate) fn is_gemini_compacted_summary_entry(entry: &Value) -> bool {
    entry["role"] == "user"
        && gemini_entry_first_text(entry).is_some_and(|t| t.starts_with(COMPACT_SUMMARY_PREFIX))
}

pub(crate) fn is_gemini_tool_steps_summary_entry(entry: &Value) -> bool {
    entry["role"] == "model"
        && gemini_entry_first_text(entry)
            .is_some_and(|t| t.starts_with(COMPACT_STEP_SUMMARY_PREFIX))
}

pub(crate) fn is_gemini_tool_steps_continue_entry(entry: &Value) -> bool {
    entry["role"] == "user" && gemini_entry_first_text(entry) == Some(COMPACT_STEPS_CONTINUE)
}

pub(crate) fn is_real_gemini_user_turn(entry: &Value) -> bool {
    is_plain_gemini_user_turn(entry) && !is_gemini_tool_steps_continue_entry(entry)
}

fn append_gemini_entries(entries: &[Value], summary: &mut String, mut model: Option<&mut String>) {
    use std::fmt::Write;
    for entry in entries {
        if is_gemini_tool_steps_continue_entry(entry) {
            continue;
        }
        let Some(parts) = entry.get("parts").and_then(Value::as_array) else {
            continue;
        };
        let mut texts = Vec::new();
        let mut calls = Vec::new();
        let mut responses = Vec::new();
        for part in parts {
            if part["thought"] == true {
                continue;
            }
            if let Some(text) = part.get("text").and_then(Value::as_str) {
                let text = text.trim();
                if !text.is_empty() {
                    texts.push(bridge_extras::compact_tool_output(
                        text,
                        if entry["role"] == "user" { 1024 } else { 240 },
                    ));
                }
            } else if let Some(name) = part.pointer("/functionCall/name").and_then(Value::as_str) {
                remember_tool_name(&mut calls, name);
            } else if let Some(name) = part
                .pointer("/functionResponse/name")
                .and_then(Value::as_str)
            {
                remember_tool_name(&mut responses, name);
            }
        }
        if entry["role"] == "user" {
            if model.is_some() && !texts.is_empty() {
                let _ = write!(summary, "\n- User: {}", texts.join(" "));
            } else if !responses.is_empty() {
                let summary = model.as_deref_mut().unwrap_or(summary);
                let _ = write!(summary, "\n- Tool results: {}", responses.join(", "));
                for result in parts
                    .iter()
                    .filter_map(|p| p.pointer("/functionResponse/response"))
                {
                    if result["compacted"] == true {
                        progress::observation(summary, result["excerpt"].as_str().unwrap_or(""));
                    } else if result.get("error").is_none() {
                        progress::observation(summary, &progress::without_hint(result));
                    }
                }
            }
        } else if entry["role"] == "model" && (!calls.is_empty() || !texts.is_empty()) {
            let out = if let Some(out) = model.as_deref_mut() {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str("- Model: ");
                out
            } else {
                summary.push_str("\n- Step: ");
                &mut *summary
            };
            if !calls.is_empty() {
                let _ = write!(out, "[calls: {}] ", calls.join(", "));
            }
            out.push_str(&texts.join(" "));
        }
    }
}

fn latest_gemini_plan(entries: &[Value]) -> Option<Value> {
    entries
        .iter()
        .rev()
        .filter(|e| e["role"] == "model")
        .find_map(|e| {
            e["parts"]
                .as_array()?
                .iter()
                .rev()
                .filter(|p| p["thought"] != true)
                .find_map(|p| {
                    let call = &p["functionCall"];
                    crate::bot_workbench::reported_plan(call["name"].as_str()?, &call["args"])
                })
        })
}

pub(crate) fn summarize_gemini_prefix(prefix: &[Value]) -> (String, String) {
    let (prev_user, prev_model, entries) = match prefix {
        [user, model, rest @ ..] if is_gemini_compacted_summary_entry(user) => (
            gemini_entry_first_text(user),
            gemini_entry_first_text(model),
            rest,
        ),
        _ => (None, None, prefix),
    };
    compose_conversation_summary(
        prev_user,
        prev_model,
        latest_gemini_plan(entries),
        |user, model| append_gemini_entries(entries, user, Some(model)),
    )
}

pub(crate) fn summarize_gemini_tool_steps(
    entries: &[Value],
    existing_summary: Option<&str>,
) -> String {
    compose_step_summary(
        existing_summary,
        COMPACT_SUMMARY_MAX_BYTES,
        latest_gemini_plan(entries),
        |summary| append_gemini_entries(entries, summary, None),
    )
}

#[cfg(test)]
pub(crate) fn compact_gemini_contents_for_budget(
    contents: &mut Vec<Value>,
    budget_tokens: u64,
) -> bool {
    compact_gemini_contents_inner(contents, budget_tokens, 0, false)
}

pub(crate) fn compact_gemini_contents_emergency(contents: &mut Vec<Value>) -> bool {
    compact_gemini_contents_inner(contents, 0, 0, true)
}

pub(crate) fn compact_gemini_contents_inner(
    contents: &mut Vec<Value>,
    budget_tokens: u64,
    declaration_bytes: usize,
    emergency: bool,
) -> bool {
    let estimate = |entries: &[Value]| {
        declaration_bytes.saturating_add(bridge_extras::json_entries_bytes(entries))
    };
    if contents.is_empty()
        || !super::should_start_compaction(estimate(contents), budget_tokens, emergency)
    {
        return false;
    }

    let mut compacted = crate::memory::compact_notes(
        contents
            .iter_mut()
            .rev()
            .filter(|entry| is_real_gemini_user_turn(entry))
            .filter_map(|entry| match entry.pointer_mut("/parts/0/text")? {
                Value::String(s) => Some(s),
                _ => None,
            }),
    );
    let keep_tail = if emergency { 2 } else { 4 };

    // Pass 1: Compact older `functionResponse.response` payloads (> 600 bytes) while keeping
    // the latest `keep_tail` entries (and their `thoughtSignature`s) verbatim.
    let compact_limit = contents.len().saturating_sub(keep_tail);
    for entry in &mut contents[..compact_limit] {
        let Some(parts) = entry.get_mut("parts").and_then(Value::as_array_mut) else {
            continue;
        };
        for part in parts {
            let Some(resp) = part
                .get_mut("functionResponse")
                .and_then(Value::as_object_mut)
                .and_then(|fr| fr.get_mut("response"))
            else {
                continue;
            };
            if resp.get("compacted").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let serialized = resp.to_string();
            if serialized.len() > super::COMPACT_TOOL_RESULT_THRESHOLD_BYTES {
                *resp = json!({
                    "compacted": true,
                    "original_bytes": serialized.len(),
                    "excerpt": progress::excerpt(&progress::without_hint(resp)),
                });
                compacted = true;
            }
        }
    }

    let over_pass2 = |entries: &[Value]| {
        super::exceeds_pass2_budget(estimate(entries), budget_tokens, emergency)
    };
    if contents.len() <= keep_tail + 2 || !over_pass2(contents) {
        return compacted;
    }

    // Pass 2A: Fold completed turns when another real user turn exists.
    let real_users: Vec<_> = (0..contents.len())
        .filter(|&i| is_real_gemini_user_turn(&contents[i]))
        .collect();
    if real_users.len() >= 2 {
        let min_split = if is_gemini_compacted_summary_entry(&contents[0]) {
            3
        } else {
            2
        };
        let max_split = contents.len() - keep_tail;
        if let Some(&split) = real_users
            .iter()
            .rfind(|&&i| (min_split..=max_split).contains(&i))
        {
            let (user, model) = summarize_gemini_prefix(&contents[..split]);
            let replacement = [
                json!({"role": "user", "parts": [{"text": user}]}),
                json!({"role": "model", "parts": [{"text": model}]}),
            ];
            if split > 2
                || bridge_extras::json_entries_bytes(&replacement).saturating_add(256)
                    < bridge_extras::json_entries_bytes(&contents[..split])
            {
                contents.splice(..split, replacement);
                compacted = true;
                if !over_pass2(contents) {
                    return true;
                }
            }
        }
    }

    // Pass 2B: Fold middle paired tool steps while preserving the active prompt & attachments
    // plus the latest paired `(model functionCall, user functionResponse)` steps.
    if !emergency && contents.len() <= 6 {
        return compacted;
    }
    let active = contents
        .iter()
        .rposition(is_real_gemini_user_turn)
        .unwrap_or(0);
    let start = active + 1;
    let (steps_start, previous) = match &contents[start..] {
        [summary, continuation, ..]
            if is_gemini_tool_steps_summary_entry(summary)
                && is_gemini_tool_steps_continue_entry(continuation) =>
        {
            (start + 2, gemini_entry_first_text(summary))
        }
        _ => (start, None),
    };
    let max_split = contents.len() - keep_tail;
    if let Some(split) = (steps_start + 2..=max_split)
        .rev()
        .find(|&i| contents[i]["role"] == "model" && contents[i - 1]["role"] == "user")
    {
        let summary = summarize_gemini_tool_steps(&contents[steps_start..split], previous);
        let replacement = [
            json!({"role": "model", "parts": [{"text": summary}]}),
            json!({"role": "user", "parts": [{"text": COMPACT_STEPS_CONTINUE}]}),
        ];
        if split - start > 2
            || bridge_extras::json_entries_bytes(&replacement)
                < bridge_extras::json_entries_bytes(&contents[start..split])
        {
            contents.splice(start..split, replacement);
            compacted = true;
        }
    }

    compacted
}

// ============================================================================
// Shared ProviderAdapter & agentic turn-loop driver
// ============================================================================

pub(crate) type LocalBoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;
pub(crate) type ModelStepFuture<'a, H> = LocalBoxFuture<'a, Result<AdapterStep<H>, CallError>>;

pub(crate) trait EventSink {
    fn emit<'a>(&'a mut self, value: &'a Value) -> LocalBoxFuture<'a, Result<(), String>>;
}

pub(crate) struct AsyncWriterSink<'a, W>(pub(crate) &'a mut W);

impl<W: AsyncWrite + Unpin> EventSink for AsyncWriterSink<'_, W> {
    fn emit<'a>(&'a mut self, value: &'a Value) -> LocalBoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let mut bytes = value.to_string().into_bytes();
            bytes.push(b'\n');
            self.0
                .write_all(&bytes)
                .await
                .map_err(|e| format!("Failed to write output: {e}"))?;
            self.0
                .flush()
                .await
                .map_err(|e| format!("Failed to flush output: {e}"))
        })
    }
}

pub(crate) struct FnEventSink<'a>(pub(crate) &'a mut dyn FnMut(&Value) -> std::io::Result<()>);

impl EventSink for FnEventSink<'_> {
    fn emit<'a>(&'a mut self, value: &'a Value) -> LocalBoxFuture<'a, Result<(), String>> {
        let res = (self.0)(value).map_err(|e| e.to_string());
        Box::pin(async move { res })
    }
}

pub(crate) struct NoopEventSink;

impl EventSink for NoopEventSink {
    fn emit<'a>(&'a mut self, _value: &'a Value) -> LocalBoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

pub(crate) struct AdapterToolCall {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) input: Value,
    pub(crate) malformed_error: Option<String>,
}

pub(crate) struct AdapterToolReply<R> {
    pub(crate) display_content: String,
    pub(crate) is_error: bool,
    pub(crate) record: R,
}

impl AdapterToolReply<ToolResultBlock> {
    pub(crate) fn from_text(id: &str, content: String, is_error: bool) -> Self {
        Self {
            display_content: content.clone(),
            is_error,
            record: ToolResultBlock {
                tool_use_id: id.to_owned(),
                content,
                is_error,
            },
        }
    }
}

pub(crate) struct AdapterStep<H> {
    pub(crate) step_usage: Option<UsageTotals>,
    pub(crate) stream_error: Option<String>,
    pub(crate) step_text: String,
    pub(crate) assistant_message: Option<Value>,
    pub(crate) history_step: H,
    pub(crate) tool_calls: Vec<AdapterToolCall>,
    /// The reply stopped at the output limit ([`StepOutcome::truncated`]).
    pub(crate) truncated: bool,
}

pub(crate) struct LoopOpts {
    pub(crate) model: String,
    pub(crate) session_id: String,
    pub(crate) subagent_depth: u8,
    pub(crate) max_iterations: usize,
    pub(crate) persist_session: bool,
    pub(crate) no_builtin_tools: bool,
    pub(crate) can_follow_up: bool,
    pub(crate) api_bridge_init_flag: bool,
    pub(crate) usage_acc: Option<Arc<Mutex<UsageTotals>>>,
}

pub(crate) trait ProviderAdapter {
    type HistoryStep;
    type ToolRecord;
    type BatchReadOutput;

    fn compact_for_budget(&mut self, budget_tokens: u64);
    fn compact_emergency(&mut self) -> bool;

    fn call_model<'a>(
        &'a mut self,
        iteration: usize,
        suppress_stream: bool,
        model_call: &'a mut ModelCall,
        sink: &'a mut dyn EventSink,
    ) -> ModelStepFuture<'a, Self::HistoryStep>;

    fn format_call_error(&self, raw_err: &str) -> String;

    fn check_final_turn(
        &self,
        step: &AdapterStep<Self::HistoryStep>,
        final_text: &str,
    ) -> Result<(), (String, bool)>;

    fn record_final_step(&mut self, history_step: Self::HistoryStep);

    fn can_batch_builtin_read(&self, call: &AdapterToolCall) -> Option<String>;

    fn run_batch_builtin_read<'a>(
        &'a self,
        name: String,
        input: Value,
    ) -> LocalBoxFuture<'a, Self::BatchReadOutput>;

    fn finish_batch_read(
        &self,
        call: &AdapterToolCall,
        raw: Self::BatchReadOutput,
    ) -> AdapterToolReply<Self::ToolRecord>;

    fn is_builtin_subagent(&self, name: &str) -> bool;

    fn format_malformed_or_quota_error(
        &self,
        call: &AdapterToolCall,
        err: String,
        is_subagent: bool,
    ) -> AdapterToolReply<Self::ToolRecord>;

    fn run_subagents<'a>(
        &'a mut self,
        call: &'a AdapterToolCall,
        tasks: Vec<SubagentTask>,
    ) -> LocalBoxFuture<'a, (AdapterToolReply<Self::ToolRecord>, UsageTotals)>;

    fn execute_tool<'a>(
        &'a self,
        call: &'a AdapterToolCall,
    ) -> LocalBoxFuture<'a, AdapterToolReply<Self::ToolRecord>>;

    fn is_builtin_for_progress(&self, name: &str) -> bool;

    /// Adds `hint` to the last record only, never to the chat's tool output.
    fn record_tool_step(
        &mut self,
        history_step: Self::HistoryStep,
        records: Vec<Self::ToolRecord>,
        hint: Option<&'static str>,
    );

    fn user_tool_results_message(&self, result_blocks: Vec<Value>) -> Value;

    fn save_session_opt(&self, session_id: &str) -> Option<Result<(), String>>;

    fn try_follow_up<'a>(
        &'a mut self,
        session_id: &'a str,
    ) -> LocalBoxFuture<'a, Result<bool, String>>;

    fn scrub_final_text(&self, text: &str) -> String;

    fn max_turns_error(&self, max_iterations: usize, scrubbed_final: &str) -> (String, String);
}

pub(crate) async fn run_agent_turn_loop<A: ProviderAdapter>(
    adapter: &mut A,
    opts: LoopOpts,
    sink: &mut dyn EventSink,
) -> Result<String, String> {
    let api_bridge = opts.api_bridge_init_flag;
    let mut session_id = opts.session_id;
    let mut init = json!({
        "type": "system",
        "subtype": "init",
        "session_id": session_id,
        "model": opts.model,
        "step_follow_up": opts.persist_session && opts.can_follow_up,
    });
    if api_bridge {
        init["api_bridge"] = json!(true);
    }
    sink.emit(&init).await?;

    let mut total_usage = UsageTotals::default();
    let mut final_text = String::new();
    let context_budget = bridge_extras::model_context_budget_tokens(&opts.model);
    let mut quota = SubagentQuota::default();
    let mut progress = Progress::default();
    let mut checkpointed = false;

    for iteration in 0..opts.max_iterations {
        let mut model_call = ModelCall::start();
        adapter.compact_for_budget(context_budget);
        let mut emergency_compacted = false;
        let mut retried_stream = false;

        let step_res = loop {
            let mut noop = NoopEventSink;
            let active_sink: &mut dyn EventSink = if retried_stream {
                &mut noop
            } else {
                &mut *sink
            };
            let res = adapter
                .call_model(iteration, retried_stream, &mut model_call, active_sink)
                .await;
            match res {
                Ok(step) => break Ok(step),
                Err(CallError::ContextLength(err)) if !emergency_compacted => {
                    emergency_compacted = true;
                    if adapter.compact_emergency() {
                        continue;
                    }
                    break Err(err);
                }
                Err(CallError::Interrupted(_)) if !retried_stream => {
                    // The replay types nothing, so close the message the broken stream may
                    // have opened. The chat ignores a stop when no message is open.
                    sink.emit(&json!({"type": "stream_event", "event": {"type": "message_stop"}}))
                        .await?;
                    retried_stream = true;
                    continue;
                }
                Err(err) => break Err(err.into_message()),
            }
        };

        let step = match step_res {
            Ok(step) => step,
            Err(raw_err) => {
                let err_text = adapter.format_call_error(&raw_err);
                let _ = sink
                    .emit(&json!({
                        "type": "result",
                        "subtype": "error_during_execution",
                        "is_error": true,
                        "session_id": if checkpointed { session_id.as_str() } else { "" },
                        "result": err_text,
                        "runtime": model_call.metrics(None),
                        "usage": total_usage.to_json(api_bridge),
                    }))
                    .await;
                return Err(err_text);
            }
        };

        let runtime_usage = step.step_usage.map(|u| u.to_json(api_bridge));
        if let Some(u) = &step.step_usage {
            total_usage.add_from(u);
            if let Some(acc) = &opts.usage_acc {
                *acc.lock().unwrap() = total_usage;
            }
        }

        if let Some(raw_err) = &step.stream_error {
            let err_text = adapter.format_call_error(raw_err);
            let _ = sink
                .emit(&json!({
                    "type": "result",
                    "subtype": "error_during_execution",
                    "is_error": true,
                    "session_id": if checkpointed { session_id.as_str() } else { "" },
                    "result": err_text,
                    "runtime": model_call.metrics(runtime_usage),
                    "usage": total_usage.to_json(api_bridge),
                }))
                .await;
            return Err(err_text);
        }

        if !step.step_text.is_empty() {
            final_text = step.step_text.clone();
        }

        if let Some(msg) = &step.assistant_message {
            sink.emit(&json!({
                "type": "assistant",
                "runtime": model_call.metrics(runtime_usage.clone()),
                "message": msg,
            }))
            .await?;
        }

        if step.tool_calls.is_empty() {
            if let Err((err_text, include_runtime)) = adapter.check_final_turn(&step, &final_text) {
                let runtime_field = include_runtime.then(|| model_call.metrics(runtime_usage));
                let _ = sink
                    .emit(&json!({
                        "type": "result",
                        "subtype": "error_during_execution",
                        "is_error": true,
                        "session_id": if checkpointed { session_id.as_str() } else { "" },
                        "result": err_text,
                        "runtime": runtime_field,
                        "usage": total_usage.to_json(api_bridge),
                    }))
                    .await;
                return Err(err_text);
            }
            let cut = step.truncated;
            adapter.record_final_step(step.history_step);
            if opts.persist_session {
                if let Some(Err(error)) = adapter.save_session_opt(&session_id) {
                    eprintln!("{error}");
                    session_id.clear();
                }
            }
            let scrubbed_final = adapter.scrub_final_text(&final_text);
            let mut done = json!({
                "type": "result",
                "subtype": "success",
                "is_error": false,
                "session_id": session_id,
                "result": scrubbed_final,
                "usage": total_usage.to_json(api_bridge),
            });
            if cut {
                done["stop_reason"] = json!("max_tokens");
            }
            sink.emit(&done).await?;
            return Ok(scrubbed_final);
        }

        quota.begin_turn();
        let mut tool_records = Vec::with_capacity(step.tool_calls.len());
        let mut result_blocks = Vec::with_capacity(step.tool_calls.len());
        let mut reads = Vec::new().into_iter();

        for (index, call) in step.tool_calls.iter().enumerate() {
            if reads.len() == 0 {
                let batch = bridge_extras::independent_reads(&step.tool_calls[index..], |c| {
                    adapter.can_batch_builtin_read(c).map(|_| c.name.as_str())
                });
                let futs: Vec<_> = batch
                    .iter()
                    .map(|c| {
                        progress::timed(
                            adapter.run_batch_builtin_read(c.name.clone(), c.input.clone()),
                        )
                    })
                    .collect();
                reads = futures_util::future::join_all(futs).await.into_iter();
            }

            let started = Instant::now();
            let mut measured = None;
            let is_subagent = adapter.is_builtin_subagent(&call.name);
            let reply = if let Some((raw, elapsed)) = reads.next() {
                measured = Some(elapsed);
                adapter.finish_batch_read(call, raw)
            } else if let Some(parse_err) = &call.malformed_error {
                adapter.format_malformed_or_quota_error(call, parse_err.clone(), false)
            } else if is_subagent {
                match quota.authorize(opts.no_builtin_tools, opts.subagent_depth, &call.input) {
                    Err(err) => adapter.format_malformed_or_quota_error(call, err, true),
                    Ok(tasks) => {
                        let (reply, sub_usage) = adapter.run_subagents(call, tasks).await;
                        total_usage.add_from(&sub_usage);
                        if let Some(acc) = &opts.usage_acc {
                            *acc.lock().unwrap() = total_usage;
                        }
                        reply
                    }
                }
            } else {
                adapter.execute_tool(call).await
            };

            let duration = measured.unwrap_or_else(|| progress::elapsed_ms(started));
            progress.observe(
                &call.name,
                &call.input,
                &reply.display_content,
                reply.is_error,
                adapter.is_builtin_for_progress(&call.name),
            );
            result_blocks.push(json!({
                "type": "tool_result",
                "duration_ms": duration,
                "tool_use_id": call.id,
                "content": reply.display_content,
                "is_error": reply.is_error,
            }));
            tool_records.push(reply.record);
        }

        // The hint is saved with this round's results, not sent as system text,
        // so every request extends the cached prefix of the one before it.
        let stalled = progress.stalled();
        adapter.record_tool_step(step.history_step, tool_records, progress.hint);

        checkpointed = opts.persist_session
            && adapter
                .save_session_opt(&session_id)
                .is_some_and(|res| res.map_err(|error| eprintln!("{error}")).is_ok());

        sink.emit(&json!({
            "type": "user",
            "checkpoint_saved": checkpointed,
            "message": adapter.user_tool_results_message(result_blocks),
        }))
        .await?;

        if !stalled
            && iteration + 1 < opts.max_iterations
            && checkpointed
            && opts.can_follow_up
            && adapter.try_follow_up(&session_id).await?
        {
            progress = Progress::default();
        }

        if stalled || iteration + 1 == opts.max_iterations {
            let scrubbed_final = adapter.scrub_final_text(&final_text);
            let (event_result, err_msg) = if stalled {
                (progress::STOP.to_owned(), progress::STOP.to_owned())
            } else {
                adapter.max_turns_error(opts.max_iterations, &scrubbed_final)
            };
            let _ = sink
                .emit(&json!({
                    "type": "result",
                    "subtype": if stalled { "error_no_progress" } else { "error_max_turns" },
                    "is_error": true,
                    "session_id": if checkpointed { session_id.as_str() } else { "" },
                    "result": event_result,
                    "usage": total_usage.to_json(api_bridge),
                }))
                .await;
            return Err(err_msg);
        }
    }

    unreachable!("max_iterations >= 1 always exits inside loop")
}
