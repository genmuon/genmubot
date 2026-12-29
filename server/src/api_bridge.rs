//! Built-in direct HTTP API runtime for Anthropic Messages, OpenAI Chat Completions and Responses.
//!
//! Runs as `genmubot api-bridge ...` when an API-key vendor is configured without the
//! corresponding external CLI (`claude` / `codex`) installed. Personal CLI subscriptions
//! never use this module.

mod responses;

use crate::bridge_extras::progress::{self, ModelCall};
use crate::bridge_extras::{classify_reqwest_error, read_response_capped, zeroize_string};
#[cfg(test)]
use crate::bridge_extras::{
    is_sensitive_env_key, strip_sensitive_env, COMPACT_STEPS_CONTINUE, COMPACT_STEP_SUMMARY_PREFIX,
    COMPACT_SUMMARY_MAX_BYTES, COMPACT_SUMMARY_PREFIX,
};
use crate::bridge_shared::{
    self, assistant_event_blocks, compact_turns_emergency, extract_upstream_error_message,
    load_turn_session, read_bridge_launch, resolve_compaction_budget_tokens, run_agent_turn_loop,
    save_turn_session, scrub_with_env_secrets, scrub_with_secrets, truncate_utf8, AdapterStep,
    AdapterToolCall, AdapterToolReply, AsyncWriterSink, BridgeToolset, BuiltinOutput, CallError,
    ContentBlock, EventSink, LocalBoxFuture, LoopOpts, NoopEventSink, ProviderAdapter, SseDecoder,
    Step, StepOutcome, StreamBlockEmitter, ToolResultBlock, Turn, UsageTotals,
};
#[cfg(test)]
use crate::bridge_shared::{
    compact_turns_for_budget, estimate_turns_bytes, resolve_tool_path,
    scrub_with_secrets as scrub_text_with_secrets, step_summary_text, summarize_folded_steps,
    summarize_folded_turns, BridgeToolDef, ReadFileOpts, MAX_EDIT_FILE_BYTES, MAX_SSE_LINE_BYTES,
};
use crate::gemini_bridge::{self, AuthState as GeminiAuth, GeminiCompat, VendorKind};
use crate::runner::{valid_session_id, Access};
use crate::tool_proxy::ProxyConfig;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::io::AsyncWrite;
#[cfg(test)]
use tokio::process::Command;

pub const LAUNCH_ENVELOPE_PREFIX: &str = "GENMUBOT_API_LAUNCH_V1\n";

const MAX_ITERATIONS: usize = 40;
const MAX_SAVED_TURNS: usize = 80;
#[cfg(test)]
const MAX_FILE_READ_BYTES: usize = 64 * 1024;
#[cfg(test)]
const MAX_LINE_SCAN_BYTES: usize = 2 * 1024 * 1024;
const MAX_CMD_OUTPUT_BYTES: usize = 64 * 1024;
const MAX_MCP_RESULT_BYTES: usize = 64 * 1024;
const MAX_HTTP_ERROR_BODY_BYTES: usize = 64 * 1024;
const MAX_ERROR_MSG_BYTES: usize = 4096;
const STREAM_CHUNK_TIMEOUT: Duration = Duration::from_secs(300);
const DEFAULT_MAX_TOKENS: u64 = 16_384;
// Adaptive Claude counts its thinking against max_tokens. This leaves room for the answer.
const LONG_MAX_TOKENS: u64 = 64_000;
const SUBAGENT_MAX_TOKENS: u64 = 8_192;
const ANTHROPIC_VERSION: &str = "2023-06-01";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    Anthropic,
    OpenAi,
    Responses,
    Gemini,
}

impl Protocol {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Anthropic => "anthropic",
            Self::OpenAi => "openai",
            Self::Responses => "responses",
            Self::Gemini => "gemini",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "anthropic" => Some(Self::Anthropic),
            "openai" => Some(Self::OpenAi),
            "responses" => Some(Self::Responses),
            "gemini" => Some(Self::Gemini),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Config {
    pub(crate) protocol: Protocol,
    pub(crate) fallback_protocols: Vec<Protocol>,
    pub(crate) gemini_vendor: Option<VendorKind>,
    pub(crate) base_url: String,
    pub(crate) model: String,
    pub(crate) access: Access,
    pub(crate) offline_commands: bool,
    pub(crate) no_builtin_tools: bool,
    pub(crate) effort: Option<String>,
    pub(crate) speed: Option<String>,
    pub(crate) resume: Option<String>,
    pub(crate) lease: Option<PathBuf>,
    pub(crate) sessions_dir: Option<PathBuf>,
    pub(crate) blocked_loopback_ports: Vec<u16>,
}

pub fn is_localhost_name(host: &str) -> bool {
    host.strip_suffix('.')
        .unwrap_or(host)
        .eq_ignore_ascii_case("localhost")
}

pub fn is_loopback_host(url: &reqwest::Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    if is_localhost_name(host) {
        return true;
    }
    let ip_str = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    ip_str
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.to_canonical().is_loopback())
}

pub fn is_loopback_base_url(raw: &str) -> bool {
    reqwest::Url::parse(raw.trim())
        .ok()
        .is_some_and(|u| is_loopback_host(&u))
}

pub fn validate_loopback_target(base_url: &str, blocked_ports: &[u16]) -> Result<(), String> {
    let parsed = reqwest::Url::parse(base_url.trim())
        .map_err(|_| "Invalid --base-url: must be a valid HTTP(S) URL".to_owned())?;
    let is_loopback = is_loopback_host(&parsed);
    if is_loopback
        && parsed
            .port_or_known_default()
            .is_some_and(|port| blocked_ports.contains(&port))
    {
        return Err("Invalid --base-url: loopback port is reserved for Genmubot".into());
    }
    Ok(())
}

fn validate_credential_policy(base_url: &str, api_key: &str) -> Result<(), String> {
    if api_key.is_empty() && !is_loopback_base_url(base_url) {
        return Err("Missing API key: keyless requests are only allowed for loopback hosts".into());
    }
    Ok(())
}

async fn verify_localhost_addrs(
    host: &str,
    port: u16,
) -> Result<Vec<std::net::SocketAddr>, String> {
    let addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|_| "Invalid --base-url: failed to resolve localhost".to_owned())?
        .collect();
    if addrs.is_empty()
        || !addrs
            .iter()
            .all(|addr| addr.ip().to_canonical().is_loopback())
    {
        return Err("Invalid --base-url: localhost resolved to a non-loopback address".into());
    }
    Ok(addrs)
}

pub fn validate_base_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|_| "Invalid --base-url: must be a valid HTTP(S) URL".to_owned())?;
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err("Invalid --base-url: userinfo, query, and fragment are not allowed".into());
    }
    if parsed.host_str().is_none() {
        return Err("Invalid --base-url: missing host".into());
    }
    let is_loopback = is_loopback_host(&parsed);
    match parsed.scheme() {
        "https" => Ok(trimmed.to_owned()),
        "http" if is_loopback => Ok(trimmed.to_owned()),
        "http" => Err("Invalid --base-url: http:// is only allowed for loopback hosts".into()),
        _ => Err("Invalid --base-url: unsupported URL scheme".into()),
    }
}

impl Config {
    pub(crate) fn parse(args: &[String]) -> Result<Self, String> {
        let mut protocol = None;
        let mut fallback_protocols = Vec::new();
        let mut gemini_vendor = None;
        let mut base_url = None;
        let mut model = None;
        let mut access = None;
        let mut offline_commands = false;
        let mut no_builtin_tools = false;
        let mut effort = None;
        let mut speed = None;
        let mut resume = None;
        let mut lease = None;
        let mut sessions_dir = None;
        let mut blocked_loopback_ports = Vec::new();

        let mut i = 0;
        while i < args.len() {
            let flag = args[i].as_str();
            let next = |idx: &mut usize| -> Result<String, String> {
                *idx += 1;
                args.get(*idx)
                    .cloned()
                    .ok_or_else(|| format!("Missing value for {flag}"))
            };
            match flag {
                "--protocol" | "--fallback-protocol" => {
                    let v = next(&mut i)?;
                    let parsed = Protocol::parse(&v)
                        .ok_or_else(|| format!("Unsupported api-bridge protocol: {v}"))?;
                    if flag == "--protocol" {
                        protocol = Some(parsed);
                    } else {
                        fallback_protocols.push(parsed);
                    }
                }
                "--vendor" => {
                    let v = next(&mut i)?;
                    gemini_vendor = Some(VendorKind::parse(&v)?);
                }
                "--base-url" => base_url = Some(next(&mut i)?),
                "--model" => model = Some(next(&mut i)?),
                "--access" => {
                    let v = next(&mut i)?;
                    access =
                        Some(Access::parse(&v).ok_or_else(|| format!("Invalid access tier: {v}"))?);
                }
                "--offline-commands" => offline_commands = true,
                "--no-builtin-tools" => no_builtin_tools = true,
                "--effort" => {
                    let v = next(&mut i)?;
                    if !crate::providers::LEVELS.contains(&v.as_str()) {
                        return Err(format!("Invalid effort level: {v}"));
                    }
                    effort = Some(v);
                }
                "--speed" => {
                    let v = next(&mut i)?;
                    if !crate::bot_config::valid_choice(&v) {
                        return Err(format!("Invalid speed tier: {v}"));
                    }
                    speed = Some(v);
                }
                "--resume" => {
                    let v = next(&mut i)?;
                    if !valid_session_id(&v) {
                        return Err("Invalid native session ID".into());
                    }
                    resume = Some(v);
                }
                "--lease" => lease = Some(PathBuf::from(next(&mut i)?)),
                "--sessions-dir" => sessions_dir = Some(PathBuf::from(next(&mut i)?)),
                "--blocked-loopback-ports" => {
                    let raw = next(&mut i)?;
                    for part in raw.split(',').filter(|s| !s.trim().is_empty()) {
                        let port: u16 = part
                            .trim()
                            .parse()
                            .map_err(|_| format!("Invalid --blocked-loopback-ports: {raw}"))?;
                        if !blocked_loopback_ports.contains(&port) {
                            blocked_loopback_ports.push(port);
                        }
                    }
                }
                other => return Err(format!("Unknown api-bridge argument: {other}")),
            }
            i += 1;
        }

        let protocol = protocol.ok_or("Missing required --protocol")?;
        let base_url = base_url
            .filter(|u| !u.trim().is_empty())
            .ok_or("Missing required --base-url")?;
        let base_url = validate_base_url(&base_url)?;
        let mut effective_blocked = blocked_loopback_ports.clone();
        let own_port = crate::port();
        if !effective_blocked.contains(&own_port) {
            effective_blocked.push(own_port);
        }
        validate_loopback_target(&base_url, &effective_blocked)?;
        let model = model
            .filter(|m| !m.trim().is_empty())
            .ok_or("Missing required --model")?;
        let access = access.ok_or("Missing required --access")?;

        Ok(Self {
            protocol,
            fallback_protocols,
            gemini_vendor,
            base_url,
            model,
            access,
            offline_commands,
            no_builtin_tools,
            effort,
            speed,
            resume,
            lease,
            sessions_dir,
            blocked_loopback_ports: effective_blocked,
        })
    }
}

/// Claude Code adds /v1 itself. Use the same root for discovery and Messages.
pub(crate) fn anthropic_root(base_url: &str) -> &str {
    let base = base_url.trim().trim_end_matches('/');
    let mut root = base
        .strip_suffix("/v1/messages")
        .filter(|prefix| !prefix.ends_with('/'))
        .unwrap_or(base);
    while let Some(prefix) = root
        .strip_suffix("/v1")
        .filter(|prefix| !prefix.ends_with('/'))
    {
        root = prefix;
    }
    root
}

// OpenRouter implements Messages but authenticates as a Bearer gateway.
pub(crate) fn is_openrouter(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|url| url.host_str() == Some("openrouter.ai"))
}

pub(crate) fn anthropic_headers(
    request: reqwest::RequestBuilder,
    api_key: &str,
    url: &str,
) -> reqwest::RequestBuilder {
    let request = request.header("anthropic-version", ANTHROPIC_VERSION);
    if api_key.is_empty() {
        request
    } else if is_openrouter(url) {
        request.bearer_auth(api_key)
    } else {
        request.header("x-api-key", api_key)
    }
}

fn openrouter_wire_model<'a>(
    base_url: &str,
    model: &'a str,
    speed: Option<&str>,
    allow_speed: bool,
) -> (std::borrow::Cow<'a, str>, bool) {
    if allow_speed && speed == Some("nitro") && is_openrouter(base_url) && !model.contains(':') {
        (std::borrow::Cow::Owned(format!("{model}:nitro")), true)
    } else {
        (std::borrow::Cow::Borrowed(model), false)
    }
}

pub fn anthropic_messages_url(base_url: &str) -> String {
    format!("{}/v1/messages", anthropic_root(base_url))
}

/// Codex, model discovery and Chat Completions share the API prefix.
pub(crate) fn openai_base_url(base_url: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    if let Some(prefix) = base
        .strip_suffix("/chat/completions")
        .or_else(|| base.strip_suffix("/responses"))
        .filter(|root| !root.ends_with('/'))
    {
        return prefix.to_owned();
    }
    if reqwest::Url::parse(base).is_ok_and(|url| url.path().trim_matches('/').is_empty()) {
        format!("{base}/v1")
    } else {
        base.to_owned()
    }
}

pub fn openai_chat_url(base_url: &str) -> String {
    format!("{}/chat/completions", openai_base_url(base_url))
}

struct ToolContext {
    toolset: BridgeToolset,
    api_key: String,
    extra_secrets: Mutex<Vec<String>>,
}

impl std::ops::Deref for ToolContext {
    type Target = BridgeToolset;

    fn deref(&self) -> &Self::Target {
        &self.toolset
    }
}

impl Drop for ToolContext {
    fn drop(&mut self) {
        zeroize_string(&mut self.api_key);
        for secret in self.extra_secrets.get_mut().unwrap().iter_mut() {
            zeroize_string(secret);
        }
    }
}

impl ToolContext {
    #[cfg(test)]
    async fn init(
        workspace: PathBuf,
        access: Access,
        offline_commands: bool,
        no_builtin_tools: bool,
        api_key: String,
        lease_config: Option<ProxyConfig>,
        lease: Option<&Path>,
    ) -> Self {
        Self::init_with_options(
            workspace,
            access,
            offline_commands,
            no_builtin_tools,
            api_key,
            lease_config,
            lease,
            0,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn init_with_options(
        workspace: PathBuf,
        access: Access,
        offline_commands: bool,
        no_builtin_tools: bool,
        api_key: String,
        lease_config: Option<ProxyConfig>,
        lease: Option<&Path>,
        subagent_depth: u8,
        warn_prefix: Option<&str>,
    ) -> Self {
        let toolset = BridgeToolset::init(
            workspace,
            access,
            offline_commands,
            no_builtin_tools,
            subagent_depth,
            lease_config,
            lease,
            warn_prefix,
        )
        .await;
        Self {
            toolset,
            api_key,
            extra_secrets: Mutex::new(crate::bridge_extras::web_search_secret_values()),
        }
    }

    fn set_extra_secrets(&self, secrets: Vec<String>) {
        let mut guard = self.extra_secrets.lock().unwrap();
        for s in guard.iter_mut() {
            zeroize_string(s);
        }
        *guard = secrets;
    }

    fn scrub(&self, raw: &str) -> String {
        let extra = self.extra_secrets.lock().unwrap();
        scrub_with_secrets(raw, &self.api_key, &extra)
    }

    fn anthropic_tools(&self) -> Vec<Value> {
        self.toolset
            .tools
            .iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "input_schema": t.parameters,
                })
            })
            .collect()
    }

    fn wire_tools(&self, protocol: Protocol) -> Vec<Value> {
        match protocol {
            Protocol::Anthropic => self.anthropic_tools(),
            Protocol::OpenAi | Protocol::Responses => self.openai_tools(protocol),
            Protocol::Gemini => gemini_bridge::gemini_declarations(&self.toolset),
        }
    }

    fn openai_tools(&self, protocol: Protocol) -> Vec<Value> {
        self.toolset
            .tools
            .iter()
            .map(|t| {
                let mut def = json!({"name": t.name, "description": t.description, "parameters": t.parameters});
                if protocol == Protocol::Responses {
                    def["type"] = "function".into();
                    def["strict"] = false.into();
                    def
                } else {
                    json!({"type":"function", "function":def})
                }
            })
            .collect()
    }

    async fn execute(&self, name: &str, input: &Value) -> (String, bool) {
        if let Some(mcp_target) = self.resolve_mcp_name(name) {
            return match self.toolset.call_mcp(&mcp_target, name, input).await {
                Ok(value) => {
                    let scrubbed = self.scrub(&format_mcp_value(&value));
                    (
                        crate::bridge_extras::compact_tool_output(&scrubbed, MAX_MCP_RESULT_BYTES),
                        false,
                    )
                }
                Err(err) => (self.scrub(&err), true),
            };
        }

        let result = self
            .toolset
            .run_builtin(name, input)
            .await
            .and_then(|out| self.format_builtin_output(out));
        match result {
            Ok(text) => (self.scrub(&text), false),
            Err(err) => (self.scrub(&err), true),
        }
    }

    fn format_builtin_output(&self, out: BuiltinOutput) -> Result<String, String> {
        use crate::bridge_extras::CommandReply;
        match out {
            BuiltinOutput::ReadFile(outcome) => Ok(outcome.content),
            BuiltinOutput::ListFiles { entries, truncated } => {
                let mut out = entries.join("\n");
                if truncated {
                    out.push_str("\n...[truncated at 200 entries]");
                }
                if out.is_empty() {
                    Ok("(empty directory)".into())
                } else {
                    Ok(out)
                }
            }
            BuiltinOutput::Grep {
                matches,
                truncated,
                skipped,
            } => {
                let mut out = if matches.is_empty() {
                    "No matches found.".to_owned()
                } else {
                    matches
                        .into_iter()
                        .map(|m| format!("{}:{}: {}", m.file, m.line, m.text))
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                if truncated {
                    out.push_str("\n...[search stopped early: narrow the path or pattern]");
                }
                if skipped > 0 {
                    out.push_str(&format!(
                        "\n[{skipped} files or folders not searched: over 1 MiB, not UTF-8, too deep or unreadable]"
                    ));
                }
                Ok(out)
            }
            BuiltinOutput::Web(text) => Ok(text),
            BuiltinOutput::WriteFile { path, bytes } => {
                Ok(format!("Wrote {bytes} bytes to {path}"))
            }
            BuiltinOutput::EditFile { path, replacements } => {
                Ok(format!("Replaced {replacements} occurrence(s) in {path}"))
            }
            BuiltinOutput::Command(CommandReply::State(info)) => Ok(info.to_string()),
            BuiltinOutput::Command(CommandReply::Finished(output)) => {
                let mut combined = String::new();
                if !output.stdout.is_empty() {
                    combined.push_str(&String::from_utf8_lossy(&output.stdout));
                }
                if !output.stderr.is_empty() {
                    if !combined.is_empty() && !combined.ends_with('\n') {
                        combined.push('\n');
                    }
                    combined.push_str("[stderr]\n");
                    combined.push_str(&String::from_utf8_lossy(&output.stderr));
                }
                let scrubbed = self.scrub(&combined);
                let mut text =
                    crate::bridge_extras::compact_tool_output(&scrubbed, MAX_CMD_OUTPUT_BYTES);
                if output.truncated || scrubbed.len() > MAX_CMD_OUTPUT_BYTES {
                    text.push_str("\n[output truncated]");
                }
                match output.exit_code {
                    None => Err(format!("{text}\n[command ended without an exit code]")),
                    Some(0) if text.is_empty() => Ok("(exited with status 0)".to_owned()),
                    Some(0) => Ok(text),
                    Some(code) => Err(format!("{text}\n[exit code: {code}]")),
                }
            }
        }
    }

    #[cfg(test)]
    fn tool_read_file(&self, input: &Value) -> Result<String, String> {
        bridge_shared::read_file_sync(
            &self.workspace,
            self.access,
            input,
            &self.local.files,
            ReadFileOpts {
                max_file_bytes: MAX_FILE_READ_BYTES,
                max_scan_bytes: MAX_LINE_SCAN_BYTES,
                max_output_bytes: MAX_FILE_READ_BYTES,
            },
        )
        .map(|outcome| outcome.content)
    }

    #[cfg(all(test, unix))]
    async fn tool_run_command(&self, input: &Value) -> Result<String, String> {
        self.toolset
            .run_builtin("run_command", input)
            .await
            .and_then(|out| self.format_builtin_output(out))
    }
}

#[cfg(test)]
fn builtin_tool_defs(
    access: Access,
    offline_commands: bool,
    no_builtin_tools: bool,
) -> Vec<BridgeToolDef> {
    builtin_tool_defs_with_options(access, offline_commands, no_builtin_tools, 0)
}

#[cfg(test)]
fn builtin_tool_defs_with_options(
    access: Access,
    offline_commands: bool,
    no_builtin_tools: bool,
    subagent_depth: u8,
) -> Vec<BridgeToolDef> {
    BridgeToolset::builtin_defs(access, offline_commands, no_builtin_tools, subagent_depth)
}

fn format_mcp_value(value: &Value) -> String {
    if let Some(items) = value.get("mcp_content").and_then(Value::as_array) {
        let parts: Vec<String> = items
            .iter()
            .map(|item| {
                if let Some(text) = item["text"].as_str() {
                    text.to_owned()
                } else {
                    item.to_string()
                }
            })
            .collect();
        return parts.join("\n");
    }
    if let Some(text) = value.as_str() {
        return text.to_owned();
    }
    value.to_string()
}

pub(crate) fn extract_error_message_with_secrets(
    body: &str,
    api_key: &str,
    extra: &[String],
) -> String {
    extract_upstream_error_message(
        body,
        api_key,
        extra,
        MAX_ERROR_MSG_BYTES,
        false,
        Some("Upstream request failed"),
    )
}

fn extract_error_message(body: &str, api_key: &str) -> String {
    let extra = crate::bridge_extras::web_search_secret_values();
    extract_error_message_with_secrets(body, api_key, &extra)
}

/// An overload or internal fault in the middle of a stream is replayed once after a 600ms
/// backoff, like a dropped stream. Its type stays in the text, so a failed replay still reads
/// as an upstream outage.
fn in_stream_error(error: &Value, detail: &str) -> CallError {
    let transient = ["code", "type"]
        .into_iter()
        .filter_map(|key| error[key].as_str())
        .find(|kind| matches!(*kind, "overloaded_error" | "api_error" | "server_error"));
    match transient {
        Some(kind) => CallError::Interrupted(format!("API Error: stream {kind}: {detail}")),
        None => CallError::Other(format!("API Error: stream {detail}")),
    }
}

fn strip_dated_model_suffix(name: &str) -> &str {
    name.rsplit_once("-20")
        .filter(|(_, date)| {
            let digits = date.replace('-', "");
            digits.len() == 6 && digits.bytes().all(|c| c.is_ascii_digit())
        })
        .map_or(name, |(id, _)| id)
}

fn is_adaptive_effort_api_model(protocol: Protocol, model: &str) -> bool {
    let raw_id = model
        .rsplit('/')
        .next()
        .unwrap_or(model)
        .to_ascii_lowercase();
    match protocol {
        Protocol::Anthropic => crate::providers::adaptive_claude(&raw_id),
        Protocol::OpenAi | Protocol::Responses => {
            let id = strip_dated_model_suffix(&raw_id);
            id.starts_with("gpt-6")
                || matches!(
                    id,
                    "gpt-5"
                        | "gpt-5-mini"
                        | "gpt-5-nano"
                        | "gpt-5.5"
                        | "gpt-5.6"
                        | "gpt-5.6-sol"
                        | "o1"
                        | "o3"
                        | "o3-mini"
                        | "o4-mini"
                )
        }
        Protocol::Gemini => false,
    }
}

fn resolve_effective_api_effort(
    protocol: Protocol,
    model: &str,
    active_prompt: &str,
    has_attachments: bool,
) -> Option<String> {
    if protocol == Protocol::Gemini {
        return gemini_bridge::resolve_effective_gemini_effort(
            model,
            active_prompt,
            has_attachments,
        );
    }
    is_adaptive_effort_api_model(protocol, model)
        .then(|| bridge_shared::infer_adaptive_effort(active_prompt, has_attachments).to_owned())
}

fn subagent_scout_model_api(
    base_url: &str,
    protocol: Protocol,
    parent_model: &str,
) -> Option<String> {
    let host = reqwest::Url::parse(base_url.trim())
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))?;
    let raw_id = parent_model
        .rsplit('/')
        .next()
        .unwrap_or(parent_model)
        .to_ascii_lowercase();
    let id = strip_dated_model_suffix(&raw_id);
    let candidate: Option<&'static str> = match (host.as_str(), protocol) {
        ("api.anthropic.com", Protocol::Anthropic) => {
            if id.starts_with("claude-opus-4")
                || id.starts_with("claude-sonnet-4")
                || id.starts_with("claude-opus-5")
                || id.starts_with("claude-sonnet-5")
                || id.starts_with("claude-fable-5")
                || id.starts_with("claude-mythos-5")
            {
                Some("claude-haiku-4-5-20251001")
            } else {
                None
            }
        }
        ("api.openai.com", Protocol::OpenAi | Protocol::Responses) => {
            if matches!(id, "gpt-5.4" | "gpt-5.4-pro" | "gpt-5.5" | "gpt-5.5-pro") {
                Some("gpt-5.4-mini")
            } else if matches!(id, "gpt-5" | "gpt-5.1" | "gpt-5.2" | "gpt-5.2-pro") {
                Some("gpt-5-mini")
            } else if id == "gpt-4.1" {
                Some("gpt-4.1-mini")
            } else if id == "gpt-4o" {
                Some("gpt-4o-mini")
            } else if matches!(id, "o1" | "o3") {
                Some("o4-mini")
            } else {
                None
            }
        }
        _ => None,
    };
    candidate
        .filter(|c| !c.eq_ignore_ascii_case(parent_model))
        .map(str::to_owned)
}

fn openai_prompt_cache_key(
    model: &str,
    system: &str,
    workspace: &Path,
    session_id: &str,
    turns: &[Turn],
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(model.as_bytes());
    hasher.update(b"\0");
    hasher.update(crate::bridge_extras::utf8_prefix(system, 4096).as_bytes());
    hasher.update(b"\0");
    hasher.update(workspace.to_string_lossy().as_bytes());
    hasher.update(b"\0");
    if !session_id.is_empty() {
        hasher.update(session_id.as_bytes());
    } else if let Some(first) = turns.first() {
        hasher.update(crate::bridge_extras::utf8_prefix(&first.user, 512).as_bytes());
    }
    let hex = format!("{:x}", hasher.finalize());
    format!("gmb-{}", &hex[..24])
}

fn anthropic_thinking_budget(effort: &str) -> u64 {
    match effort {
        "low" => 2048,
        "medium" => 8192,
        _ => 16_384,
    }
}

fn push_anthropic_user(messages: &mut Vec<Value>, mut blocks: Vec<Value>) {
    if blocks.is_empty() {
        return;
    }
    if let Some(last) = messages.last_mut() {
        if last["role"] == "user" {
            match &mut last["content"] {
                Value::Array(existing) => {
                    existing.append(&mut blocks);
                    return;
                }
                Value::String(prev) => {
                    let mut combined = Vec::with_capacity(blocks.len() + 1);
                    if !prev.is_empty() {
                        combined.push(json!({"type": "text", "text": prev.clone()}));
                    }
                    combined.append(&mut blocks);
                    last["content"] = Value::Array(combined);
                    return;
                }
                _ => {}
            }
        }
    }
    if blocks.len() == 1 && blocks[0]["type"] == "text" {
        if let Some(text) = blocks[0]["text"].as_str() {
            messages.push(json!({"role": "user", "content": text}));
            return;
        }
    }
    messages.push(json!({"role": "user", "content": blocks}));
}

fn push_anthropic_assistant(messages: &mut Vec<Value>, mut content: Vec<Value>) {
    if content.is_empty() {
        return;
    }
    if let Some(last) = messages.last_mut() {
        if last["role"] == "assistant" {
            if let Some(existing) = last["content"].as_array_mut() {
                existing.append(&mut content);
                return;
            }
        }
    }
    messages.push(json!({"role": "assistant", "content": content}));
}

fn build_anthropic_messages_with_boundary(
    turns: &[Turn],
    active_attachments: &[crate::bridge_extras::InlineAttachment],
    include_pdf: bool,
) -> (Vec<Value>, bool, usize) {
    let mut messages = Vec::new();
    let mut had_pdf = false;
    let mut active_turn_msg_idx = 0usize;
    for (idx, turn) in turns.iter().enumerate() {
        let is_active = idx + 1 == turns.len();
        if is_active {
            active_turn_msg_idx = messages.len();
        }
        let mut user_blocks = Vec::new();
        if !turn.user.is_empty() {
            user_blocks.push(json!({"type": "text", "text": turn.user}));
        }
        if turn.has_inline_attachments && !active_attachments.is_empty() {
            if include_pdf
                && active_attachments
                    .iter()
                    .any(|a| a.kind == crate::bridge_extras::AttachmentKind::Pdf)
            {
                had_pdf = true;
            }
            user_blocks.extend(crate::bridge_extras::anthropic_attachment_blocks(
                active_attachments,
                include_pdf,
            ));
        } else {
            for path in &turn.attachments {
                user_blocks.push(json!({"type": "text", "text": format!("[Attachment: {path}]")}));
            }
        }
        if user_blocks.is_empty() {
            user_blocks.push(json!({"type": "text", "text": ""}));
        }
        push_anthropic_user(&mut messages, user_blocks);
        for step in &turn.steps {
            let mut content = Vec::new();
            let mut has_tool_use = false;
            for block in &step.assistant {
                match block {
                    ContentBlock::Thinking {
                        thinking,
                        signature: Some(sig),
                    } if !sig.is_empty() => {
                        content.push(json!({
                            "type": "thinking",
                            "thinking": thinking,
                            "signature": sig,
                        }));
                    }
                    ContentBlock::Thinking { .. } => {}
                    ContentBlock::RedactedThinking { data } if !data.is_empty() => {
                        content.push(json!({
                            "type": "redacted_thinking",
                            "data": data,
                        }));
                    }
                    ContentBlock::RedactedThinking { .. } => {}
                    ContentBlock::Text { text, .. } if !text.is_empty() => {
                        content.push(json!({"type": "text", "text": text}));
                    }
                    ContentBlock::Text { .. } => {}
                    ContentBlock::ToolUse {
                        id, name, input, ..
                    } => {
                        has_tool_use = true;
                        content.push(json!({
                            "type": "tool_use",
                            "id": id,
                            "name": name,
                            "input": input,
                        }));
                    }
                }
            }
            // The API refuses an assistant message that ends in thinking, as a silent ending does.
            while content.last().is_some_and(|block| {
                matches!(
                    block["type"].as_str(),
                    Some("thinking" | "redacted_thinking")
                )
            }) {
                content.pop();
            }
            if !content.is_empty() {
                push_anthropic_assistant(&mut messages, content);
            }
            if has_tool_use && !step.tool_results.is_empty() {
                let results: Vec<Value> = step
                    .tool_results
                    .iter()
                    .map(|r| {
                        json!({
                            "type": "tool_result",
                            "tool_use_id": r.tool_use_id,
                            "content": r.content,
                            "is_error": r.is_error,
                        })
                    })
                    .collect();
                push_anthropic_user(&mut messages, results);
            }
        }
    }
    (messages, had_pdf, active_turn_msg_idx)
}

#[cfg(test)]
fn build_anthropic_messages(
    turns: &[Turn],
    active_attachments: &[crate::bridge_extras::InlineAttachment],
    include_pdf: bool,
) -> (Vec<Value>, bool) {
    let (messages, had_pdf, _) =
        build_anthropic_messages_with_boundary(turns, active_attachments, include_pdf);
    (messages, had_pdf)
}

fn build_openai_messages(
    system: &str,
    turns: &[Turn],
    active_attachments: &[crate::bridge_extras::InlineAttachment],
    include_pdf: bool,
    replay: Option<&responses::Reasoning>,
    every_reasoning: bool,
) -> (Vec<Value>, bool) {
    let mut messages = Vec::new();
    if replay.is_none() {
        messages.push(json!({"role": "system", "content": system}));
    }
    let mut had_pdf = false;
    for (idx, turn) in turns.iter().enumerate() {
        let is_active = idx + 1 == turns.len();
        if turn.has_inline_attachments && !active_attachments.is_empty() {
            if include_pdf
                && active_attachments
                    .iter()
                    .any(|a| a.kind == crate::bridge_extras::AttachmentKind::Pdf)
            {
                had_pdf = true;
            }
            let attachment_parts =
                crate::bridge_extras::openai_attachment_parts(active_attachments, include_pdf);
            if attachment_parts.is_empty() {
                messages.push(json!({"role": "user", "content": turn.user}));
            } else {
                let mut content = Vec::with_capacity(attachment_parts.len() + 1);
                content.push(json!({"type": "text", "text": turn.user}));
                content.extend(attachment_parts);
                if replay.is_some() {
                    responses::input_parts(&mut content);
                }
                let mut user = json!({"role":"user"});
                user["content"] = Value::Array(content);
                messages.push(user);
            }
        } else if !turn.attachments.is_empty() {
            let refs = turn
                .attachments
                .iter()
                .map(|p| format!("[Attachment: {p}]"))
                .collect::<Vec<_>>()
                .join("\n");
            let combined = if turn.user.is_empty() {
                refs
            } else {
                format!("{}\n{refs}", turn.user)
            };
            messages.push(json!({"role": "user", "content": combined}));
        } else {
            messages.push(json!({"role": "user", "content": turn.user}));
        }
        for step in &turn.steps {
            if let Some(replay) = replay {
                responses::push_step(&mut messages, step, is_active.then_some(replay));
                continue;
            }
            let mut text_parts = String::new();
            let mut reasoning_parts = String::new();
            let mut tool_calls = Vec::new();
            for block in &step.assistant {
                match block {
                    ContentBlock::Thinking { thinking, .. } => {
                        if is_active || every_reasoning {
                            reasoning_parts.push_str(thinking);
                        }
                    }
                    ContentBlock::RedactedThinking { .. } => {}
                    ContentBlock::Text { text, .. } => text_parts.push_str(text),
                    ContentBlock::ToolUse {
                        id, name, input, ..
                    } => {
                        tool_calls.push(json!({
                            "id": id,
                            "type": "function",
                            "function": {
                                "name": name,
                                "arguments": input.to_string(),
                            }
                        }));
                    }
                }
            }
            let mut assistant = json!({
                "role": "assistant",
                "content": if text_parts.is_empty() && !tool_calls.is_empty() {
                    Value::Null
                } else {
                    json!(text_parts)
                }
            });
            if every_reasoning || !reasoning_parts.is_empty() {
                assistant["reasoning_content"] = json!(reasoning_parts);
            }
            if !tool_calls.is_empty() {
                assistant["tool_calls"] = json!(tool_calls);
            }
            messages.push(assistant);
            for r in &step.tool_results {
                messages.push(json!({
                    "role": "tool",
                    "tool_call_id": r.tool_use_id,
                    "content": r.content,
                }));
            }
        }
    }
    (messages, had_pdf)
}

enum AnthropicBlockAcc {
    Text(String),
    Thinking {
        thinking: String,
        signature: String,
    },
    RedactedThinking(String),
    ToolUse {
        id: String,
        name: String,
        json_buf: String,
        initial_input: Option<Value>,
    },
}

type ApiStepOutcome = StepOutcome<UsageTotals>;

#[derive(Clone, Copy, Debug)]
struct AnthropicCompat {
    thinking: bool,
    speed: bool,
    cache_control: bool,
    pdf_documents: bool,
    /// Off only until one call succeeds without the thinking blocks the API rejected.
    replay_thinking: bool,
    long_output: bool,
}

impl Default for AnthropicCompat {
    fn default() -> Self {
        Self {
            thinking: true,
            speed: true,
            cache_control: true,
            pdf_documents: true,
            replay_thinking: true,
            long_output: true,
        }
    }
}

struct OpenAiCompat {
    replay: responses::Reasoning,
    /// Every assistant message of a Chat request carries `reasoning_content`, empty when none is
    /// saved. DeepSeek refuses a history without it; others get it only for the running turn.
    every_reasoning: bool,
    /// The host refuses `reasoning_content`, so no message carries it.
    no_reasoning: bool,
    reasoning_effort: bool,
    reasoning_summary: bool,
    service_tier: bool,
    stream_options: bool,
    pdf_documents: bool,
    prompt_cache_key: bool,
    max_tokens_cap: bool,
}

impl OpenAiCompat {
    fn new(config: &Config) -> Self {
        let deepseek_host = reqwest::Url::parse(config.base_url.trim())
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned))
            .is_some_and(|host| host == "deepseek.com" || host.ends_with(".deepseek.com"));
        Self {
            every_reasoning: deepseek_host
                || config.model.to_ascii_lowercase().contains("deepseek"),
            ..Default::default()
        }
    }
}

impl Default for OpenAiCompat {
    fn default() -> Self {
        Self {
            replay: Default::default(),
            every_reasoning: false,
            no_reasoning: false,
            reasoning_effort: true,
            reasoning_summary: true,
            service_tier: true,
            stream_options: true,
            pdf_documents: true,
            prompt_cache_key: true,
            max_tokens_cap: true,
        }
    }
}

#[derive(Default)]
struct OpenAiStream {
    emitter: StreamBlockEmitter,
    reasoning: String,
    text: String,
    refusal: String,
    calls: BTreeMap<u64, OpenAiToolCallAcc>,
    usage: UsageTotals,
    truncated: bool,
}

impl OpenAiStream {
    fn record_usage(&mut self, u: &Value) {
        let total = u["prompt_tokens"]
            .as_u64()
            .or_else(|| u["input_tokens"].as_u64())
            .unwrap_or(0);
        let cached = u
            .pointer("/prompt_tokens_details/cached_tokens")
            .or_else(|| u.pointer("/input_tokens_details/cached_tokens"))
            .or_else(|| u.get("prompt_cache_hit_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .min(total);
        self.usage.input_tokens = total - cached;
        self.usage.cache_read_input_tokens = cached;
        self.usage.output_tokens = u["completion_tokens"]
            .as_u64()
            .or_else(|| u["output_tokens"].as_u64())
            .unwrap_or(0);
    }

    fn push_delta(&mut self, kind: &'static str, piece: &str, out_events: &mut Vec<Value>) {
        if kind == "thinking" {
            self.reasoning.push_str(piece);
        } else {
            self.text.push_str(piece);
        }
        self.emitter.push_delta(kind, piece, false, out_events);
    }

    fn push_close(&mut self, out_events: &mut Vec<Value>) {
        self.emitter.push_finish(out_events);
    }
}

fn is_non_sse_content_type(headers: &reqwest::header::HeaderMap) -> bool {
    headers
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_ascii_lowercase())
        .is_some_and(|ct| !ct.is_empty() && !ct.contains("text/event-stream"))
}

#[derive(Clone, Copy, Debug)]
struct AnthropicRequestMeta {
    had_pdf: bool,
    had_cache_control: bool,
    long_output: bool,
    had_thinking: bool,
    had_speed: bool,
}

fn is_cacheable_anthropic_block(block: &Value) -> bool {
    let Some(obj) = block.as_object() else {
        return false;
    };
    match obj.get("type").and_then(Value::as_str) {
        Some("text") => obj
            .get("text")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty()),
        Some("tool_result") => match obj.get("content") {
            Some(Value::String(s)) => !s.is_empty(),
            Some(Value::Array(items)) => !items.is_empty(),
            _ => false,
        },
        Some("image" | "document") => true,
        // Never attach cache_control to thinking, redacted_thinking, or empty/unknown blocks.
        _ => false,
    }
}

/// Removes every thinking block from the history.
fn drop_thinking(turns: &mut [Turn]) {
    for step in turns.iter_mut().flat_map(|turn| &mut turn.steps) {
        step.assistant.retain(|b| !b.is_thinking());
    }
}

fn has_cacheable_anthropic_user_msg(msg: &Value) -> bool {
    if msg["role"] != "user" {
        return false;
    }
    match &msg["content"] {
        Value::String(text) => !text.is_empty(),
        Value::Array(blocks) => blocks.iter().any(is_cacheable_anthropic_block),
        _ => false,
    }
}

fn attach_anthropic_user_cache_control(user_msg: &mut Value) -> bool {
    match &mut user_msg["content"] {
        Value::String(text) if !text.is_empty() => {
            let owned = text.clone();
            user_msg["content"] = json!([{
                "type": "text",
                "text": owned,
                "cache_control": {"type": "ephemeral"},
            }]);
            true
        }
        Value::Array(blocks) => {
            if let Some(target) = blocks
                .iter_mut()
                .rev()
                .find(|b| is_cacheable_anthropic_block(b))
                .and_then(Value::as_object_mut)
            {
                target.insert("cache_control".into(), json!({"type": "ephemeral"}));
                true
            } else {
                false
            }
        }
        _ => false,
    }
}

#[cfg(test)]
fn build_anthropic_request_body(
    model: &str,
    system: &str,
    turns: &[Turn],
    active_attachments: &[crate::bridge_extras::InlineAttachment],
    tools: &[Value],
    effort: Option<&str>,
    compat: AnthropicCompat,
) -> (Value, AnthropicRequestMeta) {
    build_anthropic_request_body_with_options(
        model,
        system,
        turns,
        active_attachments,
        tools,
        effort,
        None,
        compat,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_anthropic_request_body_with_options(
    model: &str,
    system: &str,
    turns: &[Turn],
    active_attachments: &[crate::bridge_extras::InlineAttachment],
    tools: &[Value],
    effort: Option<&str>,
    speed: Option<&str>,
    compat: AnthropicCompat,
    max_tokens_cap: Option<u64>,
) -> (Value, AnthropicRequestMeta) {
    // Only the retry after a rejected signature copies the history, without earlier thinking.
    let mut turns = std::borrow::Cow::Borrowed(turns);
    if !compat.replay_thinking {
        drop_thinking(turns.to_mut());
    }
    let (mut messages, had_pdf, active_turn_msg_idx) =
        build_anthropic_messages_with_boundary(&turns, active_attachments, compat.pdf_documents);
    let had_thinking = messages
        .iter()
        .filter_map(|m| m["content"].as_array())
        .flatten()
        .any(|b| matches!(b["type"].as_str(), Some("thinking" | "redacted_thinking")));
    let mut had_cache_control = false;
    if compat.cache_control {
        let anchored_zero = messages.first_mut().is_some_and(|first| {
            has_cacheable_anthropic_user_msg(first) && attach_anthropic_user_cache_control(first)
        });
        if anchored_zero {
            had_cache_control = true;
        }
        if let Some(rolling_idx) = (0..messages.len())
            .rev()
            .find(|&i| has_cacheable_anthropic_user_msg(&messages[i]))
        {
            if rolling_idx > 0 && attach_anthropic_user_cache_control(&mut messages[rolling_idx]) {
                had_cache_control = true;
            }
            if messages.len() >= 4 {
                let min_stable = usize::from(anchored_zero);
                let upper = active_turn_msg_idx.min(rolling_idx);
                let stable_idx = (min_stable..upper.max(min_stable))
                    .rev()
                    .find(|&i| has_cacheable_anthropic_user_msg(&messages[i]))
                    .or_else(|| {
                        (min_stable..rolling_idx.max(min_stable))
                            .rev()
                            .find(|&i| has_cacheable_anthropic_user_msg(&messages[i]))
                    });
                if let Some(s_idx) = stable_idx {
                    if attach_anthropic_user_cache_control(&mut messages[s_idx]) {
                        had_cache_control = true;
                    }
                }
            }
        }
    }

    // Place at most ONE cache_control breakpoint at the end of the static preamble
    // (`system` if non-empty, since Anthropic orders tools -> system -> messages; else `tools.last()`),
    // leaving 3 of the 4 allowed breakpoints for `messages[0]`, `stable_idx`, and `rolling_idx`.
    let system_val = if compat.cache_control && !system.is_empty() {
        had_cache_control = true;
        json!([{
            "type": "text",
            "text": system,
            "cache_control": {"type": "ephemeral"},
        }])
    } else {
        json!(system)
    };

    let mut body = json!({
        "model": model,
        "stream": true,
        "system": system_val,
        "messages": messages,
    });

    if !tools.is_empty() {
        let mut tools_out = tools.to_vec();
        if compat.cache_control && system.is_empty() {
            if let Some(last_tool) = tools_out.last_mut().and_then(Value::as_object_mut) {
                last_tool.insert("cache_control".into(), json!({"type": "ephemeral"}));
                had_cache_control = true;
            }
        }
        body["tools"] = Value::Array(tools_out);
    }

    let id = model
        .rsplit('/')
        .next()
        .unwrap_or(model)
        .to_ascii_lowercase();
    let long_output =
        max_tokens_cap.is_none() && compat.long_output && crate::providers::adaptive_claude(&id);
    let mut max_toks = if let Some(cap) = max_tokens_cap {
        cap
    } else if long_output {
        LONG_MAX_TOKENS
    } else {
        DEFAULT_MAX_TOKENS
    };
    if let Some(effort) = effort.filter(|_| compat.thinking) {
        if effort == "none" {
            body["thinking"] = json!({"type":"disabled"});
        } else if id.starts_with("claude-") && !crate::providers::adaptive_claude(&id) {
            // Older Claude models accept a thinking budget instead of adaptive thinking.
            let budget = anthropic_thinking_budget(effort);
            max_toks = if let Some(cap) = max_tokens_cap {
                cap.max(budget + 1024)
            } else {
                budget + 8192
            };
            body["thinking"] = json!({"type": "enabled", "budget_tokens": budget});
        } else {
            // DeepSeek's Messages endpoint ignores budget_tokens. Pass its real
            // scale, including max, and let native Claude manage its own budget.
            body["output_config"] = json!({"effort":effort});
            body["thinking"] =
                json!({"type": if id.starts_with("claude-") {"adaptive"} else {"enabled"}});
        }
    }
    body["max_tokens"] = json!(max_toks);
    let had_fast_speed = compat.speed && speed == Some("fast");
    if had_fast_speed {
        body["speed"] = json!("fast");
    }

    (
        body,
        AnthropicRequestMeta {
            had_pdf,
            had_cache_control,
            long_output,
            had_thinking,
            had_speed: had_fast_speed,
        },
    )
}

fn choose_anthropic_400_fallback(
    err_body: &str,
    compat: &mut AnthropicCompat,
    meta: AnthropicRequestMeta,
    want_thinking: bool,
) -> bool {
    let lower = err_body.to_ascii_lowercase();
    // A replayed thinking or redacted_thinking block was rejected. Resend once
    // without earlier thinking, before the broad `thinking` check below drops effort.
    if meta.had_thinking
        && compat.replay_thinking
        && (lower.contains("redacted_thinking")
            || (lower.contains("signature") && lower.contains("thinking")))
    {
        compat.replay_thinking = false;
        return true;
    }
    // Honor explicit error hints first so a relay rejecting one feature keeps the others.
    if meta.had_cache_control
        && compat.cache_control
        && (lower.contains("cache_control") || lower.contains("prompt caching"))
    {
        compat.cache_control = false;
        return true;
    }
    if meta.long_output && compat.long_output && lower.contains("max_tokens") {
        compat.long_output = false;
        return true;
    }
    if want_thinking
        && ["thinking", "budget_tokens", "output_config", "effort"]
            .iter()
            .any(|field| lower.contains(field))
    {
        compat.thinking = false;
        return true;
    }
    if meta.had_speed
        && compat.speed
        && [
            "speed",
            "fast_mode",
            "fast-mode",
            "fast mode",
            "anthropic-beta",
        ]
        .iter()
        .any(|field| lower.contains(field))
    {
        compat.speed = false;
        return true;
    }
    if meta.had_pdf && compat.pdf_documents && (lower.contains("document") || lower.contains("pdf"))
    {
        compat.pdf_documents = false;
        return true;
    }
    // Some relays reject the cache hint with no parameter name. In that
    // narrow case only, retry without the hint, preserving the user's input.
    if meta.had_cache_control && compat.cache_control && lower.contains("invalid request body") {
        compat.cache_control = false;
        return true;
    }
    if meta.had_speed && compat.speed {
        compat.speed = false;
        return true;
    }
    // Known limit: a relay's output cap is guessed from its 400. Any other rejection of a
    // 64,000 request also retries once at the default, which then holds for the whole run.
    if meta.long_output && compat.long_output {
        compat.long_output = false;
        return true;
    }
    false
}

// The provider decides which optional feature can be dropped from the next request.
// Context-length failures go straight to history compaction without changing those options,
// unless the prompt and the reply were too long together.
pub(crate) async fn send_sse<Compat, Meta>(
    api_key: &str,
    extra_secrets: &[String],
    compat: &mut Compat,
    call: &mut ModelCall,
    build: impl Fn(&Compat) -> (reqwest::RequestBuilder, Meta),
    fallback: impl Fn(&mut Compat, Meta, &str) -> bool,
) -> Result<reqwest::Response, CallError> {
    send_sse_with_status(
        api_key,
        extra_secrets,
        compat,
        call,
        build,
        move |compat, meta, status, text| {
            status == reqwest::StatusCode::BAD_REQUEST && fallback(compat, meta, text)
        },
    )
    .await
}

async fn send_sse_with_status<Compat, Meta>(
    api_key: &str,
    extra_secrets: &[String],
    compat: &mut Compat,
    call: &mut ModelCall,
    build: impl Fn(&Compat) -> (reqwest::RequestBuilder, Meta),
    fallback: impl Fn(&mut Compat, Meta, reqwest::StatusCode, &str) -> bool,
) -> Result<reqwest::Response, CallError> {
    let mut retries = 0;
    loop {
        let (request, meta) = build(compat);
        call.requests += 1;
        let response = match request.send().await {
            Ok(response) => response,
            Err(e) => {
                // A connection that never opened sent nothing. A timeout already waited enough.
                if e.is_connect() && !e.is_timeout() && call.retry_rate_limit(None, "").await {
                    continue;
                }
                return Err(CallError::Other(format!(
                    "API Error: network {}",
                    classify_reqwest_error(&e)
                )));
            }
        };
        let status = response.status();
        if status.is_success() && !is_non_sse_content_type(response.headers()) {
            return Ok(response);
        }

        let retry_after = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .cloned();
        let bytes = read_response_capped(response, MAX_HTTP_ERROR_BODY_BYTES)
            .await
            .unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes);
        if status == reqwest::StatusCode::PAYLOAD_TOO_LARGE {
            let detail = extract_error_message_with_secrets(&text, api_key, extra_secrets);
            return Err(CallError::ContextLength(format!("API Error: 413 {detail}")));
        }
        if status == reqwest::StatusCode::BAD_REQUEST {
            let too_long = crate::bridge_extras::is_context_length_error(&text);
            // Prompt and reply together were too long: a smaller reply may fit the whole history.
            let with_reply = text.contains("exceed context limit");
            if (!too_long || with_reply) && retries < 5 && fallback(compat, meta, status, &text) {
                retries += 1;
                continue;
            }
            if too_long {
                let detail = extract_error_message_with_secrets(&text, api_key, extra_secrets);
                return Err(CallError::ContextLength(format!("API Error: 400 {detail}")));
            }
        } else if status == reqwest::StatusCode::NOT_FOUND
            && retries < 5
            && fallback(compat, meta, status, &text)
        {
            retries += 1;
            continue;
        }
        if progress::transient_status(status.as_u16())
            && call.retry_rate_limit(retry_after.as_ref(), &text).await
        {
            continue;
        }
        if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
            if let Some(reason) = progress::limit_reason(&text) {
                return Err(CallError::Other(format!("API Error: 429 {reason}")));
            }
        }
        let detail = extract_error_message_with_secrets(&text, api_key, extra_secrets);
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(CallError::NotFound(format!("API Error: 404 {detail}")));
        }
        return Err(CallError::Other(if status.is_success() {
            format!("API Error: unexpected non-SSE response: {detail}")
        } else {
            format!("API Error: {} {detail}", status.as_u16())
        }));
    }
}

#[allow(clippy::too_many_arguments)]
async fn call_anthropic(
    client: &reqwest::Client,
    config: &Config,
    api_key: &str,
    system: &str,
    turns: &[Turn],
    active_attachments: &[crate::bridge_extras::InlineAttachment],
    tools: &[Value],
    max_tokens_cap: Option<u64>,
    compat: &mut AnthropicCompat,
    call: &mut ModelCall,
    msg_id: &str,
    out: &mut dyn EventSink,
) -> Result<(ApiStepOutcome, Vec<Value>), CallError> {
    let url = anthropic_messages_url(&config.base_url);

    let extra_secrets = crate::bridge_extras::web_search_secret_values();
    let mut response = send_sse_with_status(
        api_key,
        &extra_secrets,
        compat,
        call,
        |compat| {
            let (wire_model, had_nitro) =
                openrouter_wire_model(&url, &config.model, config.speed.as_deref(), compat.speed);
            let (body, mut meta) = build_anthropic_request_body_with_options(
                &wire_model,
                system,
                turns,
                active_attachments,
                tools,
                config.effort.as_deref(),
                if had_nitro {
                    None
                } else {
                    config.speed.as_deref()
                },
                *compat,
                max_tokens_cap,
            );
            meta.had_speed |= had_nitro;
            let mut request = anthropic_headers(client.post(&url), api_key, &url);
            if meta.had_speed
                && !had_nitro
                && reqwest::Url::parse(&url)
                    .ok()
                    .and_then(|parsed| parsed.host_str().map(str::to_ascii_lowercase))
                    .as_deref()
                    == Some("api.anthropic.com")
            {
                request = request.header("anthropic-beta", "fast-mode-2026-02-01");
            }
            (request.json(&body), meta)
        },
        |compat, meta, status, text| {
            if status == reqwest::StatusCode::NOT_FOUND {
                if is_openrouter(&url) && meta.had_speed && compat.speed {
                    compat.speed = false;
                    return true;
                }
                return false;
            }
            let want_thinking = compat.thinking && config.effort.is_some();
            choose_anthropic_400_fallback(text, compat, meta, want_thinking)
        },
    )
    .await?;

    let mut decoder = SseDecoder::default();
    let mut blocks: BTreeMap<usize, AnthropicBlockAcc> = BTreeMap::new();
    let mut usage = UsageTotals::default();
    let mut speed = if compat.speed && config.speed.as_deref() == Some("fast") {
        "fast"
    } else {
        "standard"
    };
    let mut stop_reason: Option<String> = None;
    let mut done_marker = false;
    let mut saw_any_event = false;
    // The chat numbers the text and thinking blocks it is shown from 0, in order. This maps
    // each upstream index to that number, which the final event keeps.
    let mut shown: BTreeMap<usize, usize> = BTreeMap::new();
    let mut out_events: Vec<Value> = Vec::new();

    loop {
        out_events.clear();
        let (events, done_stream) = decoder
            .read_batch(&mut response, STREAM_CHUNK_TIMEOUT)
            .await?;

        for ev in events {
            let trimmed = ev.data.trim();
            if trimmed == "[DONE]" {
                done_marker = true;
                break;
            }
            if trimmed.is_empty() {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            saw_any_event = true;
            let kind = if !v["error"].is_null() {
                "error"
            } else {
                v["type"].as_str().unwrap_or(ev.event.as_str())
            };
            if let Some(tier) = v["usage"]["speed"]
                .as_str()
                .or_else(|| v["message"]["usage"]["speed"].as_str())
                .and_then(pricing_speed)
            {
                speed = tier;
            }
            match kind {
                "message_start" => {
                    let u = &v["message"]["usage"];
                    usage.input_tokens = u["input_tokens"].as_u64().unwrap_or(usage.input_tokens);
                    usage.cache_read_input_tokens = u["cache_read_input_tokens"]
                        .as_u64()
                        .unwrap_or(usage.cache_read_input_tokens);
                    usage.cache_creation_input_tokens = u["cache_creation_input_tokens"]
                        .as_u64()
                        .unwrap_or(usage.cache_creation_input_tokens);
                }
                "content_block_start" => {
                    let index = v["index"].as_u64().unwrap_or(0) as usize;
                    let cb = &v["content_block"];
                    let next = shown.len();
                    if next == 0 && matches!(cb["type"].as_str(), Some("text" | "thinking")) {
                        out_events.push(json!({
                            "type": "stream_event",
                            "event": {
                                "type": "message_start",
                                "message": {"id": msg_id, "role": "assistant"}
                            }
                        }));
                    }
                    match cb["type"].as_str() {
                        Some("text") => {
                            let initial = cb["text"].as_str().unwrap_or_default().to_owned();
                            blocks.insert(index, AnthropicBlockAcc::Text(initial.clone()));
                            let at = *shown.entry(index).or_insert(next);
                            out_events.push(json!({
                                "type": "stream_event",
                                "event": {
                                    "type": "content_block_start",
                                    "index": at,
                                    "content_block": {"type": "text", "text": initial}
                                }
                            }));
                        }
                        Some("thinking") => {
                            let initial = cb["thinking"].as_str().unwrap_or_default().to_owned();
                            let sig = cb["signature"].as_str().unwrap_or_default().to_owned();
                            blocks.insert(
                                index,
                                AnthropicBlockAcc::Thinking {
                                    thinking: initial.clone(),
                                    signature: sig,
                                },
                            );
                            let at = *shown.entry(index).or_insert(next);
                            out_events.push(json!({
                                "type": "stream_event",
                                "event": {
                                    "type": "content_block_start",
                                    "index": at,
                                    "content_block": {"type": "thinking", "thinking": initial}
                                }
                            }));
                        }
                        Some("redacted_thinking") => {
                            let data = cb["data"].as_str().unwrap_or_default().to_owned();
                            blocks.insert(index, AnthropicBlockAcc::RedactedThinking(data));
                        }
                        Some("tool_use") => {
                            let id = cb["id"]
                                .as_str()
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned)
                                .unwrap_or_else(|| {
                                    format!("toolu_{}", uuid::Uuid::new_v4().simple())
                                });
                            let name = cb["name"].as_str().unwrap_or_default().to_owned();
                            let initial_input = cb
                                .get("input")
                                .filter(|i| i.as_object().is_some_and(|m| !m.is_empty()))
                                .cloned();
                            blocks.insert(
                                index,
                                AnthropicBlockAcc::ToolUse {
                                    id,
                                    name,
                                    json_buf: String::new(),
                                    initial_input,
                                },
                            );
                        }
                        _ => {}
                    }
                }
                "content_block_delta" => {
                    let index = v["index"].as_u64().unwrap_or(0) as usize;
                    let delta = &v["delta"];
                    match delta["type"].as_str() {
                        Some("text_delta") => {
                            if let Some(piece) = delta["text"].as_str() {
                                if let Some(AnthropicBlockAcc::Text(buf)) = blocks.get_mut(&index) {
                                    buf.push_str(piece);
                                } else {
                                    blocks.insert(index, AnthropicBlockAcc::Text(piece.to_owned()));
                                }
                                if let Some(at) = shown.get(&index) {
                                    out_events.push(json!({
                                        "type": "stream_event",
                                        "event": {
                                            "type": "content_block_delta",
                                            "index": at,
                                            "delta": {"type": "text_delta", "text": piece}
                                        }
                                    }));
                                }
                            }
                        }
                        Some("thinking_delta") => {
                            if let Some(piece) = delta["thinking"].as_str() {
                                if let Some(AnthropicBlockAcc::Thinking { thinking, .. }) =
                                    blocks.get_mut(&index)
                                {
                                    thinking.push_str(piece);
                                } else {
                                    blocks.insert(
                                        index,
                                        AnthropicBlockAcc::Thinking {
                                            thinking: piece.to_owned(),
                                            signature: String::new(),
                                        },
                                    );
                                }
                                if let Some(at) = shown.get(&index) {
                                    out_events.push(json!({
                                        "type": "stream_event",
                                        "event": {
                                            "type": "content_block_delta",
                                            "index": at,
                                            "delta": {"type": "thinking_delta", "thinking": piece}
                                        }
                                    }));
                                }
                            }
                        }
                        Some("signature_delta") => {
                            if let Some(sig) = delta["signature"].as_str() {
                                if let Some(AnthropicBlockAcc::Thinking { signature, .. }) =
                                    blocks.get_mut(&index)
                                {
                                    signature.push_str(sig);
                                }
                            }
                        }
                        Some("input_json_delta") => {
                            if let Some(part) = delta["partial_json"].as_str() {
                                if let Some(AnthropicBlockAcc::ToolUse { json_buf, .. }) =
                                    blocks.get_mut(&index)
                                {
                                    json_buf.push_str(part);
                                }
                            }
                        }
                        _ => {}
                    }
                }
                "content_block_stop" => {
                    let index = v["index"].as_u64().unwrap_or(0) as usize;
                    if let Some(at) = shown.get(&index) {
                        out_events.push(json!({
                            "type": "stream_event",
                            "event": {"type": "content_block_stop", "index": at}
                        }));
                    }
                }
                "message_delta" => {
                    if let Some(reason) = v
                        .pointer("/delta/stop_reason")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        stop_reason = Some(reason.to_owned());
                    }
                    let u = &v["usage"];
                    if let Some(n) = u["output_tokens"].as_u64() {
                        usage.output_tokens = n;
                    }
                    if let Some(n) = u["input_tokens"].as_u64().filter(|&n| n > 0) {
                        usage.input_tokens = n;
                    }
                    if let Some(n) = u["cache_read_input_tokens"].as_u64().filter(|&n| n > 0) {
                        usage.cache_read_input_tokens = n;
                    }
                    if let Some(n) = u["cache_creation_input_tokens"].as_u64().filter(|&n| n > 0) {
                        usage.cache_creation_input_tokens = n;
                    }
                }
                "message_stop" => done_marker = true,
                "error" => {
                    if !out_events.is_empty() {
                        out.emit_batch(&out_events).await?;
                    }
                    let detail = extract_error_message(trimmed, api_key);
                    return Err(in_stream_error(&v["error"], &detail));
                }
                _ => {}
            }
        }

        if (done_stream || done_marker) && !shown.is_empty() {
            out_events.push(json!({"type": "stream_event", "event": {"type": "message_stop"}}));
        }
        if !out_events.is_empty() {
            out.emit_batch(&out_events).await?;
        }

        if done_stream || done_marker {
            break;
        }
    }

    if !saw_any_event {
        return Err(CallError::Other(
            "API Error: upstream returned an empty or non-SSE stream".into(),
        ));
    }
    if !done_marker && stop_reason.is_none() {
        return Err(CallError::Interrupted(
            "API Error: incomplete model stream".into(),
        ));
    }
    if let Some(reason) = stop_reason
        .as_deref()
        .filter(|r| crate::bridge_extras::provider_aborted(r))
    {
        return Err(CallError::Other(format!(
            "API Error: response stopped by upstream ({reason})"
        )));
    }

    if usage != UsageTotals::default() {
        usage.pricing_speed = Some(speed);
    }
    let mut outcome = ApiStepOutcome {
        usage,
        truncated: matches!(
            stop_reason.as_deref(),
            Some("max_tokens" | "model_context_window_exceeded")
        ),
        ..Default::default()
    };
    // The event puts each block back at the index the chat showed it under, then the rest.
    // A shown block that kept nothing, such as an empty one, leaves blank thinking there.
    let mut content = vec![json!({"type": "thinking", "thinking": ""}); shown.len()];
    for (index, acc) in blocks {
        let from = outcome.blocks.len();
        match acc {
            AnthropicBlockAcc::Thinking {
                thinking,
                signature,
            } => {
                if !thinking.is_empty() || !signature.is_empty() {
                    outcome.blocks.push(ContentBlock::Thinking {
                        thinking,
                        signature: (!signature.is_empty()).then_some(signature),
                    });
                }
            }
            AnthropicBlockAcc::RedactedThinking(data) => {
                if !data.is_empty() {
                    outcome.blocks.push(ContentBlock::RedactedThinking { data });
                }
            }
            AnthropicBlockAcc::Text(text) => {
                if !text.is_empty() {
                    outcome.blocks.push(ContentBlock::Text {
                        text,
                        thought_signature: None,
                    });
                }
            }
            AnthropicBlockAcc::ToolUse {
                id,
                name,
                json_buf,
                initial_input,
            } => {
                if !(outcome.truncated && name.trim().is_empty()) {
                    outcome.tool(id, name, &json_buf, initial_input);
                }
            }
        }
        for block in assistant_event_blocks(&outcome.blocks[from..]) {
            match shown.get(&index) {
                Some(&at) => content[at] = block,
                None => content.push(block),
            }
        }
    }
    outcome.checked().map(|outcome| (outcome, content))
}

#[derive(Default)]
struct OpenAiToolCallAcc {
    id: String,
    name: String,
    arguments: String,
}

fn pricing_speed(tier: &str) -> Option<&'static str> {
    match tier {
        "fast" | "performance" | "priority" => Some("fast"),
        "ultrafast" => Some("ultrafast"),
        "standard" | "default" => Some("standard"),
        _ => None,
    }
}

fn openai_service_tier<'a>(base_url: &str, speed: &'a str) -> Option<&'a str> {
    let trimmed = speed.trim();
    if trimmed.is_empty() {
        return None;
    }
    let is_groq = reqwest::Url::parse(base_url.trim())
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
        .as_deref()
        == Some("api.groq.com");
    match trimmed.to_ascii_lowercase().as_str() {
        "default" | "standard" | "nitro" => None,
        "fast" | "priority" if is_groq => Some("performance"),
        "fast" | "priority" => Some("priority"),
        "ultrafast" => Some("ultrafast"),
        "performance" => Some("performance"),
        _ => Some(trimmed),
    }
}

#[allow(clippy::too_many_arguments)]
async fn call_openai(
    client: &reqwest::Client,
    config: &Config,
    workspace: &Path,
    session_id: &str,
    api_key: &str,
    system: &str,
    turns: &[Turn],
    active_attachments: &[crate::bridge_extras::InlineAttachment],
    tools: &[Value],
    max_tokens_cap: Option<u64>,
    compat: &mut OpenAiCompat,
    call: &mut ModelCall,
    msg_id: &str,
    out: &mut dyn EventSink,
) -> Result<(ApiStepOutcome, Vec<Value>), CallError> {
    let responses = config.protocol == Protocol::Responses;
    let url = if responses {
        format!("{}/responses", openai_base_url(&config.base_url))
    } else {
        openai_chat_url(&config.base_url)
    };
    let is_official_openai = reqwest::Url::parse(config.base_url.trim())
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
        .as_deref()
        == Some("api.openai.com");
    let cache_key = openai_prompt_cache_key(&config.model, system, workspace, session_id, turns);
    let service_tier = config
        .speed
        .as_deref()
        .and_then(|speed| openai_service_tier(&config.base_url, speed));

    let extra_secrets = crate::bridge_extras::web_search_secret_values();
    let mut response = send_sse_with_status(
        api_key,
        &extra_secrets,
        compat,
        call,
        |compat| {
            let (mut messages, had_pdf) = build_openai_messages(
                system,
                turns,
                active_attachments,
                compat.pdf_documents,
                responses.then_some(&compat.replay),
                compat.every_reasoning,
            );
            if compat.no_reasoning {
                for message in messages.iter_mut().filter_map(Value::as_object_mut) {
                    message.remove("reasoning_content");
                }
            }
            let (wire_model, had_nitro) = openrouter_wire_model(
                &config.base_url,
                &config.model,
                config.speed.as_deref(),
                compat.service_tier,
            );
            let effort = config.effort.as_deref().filter(|_| compat.reasoning_effort);
            let mut body = json!({"model": wire_model.as_ref(),"stream":true});
            if let Some(tier) = service_tier.filter(|_| compat.service_tier && !had_nitro) {
                body["service_tier"] = tier.into();
            }
            if compat.prompt_cache_key {
                body["prompt_cache_key"] = cache_key.as_str().into();
            }
            if responses {
                body["input"] = Value::Array(messages);
                body["instructions"] = system.into();
                body["store"] = false.into();
                body["include"] = json!(["reasoning.encrypted_content"]);
                if let Some(effort) = effort {
                    let mut reasoning = json!({"effort": effort});
                    if compat.reasoning_summary {
                        reasoning["summary"] = json!("auto");
                    }
                    body["reasoning"] = reasoning;
                }
                if let Some(cap) = max_tokens_cap.filter(|_| compat.max_tokens_cap) {
                    body["max_output_tokens"] = json!(cap);
                }
            } else {
                body["messages"] = Value::Array(messages);
                if compat.stream_options {
                    body["stream_options"] = json!({"include_usage": true});
                }
                if let Some(effort) = effort {
                    body["reasoning_effort"] = effort.into();
                }
                if let Some(cap) =
                    max_tokens_cap.filter(|_| compat.max_tokens_cap && is_official_openai)
                {
                    body["max_completion_tokens"] = json!(cap);
                }
            }
            if !tools.is_empty() {
                body["tools"] = json!(tools);
            }
            let mut req = client
                .post(&url)
                .header("content-type", "application/json")
                .json(&body);
            if !api_key.is_empty() {
                req = req.header("authorization", format!("Bearer {api_key}"));
            }
            (req, (had_pdf, had_nitro))
        },
        |compat, (had_pdf, had_nitro), status, error| {
            if status == reqwest::StatusCode::NOT_FOUND {
                if had_nitro && compat.service_tier {
                    compat.service_tier = false;
                    return true;
                }
                return false;
            }
            let error = error.to_ascii_lowercase();
            // A rejected option must not silently remove the user's attachment.
            if had_nitro && compat.service_tier {
                compat.service_tier = false;
            } else if compat.prompt_cache_key && error.contains("prompt_cache_key") {
                compat.prompt_cache_key = false;
            } else if compat.service_tier
                && config.speed.is_some()
                && (error.contains("service_tier") || error.contains("service tier"))
            {
                compat.service_tier = false;
            } else if !responses
                && compat.stream_options
                && (error.contains("stream_options") || error.contains("include_usage"))
            {
                compat.stream_options = false;
            } else if had_pdf
                && compat.pdf_documents
                && (error.contains("file part")
                    || error.contains("file_data")
                    || error.contains("pdf"))
            {
                compat.pdf_documents = false;
            } else if !responses
                && !compat.no_reasoning
                && error.contains("reasoning_content")
                && [
                    "unsupported",
                    "not supported",
                    "not permitted",
                    "not allowed",
                    "unknown",
                    "unrecognized",
                    "unexpected",
                    "extra",
                    "additional propert",
                ]
                .iter()
                .any(|kw| error.contains(kw))
            {
                compat.no_reasoning = true;
            } else if !responses
                && !compat.no_reasoning
                && !compat.every_reasoning
                && error.contains("reasoning_content")
                && ["passed back", "missing", "required"]
                    .iter()
                    .any(|kw| error.contains(kw))
            {
                compat.every_reasoning = true;
            } else if responses
                && compat.reasoning_summary
                && config.effort.is_some()
                && (error.contains("reasoning.summary")
                    || error.contains("summary")
                    || (error.contains("verified") && error.contains("organization")))
            {
                compat.reasoning_summary = false;
            } else if compat.reasoning_effort
                && config.effort.is_some()
                && (error.contains("reasoning") || error.contains("effort"))
            {
                compat.reasoning_effort = false;
            } else if compat.max_tokens_cap
                && max_tokens_cap.is_some()
                && (error.contains("max_output_tokens")
                    || error.contains("max_completion_tokens")
                    || error.contains("max_tokens"))
            {
                compat.max_tokens_cap = false;
            } else if compat.prompt_cache_key
                && [
                    "unknown",
                    "unrecognized",
                    "extra",
                    "additional properties",
                    "additional_properties",
                    "unexpected",
                ]
                .iter()
                .any(|kw| error.contains(kw))
            {
                compat.prompt_cache_key = false;
            } else if compat.service_tier
                && config.speed.is_some()
                && [
                    "unknown",
                    "unrecognized",
                    "extra",
                    "additional properties",
                    "additional_properties",
                    "unexpected",
                ]
                .iter()
                .any(|kw| error.contains(kw))
            {
                compat.service_tier = false;
            } else {
                return false;
            }
            true
        },
    )
    .await?;

    let mut decoder = SseDecoder::default();
    let mut speed = service_tier
        .filter(|_| compat.service_tier)
        .and_then(pricing_speed)
        .unwrap_or("standard");
    let mut stream = OpenAiStream {
        emitter: StreamBlockEmitter::with_message_id(msg_id.to_owned()),
        ..Default::default()
    };
    let mut finish_reason: Option<String> = None;
    let mut saw_any_event = false;
    let mut done_marker = false;
    let mut out_events: Vec<Value> = Vec::new();

    loop {
        out_events.clear();
        let (events, done_stream) = decoder
            .read_batch(&mut response, STREAM_CHUNK_TIMEOUT)
            .await?;

        for ev in events {
            let trimmed = ev.data.trim();
            if trimmed.is_empty() {
                continue;
            }
            if !responses && trimmed == "[DONE]" {
                done_marker = true;
                break;
            }
            let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            saw_any_event = true;
            if !v["error"].is_null() {
                if !out_events.is_empty() {
                    out.emit_batch(&out_events).await?;
                }
                let detail = extract_error_message(trimmed, api_key);
                return Err(in_stream_error(&v["error"], &detail));
            }
            if let Some(tier) = v["service_tier"]
                .as_str()
                .or_else(|| v["response"]["service_tier"].as_str())
                .and_then(pricing_speed)
            {
                speed = tier;
            }
            if responses {
                match stream.response_event(&mut out_events, v, &mut compat.replay, api_key) {
                    Ok(true) => {
                        done_marker = true;
                        break;
                    }
                    Ok(false) => continue,
                    Err(err) => {
                        if !out_events.is_empty() {
                            out.emit_batch(&out_events).await?;
                        }
                        return Err(err);
                    }
                }
            }
            if let Some(reason) = v
                .pointer("/choices/0/finish_reason")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                finish_reason = Some(reason.to_owned());
            }
            if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
                stream.record_usage(u);
            }
            if let Some(delta) = v.pointer("/choices/0/delta") {
                if let Some(reason) = delta["reasoning_content"]
                    .as_str()
                    .or_else(|| delta["reasoning"].as_str())
                    .filter(|s| !s.is_empty())
                {
                    stream.push_delta("thinking", reason, &mut out_events);
                }
                if let Some(content) = delta["content"].as_str().filter(|s| !s.is_empty()) {
                    stream.push_delta("text", content, &mut out_events);
                }
                if let Some(refusal) = delta["refusal"].as_str().filter(|s| !s.is_empty()) {
                    stream.refusal.push_str(refusal);
                }
                if let Some(tcs) = delta["tool_calls"].as_array() {
                    for (pos, tc) in tcs.iter().enumerate() {
                        let tc_id = tc["id"].as_str().filter(|s| !s.is_empty());
                        let idx = tc["index"].as_u64().unwrap_or_else(|| {
                            let Some((&last_idx, last_call)) = stream.calls.iter().next_back()
                            else {
                                return 0;
                            };
                            let is_new_id = tc_id.is_some_and(|id| last_call.id != id);
                            if pos > 0 || is_new_id {
                                last_idx + 1
                            } else {
                                last_idx
                            }
                        });
                        let entry = stream.calls.entry(idx).or_default();
                        if let Some(id) = tc_id {
                            entry.id = id.to_owned();
                        }
                        if let Some(name) = tc.pointer("/function/name").and_then(Value::as_str) {
                            if !name.is_empty() {
                                entry.name.push_str(name);
                            }
                        }
                        if let Some(arg) = tc.pointer("/function/arguments").and_then(Value::as_str)
                        {
                            entry.arguments.push_str(arg);
                        }
                    }
                }
            }
        }

        if done_marker || done_stream {
            stream.push_close(&mut out_events);
        }
        if !out_events.is_empty() {
            out.emit_batch(&out_events).await?;
        }

        if done_marker || done_stream {
            break;
        }
    }

    let shown_content = stream.emitter.shown_event_blocks();
    let OpenAiStream {
        reasoning: reasoning_buf,
        text: text_buf,
        refusal: refusal_buf,
        calls: tool_calls,
        mut usage,
        truncated: stream_truncated,
        ..
    } = stream;

    if !saw_any_event {
        return Err(CallError::Other(
            "API Error: upstream returned an empty or non-SSE stream".into(),
        ));
    }
    if !done_marker && finish_reason.is_none() {
        return Err(CallError::Interrupted(
            "API Error: incomplete model stream".into(),
        ));
    }
    if let Some(reason) = finish_reason
        .as_deref()
        .filter(|r| crate::bridge_extras::provider_aborted(r))
    {
        let detail = if refusal_buf.is_empty() {
            String::new()
        } else {
            format!(": {}", scrub_with_env_secrets(&refusal_buf, api_key))
        };
        return Err(CallError::Other(format!(
            "API Error: response stopped by upstream ({reason}){detail}"
        )));
    }
    if !refusal_buf.is_empty() && text_buf.is_empty() && tool_calls.is_empty() {
        return Err(CallError::Other(format!(
            "API Error: response refused by upstream: {}",
            scrub_with_env_secrets(&refusal_buf, api_key)
        )));
    }

    if usage != UsageTotals::default() {
        usage.pricing_speed = Some(speed);
    }
    let mut outcome = ApiStepOutcome {
        usage,
        truncated: stream_truncated || finish_reason.as_deref() == Some("length"),
        ..Default::default()
    };
    if !reasoning_buf.is_empty() {
        outcome.blocks.push(ContentBlock::Thinking {
            thinking: reasoning_buf,
            signature: None,
        });
    }
    if !text_buf.is_empty() {
        outcome.blocks.push(ContentBlock::Text {
            text: text_buf,
            thought_signature: None,
        });
    }
    let first_call = outcome.blocks.len();
    for (_, tc) in tool_calls {
        if outcome.truncated && tc.name.trim().is_empty() {
            continue;
        }
        let id = if tc.id.is_empty() {
            format!("call_{}", uuid::Uuid::new_v4().simple())
        } else {
            tc.id
        };
        outcome.tool(id, tc.name, &tc.arguments, None);
    }
    // The event repeats each block the chat was shown at its index there, then the calls.
    let mut content = shown_content;
    content.extend(assistant_event_blocks(&outcome.blocks[first_call..]));
    outcome.checked().map(|outcome| (outcome, content))
}

struct ApiAdapter<'a> {
    config: Config,
    workspace: &'a Path,
    session_id: String,
    api_key: &'a str,
    client: &'a reqwest::Client,
    gemini_auth: Option<Arc<tokio::sync::Mutex<GeminiAuth>>>,
    tool_ctx: ToolContext,
    system: String,
    tools: Vec<Value>,
    prefix_bytes: usize,
    subagent_depth: u8,
    active_attachments: Vec<crate::bridge_extras::InlineAttachment>,
    turns: Vec<Turn>,
    anthropic_compat: AnthropicCompat,
    openai_compat: OpenAiCompat,
    gemini_compat: GeminiCompat,
}

impl ProviderAdapter for ApiAdapter<'_> {
    type HistoryStep = Vec<ContentBlock>;
    type ToolRecord = ToolResultBlock;
    type BatchReadOutput = (String, bool);

    fn compact_for_budget(&mut self, budget_tokens: u64) {
        let effective_budget = resolve_compaction_budget_tokens(budget_tokens);
        bridge_shared::compact_turns_for_budget(
            &mut self.turns,
            self.prefix_bytes,
            &self.active_attachments,
            effective_budget,
        );
    }

    fn compact_emergency(&mut self) -> bool {
        // Some relays count max_tokens against the window or word an output cap like a
        // context error, so the request after compaction asks for the default.
        self.anthropic_compat.long_output = false;
        compact_turns_emergency(&mut self.turns, self.prefix_bytes, &self.active_attachments)
    }

    fn call_model<'b>(
        &'b mut self,
        iteration: usize,
        model_call: &'b mut ModelCall,
        sink: &'b mut dyn EventSink,
    ) -> bridge_shared::ModelStepFuture<'b, Self::HistoryStep> {
        let msg_id = if self.config.protocol == Protocol::Gemini {
            format!("gemini-{}", iteration + 1)
        } else {
            format!("api-{}", iteration + 1)
        };
        Box::pin(async move {
            let max_tokens_cap = (self.subagent_depth > 0).then_some(SUBAGENT_MAX_TOKENS);
            // Only negotiate while every request was an initial HTTP 404. An
            // option retry, interrupted stream or tool call locks the format.
            let mut fallback = self.config.fallback_protocols.iter().copied();
            let mut negotiate = iteration == 0 && model_call.requests == 0;
            let (outcome, content) = loop {
                let before = model_call.requests;
                let result = match self.config.protocol {
                    Protocol::Anthropic => {
                        call_anthropic(
                            self.client,
                            &self.config,
                            self.api_key,
                            &self.system,
                            &self.turns,
                            &self.active_attachments,
                            &self.tools,
                            max_tokens_cap,
                            &mut self.anthropic_compat,
                            model_call,
                            &msg_id,
                            sink,
                        )
                        .await
                    }
                    Protocol::OpenAi | Protocol::Responses => {
                        call_openai(
                            self.client,
                            &self.config,
                            self.workspace,
                            &self.session_id,
                            self.api_key,
                            &self.system,
                            &self.turns,
                            &self.active_attachments,
                            &self.tools,
                            max_tokens_cap,
                            &mut self.openai_compat,
                            model_call,
                            &msg_id,
                            sink,
                        )
                        .await
                    }
                    Protocol::Gemini => {
                        let auth = self
                            .gemini_auth
                            .as_ref()
                            .ok_or_else(|| CallError::Other("Missing Gemini auth state".into()))?;
                        match gemini_bridge::call_gemini(
                            self.client,
                            auth,
                            &self.config.model,
                            &self.system,
                            &self.turns,
                            &self.active_attachments,
                            &self.tools,
                            self.config.effort.as_deref(),
                            max_tokens_cap,
                            &mut self.gemini_compat,
                            model_call,
                            &msg_id,
                            &self.tool_ctx.toolset,
                            sink,
                        )
                        .await
                        {
                            Ok((outcome, content, secrets)) => {
                                self.tool_ctx.set_extra_secrets(secrets);
                                Ok((outcome, content))
                            }
                            Err(err) => Err(err),
                        }
                    }
                };
                negotiate &= model_call.requests == before + 1;
                if let (true, Err(CallError::NotFound(_)), Some(protocol)) =
                    (negotiate, &result, fallback.next())
                {
                    self.config.protocol = protocol;
                    self.tools = self.tool_ctx.wire_tools(protocol);
                    self.prefix_bytes = self
                        .system
                        .len()
                        .saturating_add(crate::bridge_extras::json_entries_bytes(&self.tools));
                    continue;
                }
                break result?;
            };
            if !self.anthropic_compat.replay_thinking {
                // The call succeeded without earlier thinking. Drop all of it, thinking-only
                // steps included, so later calls send the new blocks after the same messages.
                drop_thinking(&mut self.turns);
                self.anthropic_compat.replay_thinking = true;
            }
            let step_text: String = outcome
                .blocks
                .iter()
                .filter_map(|b| match b {
                    ContentBlock::Text { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            let assistant_message = (!content.is_empty()).then(|| {
                if self.config.protocol == Protocol::Gemini {
                    json!({
                        "id": msg_id,
                        "role": "assistant",
                        "content": content,
                    })
                } else {
                    json!({
                        "id": msg_id,
                        "content": content,
                    })
                }
            });
            let mut malformed = outcome.malformed_tools;
            let tool_calls = outcome
                .blocks
                .iter()
                .filter_map(|b| match b {
                    ContentBlock::ToolUse {
                        id, name, input, ..
                    } => Some(AdapterToolCall {
                        id: id.clone(),
                        name: name.clone(),
                        input: input.clone(),
                        malformed_error: malformed.remove(id),
                    }),
                    _ => None,
                })
                .collect();
            let step_usage = (outcome.usage != UsageTotals::default()).then_some(outcome.usage);
            Ok(AdapterStep {
                step_usage,
                step_text,
                assistant_message,
                history_step: outcome.blocks,
                tool_calls,
                truncated: outcome.truncated,
            })
        })
    }

    fn format_call_error(&self, raw_err: &str) -> String {
        truncate_utf8(&self.tool_ctx.scrub(raw_err), MAX_ERROR_MSG_BYTES)
    }

    fn check_final_turn(
        &self,
        step: &AdapterStep<Self::HistoryStep>,
        final_text: &str,
    ) -> Result<(), (String, bool)> {
        // A submitted approval tells the Bot to end without a word, so silence after a tool is fine.
        let tool_ran = self
            .turns
            .last()
            .is_some_and(|turn| turn.steps.iter().any(|s| !s.tool_results.is_empty()));
        if step.step_text.trim().is_empty()
            && (step.truncated || (final_text.trim().is_empty() && !tool_ran))
        {
            let msg = if step.truncated {
                "API Error: output limit reached before producing a response"
            } else {
                "API Error: upstream returned an empty response"
            };
            Err((msg.into(), step.assistant_message.is_none()))
        } else {
            Ok(())
        }
    }

    fn record_final_step(&mut self, history_step: Self::HistoryStep) {
        if let Some(current) = self.turns.last_mut() {
            current.steps.push(Step {
                assistant: history_step,
                tool_results: Vec::new(),
            });
        }
    }

    fn can_batch_read(&self, call: &AdapterToolCall) -> Option<String> {
        self.tool_ctx.can_batch_read(call)
    }

    fn run_batch_builtin_read<'b>(
        &'b self,
        name: String,
        input: Value,
    ) -> LocalBoxFuture<'b, Self::BatchReadOutput> {
        Box::pin(async move { self.tool_ctx.execute(&name, &input).await })
    }

    fn finish_batch_read(
        &self,
        call: &AdapterToolCall,
        (content, is_error): Self::BatchReadOutput,
    ) -> AdapterToolReply<Self::ToolRecord> {
        AdapterToolReply::from_text(&call.id, content, is_error)
    }

    fn is_builtin_subagent(&self, name: &str) -> bool {
        self.tool_ctx.is_builtin_subagent(name)
    }

    fn format_malformed_or_quota_error(
        &self,
        call: &AdapterToolCall,
        err: String,
        _is_subagent: bool,
    ) -> AdapterToolReply<Self::ToolRecord> {
        AdapterToolReply::from_text(&call.id, self.tool_ctx.scrub(&err), true)
    }

    fn run_subagents<'b>(
        &'b mut self,
        call: &'b AdapterToolCall,
        tasks: Vec<crate::bridge_extras::SubagentTask>,
    ) -> LocalBoxFuture<'b, (AdapterToolReply<Self::ToolRecord>, UsageTotals)> {
        Box::pin(async move {
            let (content, is_error, sub_usage) = run_spawn_subagent(
                &self.config,
                self.workspace,
                self.api_key,
                self.client,
                self.gemini_auth.clone(),
                &self.tool_ctx,
                tasks,
            )
            .await;
            if let Some(auth) = &self.gemini_auth {
                let secrets = auth.lock().await.secrets_to_scrub();
                self.tool_ctx.set_extra_secrets(secrets);
            }
            (
                AdapterToolReply::from_text(&call.id, content, is_error),
                sub_usage,
            )
        })
    }

    fn execute_tool<'b>(
        &'b self,
        call: &'b AdapterToolCall,
    ) -> LocalBoxFuture<'b, AdapterToolReply<Self::ToolRecord>> {
        Box::pin(async move {
            let (content, is_error) = self.tool_ctx.execute(&call.name, &call.input).await;
            AdapterToolReply::from_text(&call.id, content, is_error)
        })
    }

    fn is_builtin_for_progress(&self, name: &str) -> bool {
        !self.tool_ctx.is_mcp(name)
    }

    fn record_tool_step(
        &mut self,
        history_step: Self::HistoryStep,
        mut records: Vec<Self::ToolRecord>,
        hint: Option<&'static str>,
    ) {
        if let (Some(hint), Some(last)) = (hint, records.last_mut()) {
            // Bracketed like the runtime's other suffixes, so it reads as a note, not file text.
            // `progress::excerpt` strips this exact form.
            last.content = format!("{}\n\n[{hint}]", last.content);
        }
        if let Some(current) = self.turns.last_mut() {
            current.steps.push(Step {
                assistant: history_step,
                tool_results: records,
            });
        }
    }

    fn user_tool_results_message(&self, result_blocks: Vec<Value>) -> Value {
        json!({ "content": result_blocks })
    }

    fn save_session_opt(&self, session_id: &str) -> Option<Result<(), String>> {
        self.config
            .sessions_dir
            .as_deref()
            .map(|dir| save_turn_session(Some(dir), session_id, &self.turns, MAX_SAVED_TURNS))
    }

    fn try_follow_up<'b>(
        &'b mut self,
        session_id: &'b str,
    ) -> LocalBoxFuture<'b, Result<bool, String>> {
        Box::pin(async move {
            let sessions_dir = self.config.sessions_dir.as_deref();
            progress::follow_up(
                self.tool_ctx.proxy.as_ref(),
                &mut self.turns,
                |user| Turn {
                    user,
                    attachments: Vec::new(),
                    steps: Vec::new(),
                    has_inline_attachments: false,
                },
                |history| save_turn_session(sessions_dir, session_id, history, MAX_SAVED_TURNS),
            )
            .await
        })
    }

    fn scrub_final_text(&self, text: &str) -> String {
        self.tool_ctx.scrub(text)
    }

    fn max_turns_error(&self, max_iterations: usize) -> String {
        format!("Reached maximum tool loop limit ({max_iterations} iterations)")
    }
}

fn should_fallback_subagent_model(err: &str, usage: &UsageTotals) -> bool {
    if *usage != UsageTotals::default() {
        return false;
    }
    let lower = err.to_ascii_lowercase();
    lower.contains("404")
        || lower.contains("400")
        || lower.contains("not_found")
        || lower.contains("not found")
        || lower.contains("model")
}

async fn run_spawn_subagent(
    parent_config: &Config,
    workspace: &Path,
    api_key: &str,
    client: &reqwest::Client,
    gemini_auth: Option<Arc<tokio::sync::Mutex<GeminiAuth>>>,
    tool_ctx: &ToolContext,
    tasks: Vec<crate::bridge_extras::SubagentTask>,
) -> (String, bool, UsageTotals) {
    let scout_model = if parent_config.protocol == Protocol::Gemini {
        gemini_bridge::subagent_scout_model_gemini(
            parent_config.gemini_vendor.unwrap_or(VendorKind::Google),
            &parent_config.base_url,
            &parent_config.model,
        )
    } else {
        subagent_scout_model_api(
            &parent_config.base_url,
            parent_config.protocol,
            &parent_config.model,
        )
    };
    let fallback_config = Config {
        protocol: parent_config.protocol,
        fallback_protocols: Vec::new(),
        gemini_vendor: parent_config.gemini_vendor,
        base_url: parent_config.base_url.clone(),
        model: parent_config.model.clone(),
        access: Access::ReadOnly,
        offline_commands: parent_config.offline_commands,
        no_builtin_tools: false,
        effort: Some("low".into()),
        speed: None,
        resume: None,
        lease: None,
        sessions_dir: None,
        blocked_loopback_ports: parent_config.blocked_loopback_ports.clone(),
    };
    let primary_config = match &scout_model {
        Some(fast) => {
            let mut cfg = fallback_config.clone();
            cfg.model = fast.clone();
            cfg
        }
        None => fallback_config.clone(),
    };
    let has_scout = scout_model.is_some();

    bridge_shared::fan_out_subagents(
        tasks,
        |prompt, usage_acc| {
            let primary_cfg = primary_config.clone();
            let fallback_cfg = fallback_config.clone();
            let ws = workspace.to_path_buf();
            let auth_clone = gemini_auth.clone();
            async move {
                let mut noop = NoopEventSink;
                let first = execute_run_inner(
                    &primary_cfg,
                    &ws,
                    &prompt,
                    api_key,
                    None,
                    client,
                    auth_clone.clone(),
                    &mut noop,
                    1,
                    crate::bridge_extras::SUBAGENT_MAX_ITERATIONS,
                    false,
                    Some(usage_acc.clone()),
                )
                .await;
                match first {
                    Err(err) if has_scout => {
                        let used = *usage_acc.lock().unwrap();
                        if should_fallback_subagent_model(&err, &used) {
                            let mut noop_retry = NoopEventSink;
                            return execute_run_inner(
                                &fallback_cfg,
                                &ws,
                                &prompt,
                                api_key,
                                None,
                                client,
                                auth_clone,
                                &mut noop_retry,
                                1,
                                crate::bridge_extras::SUBAGENT_MAX_ITERATIONS,
                                false,
                                Some(usage_acc),
                            )
                            .await;
                        }
                        Err(err)
                    }
                    other => other,
                }
            }
        },
        |total: &mut UsageTotals, sub| total.add_from(&sub),
        |text| tool_ctx.scrub(text),
    )
    .await
}

async fn resolve_http_client(base_url: &str) -> Result<Option<reqwest::Client>, String> {
    let parsed_url =
        reqwest::Url::parse(base_url).map_err(|_| "Invalid --base-url: must be a valid URL")?;
    let is_loopback = is_loopback_base_url(base_url);
    match parsed_url.host_str() {
        Some(host) if is_loopback && is_localhost_name(host) => {
            let port = parsed_url
                .port_or_known_default()
                .ok_or("Invalid --base-url: missing port for localhost")?;
            let addrs = verify_localhost_addrs(host, port).await?;
            let client = reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .resolve_to_addrs(host, &addrs)
                .build()
                .map_err(|_| "Failed to create HTTP client")?;
            Ok(Some(client))
        }
        _ => Ok(None),
    }
}

/// Runs one unified API/Gemini turn for a bridge subcommand. Call it only from the bridge's own
/// process: the runner's OS sandbox around that process is what hides protected paths from the
/// file tools.
pub(crate) async fn execute_bridge<W: AsyncWrite + Unpin + Send>(
    config: Config,
    workspace: &Path,
    prompt: &str,
    credential: String,
    lease_config: Option<ProxyConfig>,
    out: &mut W,
) -> Result<(), String> {
    let mut sink = AsyncWriterSink(out);
    execute_bridge_sink(
        config,
        workspace,
        prompt,
        credential,
        lease_config,
        &mut sink,
    )
    .await
}

pub(crate) async fn execute_bridge_sink(
    mut config: Config,
    workspace: &Path,
    prompt: &str,
    credential: String,
    lease_config: Option<ProxyConfig>,
    sink: &mut dyn EventSink,
) -> Result<(), String> {
    let cred = bridge_shared::SecretString(credential);
    if config.protocol == Protocol::Gemini {
        config.model = gemini_bridge::normalize_model_id(&config.model);
        if !gemini_bridge::valid_model_id(&config.model) {
            return Err("Invalid Gemini model ID".into());
        }
        if config.base_url.trim().is_empty() {
            config.base_url = config
                .gemini_vendor
                .unwrap_or(VendorKind::Google)
                .default_base_url()
                .to_owned();
        }
    }
    config.base_url = validate_base_url(&config.base_url)?;
    if config.protocol != Protocol::Gemini {
        validate_credential_policy(&config.base_url, cred.as_str())?;
    }
    validate_loopback_target(&config.base_url, &config.blocked_loopback_ports)?;

    let pinned = resolve_http_client(&config.base_url).await?;
    let is_loopback = is_loopback_base_url(&config.base_url);
    let client = match pinned.as_ref() {
        Some(c) => c,
        None if is_loopback => crate::http_client::no_proxy_no_redirect(),
        None => crate::http_client::no_redirect(),
    };
    let gemini_auth = if config.protocol == Protocol::Gemini {
        Some(Arc::new(tokio::sync::Mutex::new(GeminiAuth::new(
            config.gemini_vendor.unwrap_or(VendorKind::Google),
            config.base_url.clone(),
            cred.as_str().to_owned(),
        )?)))
    } else {
        None
    };

    execute_run_inner(
        &config,
        workspace,
        prompt,
        if config.protocol == Protocol::Gemini {
            ""
        } else {
            cred.as_str()
        },
        lease_config,
        client,
        gemini_auth,
        sink,
        0,
        MAX_ITERATIONS,
        true,
        None,
    )
    .await
    .map(|_| ())
}

#[allow(clippy::too_many_arguments)]
fn execute_run_inner<'a>(
    config: &'a Config,
    workspace: &'a Path,
    prompt: &'a str,
    api_key: &'a str,
    lease_config: Option<ProxyConfig>,
    client: &'a reqwest::Client,
    gemini_auth: Option<Arc<tokio::sync::Mutex<GeminiAuth>>>,
    sink: &'a mut dyn EventSink,
    subagent_depth: u8,
    max_iterations: usize,
    persist_session: bool,
    usage_acc: Option<Arc<Mutex<UsageTotals>>>,
) -> LocalBoxFuture<'a, Result<String, String>> {
    Box::pin(async move {
        let is_gemini = config.protocol == Protocol::Gemini;
        let checked_base_url = if is_gemini && config.base_url.trim().is_empty() {
            validate_base_url(
                config
                    .gemini_vendor
                    .unwrap_or(VendorKind::Google)
                    .default_base_url(),
            )?
        } else {
            validate_base_url(&config.base_url)?
        };
        validate_loopback_target(&checked_base_url, &config.blocked_loopback_ports)?;
        if !is_gemini {
            validate_credential_policy(&checked_base_url, api_key)?;
        } else if !gemini_bridge::valid_model_id(&config.model) {
            return Err("Invalid Gemini model ID".into());
        }
        let session_id = config
            .resume
            .clone()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let mut turns = if persist_session && config.resume.is_some() {
            load_turn_session(config.sessions_dir.as_deref(), &session_id)?
        } else {
            Vec::new()
        };

        let tool_ctx = ToolContext::init_with_options(
            workspace.to_path_buf(),
            config.access,
            config.offline_commands,
            config.no_builtin_tools,
            api_key.to_owned(),
            lease_config,
            config.lease.as_deref(),
            subagent_depth,
            is_gemini.then_some("gemini-bridge"),
        )
        .await;
        if let Some(auth) = &gemini_auth {
            let secrets = auth.lock().await.secrets_to_scrub();
            tool_ctx.set_extra_secrets(secrets);
        }
        let can_follow_up = config.sessions_dir.is_some() && tool_ctx.can_follow_up;
        let system = bridge_shared::bridge_system_prompt(
            config.access,
            config.offline_commands,
            config.no_builtin_tools,
            !tool_ctx.mcp_names.is_empty(),
            tool_ctx.allow_web,
            subagent_depth,
        );
        let (user, attachments, active_attachments) = if config.no_builtin_tools {
            (prompt.to_owned(), Vec::new(), Vec::new())
        } else {
            crate::bridge_extras::prepare_attachments(workspace, prompt)
        };
        turns.push(Turn {
            user,
            attachments,
            steps: Vec::new(),
            has_inline_attachments: !active_attachments.is_empty(),
        });
        let tools = tool_ctx.wire_tools(config.protocol);
        let prefix_bytes = system
            .len()
            .saturating_add(crate::bridge_extras::json_entries_bytes(&tools));

        let mut effective_config = config.clone();
        if subagent_depth > 0 {
            effective_config.effort = Some("low".into());
        } else if effective_config.effort.is_none() {
            effective_config.effort = resolve_effective_api_effort(
                effective_config.protocol,
                &effective_config.model,
                prompt,
                !active_attachments.is_empty(),
            );
        }

        let openai_compat = OpenAiCompat::new(&effective_config);
        let mut adapter = ApiAdapter {
            config: effective_config,
            workspace,
            session_id: session_id.clone(),
            api_key,
            client,
            gemini_auth,
            tool_ctx,
            system,
            tools,
            prefix_bytes,
            subagent_depth,
            active_attachments,
            turns,
            anthropic_compat: AnthropicCompat::default(),
            openai_compat,
            gemini_compat: GeminiCompat::default(),
        };
        run_agent_turn_loop(
            &mut adapter,
            LoopOpts {
                model: config.model.clone(),
                session_id,
                subagent_depth,
                max_iterations,
                persist_session,
                no_builtin_tools: config.no_builtin_tools,
                can_follow_up,
                api_bridge_init_flag: !is_gemini,
                usage_acc,
            },
            sink,
        )
        .await
    })
}

pub async fn run(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let config = Config::parse(args)?;
    let mut launch = read_bridge_launch(LAUNCH_ENVELOPE_PREFIX, "API", None, None).await?;
    crate::usage::set_context_window(&config.model, launch.context_window);
    let credential = std::mem::take(&mut launch.credential.0);
    let workspace = std::env::current_dir()?;
    let mut stdout = tokio::io::stdout();
    execute_bridge(
        config,
        &workspace,
        &launch.prompt,
        credential,
        launch.lease_config,
        &mut stdout,
    )
    .await
    .map_err(|e| -> Box<dyn std::error::Error> { e.into() })
}

#[cfg(test)]
fn load_session(dir: Option<&Path>, id: &str) -> Result<Vec<Turn>, String> {
    load_turn_session(dir, id)
}

#[cfg(test)]
fn save_session(dir: Option<&Path>, id: &str, turns: &[Turn]) -> Result<(), String> {
    save_turn_session(dir, id, turns, MAX_SAVED_TURNS)
}

#[cfg(test)]
pub(crate) mod tests;
