//! Normalize provider output, retain terminal replies, and bound saved stream data.
use super::*;

// Read in full so the run's outcome and final reply are understood, however long they are.
pub(super) const MAX_LINE: usize = 1024 * 1024;
pub(super) const MAX_SAVED_LINE: usize = 64 * 1024;
pub(super) const MAX_EVENTS: usize = 10_000;
pub(super) const MAX_STREAM_BYTES: usize = 4 * 1024 * 1024;

#[derive(Default, Debug)]
pub(super) struct StreamSummary {
    pub(super) terminal_success: bool,
    pub(super) failed: bool,
    /// A failure that says the plan's usage or the service's rate ran out.
    pub(super) limited: bool,
    /// A failure that says the key was turned away.
    pub(super) refused: bool,
    pub(super) login_issue: bool,
    /// The run's last word was a missing sign-in, not a retry it got over.
    pub(super) signed_out: bool,
    /// A transient upstream/network/overload failure eligible for auto-failover.
    pub(super) upstream_error: bool,
    pub(super) restriction: Option<&'static str>,
    /// What a refused step is told, by the permission mode Claude Code's first line names.
    pub(super) denied: Option<&'static str>,
}
const SANDBOX_UNAVAILABLE: &str = "执行节点无法启动沙盒，请检查沙盒依赖和系统配置。";
/// macOS runs no sandbox inside another, so below Full neither a command nor the engine running it
/// can open one of its own.
const NESTED_SANDBOX: &str = "这条命令没能启动沙盒，所以没有运行。";
const FILE_READ_ONLY: &str = "命令尝试写入只读位置，写入已被拒绝。";
const NETWORK_DENIED: &str = "执行节点的网络规则拒绝了此连接。";
const CLAUDE_CLI_OUTDATED: &str = "本机 Claude Code 版本过旧，不支持当前模型。请到「设置 › 模型供应商」升级 Claude Code，或在终端运行 claude update 后重试。";
const READ_ONLY_DENIED: &str = "当前文件权限不允许这一步，所以没有做。";
const STEP_DENIED: &str = "这一步没有获准，所以没有做。";
/// Claude Code was told to skip its permission checks and still refused: its own rules did it.
const CLAUDE_DENIED: &str = "Claude Code 自己拦下了这一步，和这个 Bot 的权限无关。可能是 Claude Code 设置里的拒绝、询问规则或 hook，也可能是它对高危命令的保护。";

const RESTRICTION_MARKERS: [(&str, &str); 7] = [
    ("sandbox is required", SANDBOX_UNAVAILABLE),
    ("sandbox failed to initialize", SANDBOX_UNAVAILABLE),
    ("sandbox is unavailable", SANDBOX_UNAVAILABLE),
    ("sandbox-exec: sandbox_apply:", SANDBOX_UNAVAILABLE),
    ("read-only file system", FILE_READ_ONLY),
    ("host-not-allowed", NETWORK_DENIED),
    ("proxy refused to allow connection", NETWORK_DENIED),
];

pub fn rejection(text: &str) -> Option<&'static str> {
    let text = text.to_ascii_lowercase();
    if text.starts_with("bwrap:") || (text.contains("bwrap:") && text.contains("namespace")) {
        return Some(SANDBOX_UNAVAILABLE);
    }
    if text.contains("claude code")
        && (text.contains("does not support this model") || text.contains("or newer is required"))
        && text.contains("claude update")
    {
        return Some(CLAUDE_CLI_OUTDATED);
    }
    RESTRICTION_MARKERS
        .iter()
        .find_map(|&(phrase, message)| text.contains(phrase).then_some(message))
}

/// [`rejection`] of what a command printed. There this marker comes from a sandbox opened inside
/// the run's, which works.
fn output_rejection(text: &str) -> Option<&'static str> {
    if text.contains("sandbox-exec: sandbox_apply:") {
        return Some(NESTED_SANDBOX);
    }
    rejection(text)
}

fn denied_tool(name: &Value) -> Option<&'static str> {
    let name = name.as_str()?;
    if matches!(
        name.strip_prefix("mcp__genmubot__"),
        Some("connector_list" | "connector_request" | "connector_tools" | "connector_call")
    ) {
        return Some("connector");
    }
    [
        "Bash",
        "PowerShell",
        "Read",
        "Write",
        "Edit",
        "Grep",
        "Glob",
        "WebSearch",
        "WebFetch",
        "Agent",
        "Task",
    ]
    .into_iter()
    .find(|known| *known == name)
}

/// A native tool can be denied even when its turn goes on to finish normally.
fn tool_rejections(
    value: &Value,
    denied: &'static str,
) -> Vec<(Option<&'static str>, &'static str)> {
    match value["type"].as_str() {
        Some("result") => value["permission_denials"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|denial| (denied_tool(&denial["tool_name"]), denied))
            .collect(),
        Some("item.completed")
            if value["item"]["type"] == "command_execution"
                && value["item"]["exit_code"]
                    .as_i64()
                    .is_some_and(|code| code != 0) =>
        {
            value["item"]["aggregated_output"]
                .as_str()
                .and_then(output_rejection)
                .map(|message| (Some("command"), message))
                .into_iter()
                .collect()
        }
        Some("user") => value["message"]["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|block| block["type"] == "tool_result" && block["is_error"] == true)
            .filter_map(|block| {
                output_rejection(&block["content"].to_string()).map(|message| (None, message))
            })
            .collect(),
        _ => Vec::new(),
    }
}

// Claude repeats the complete tools' input in its terminal result. Replay only needs their names.
fn trim_denials(value: &mut Value) {
    if value["type"] == "result" {
        if let Some(denials) = value
            .get_mut("permission_denials")
            .and_then(Value::as_array_mut)
        {
            for denial in denials {
                *denial = if denied_tool(&denial["tool_name"]).is_some() {
                    json!({"tool_name":denial["tool_name"]})
                } else {
                    Value::Null
                };
            }
        }
    }
}
/// How each CLI words a spent plan window or a refused rate.
pub(super) fn limit_hit(text: &str) -> bool {
    // A full context window is not a spent plan.
    let text = text
        .to_ascii_lowercase()
        .replace("context limit reached", "");
    [
        "usage limit",
        "hit your limit",
        "limit reached",
        "rate limit",
        "rate_limit",
        "quota",
        "too many requests",
        "api error: 429",
        "resource_exhausted",
    ]
    .iter()
    .any(|said| text.contains(said))
}
const KEY_REFUSED_MARKERS: [&str; 9] = [
    "authentication_failed",
    "authentication_error",
    "failed to authenticate",
    "missing bearer",
    "invalid_api_key",
    "invalid x-api-key",
    "401 unauthorized",
    "api error: 401",
    "unexpected status 401",
];

/// How the CLIs word a key that was explicitly turned away as invalid/unauthenticated: 401 or an
/// authentication error (generic 403 permission/model/region errors are left as per-request hints
/// rather than marking the whole vendor key rejected). Only the wording is read; none is kept.
pub fn key_refused(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    KEY_REFUSED_MARKERS.iter().any(|said| text.contains(said))
}

/// Failures another try cannot mend: auth/client 4xx, key refusal, sandbox restrictions,
/// context limits, and safety/refusal stops.
pub(crate) fn permanent_failure(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    const PERMANENT_MARKERS: &[&str] = &[
        "invalid_api_key",
        "authentication",
        "unauthorized",
        "permission",
        "context_length",
        "maximum context",
        "content_filter",
        "response refused",
        "safety",
    ];
    key_refused(text)
        || rejection(text).is_some()
        || PERMANENT_MARKERS.iter().any(|m| lower.contains(m))
        || ["400", "401", "403", "404"]
            .iter()
            .any(|code| crate::has_http_status_indicator(&lower, code))
}

/// Transient upstream/overload/network/timeout failures eligible for automatic failover.
pub(crate) fn upstream_error_hit(text: &str) -> bool {
    if permanent_failure(text) {
        return false;
    }
    upstream_marker(&text.to_ascii_lowercase())
}

pub(crate) fn upstream_marker(lower: &str) -> bool {
    const UPSTREAM_MARKERS: &[&str] = &[
        "server_error",
        "overloaded_error",
        "bad gateway",
        "service unavailable",
        "gateway timeout",
        "stream timed out",
        "insufficient_system_resource",
        "api error: network ",
        // A built-in API runner's stream that broke again on its single replay. The colon
        // keeps out Claude Code's own `is_api_error_message` and `api_error_*` keys.
        "api_error:",
        "incomplete model stream",
        "stream interrupted",
        "upstream connection failed",
        "upstream request timed out",
    ];
    UPSTREAM_MARKERS.iter().any(|m| lower.contains(m))
        || ["500", "502", "503", "504", "529"]
            .iter()
            .any(|code| crate::has_http_status_indicator(lower, code))
}
/// A 404 for an endpoint or a 400 for a bad parameter says nothing about the model.
pub(crate) fn model_rejection(lower: &str) -> Option<&'static str> {
    if crate::has_http_status_indicator(lower, "403") || lower.contains("model access denied") {
        Some(crate::turn_failure::MODEL_ACCESS_DENIED)
    } else if lower.contains("model not found")
        || lower.contains("model is not available")
        || lower
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|word| matches!(word, "model_not_found" | "invalid_model"))
    {
        Some(crate::turn_failure::MODEL_GONE)
    } else {
        None
    }
}

fn failure_detail(v: &Value) -> String {
    let mut parts = Vec::new();
    for key in ["result", "error", "errors", "message"] {
        if let Some(field) = v.get(key).filter(|val| !val.is_null()) {
            match field {
                Value::String(text) if text.is_empty() => {}
                Value::String(text) => parts.push(text.clone()),
                Value::Array(items) if items.is_empty() => {}
                _ => parts.push(field.to_string()),
            }
        }
    }
    parts.join("\n")
}

impl StreamSummary {
    /// Whether this failure is about signing in.
    fn observe_failure(&mut self, detail: &str) -> bool {
        self.limited |= limit_hit(detail);
        let lower = detail.to_ascii_lowercase();
        let refused = key_refused(detail) || crate::has_http_status_indicator(&lower, "401");
        let login_issue =
            lower.contains("not logged in") || lower.contains("authentication failed or timed out");
        self.refused |= refused;
        self.login_issue |= login_issue;
        self.upstream_error |= upstream_error_hit(detail);
        self.restriction = self
            .restriction
            .or_else(|| rejection(detail))
            .or_else(|| model_rejection(&lower));
        refused || login_issue
    }

    pub(super) fn observe(&mut self, provider: &str, v: &Value) {
        if v["type"] == "system" && v["subtype"] == "init" {
            self.denied = Some(match v["permissionMode"].as_str() {
                Some("bypassPermissions") => CLAUDE_DENIED,
                Some("dontAsk") => READ_ONLY_DENIED,
                _ => STEP_DENIED,
            });
        }
        let failure = v["is_error"] == true
            || !v["error"].is_null()
            || ["error", "turn.failed"].contains(&v["type"].as_str().unwrap_or(""))
            || (v["type"] == "result" && v["subtype"] != "success");
        if failure {
            let signed_out = self.observe_failure(&failure_detail(v));
            if ["result", "error", "turn.failed"].contains(&v["type"].as_str().unwrap_or("")) {
                self.signed_out = signed_out;
            }
        }
        match provider {
            "codex" => {
                if v["type"] == "turn.completed" {
                    self.terminal_success = true;
                    // A reconnect notice is an `error` too; the turn finishing settles it.
                    self.failed = false;
                }
                if v["type"] == "result" {
                    if v["subtype"] == "success" && v["is_error"] != true {
                        self.terminal_success = true;
                    } else {
                        self.failed = true;
                    }
                }
                if v["type"] == "turn.failed" || v["type"] == "error" {
                    self.failed = true;
                }
            }
            _ => {
                if v["type"] == "result" {
                    if v["subtype"] == "success" && v["is_error"] != true {
                        self.terminal_success = true;
                    } else {
                        self.failed = true;
                    }
                }
                if v["type"] == "error" {
                    self.failed = true;
                }
            }
        }
    }
}

/// Antigravity and OpenCode each print their own stream. Retold as Claude's, the chat, the session and
/// the outcome are read the one way the app already reads Claude.
#[derive(Default)]
struct Retell {
    session: Option<String>,
    /// Antigravity's reply so far, streamed as one message until a tool or the end closes it.
    text: String,
    /// Antigravity's tool steps already told, which update more than once.
    tools: Vec<u64>,
    /// Antigravity's tool steps whose terminal DONE/ERROR result was already emitted.
    tools_done: std::collections::HashSet<u64>,
    message: Option<String>,
    messages: usize,
    last: String,
    asked_user: bool,
    /// Antigravity's `ask_user` step, and `asked_user` before it: a refused one asked nothing.
    asking: Option<(u64, bool)>,
    error: Option<String>,
    stopped: bool,
    ended: bool,
    /// For a resumed Antigravity session the terminal counters may include earlier turns.
    agy_steps: std::collections::BTreeMap<u64, Option<AgyUsage>>,
    agy_steps_incomplete: bool,
    /// OpenCode's tokens over every step, told the way Claude tells them: input, cache read,
    /// cache write and output, then the last step's whole prompt.
    usage: [i64; 5],
}
#[derive(Clone, Copy, Default)]
struct AgyUsage {
    input: i64,
    output: i64,
    cache_read: i64,
    thinking: i64,
}
impl AgyUsage {
    fn read(metrics: &Value) -> Option<Self> {
        let count = |key: &str| {
            metrics[key]
                .as_i64()
                .filter(|n| (0..=1_000_000_000).contains(n))
        };
        let (input, output) = (count("input_tokens")?, count("output_tokens")?);
        if metrics["total_tokens"]
            .as_i64()
            .is_some_and(|total| total != input + output)
        {
            return None;
        }
        Some(Self {
            input,
            output,
            cache_read: count("cache_read_tokens").unwrap_or(0),
            thinking: count("thinking_tokens").unwrap_or(0),
        })
    }

    fn add(self, next: Self) -> Self {
        Self {
            input: self.input.saturating_add(next.input),
            output: self.output.saturating_add(next.output),
            cache_read: self.cache_read.saturating_add(next.cache_read),
            thinking: self.thinking.saturating_add(next.thinking),
        }
    }

    fn event(self) -> Value {
        // Use Google's input + output as the actual counted total: some cache counts are
        // larger than input, and thinking is already within the reported output.
        json!({
            "input_tokens": self.input, "output_tokens": self.output,
            "reported_cache_read_tokens": self.cache_read, "thinking_tokens": self.thinking,
        })
    }
}
impl Retell {
    fn line(&mut self, provider: &str, line: &[u8]) -> Vec<Vec<u8>> {
        let value = match provider {
            "antigravity" | "opencode" => serde_json::from_slice::<Value>(line).ok(),
            _ => None,
        };
        let Some(value) = value else {
            return vec![line.to_vec()];
        };
        // Built-in `api-bridge` runs on `opencode` (e.g. OpenCode Console without external CLI)
        // already emit normalized stream-json frames; pass them through verbatim.
        if provider == "opencode"
            && matches!(
                value["type"].as_str(),
                Some("system" | "stream_event" | "assistant" | "user" | "result")
            )
        {
            return vec![line.to_vec()];
        }
        let told = if provider == "antigravity" {
            self.antigravity(&value)
        } else {
            self.opencode(&value)
        };
        told.iter().map(|v| v.to_string().into_bytes()).collect()
    }
    fn delta(event: Value) -> Value {
        json!({"type":"stream_event","event":event})
    }
    fn is_ask_user_tool(name: &Value, input: &Value) -> bool {
        let Some(name) = name.as_str() else {
            return false;
        };
        name == "ask_user"
            || name.ends_with("__ask_user")
            || (name == "call_mcp_tool"
                && input["ToolName"]
                    .as_str()
                    .is_some_and(|tool| tool == "ask_user" || tool.ends_with("__ask_user")))
    }
    fn close(&mut self) -> Vec<Value> {
        let Some(id) = self.message.take() else {
            return Vec::new();
        };
        let text = std::mem::take(&mut self.text);
        if !text.trim().is_empty() && (!self.asked_user || self.last.trim().is_empty()) {
            self.last = text.clone();
        }
        vec![
            Self::delta(json!({"type":"content_block_stop","index":0})),
            Self::delta(json!({"type":"message_stop"})),
            json!({"type":"assistant","message":{"id":id,"content":[{"type":"text","text":text}]}}),
        ]
    }
    fn tool(id: &Value, name: &Value, input: &Value) -> Value {
        json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":id,"name":name,"input":input}]}})
    }
    fn tool_result(id: &Value, output: &Value, failed: bool) -> Value {
        json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":id,"content":output,"is_error":failed}]}})
    }
    fn result(&mut self, success: bool) -> Value {
        self.ended = true;
        let text = if success {
            self.last.clone()
        } else {
            self.error.clone().unwrap_or_default()
        };
        let [input, read, write, output, context] = self.usage;
        json!({
            "type":"result",
            "subtype": if success { "success" } else { "error_during_execution" },
            "is_error": !success,
            "result": text,
            "session_id": self.session,
            "usage": {
                "input_tokens": input,
                "cache_read_input_tokens": read,
                "cache_creation_input_tokens": write,
                "output_tokens": output,
                "context_tokens": context,
            },
        })
    }
    fn begin(&mut self, session: &Value) -> Vec<Value> {
        if self.session.is_some() {
            return Vec::new();
        }
        self.session = session.as_str().map(str::to_owned);
        vec![json!({"type":"system","subtype":"init","session_id":session})]
    }
    fn antigravity(&mut self, v: &Value) -> Vec<Value> {
        let event = v["event"].as_str();
        let step = &v["step_update"];
        let kind = step["step_type"].as_str();
        if event == Some("step_update") {
            if kind == Some("user_input") {
                self.agy_steps.clear();
                self.agy_steps_incomplete = false;
                self.asked_user = false;
            }
            // Google reports usage for checkpoints as well as model responses. Unmetered
            // tool updates need no entry, while a response missing counters is incomplete.
            if step["state"] == "DONE"
                && (kind == Some("agent_response") || !step["usage"].is_null())
            {
                if let Some(index) = step["step_index"].as_u64().filter(|index| {
                    self.agy_steps.contains_key(index) || self.agy_steps.len() < MAX_EVENTS
                }) {
                    let at = self.agy_steps.entry(index).or_default();
                    *at = AgyUsage::read(&step["usage"]).or(*at);
                } else {
                    self.agy_steps_incomplete = true;
                }
            }
        }
        match (event, kind) {
            (Some("init"), _) => self.begin(&v["conversation_id"]),
            (Some("step_update"), Some("agent_response")) => {
                let piece = step["text_delta"].as_str().unwrap_or_default();
                let mut out = Vec::new();
                if piece.is_empty() {
                    return out;
                }
                if self.message.is_none() {
                    self.messages += 1;
                    let id = format!("agy-{}", self.messages);
                    out.push(Self::delta(
                        json!({"type":"message_start","message":{"id":id}}),
                    ));
                    out.push(Self::delta(json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}})));
                    self.message = Some(id);
                }
                self.text.push_str(piece);
                out.push(Self::delta(json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":piece}})));
                out
            }
            (Some("step_update"), Some("tool")) => {
                let index = step["step_index"].as_u64().unwrap_or_default();
                let id = json!(format!("agy-tool-{index}"));
                let info = &step["tool_info"];
                let mut out = Vec::new();
                if !self.tools.contains(&index) {
                    self.tools.push(index);
                    out = self.close();
                    if Self::is_ask_user_tool(&step["tool_name"], &info["parameters"]) {
                        self.asking = Some((index, self.asked_user));
                        self.asked_user = true;
                    }
                    let tool_event = step["tool_name"]
                        .as_str()
                        .and_then(|name| {
                            crate::bot_workbench::run_results::unwrap_mcp_call(
                                name,
                                &info["parameters"],
                            )
                        })
                        .map(|(name, args)| Self::tool(&id, &json!(name), &args))
                        .unwrap_or_else(|| {
                            Self::tool(&id, &step["tool_name"], &info["parameters"])
                        });
                    out.push(tool_event);
                }
                match step["state"].as_str() {
                    Some("DONE") if self.tools_done.insert(index) => {
                        out.push(Self::tool_result(&id, &info["output"], false))
                    }
                    Some("ERROR") if self.tools_done.insert(index) => {
                        if let Some((_, before)) = self.asking.filter(|(step, _)| *step == index) {
                            self.asked_user = before;
                        }
                        out.push(Self::tool_result(&id, &info["error"]["message"], true))
                    }
                    _ => {}
                }
                out
            }
            (Some("result"), _) if !self.ended => {
                let mut out = self.close();
                let result = &v["result"];
                self.error = result["error"].as_str().map(str::to_owned);
                let mut terminal = self.result(result["status"] == "SUCCESS");
                terminal.as_object_mut().unwrap().remove("usage");
                let usage = if result["num_turns"].as_u64().unwrap_or(1) > 1 {
                    // Do not add an already-cumulative result to its steps. Only the completed
                    // metered steps since this prompt are safe if the result includes earlier turns.
                    if self.agy_steps_incomplete || self.agy_steps.is_empty() {
                        None
                    } else {
                        self.agy_steps
                            .values()
                            .try_fold(AgyUsage::default(), |sum, next| Some(sum.add((*next)?)))
                    }
                } else {
                    AgyUsage::read(&result["usage"])
                };
                if let Some(usage) = usage {
                    terminal["usage"] = usage.event();
                }
                out.push(terminal);
                out
            }
            _ => Vec::new(),
        }
    }
    fn opencode(&mut self, v: &Value) -> Vec<Value> {
        let mut out = self.begin(&v["sessionID"]);
        let part = &v["part"];
        match v["type"].as_str() {
            // Known limit: `opencode run --format json` reports a text part only once it is
            // finished, so each part shows at once instead of typing. Live text would need
            // OpenCode's server event stream.
            Some("text") => {
                let text = part["text"].as_str().unwrap_or_default().to_owned();
                if !text.trim().is_empty() {
                    if !self.asked_user || self.last.trim().is_empty() {
                        self.last = text.clone();
                    }
                    out.push(json!({"type":"assistant","message":{"id":part["id"],"content":[{"type":"text","text":text}]}}));
                }
            }
            Some("tool_use") => {
                let state = &part["state"];
                let failed = state["status"] == "error";
                let call = part.get("callID").unwrap_or(&part["id"]);
                if !failed && Self::is_ask_user_tool(&part["tool"], &state["input"]) {
                    self.asked_user = true;
                }
                out.push(Self::tool(call, &part["tool"], &state["input"]));
                let output = if failed {
                    &state["error"]
                } else {
                    &state["output"]
                };
                out.push(Self::tool_result(call, output, failed));
            }
            Some("step_finish") => {
                self.stopped = part["reason"] != "tool-calls";
                let n = |path: &str| part.pointer(path).and_then(Value::as_i64).unwrap_or(0);
                let prompt = [
                    n("/tokens/input"),
                    n("/tokens/cache/read"),
                    n("/tokens/cache/write"),
                ];
                for (sum, tokens) in self.usage.iter_mut().zip(prompt) {
                    *sum += tokens;
                }
                self.usage[3] += n("/tokens/output") + n("/tokens/reasoning");
                // A step that reports no tokens leaves the last known prompt size.
                let context = prompt.iter().sum();
                if context > 0 {
                    self.usage[4] = context;
                }
            }
            Some("error") => {
                self.error = v
                    .pointer("/error/data/message")
                    .or(v.pointer("/error/message"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| Some(v["error"].to_string()));
            }
            _ => {}
        }
        out
    }
    /// OpenCode never says it is done; a last step that stopped by itself, with no error, is.
    fn end(&mut self, provider: &str) -> Vec<Vec<u8>> {
        if provider != "opencode" || self.ended || (self.session.is_none() && self.error.is_none())
        {
            return Vec::new();
        }
        let success = self.session.is_some() && self.stopped && self.error.is_none();
        vec![self.result(success).to_string().into_bytes()]
    }
}

/// The text a run ended with, used to hand a conversation to another engine.
pub fn final_reply(provider: &str, v: &Value) -> Option<String> {
    let text = if provider == "codex" {
        (v["type"] == "item.completed"
            && v.pointer("/item/type").and_then(Value::as_str) == Some("agent_message"))
        .then(|| v.pointer("/item/text").and_then(Value::as_str))
        .flatten()
        .or_else(|| {
            (v["type"] == "result")
                .then(|| v["result"].as_str())
                .flatten()
        })
    } else {
        (v["type"] == "result")
            .then(|| v["result"].as_str())
            .flatten()
    };
    text.filter(|s| !s.trim().is_empty()).map(str::to_owned)
}

const USAGE_KEYS: [&str; 12] = [
    "input_tokens",
    "output_tokens",
    "cached_input_tokens",
    "cache_write_input_tokens",
    "cache_creation_input_tokens",
    "cache_read_input_tokens",
    "reported_cache_read_tokens",
    "reasoning_output_tokens",
    "thinking_tokens",
    "context_tokens",
    "context_window",
    "api_bridge",
];

/// Keep only the protocol name and the numeric counters that the usage ledger and the context
/// ring read.
pub fn terminal_usage(value: &Value) -> Option<Value> {
    let kind = value["type"].as_str()?;
    if !matches!(kind, "result" | "turn.completed") {
        return None;
    }
    let usage = &value["usage"];
    let mut counters: serde_json::Map<String, Value> = USAGE_KEYS
        .into_iter()
        .filter(|key| *key != "api_bridge")
        .filter_map(|key| Some((key.to_owned(), json!(usage[key].as_i64()?.max(0)))))
        .collect();
    let has_usage = counters.contains_key("reported_cache_read_tokens")
        || counters.values().any(|v| v.as_i64().unwrap_or(0) > 0);
    if has_usage && usage["api_bridge"] == true {
        counters.insert("api_bridge".to_owned(), json!(true));
    }
    has_usage.then(|| json!({"type":kind,"usage":counters}))
}

fn redact_strings(value: &mut Value, tokens: &[String], position: &str, mask_scalars: bool) {
    if tokens.is_empty() {
        return;
    }
    let tag = value["type"].as_str().unwrap_or("").to_owned();
    // Only these fixed CLI-envelope positions contain public protocol names. A tool's
    // input/output, arbitrary JSON, stderr and cut lines never inherit this exception.
    let keys: &[&str] = match (position, tag.as_str()) {
        ("root", "system") => &["type", "subtype", "session_id"],
        ("root", "result") => &[
            "type",
            "subtype",
            "is_error",
            "result",
            "error",
            "errors",
            "session_id",
            "stop_reason",
            "usage",
        ],
        ("root", "assistant" | "user") => &["type", "message", "error", "session_id"],
        ("root", "stream_event") => &["type", "event"],
        ("root", "thread.started") => &["type", "thread_id"],
        ("root", "turn.started" | "turn.completed" | "turn.failed" | "error") => {
            &["type", "error", "message", "usage"]
        }
        ("root", "item.started" | "item.updated" | "item.completed") => &["type", "item"],
        ("message", _) => &["type", "id", "role", "content", "stop_reason"],
        ("block", "text") => &["type", "text"],
        ("block", "thinking") => &["type", "thinking", "signature"],
        ("block", "redacted_thinking") => &["type", "data"],
        ("block", "tool_use" | "server_tool_use") => &["type", "id", "name", "input"],
        ("block", "tool_result") => &["type", "tool_use_id", "content", "is_error"],
        ("item", "agent_message" | "reasoning") => &["type", "id", "text"],
        ("item", "command_execution") => &[
            "type",
            "id",
            "command",
            "aggregated_output",
            "exit_code",
            "status",
        ],
        ("item", "mcp_tool_call") => &[
            "type",
            "id",
            "server",
            "tool",
            "arguments",
            "result",
            "error",
            "status",
        ],
        ("item", "file_change") => &["type", "id", "changes", "status"],
        ("item", "web_search") => &["type", "id", "query"],
        ("item", "todo_list") => &["type", "id", "items"],
        ("item", "image_generation") => &["type", "id", "saved_path"],
        ("frame", "message_start") => &["type", "message"],
        ("frame", "content_block_start") => &["type", "index", "content_block"],
        ("frame", "content_block_delta") => &["type", "index", "delta"],
        ("frame", "content_block_stop") => &["type", "index"],
        ("frame", "message_delta") => &["type", "delta", "usage"],
        ("frame", "message_stop" | "ping") => &["type"],
        ("frame", "error") => &["type", "error"],
        ("delta", "text_delta") => &["type", "text"],
        ("delta", "thinking_delta") => &["type", "thinking"],
        ("delta", "signature_delta") => &["type", "signature"],
        ("delta", "input_json_delta") => &["type", "partial_json"],
        ("delta", "") => &["stop_reason", "stop_sequence"],
        ("error", _) => &["message", "code"],
        ("plain", _) => &["text", "truncated"],
        ("usage", _) => &USAGE_KEYS,
        _ => &[],
    };
    match value {
        Value::String(text) => {
            for token in tokens {
                *text = text.replace(token, "[REDACTED_CAPABILITY]");
            }
        }
        Value::Number(_) | Value::Bool(_) | Value::Null if mask_scalars => {
            let scalar = value.to_string();
            if tokens.iter().any(|token| scalar.contains(token)) {
                *value = Value::String("[REDACTED_CAPABILITY]".into());
            }
        }
        Value::Array(values) => {
            for value in values {
                redact_strings(
                    value,
                    tokens,
                    if position == "blocks" { "block" } else { "" },
                    mask_scalars,
                );
            }
        }
        Value::Object(fields) => {
            for (mut key, mut value) in std::mem::take(fields) {
                let fixed_key = keys.contains(&key.as_str());
                let child = if fixed_key {
                    match (position, tag.as_str(), key.as_str()) {
                        ("root", "assistant" | "user", "message")
                        | ("frame", "message_start", "message") => "message",
                        ("root", "stream_event", "event") => "frame",
                        ("root", "item.started" | "item.updated" | "item.completed", "item") => {
                            "item"
                        }
                        ("message", _, "content") => "blocks",
                        ("frame", "content_block_start", "content_block") => "block",
                        ("frame", "content_block_delta" | "message_delta", "delta") => "delta",
                        ("root", "result" | "turn.completed", "usage") if mask_scalars => "usage",
                        ("root" | "frame", _, "error") => "error",
                        _ => "",
                    }
                } else {
                    ""
                };
                // Labels and correlation IDs here come from the CLI, not the prompt or
                // tool payload. Masking an ID would break resume/result matching. Tool
                // names, arguments, replies, diagnostics and payload `id` fields still mask.
                let public_value = fixed_key
                    && match key.as_str() {
                        "type" => position != "message" || tag == "message",
                        "id" | "session_id" | "thread_id" | "tool_use_id" => value.is_string(),
                        "is_error" => value.is_boolean(),
                        "exit_code" => value.is_number() || value.is_null(),
                        "error" => value.is_null(),
                        "subtype" => matches!(
                            (tag.as_str(), value.as_str()),
                            ("system", Some("init"))
                                | (
                                    "result",
                                    Some(
                                        "success"
                                            | "error_during_execution"
                                            | "error_max_turns"
                                            | "error_no_progress"
                                            | "error_max_budget_usd"
                                            | "error_max_structured_output_retries"
                                    )
                                )
                        ),
                        "role" => {
                            position == "message"
                                && matches!(value.as_str(), Some("assistant" | "user"))
                        }
                        "stop_reason" => {
                            value.is_null()
                                || matches!(
                                    value.as_str(),
                                    Some(
                                        "end_turn"
                                            | "max_tokens"
                                            | "stop_sequence"
                                            | "tool_use"
                                            | "pause_turn"
                                            | "refusal"
                                    )
                                )
                        }
                        "status" => {
                            position == "item"
                                && matches!(
                                    value.as_str(),
                                    Some("in_progress" | "completed" | "failed")
                                )
                        }
                        _ => {
                            position == "usage"
                                && (value.is_number()
                                    || (key == "api_bridge" && value.is_boolean()))
                        }
                    };
                if !public_value {
                    redact_strings(&mut value, tokens, child, mask_scalars);
                }
                if !fixed_key {
                    for token in tokens {
                        key = key.replace(token, "[REDACTED_CAPABILITY]");
                    }
                }
                fields.insert(key, value);
            }
        }
        _ => {}
    }
}

fn mask_unparsed(mut text: String, tokens: &[String]) -> String {
    for token in tokens {
        let quoted = serde_json::to_string(token).unwrap();
        let escaped = &quoted[1..quoted.len() - 1];
        if escaped != token.as_str() {
            text = text.replace(escaped, "[REDACTED_CAPABILITY]");
        }
    }
    text
}

/// Claude's progress counter is displayed by its CLI. Usage comes from the terminal event.
pub fn thinking_counter(value: &Value) -> bool {
    value["type"] == "system" && value["subtype"] == "thinking_tokens"
}

/// Thinking, signature and tool-input deltas: nothing shows them, and the finished message
/// carries the whole block. Saved, they would use up the room meant for the reply's text.
fn unseen_delta(value: &Value) -> bool {
    value["type"] == "stream_event"
        && value["event"]["type"] == "content_block_delta"
        && matches!(
            value["event"]["delta"]["type"].as_str(),
            Some("thinking_delta" | "signature_delta" | "input_json_delta")
        )
}

/// Scrub the sandbox's durable output before it can be replayed or backed up.
#[cfg(unix)]
pub fn redact_journal_line(
    line: &[u8],
    cut: bool,
    stdout: bool,
    tokens: &[String],
) -> Option<String> {
    let text = String::from_utf8_lossy(line).into_owned();
    let inspect = stdout
        && (text.contains("\"permission_denials\"")
            || (!cut && text.contains("\"thinking_tokens\"")));
    if tokens.is_empty() && !inspect {
        return Some(text);
    }
    // A cut line may end inside a secret. Claude and the Codex bridge both send
    // whole messages after their incremental stream events.
    if cut {
        return Some("[REDACTED_CAPABILITY]".into());
    }
    if let Ok(mut value) = serde_json::from_str::<Value>(&text) {
        if stdout {
            if thinking_counter(&value) {
                return None;
            }
            trim_denials(&mut value);
        }
        if stdout && !tokens.is_empty() && value["type"] == "stream_event" {
            return None;
        }
        if stdout || value.is_array() || value.is_object() || value.is_string() {
            redact_strings(&mut value, tokens, if stdout { "root" } else { "" }, true);
            return Some(value.to_string());
        }
    }
    let mut text = mask_unparsed(text, tokens);
    for token in tokens {
        text = text.replace(token, "[REDACTED_CAPABILITY]");
    }
    Some(text)
}

fn emit_line(line: &[u8], truncated: bool, kind: &str, redact: &[String]) -> (String, Value) {
    let text = String::from_utf8_lossy(line).into_owned();
    let parsed = if truncated {
        None
    } else {
        serde_json::from_str(&text).ok()
    };
    emit_parsed_or_text(parsed, Some(text), truncated, kind, redact)
}

fn emit_parsed_or_line(
    parsed: Option<Value>,
    line: &[u8],
    truncated: bool,
    kind: &str,
    redact: &[String],
) -> (String, Value) {
    if !truncated {
        if let Some(value) = parsed {
            return emit_parsed_or_text(Some(value), None, false, kind, redact);
        }
    }
    emit_line(line, truncated, kind, redact)
}

fn emit_parsed_or_text(
    parsed: Option<Value>,
    raw_text: Option<String>,
    truncated: bool,
    kind: &str,
    redact: &[String],
) -> (String, Value) {
    let position = if parsed.is_some() {
        if kind == "output" {
            "root"
        } else {
            ""
        }
    } else {
        "plain"
    };
    let mut value = parsed.unwrap_or_else(|| {
        let text = mask_unparsed(raw_text.unwrap_or_default(), redact);
        if truncated {
            json!({"text":text,"truncated":true})
        } else {
            json!({"text":text})
        }
    });
    // Match decoded strings, since quotes and backslashes are escaped in JSON output.
    redact_strings(&mut value, redact, position, false);
    (kind.to_string(), value)
}

fn json_byte_len(value: &Value) -> usize {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 += buf.len();
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Count(0);
    let _ = serde_json::to_writer(&mut counter, value);
    counter.0
}

/// Scans `combined` against `tokens` (sorted longest-first, non-empty).
/// Replaces complete secret occurrences with `"[REDACTED_CAPABILITY]"` and, when `!eof`,
/// holds back ONLY any trailing suffix that is a strict prefix of a secret token.
fn scrub_delta_with_holdback(combined: &str, tokens: &[String], eof: bool) -> (String, String) {
    let mut emitted = String::with_capacity(combined.len());
    let mut held = String::new();
    let mut i = 0;
    while i < combined.len() {
        let tail = &combined[i..];
        if !eof {
            let strict_prefix = tokens
                .iter()
                .any(|tok| tail.len() < tok.len() && tok.starts_with(tail));
            let completed_before_end = tokens
                .iter()
                .any(|tok| tail.len() > tok.len() && tail.starts_with(tok.as_str()));
            if strict_prefix && !completed_before_end {
                held.push_str(tail);
                break;
            }
        }
        if let Some(matched) = tokens.iter().find(|tok| tail.starts_with(tok.as_str())) {
            emitted.push_str("[REDACTED_CAPABILITY]");
            i += matched.len();
            continue;
        }
        let ch = tail.chars().next().unwrap();
        emitted.push(ch);
        i += ch.len_utf8();
    }
    (emitted, held)
}

#[derive(Default)]
struct Allowance {
    lines: usize,
    bytes: usize,
}
impl Allowance {
    fn spend(&mut self, size: usize) -> bool {
        let fits = self.lines < MAX_EVENTS && self.bytes + size <= MAX_STREAM_BYTES;
        if fits {
            self.lines += 1;
            self.bytes += size;
        }
        fits
    }
}
/// Whether the model has started answering: its first frame, a reply that is not an error the CLI
/// wrote, or a result that is no failure. Before that, a fork the CLI or the API refuses has said
/// nothing worth keeping.
pub fn answered(line: &Value) -> bool {
    match line["type"].as_str() {
        Some("stream_event") => true,
        Some("assistant") => line["error"].is_null(),
        Some("result") => line["is_error"] != true,
        _ => false,
    }
}
struct PendingWrite {
    bytes: Vec<u8>,
    offset: usize,
    follow_up: bool,
}
/// Claude acknowledges stdin messages by replaying their UUID. Keep these
/// envelopes out of history; the workbench owns the original user messages.
pub(super) struct ClaudeInput {
    stdin: Option<tokio::process::ChildStdin>,
    pending_write: Option<PendingWrite>,
    updates: crate::tool_proxy::TurnInput,
    ready: bool,
    /// A forked run takes messages sent during it only once the model [`answered`], so a fork
    /// refused before then never takes one.
    wait_for_answer: bool,
}
impl ClaudeInput {
    pub(super) fn new(
        proxy: crate::tool_proxy::ProxyConfig,
        stdin: tokio::process::ChildStdin,
        initial: String,
        wait_for_answer: bool,
    ) -> Self {
        let bytes = Self::format_message(&uuid::Uuid::new_v4().to_string(), initial);
        Self {
            stdin: Some(stdin),
            pending_write: Some(PendingWrite {
                bytes,
                offset: 0,
                follow_up: false,
            }),
            updates: crate::tool_proxy::TurnInput::new(Some(proxy)),
            ready: false,
            wait_for_answer,
        }
    }
    fn format_message(id: &str, text: String) -> Vec<u8> {
        let message = json!({"type":"user","uuid":id,"parent_tool_use_id":null,
            "message":{"role":"user","content":text}});
        format!("{message}\n").into_bytes()
    }
    fn close_stdin(&mut self) {
        self.stdin = None;
        self.pending_write = None;
    }
    async fn read<R: AsyncRead + Unpin>(
        &mut self,
        output: &mut R,
        buf: &mut [u8],
    ) -> Result<usize, String> {
        loop {
            if self.stdin.is_none() {
                self.pending_write = None;
            }
            if let (Some(stdin), Some(pending)) = (self.stdin.as_mut(), self.pending_write.as_mut())
            {
                // Drive stdin writes concurrently with stdout reads so >64 KiB prompts cannot
                // deadlock and early EPIPE still drains startup error JSON to EOF.
                tokio::select! {
                    line = output.read(buf) => {
                        return line.map_err(|_| "CLI output read failed".to_owned());
                    }
                    written = stdin.write(&pending.bytes[pending.offset..]) => {
                        match written {
                            Ok(0) | Err(_) => {
                                let follow_up = pending.follow_up;
                                self.stdin = None;
                                self.pending_write = None;
                                if follow_up {
                                    self.updates.finish(false).await;
                                }
                            }
                            Ok(n) => {
                                let done = {
                                    pending.offset += n;
                                    pending.offset >= pending.bytes.len()
                                };
                                if done {
                                    self.pending_write = None;
                                }
                            }
                        }
                    }
                }
            } else {
                tokio::select! {
                    line = output.read(buf) => {
                        return line.map_err(|_| "CLI output read failed".to_owned());
                    }
                    input = self.updates.next(), if self.ready && self.stdin.is_some() => {
                        self.pending_write = Some(PendingWrite {
                            bytes: Self::format_message(&input.receipt, input.text),
                            offset: 0,
                            follow_up: true,
                        });
                    }
                }
            }
        }
    }
}
/// Where each finished line of a CLI's output goes, within the limits.
struct Sink {
    claude: Option<ClaudeInput>,
    /// A Claude result held until a late follow-up is replayed or the output ends.
    deferred_result: Option<Vec<u8>>,
    summary: StreamSummary,
    kind: &'static str,
    tx: mpsc::Sender<(String, Value)>,
    provider: String,
    redact: Vec<String>,
    /// Per-block trailing suffix held back only while matching a strict prefix of `redact`.
    holdback: std::collections::BTreeMap<u64, String>,
    // Deltas go when the run completes, so they must not use up the transcript's room.
    transcript: Allowance,
    deltas: Allowance,
    warned: bool,
    denials_shown: std::collections::HashSet<(Option<&'static str>, &'static str)>,
    /// A sandboxed run's: what one line of the CLI's said, sent together with its number.
    bundle: Option<Vec<(String, Value)>>,
    /// Told once the model has finished its turn ([`pump_noting`]).
    ended: Option<std::sync::Arc<tokio::sync::Notify>>,
    /// Signalled on non-terminal output activity so `watch_child` resets its idle `LINGER` timer.
    activity: Option<std::sync::Arc<tokio::sync::Notify>>,
}
/// A sandboxed run's lines, each with what it said: `{stream, n, events}`. Saved together, so a
/// run taken back after a restart replays its journal and skips exactly the lines kept.
pub const LINES: &str = "__lines";
/// A desktop's batch of a run's output, `{n, events}`: kept with its number in the same commit,
/// so the batch sent again after a restart is not kept twice.
pub const REMOTE_BATCH: &str = "__remote_batch";
/// A backup engine took over in the same run: its lines count from the start.
pub const LINES_RESET: &str = "__lines_reset";
impl Sink {
    async fn send(&mut self, event: (String, Value)) {
        match &mut self.bundle {
            Some(bundle) => bundle.push(event),
            None => {
                let _ = self.tx.send(event).await;
            }
        }
    }
    /// The next saved line can advance past any lines that produced no events.
    async fn line_done(&mut self, n: u64, kept: u64) {
        let Some(bundle) = &mut self.bundle else {
            return;
        };
        let events = std::mem::take(bundle);
        if n > kept && !events.is_empty() {
            let events: Vec<Value> = events.into_iter().map(|(k, v)| json!([k, v])).collect();
            let _ = self
                .tx
                .send((
                    LINES.into(),
                    json!({"stream":self.kind,"n":n,"events":events}),
                ))
                .await;
        }
    }
    async fn flush_holdback_index(&mut self, index: u64) {
        let Some(pending) = self.holdback.remove(&index) else {
            return;
        };
        if pending.is_empty() {
            return;
        }
        let (flushed, _) = scrub_delta_with_holdback(&pending, &self.redact, true);
        if flushed.is_empty() {
            return;
        }
        let frame = json!({
            "type": "stream_event",
            "event": {
                "type": "content_block_delta",
                "index": index,
                "delta": {"type": "text_delta", "text": flushed},
            }
        });
        let size = json_byte_len(&frame).min(MAX_SAVED_LINE);
        if self.deltas.spend(size) {
            self.send((self.kind.to_string(), frame)).await;
        }
    }

    async fn flush_all_holdbacks(&mut self) {
        if self.holdback.is_empty() {
            return;
        }
        let indices: Vec<u64> = self.holdback.keys().copied().collect();
        for index in indices {
            self.flush_holdback_index(index).await;
        }
    }

    async fn take(&mut self, mut line: Vec<u8>, truncated: bool) {
        let mut value = (self.kind == "output" && !truncated)
            .then(|| serde_json::from_slice::<Value>(&line).ok())
            .flatten();
        let mut mutated_json = false;
        if let Some(value) = &mut value {
            if self.provider == "claude" && value["type"] == "user" && value["isReplay"] == true {
                let mut accepted_deferred = None;
                if let Some(claude) = &mut self.claude {
                    if claude
                        .updates
                        .pending()
                        .is_some_and(|id| value["uuid"] == id)
                    {
                        accepted_deferred = self.deferred_result.take();
                        claude.updates.finish(true).await;
                    }
                }
                if let Some(activity) = &self.activity {
                    activity.notify_one();
                }
                if let Some(deferred) = accepted_deferred {
                    if let Ok(deferred_val) = serde_json::from_slice::<Value>(&deferred) {
                        if let Some(usage) = terminal_usage(&deferred_val) {
                            self.send(("output".into(), usage)).await;
                        }
                    }
                }
                return;
            }
            if let Some(claude) = &mut self.claude {
                if value["type"] == "command_lifecycle" {
                    if let Some(activity) = &self.activity {
                        activity.notify_one();
                    }
                    return;
                }
                if value["type"] == "system" && value["subtype"] == "init" {
                    claude.ready |= !claude.wait_for_answer;
                    value["step_follow_up"] =
                        (claude.stdin.is_some() && claude.updates.enabled()).into();
                    mutated_json = true;
                }
                claude.ready |= answered(value);
                if value["type"] == "result" {
                    // A message replayed before this was answered along with the original one:
                    // Claude sends one result for both.
                    // Claude can finish the original answer just as input arrives.
                    // EOF drains accepted input. Do not end before its reply. An error is held
                    // too: Claude still runs input it has already read after a failed request.
                    claude.close_stdin();
                    if claude.updates.pending().is_some() {
                        self.deferred_result = Some(if mutated_json {
                            value.to_string().into_bytes()
                        } else {
                            line
                        });
                        return;
                    }
                }
            }
            if thinking_counter(value) || unseen_delta(value) {
                if let Some(activity) = &self.activity {
                    activity.notify_one();
                }
                return;
            }
            if value["type"] == "result" && value["permission_denials"].is_array() {
                trim_denials(value);
                mutated_json = true;
            }
            self.summary.observe(&self.provider, value);
            let is_terminal = self.summary.terminal_success || value["type"] == "result";
            // A failed result ends the turn too. An `error` alone may be a reconnect notice.
            if is_terminal {
                if let Some(ended) = &self.ended {
                    ended.notify_one();
                }
            } else if let Some(activity) = &self.activity {
                activity.notify_one();
            }
            // Claude wraps every frame in its session_id, uuid and parent_tool_use_id, about half
            // of each saved row. Nothing reads them there; resume reads the init and result lines.
            if value["type"] == "stream_event" {
                if let Some(fields) = value.as_object_mut() {
                    let all = fields.len();
                    fields.retain(|key, _| key == "type" || key == "event");
                    if fields.len() < all {
                        mutated_json = true;
                    }
                }
            }
        } else if self.kind == "stderr" {
            let detail = String::from_utf8_lossy(&line);
            self.summary.observe_failure(&detail);
        }

        if !self.redact.is_empty() && self.kind == "output" {
            enum HoldbackAction {
                None,
                SkipEmptyDelta,
                FlushBlock(u64),
                FlushAll,
            }
            let action = match value.as_mut() {
                Some(v) if v["type"] == "stream_event" => {
                    let event_type = v["event"]["type"].as_str().unwrap_or("");
                    match event_type {
                        "content_block_delta"
                            if v["event"]["delta"]["type"].as_str() == Some("text_delta")
                                && v["event"]["delta"]["text"].is_string() =>
                        {
                            let idx = v["event"]["index"].as_u64().unwrap_or(0);
                            let incoming = v["event"]["delta"]["text"].as_str().unwrap_or("");
                            let combined = match self.holdback.remove(&idx) {
                                Some(mut prev) => {
                                    prev.push_str(incoming);
                                    prev
                                }
                                None => incoming.to_owned(),
                            };
                            let (emitted, held) =
                                scrub_delta_with_holdback(&combined, &self.redact, false);
                            if !held.is_empty() {
                                self.holdback.insert(idx, held);
                            }
                            if emitted.is_empty() {
                                HoldbackAction::SkipEmptyDelta
                            } else {
                                if emitted != incoming {
                                    v["event"]["delta"]["text"] = Value::String(emitted);
                                    mutated_json = true;
                                }
                                HoldbackAction::None
                            }
                        }
                        "content_block_stop" => {
                            HoldbackAction::FlushBlock(v["event"]["index"].as_u64().unwrap_or(0))
                        }
                        "message_delta" | "message_stop" | "message_start" => {
                            HoldbackAction::FlushAll
                        }
                        _ => HoldbackAction::None,
                    }
                }
                Some(_) => HoldbackAction::FlushAll,
                None => HoldbackAction::None,
            };
            match action {
                HoldbackAction::SkipEmptyDelta => return,
                HoldbackAction::FlushBlock(idx) => self.flush_holdback_index(idx).await,
                HoldbackAction::FlushAll => self.flush_all_holdbacks().await,
                HoldbackAction::None => {}
            }
        }

        let reply = value
            .as_ref()
            .is_some_and(|v| final_reply(&self.provider, v).is_some());
        let delta = value.as_ref().is_some_and(|v| v["type"] == "stream_event");
        let raw_len = match (&value, mutated_json) {
            (Some(v), true) => json_byte_len(v),
            _ => line.len(),
        };
        let size = raw_len.min(MAX_SAVED_LINE);
        let room = if delta {
            &mut self.deltas
        } else {
            &mut self.transcript
        };
        // Always keep the final reply and enough of the terminal event to count usage.
        let allowed = reply || room.spend(size);
        let cut = !reply && raw_len > size;
        let usage = (!allowed || cut)
            .then(|| value.as_ref().and_then(terminal_usage))
            .flatten();
        let notices: Vec<(Option<&'static str>, &'static str)> = value
            .as_ref()
            .map(|value| tool_rejections(value, self.summary.denied.unwrap_or(STEP_DENIED)))
            .unwrap_or_default();
        if let Some(usage) = usage {
            self.send(("output".into(), usage)).await;
        } else if allowed {
            let event = if cut {
                if mutated_json {
                    if let Some(v) = &value {
                        line = v.to_string().into_bytes();
                    }
                }
                line.truncate(size);
                emit_line(&line, true, self.kind, &self.redact)
            } else {
                emit_parsed_or_line(value, &line, truncated, self.kind, &self.redact)
            };
            self.send(event).await;
        } else if !delta && !self.warned {
            self.warned = true;
            self.send((
                "warning".into(),
                json!({"text":"Output limit reached; remaining output is drained but not saved"}),
            ))
            .await;
        }
        for (tool, message) in notices {
            if self.denials_shown.insert((tool, message)) {
                let mut notice = json!({"reason":"execution_permission", "message":message});
                if let Some(tool) = tool {
                    notice["tool"] = tool.into();
                }
                self.send(("runner_notice".into(), notice)).await;
            }
        }
    }
}
/// `kept`: a sandboxed run's lines, of which that many were saved before (see [`LINES`]).
pub(super) async fn pump<R: AsyncRead + Unpin>(
    stream: R,
    kind: &'static str,
    tx: mpsc::Sender<(String, Value)>,
    provider: String,
    redact: Vec<String>,
    kept: Option<u64>,
) -> Result<StreamSummary, String> {
    pump_noting(stream, kind, tx, provider, redact, kept, None, None).await
}
/// [`pump`], telling `ended` when the model has finished its turn, which the CLI says before it
/// exits.
#[allow(clippy::too_many_arguments)]
pub(super) async fn pump_noting<R: AsyncRead + Unpin>(
    stream: R,
    kind: &'static str,
    tx: mpsc::Sender<(String, Value)>,
    provider: String,
    redact: Vec<String>,
    kept: Option<u64>,
    ended: Option<std::sync::Arc<tokio::sync::Notify>>,
    claude: Option<ClaudeInput>,
) -> Result<StreamSummary, String> {
    pump_noting_with_activity(
        stream, kind, tx, provider, redact, kept, ended, None, claude,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn pump_noting_with_activity<R: AsyncRead + Unpin>(
    mut stream: R,
    kind: &'static str,
    tx: mpsc::Sender<(String, Value)>,
    provider: String,
    mut redact: Vec<String>,
    kept: Option<u64>,
    ended: Option<std::sync::Arc<tokio::sync::Notify>>,
    activity: Option<std::sync::Arc<tokio::sync::Notify>>,
    claude: Option<ClaudeInput>,
) -> Result<StreamSummary, String> {
    redact.retain(|s| !s.is_empty());
    redact.sort_by_key(|b| std::cmp::Reverse(b.len()));
    redact.dedup();
    let mut sink = Sink {
        claude,
        deferred_result: None,
        ended,
        activity,
        summary: StreamSummary::default(),
        kind,
        tx,
        provider: provider.clone(),
        redact,
        holdback: Default::default(),
        transcript: Allowance::default(),
        deltas: Allowance::default(),
        warned: false,
        denials_shown: Default::default(),
        bundle: kept.map(|_| Vec::new()),
    };
    let kept = kept.unwrap_or_default();
    let mut read: u64 = 0;
    let mut retell = Retell::default();
    let mut chunk = [0u8; 8192];
    let mut line = Vec::new();
    let mut truncated = false;
    loop {
        let n = if let Some(claude) = &mut sink.claude {
            claude.read(&mut stream, &mut chunk).await?
        } else {
            stream
                .read(&mut chunk)
                .await
                .map_err(|_| "CLI output read failed")?
        };
        if n == 0 && line.is_empty() {
            break;
        }
        // A last line with no newline ends like any other.
        for &b in if n == 0 { b"\n" } else { &chunk[..n] } {
            if b == b'\n' {
                let lines = if kind == "output" && !truncated {
                    retell.line(&provider, &line)
                } else {
                    vec![std::mem::take(&mut line)]
                };
                for told in lines {
                    sink.take(told, truncated).await;
                }
                read += 1;
                sink.line_done(read, kept).await;
                line.clear();
                truncated = false;
            } else if line.len() < MAX_LINE {
                line.push(b);
            } else {
                truncated = true;
            }
        }
    }
    if kind == "output" {
        for told in retell.end(&provider) {
            sink.take(told, false).await;
        }
    }
    if let Some(claude) = &mut sink.claude {
        claude.updates.finish(false).await;
    }
    if let Some(deferred) = sink.deferred_result.take() {
        sink.take(deferred, false).await;
    }
    sink.flush_all_holdbacks().await;
    // What the end itself said counts as one more line.
    sink.line_done(read + 1, kept).await;
    Ok(sink.summary)
}

#[cfg(test)]
#[tokio::test]
async fn thinking_counters_leave_room_for_the_reply_when_replaying_a_journal() {
    let init = json!({"type":"system","subtype":"init","session_id":"session"});
    let counter = json!({"type":"system","subtype":"thinking_tokens","tokens":3});
    let tool = json!({"type":"assistant","message":{"content":[
                {"type":"tool_use","id":"tool","name":"Read","input":{"file_path":"README.md"}}]}});
    let delta = json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,
                "delta":{"type":"text_delta","text":"done"}}});
    let result = json!({"type":"result","subtype":"success","result":"done",
                "usage":{"input_tokens":4,"output_tokens":7}});
    let bytes = format!(
        "{init}\n{}{tool}\n{delta}\n{result}\n",
        format!("{counter}\n").repeat(MAX_EVENTS + 1)
    );
    let (send, mut received) = mpsc::channel(MAX_EVENTS + 16);
    let summary = pump(
        bytes.as_bytes(),
        "output",
        send,
        "claude".into(),
        vec![],
        Some(1),
    )
    .await
    .unwrap();
    assert!(summary.terminal_success);
    for (offset, event) in [tool, delta, result].into_iter().enumerate() {
        assert_eq!(
            received.recv().await.unwrap(),
            (
                LINES.into(),
                json!({"stream":"output","n":MAX_EVENTS + 3 + offset,"events":[["output",event]]})
            )
        );
    }
    assert!(received.recv().await.is_none());
}

#[cfg(test)]
#[tokio::test]
async fn invisible_deltas_do_not_spend_the_delta_allowance() {
    let frame = |event: &Value| format!("{}\n", json!({"type":"stream_event","event":event}));
    let tool_input = json!({"type":"content_block_delta","index":0,
                "delta":{"type":"input_json_delta","partial_json":"{\"content\":\"x"}});
    let second = json!({"type":"message_start","message":{"id":"second"}});
    let text = json!({"type":"content_block_delta","index":0,
                "delta":{"type":"text_delta","text":"typed"}});
    let bytes = [
        frame(&json!({"type":"message_start","message":{"id":"first"}})),
        frame(&json!({"type":"content_block_start","index":0,
                "content_block":{"type":"tool_use","id":"tool","name":"Write","input":{}}})),
        frame(&tool_input).repeat(MAX_EVENTS),
        frame(&json!({"type":"content_block_stop","index":0})),
        frame(&second),
        frame(&json!({"type":"content_block_start","index":0,
                "content_block":{"type":"text","text":""}})),
        frame(&text).repeat(5),
    ]
    .concat();
    let (send, mut received) = mpsc::channel(MAX_EVENTS + 16);
    pump(
        bytes.as_bytes(),
        "output",
        send,
        "claude".into(),
        vec![],
        None,
    )
    .await
    .unwrap();
    let mut forwarded = Vec::new();
    while let Some((_, value)) = received.recv().await {
        forwarded.push(value["event"].clone());
    }
    let count = |event: &Value| forwarded.iter().filter(|e| *e == event).count();
    let seen = (count(&tool_input), count(&second), count(&text));
    assert_eq!((seen, forwarded.len()), ((0, 1, 5), 10));
}

#[cfg(test)]
#[tokio::test]
async fn a_new_message_does_not_reset_the_delta_allowance() {
    // The run-wide allowance is the only bound on the deltas a stopped or failed run keeps.
    let frame = |event: Value| format!("{}\n", json!({"type":"stream_event","event":event}));
    let start = |id: &str| frame(json!({"type":"message_start","message":{"id":id}}));
    let text = frame(json!({"type":"content_block_delta","index":0,
                "delta":{"type":"text_delta","text":"typed"}}));
    let half = MAX_EVENTS / 2;
    let bytes = [
        start("first"),
        text.repeat(half),
        start("second"),
        text.repeat(MAX_EVENTS + 3 - half),
    ]
    .concat();
    let (send, mut received) = mpsc::channel(MAX_EVENTS + 16);
    pump(
        bytes.as_bytes(),
        "output",
        send,
        "claude".into(),
        vec![],
        None,
    )
    .await
    .unwrap();
    let mut forwarded = 0;
    while received.recv().await.is_some() {
        forwarded += 1;
    }
    assert_eq!(forwarded, MAX_EVENTS);
}

#[cfg(test)]
mod delta_properties {
    use super::*;
    use proptest::prelude::*;

    /// One frame of each kind Claude streams; kinds 3 to 5 are the deltas nothing shows.
    fn frame(kind: usize) -> Value {
        let delta = |i: u8, d: Value| json!({"type":"content_block_delta","index":i,"delta":d});
        match kind {
            0 => json!({"type":"message_start","message":{"id":"m"}}),
            1 => json!({"type":"content_block_start","index":0,"content_block":{"type":"text"}}),
            2 => delta(0, json!({"type":"text_delta","text":"t"})),
            3 => delta(1, json!({"type":"thinking_delta","thinking":"h"})),
            4 => delta(1, json!({"type":"signature_delta","signature":"s"})),
            5 => delta(2, json!({"type":"input_json_delta","partial_json":"{"})),
            6 => json!({"type":"content_block_stop","index":0}),
            _ => json!({"type":"message_stop"}),
        }
    }

    proptest! {
        #[test]
        fn saved_frames_are_the_visible_ones_without_their_envelope(
            kinds in prop::collection::vec(0usize..8, 0..64),
            parent in prop::option::of("toolu_[a-z0-9]{4}"),
        ) {
            let bytes = kinds
                .iter()
                .enumerate()
                .map(|(n, kind)| {
                    json!({"type":"stream_event","event":frame(*kind),"session_id":"session",
                        "uuid":format!("uuid-{n}"),"parent_tool_use_id":parent})
                    .to_string()
                })
                .collect::<Vec<_>>()
                .join("\n");
            let forwarded = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(async {
                    let (send, mut received) = mpsc::channel(kinds.len() + 1);
                    pump(bytes.as_bytes(), "output", send, "claude".into(), vec![], None)
                        .await
                        .unwrap();
                    let mut forwarded = Vec::new();
                    while let Some((_, value)) = received.recv().await {
                        forwarded.push(value);
                    }
                    forwarded
                });
            let visible: Vec<Value> = kinds
                .iter()
                .filter(|kind| !(3..=5).contains(*kind))
                .map(|kind| json!({"type":"stream_event","event":frame(*kind)}))
                .collect();
            prop_assert_eq!(forwarded, visible);
        }
    }
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn vault_fragments_never_reach_the_task_database_or_its_backup() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("genmubot.sqlite3");
    let conn = rusqlite::Connection::open(&db).unwrap();
    crate::init_db(&conn).unwrap();
    conn.execute_batch(
        "INSERT INTO bots(id,name,provider,project) VALUES('b','Bot','claude','/');
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
         VALUES('t','b','synthetic prompt','running','t')",
    )
    .unwrap();
    let app = crate::app(conn);

    let halves = ["fixture-first-half", "fixture-second-half"];
    let tokens = vec![halves.concat(), "482917".into()];
    let out = [
        json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,
               "delta":{"type":"text_delta","text":halves[0]}}}),
        json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,
               "delta":{"type":"text_delta","text":halves[1]}}}),
        json!({"type":"assistant","message":{"content":[{"type":"text","text":format!("done {}",tokens[0])}]}}),
        json!({"type":"result","subtype":"success","result":format!("done {}",tokens[0]),
               "usage":{"input_tokens":13,"output_tokens":19}}),
    ].into_iter().filter_map(|event| {
        redact_journal_line(event.to_string().as_bytes(), false, true, &tokens)
    }).collect::<Vec<_>>().join("\n");
    let err = redact_journal_line(b"482917", false, false, &tokens).unwrap();
    assert_eq!(
        redact_journal_line(halves[0].as_bytes(), true, false, &tokens).as_deref(),
        Some("[REDACTED_CAPABILITY]")
    );
    assert_eq!(
        emit_line(br#"{"count":482917}"#, false, "output", &tokens).1,
        json!({"count":482917})
    );
    let (tx, rx) = mpsc::channel(16);
    let summary = pump(
        out.as_bytes(),
        "output",
        tx.clone(),
        "claude".into(),
        vec![],
        Some(0),
    )
    .await
    .unwrap();
    assert!(summary.terminal_success);
    pump(
        err.as_bytes(),
        "stderr",
        tx,
        "claude".into(),
        vec![],
        Some(0),
    )
    .await
    .unwrap();
    crate::persist_output(&app, "t", rx).await.unwrap();
    let backup = crate::backup::take(
        dir.path(),
        dir.path(),
        &dir.path().join("backups"),
        "",
        crate::backup::Scope::Databases,
    )
    .unwrap();
    let saved = rusqlite::Connection::open(backup.join(db.file_name().unwrap())).unwrap();
    for conn in [&*app.db(), &saved] {
        let events: String = conn
            .query_row(
                "SELECT group_concat(data,char(10)) FROM events WHERE task_id='t'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(events.contains("done [REDACTED_CAPABILITY]"));
        assert!(events.contains(r#""output_tokens":19"#));
        assert!(!events.contains("stream_event"));
        for raw in halves.into_iter().chain(["482917"]) {
            assert!(!events.contains(raw));
        }
    }
}

#[cfg(test)]
#[tokio::test]
async fn a_codex_terminal_event_keeps_its_usage_after_the_output_limit() {
    let (tx, mut rx) = mpsc::channel(1);
    let mut sink = Sink {
        summary: StreamSummary::default(),
        kind: "output",
        tx,
        provider: "codex".into(),
        redact: Vec::new(),
        holdback: Default::default(),
        transcript: Allowance {
            lines: MAX_EVENTS,
            bytes: MAX_STREAM_BYTES,
        },
        deltas: Allowance::default(),
        warned: false,
        denials_shown: Default::default(),
        bundle: None,
        claude: None,
        deferred_result: None,
        ended: None,
        activity: None,
    };
    let terminal = json!({
        "type":"turn.completed","usage":{"input_tokens":91,"cached_input_tokens":30,
        "output_tokens":8,"context_tokens":40,"context_window":258_400,"other":"private"},
        "extra":"private",
    });
    sink.take(terminal.to_string().into_bytes(), false).await;
    assert!(sink.summary.terminal_success);
    // The context ring reads the last call's size and the window from the same line.
    assert_eq!(
        rx.recv().await.unwrap(),
        (
            "output".into(),
            json!({
                "type":"turn.completed","usage":{"input_tokens":91,"cached_input_tokens":30,
                "output_tokens":8,"context_tokens":40,"context_window":258_400}
            })
        )
    );
}

#[cfg(test)]
#[tokio::test]
async fn claude_reports_distinct_denied_tools_without_their_inputs() {
    let result = json!({"type":"result","subtype":"success","permission_denials":[
        {"tool_name":"Bash","tool_input":{"command":"echo 'Read-only file system' private command"}},
        {"tool_name":"Bash","tool_input":{"command":"another private command"}},
        {"tool_name":"mcp__genmubot__connector_request","tool_input":{"connector":"github","path":"private repository"}},
        {"tool_name":"private-custom-name","tool_input":{"password":"private password"}}
    ]});
    let input = format!("{result}\n");
    #[cfg(unix)]
    for tokens in [vec![], vec!["test-capability".to_owned()]] {
        let journal = redact_journal_line(input.as_bytes(), false, true, &tokens).unwrap();
        assert!(!journal.contains("private"));
        let replay: Value = serde_json::from_str(&journal).unwrap();
        assert_eq!(
            tool_rejections(&result, STEP_DENIED),
            tool_rejections(&replay, STEP_DENIED)
        );
    }
    let (send, mut events) = mpsc::channel(16);
    let result = pump(
        input.as_bytes(),
        "output",
        send,
        "claude".into(),
        vec![],
        None,
    )
    .await
    .unwrap();
    assert!(result.terminal_success);
    let mut notices = Vec::new();
    while let Some((kind, data)) = events.recv().await {
        assert!(!data.to_string().contains("private"));
        if kind == "runner_notice" {
            notices.push(data);
        }
    }
    assert_eq!(notices.len(), 3);
    assert_eq!(notices[0]["tool"], "Bash");
    assert_eq!(notices[1]["tool"], "connector");
    assert!(notices[2]["tool"].is_null());
    assert!(notices
        .iter()
        .all(|notice| notice["message"] == STEP_DENIED));
    assert!(!json!(notices).to_string().contains("private"));
}

#[cfg(test)]
#[tokio::test]
async fn a_refused_step_is_explained_by_the_permission_mode_it_ran_in() {
    for (mode, message) in [
        ("bypassPermissions", CLAUDE_DENIED),
        ("dontAsk", READ_ONLY_DENIED),
        ("acceptEdits", STEP_DENIED),
        ("plan", STEP_DENIED),
    ] {
        let init = json!({"type":"system","subtype":"init","permissionMode":mode});
        let result = json!({"type":"result","subtype":"success",
            "permission_denials":[{"tool_name":"Bash"}]});
        let input = format!("{init}\n{result}\n");
        let (send, mut events) = mpsc::channel(8);
        pump(
            input.as_bytes(),
            "output",
            send,
            "claude".into(),
            vec![],
            None,
        )
        .await
        .unwrap();
        let mut notices = Vec::new();
        while let Some((kind, data)) = events.recv().await {
            if kind == "runner_notice" {
                notices.push(data["message"].clone());
            }
        }
        assert_eq!(notices, [message]);
    }
}

#[cfg(test)]
#[tokio::test]
async fn a_native_command_denial_explains_the_reason_even_if_the_turn_finishes() {
    let denied = json!({"type":"item.completed","item":{
        "type":"command_execution", "exit_code":1,
        "aggregated_output":"cannot write: Read-only file system"
    }});
    let input = format!("{denied}\n{denied}\n{{\"type\":\"turn.completed\"}}\n");
    let (send, mut events) = mpsc::channel(8);
    let result = pump(
        input.as_bytes(),
        "output",
        send,
        "codex".into(),
        Vec::new(),
        None,
    )
    .await
    .unwrap();
    assert!(result.terminal_success);
    let mut notices = Vec::new();
    while let Some((kind, data)) = events.recv().await {
        if kind == "runner_notice" {
            notices.push(data);
        }
    }
    assert_eq!(
        notices,
        [json!({"reason":"execution_permission","message":FILE_READ_ONLY,"tool":"command"})]
    );
    assert_eq!(
        rejection("bwrap: Creating new namespace failed: Operation not permitted"),
        Some(SANDBOX_UNAVAILABLE)
    );
    // The same words fail a launch for want of a sandbox, and a command for opening its own.
    let nested = "sandbox-exec: sandbox_apply: Operation not permitted";
    assert_eq!(rejection(nested), Some(SANDBOX_UNAVAILABLE));
    let printed = json!({"type":"item.completed","item":{
        "type":"command_execution","exit_code":71,"aggregated_output":nested
    }});
    assert_eq!(
        tool_rejections(&printed, STEP_DENIED),
        [(Some("command"), NESTED_SANDBOX)]
    );
    assert_eq!(rejection("HTTP 403 from the model provider"), None);
}

#[cfg(test)]
#[tokio::test]
async fn closed_stdin_declines_follow_up_and_drains_final_result() {
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, BufReader};

    let (lease, mut calls) = crate::tool_proxy::tests::live_input().await;
    let mut child = tokio::process::Command::new("python3")
        .args([
            "-u",
            "-c",
            "import os, sys; sys.stdin.readline(); os.close(0); print('closed', flush=True)",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut child_stdout = BufReader::new(child.stdout.take().unwrap());
    let input = ClaudeInput::new(
        lease.config().clone(),
        child.stdin.take().unwrap(),
        "first".into(),
        false,
    );
    let (mut out_writer, out_reader) = tokio::io::duplex(4096);
    let (tx, mut events) = mpsc::channel(16);
    let pump_task = tokio::spawn(pump_noting(
        out_reader,
        "output",
        tx,
        "claude".into(),
        vec![],
        None,
        None,
        Some(input),
    ));

    // Wait until the child has read the initial prompt and closed stdin.
    let mut marker = String::new();
    child_stdout.read_line(&mut marker).await.unwrap();
    assert_eq!(marker.trim(), "closed");
    let _ = child.wait().await;

    // Signal init so ClaudeInput polls for the follow-up against the closed stdin pipe.
    let init = json!({"type":"system","subtype":"init","session_id":"s"});
    out_writer
        .write_all(format!("{init}\n").as_bytes())
        .await
        .unwrap();
    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(5), calls.recv())
            .await
            .unwrap()
            .unwrap(),
        json!({"wait":true})
    );
    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(5), calls.recv())
            .await
            .unwrap()
            .unwrap(),
        json!({"declined":"674f1c80-e5d2-4331-88f9-bfc23a1d6cf8"})
    );

    // Emit the final result after the failed follow-up write and close stdout.
    let result = json!({"type":"result","subtype":"success","result":"final answer"});
    out_writer
        .write_all(format!("{result}\n").as_bytes())
        .await
        .unwrap();
    drop(out_writer);

    let summary = tokio::time::timeout(std::time::Duration::from_secs(5), pump_task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(summary.terminal_success);
    let mut results = Vec::new();
    while let Some((_, event)) = events.recv().await {
        if event["type"] == "result" {
            results.push(event["result"].clone());
        }
    }
    assert_eq!(results, vec![json!("final answer")]);
}

/// A message sent while a forked run starts joins it only once the model answers: not at the
/// CLI's start, a status line or an error reply the CLI wrote. Another run takes it at its start.
#[cfg(test)]
#[tokio::test]
async fn a_forked_run_takes_follow_ups_only_after_the_model_answers() {
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, BufReader};
    let short = std::time::Duration::from_millis(300);
    let long = std::time::Duration::from_secs(5);
    for fork in [true, false] {
        let (lease, mut calls) = crate::tool_proxy::tests::live_input().await;
        // Says when it has the prompt, then echoes the next message it is sent.
        let mut child = tokio::process::Command::new("python3")
            .args([
                "-u",
                "-c",
                "import sys; sys.stdin.readline(); print('started'); print(sys.stdin.readline().strip())",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut child_stdout = BufReader::new(child.stdout.take().unwrap());
        let input = ClaudeInput::new(
            lease.config().clone(),
            child.stdin.take().unwrap(),
            "first".into(),
            fork,
        );
        let (mut out_writer, out_reader) = tokio::io::duplex(4096);
        let (tx, mut events) = mpsc::channel(64);
        let pump = tokio::spawn(pump_noting(
            out_reader,
            "output",
            tx,
            "claude".into(),
            vec![],
            None,
            None,
            Some(input),
        ));
        let mut said = String::new();
        child_stdout.read_line(&mut said).await.unwrap();
        assert_eq!(said.trim(), "started");
        for line in [
            json!({"type":"system","subtype":"init","session_id":"s"}),
            json!({"type":"system","subtype":"status","status":"compacting"}),
            json!({"type":"assistant","error":"invalid_request",
                   "message":{"role":"assistant","content":[{"type":"text","text":"Prompt is too long"}]}}),
            json!({"type":"stream_event","event":{"type":"message_start"}}),
        ] {
            let answer = line["type"] == "stream_event";
            out_writer
                .write_all(format!("{line}\n").as_bytes())
                .await
                .unwrap();
            if fork && !answer {
                assert!(
                    tokio::time::timeout(short, calls.recv()).await.is_err(),
                    "{line}"
                );
                continue;
            }
            if fork || line["subtype"] == "init" {
                let call = tokio::time::timeout(long, calls.recv()).await.unwrap();
                assert_eq!(call.unwrap(), json!({"wait":true}), "fork={fork}");
            }
        }
        said.clear();
        tokio::time::timeout(long, child_stdout.read_line(&mut said))
            .await
            .unwrap()
            .unwrap();
        let sent: Value = serde_json::from_str(&said).unwrap();
        assert_eq!(sent["message"]["content"], "second", "fork={fork}");
        drop(out_writer);
        let _ = tokio::time::timeout(long, pump).await.unwrap().unwrap();
        while events.recv().await.is_some() {}
    }
}

#[cfg(test)]
mod rejection_properties {
    use super::*;
    use proptest::prelude::*;

    fn flip_ascii_case(text: &str, mask: u64) -> String {
        text.chars()
            .enumerate()
            .map(|(i, c)| {
                if ((mask >> (i % 64)) & 1) == 1 {
                    c.to_ascii_uppercase()
                } else {
                    c.to_ascii_lowercase()
                }
            })
            .collect()
    }

    fn contains_any_key_refused_marker(text: &str) -> bool {
        let lower = text.to_ascii_lowercase();
        KEY_REFUSED_MARKERS.iter().any(|m| lower.contains(m))
    }

    fn contains_any_restriction_marker(text: &str) -> bool {
        let lower = text.to_ascii_lowercase();
        RESTRICTION_MARKERS.iter().any(|(m, _)| lower.contains(m))
            || lower.starts_with("bwrap:")
            || (lower.contains("bwrap:") && lower.contains("namespace"))
    }

    proptest! {
        #[test]
        fn vendor_rejection_and_key_refusal_classify_cleanly_without_leaking_secrets(
            benign in prop_oneof![
                any::<String>(),
                Just("HTTP 403 Forbidden: region or model not allowed".to_owned()),
                Just("permission_denied: model access restricted (403)".to_owned()),
                Just("rate limit exceeded: too many requests".to_owned()),
            ],
            prefix in ".{0,32}",
            suffix in ".{0,32}",
            secret in "[A-Za-z0-9]{16,32}",
            key_marker_idx in 0usize..KEY_REFUSED_MARKERS.len(),
            restriction_idx in 0usize..RESTRICTION_MARKERS.len(),
            case_mask in any::<u64>(),
        ) {
            if !contains_any_key_refused_marker(&benign) {
                prop_assert!(!key_refused(&benign));
            }
            if !contains_any_restriction_marker(&benign) {
                prop_assert_eq!(rejection(&benign), None);
            }

            let secret_token = format!("sk-secret-{secret}");

            // Key-refusal markers classify as refused on failure events, never on normal output.
            let marker = flip_ascii_case(KEY_REFUSED_MARKERS[key_marker_idx], case_mask);
            let auth_payload = format!("{prefix} {secret_token} {marker} {suffix}");
            prop_assert!(key_refused(&auth_payload));

            let mut failed_summary = StreamSummary::default();
            failed_summary.observe("claude", &json!({"type": "error", "error": auth_payload}));
            prop_assert!(failed_summary.refused);

            let mut ok_summary = StreamSummary::default();
            ok_summary.observe(
                "claude",
                &json!({"type": "result", "subtype": "success", "is_error": false, "result": auth_payload}),
            );
            prop_assert!(!ok_summary.refused);

            // Restriction markers map only to fixed static messages and never echo surrounding secrets.
            let (raw_marker, expected_msg) = RESTRICTION_MARKERS[restriction_idx];
            if !contains_any_restriction_marker(&prefix) && !contains_any_restriction_marker(&suffix) {
                let cased_marker = flip_ascii_case(raw_marker, case_mask);
                let payload = format!("{prefix} {secret_token} {cased_marker} {suffix}");
                let classified = rejection(&payload);
                prop_assert_eq!(classified, Some(expected_msg));
                prop_assert!(!classified.unwrap().contains(&secret_token));
            }
        }

        #[test]
        fn short_secret_redaction_preserves_protocol_fields_and_strips_secret_from_payloads(
            secret in prop_oneof![
                Just("type".to_owned()),
                Just("id".to_owned()),
                Just("text".to_owned()),
                Just("role".to_owned()),
                Just("user".to_owned()),
                Just("assistant".to_owned()),
                Just("result".to_owned()),
                Just("success".to_owned()),
                Just("status".to_owned()),
                Just("item".to_owned()),
                Just("message".to_owned()),
                "[a-zA-Z0-9_-]{3,12}",
            ],
            body_prefix in "[a-z ]{0,16}",
            body_suffix in "[a-z ]{0,16}",
            truncated in proptest::bool::ANY,
        ) {
            let tokens = vec![secret.clone()];
            // Claude assistant tool_use + tool_result + final result envelopes.
            let assistant = json!({
                "type": "assistant",
                "session_id": "sess-1234",
                "message": {
                    "role": "assistant",
                    "content": [{
                        "type": "tool_use",
                        "id": "toolu_01ABC",
                        "name": "Bash",
                        "input": {"command": format!("echo {body_prefix}{secret}{body_suffix}")}
                    }]
                }
            });
            let (kind, emitted) = emit_line(
                assistant.to_string().as_bytes(),
                truncated,
                "output",
                &tokens,
            );
            prop_assert_eq!(kind, "output");
            if truncated {
                prop_assert_eq!(&emitted["truncated"], &json!(true));
                prop_assert_eq!(crate::bot_config::display_text(&emitted), None);
                prop_assert_eq!(final_reply("claude", &emitted), None);
                let text = emitted["text"].as_str().unwrap_or_default();
                prop_assert!(
                    !text.contains(&secret) || "[REDACTED_CAPABILITY]".contains(&secret),
                    "secret leaked into truncated line: text={:?} secret={:?}",
                    text,
                    secret
                );
            } else {
                prop_assert_eq!(&emitted["type"], &json!("assistant"));
                prop_assert_eq!(&emitted["session_id"], &json!("sess-1234"));
                prop_assert_eq!(&emitted["message"]["role"], &json!("assistant"));
                prop_assert_eq!(&emitted["message"]["content"][0]["type"], &json!("tool_use"));
                prop_assert_eq!(&emitted["message"]["content"][0]["id"], &json!("toolu_01ABC"));
                if !"Bash".contains(&secret) {
                    prop_assert_eq!(&emitted["message"]["content"][0]["name"], &json!("Bash"));
                }
                let cmd = emitted["message"]["content"][0]["input"]["command"]
                    .as_str()
                    .unwrap_or_default();
                prop_assert!(
                    !cmd.contains(&secret) || "[REDACTED_CAPABILITY]".contains(&secret),
                    "secret leaked into tool input: cmd={:?} secret={:?}",
                    cmd,
                    secret
                );
            }

            // Stderr line must always scrub the secret.
            let stderr_line = format!("fatal: {body_prefix}{secret}{body_suffix}");
            let (_, stderr_val) = emit_line(stderr_line.as_bytes(), false, "stderr", &tokens);
            let out_text = stderr_val["text"].as_str().unwrap_or_default();
            prop_assert!(
                !out_text.contains(&secret) || "[REDACTED_CAPABILITY]".contains(&secret),
                "secret leaked into stderr: {:?}",
                out_text
            );
        }

        #[test]
        fn upstream_error_hit_classifies_all_http_statuses_and_excludes_auth_or_safety(
            status in 100u16..=599u16,
            prefix in prop_oneof![
                Just("API Error: ".to_owned()),
                Just("HTTP ".to_owned()),
                Just("status ".to_owned()),
            ],
            exclusion in prop_oneof![
                Just("content_filter".to_owned()),
                Just("response refused".to_owned()),
                Just("safety".to_owned()),
                Just("invalid_api_key".to_owned()),
                Just("unauthorized".to_owned()),
            ],
            // A built-in API runner's error after its single stream replay also failed.
            broken in prop_oneof![
                Just("API Error: incomplete model stream"),
                Just("API Error: stream Upstream response stream interrupted"),
                Just("API Error: stream Upstream connection failed"),
                Just("API Error: stream Upstream request timed out"),
                Just("API Error: stream api_error: Internal server error"),
                Just("API Error: stream overloaded_error: Overloaded"),
            ],
            kind in prop_oneof![
                Just("invalid_request_error"),
                Just("not_found_error"),
                Just("request_too_large"),
            ],
        ) {
            let msg = format!("{prefix}{status} upstream failure");
            let expected = matches!(status, 500 | 502 | 503 | 504 | 529);
            prop_assert_eq!(upstream_error_hit(&msg), expected, "msg={:?}", msg);

            // Safety/auth exclusions always suppress upstream classification.
            let excluded = format!("{prefix}503 {exclusion}");
            prop_assert!(!upstream_error_hit(&excluded), "excluded={:?}", excluded);

            prop_assert!(upstream_error_hit(broken), "broken={:?}", broken);
            let excluded = format!("{broken} {exclusion}");
            prop_assert!(!upstream_error_hit(&excluded), "excluded={:?}", excluded);

            // Claude Code's own API error keys never change how the error reads.
            let mut summary = StreamSummary::default();
            summary.observe(
                "claude",
                &json!({
                    "type": "result",
                    "is_error": true,
                    "is_api_error_message": true,
                    "api_error_status": status,
                    "api_error_type": kind,
                    "api_error": kind,
                    "result": msg,
                }),
            );
            prop_assert_eq!(summary.upstream_error, expected, "kind={:?} msg={:?}", kind, msg);
        }
    }

    #[test]
    fn outdated_claude_cli_version_error_is_detected_and_not_retried_as_upstream() {
        let raw = r#"{"error":{"type":"invalid_request_error","message":"Claude Code 2.1.201 does not support this model; version 2.1.280 or newer is required. Run 'claude update', or update the Claude desktop app, then try again."},"type":"error"}"#;
        assert_eq!(rejection(raw), Some(CLAUDE_CLI_OUTDATED));
        assert!(!upstream_error_hit(raw));
        let mut summary = StreamSummary::default();
        summary.observe(
            "claude",
            &json!({"type":"result","subtype":"error_during_execution","is_error":true,"result":raw}),
        );
        assert_eq!(summary.restriction, Some(CLAUDE_CLI_OUTDATED));
        assert!(!summary.upstream_error);
    }

    #[test]
    fn claude_overload_result_with_empty_permission_denials_sets_upstream_error() {
        let mut summary = StreamSummary::default();
        summary.observe(
            "claude",
            &json!({
                "type": "result",
                "subtype": "error_during_execution",
                "is_error": true,
                "result": "529 overloaded_error",
                "permission_denials": [],
            }),
        );
        assert!(summary.failed);
        assert!(summary.upstream_error);
        assert_eq!(summary.restriction, None);

        // A step refused earlier has its own notice and is not why the run ended.
        let mut denied = StreamSummary::default();
        denied.observe(
            "claude",
            &json!({
                "type": "result",
                "subtype": "error_during_execution",
                "is_error": true,
                "result": "API Error: 503 Service Unavailable",
                "permission_denials": [{"tool_name": "Bash"}],
            }),
        );
        assert!(denied.upstream_error);
        assert_eq!(denied.restriction, None);
    }

    #[tokio::test]
    async fn opencode_emits_error_result_before_session_id() {
        let input = format!(
            "{}\n",
            json!({"type":"error","error":{"message":"HTTP 503 Service Unavailable"}})
        );
        let (tx, mut rx) = mpsc::channel(16);
        let summary = pump(
            input.as_bytes(),
            "output",
            tx,
            "opencode".into(),
            vec![],
            None,
        )
        .await
        .unwrap();
        assert!(summary.failed);
        assert!(summary.upstream_error);
        assert!(!summary.terminal_success);
        let mut results = Vec::new();
        while let Some((_, event)) = rx.recv().await {
            if event["type"] == "result" {
                results.push(event);
            }
        }
        assert_eq!(results.len(), 1);
        assert_eq!(results[0]["is_error"], true);
        assert_eq!(results[0]["subtype"], "error_during_execution");
        assert_eq!(results[0]["result"], "HTTP 503 Service Unavailable");
        assert!(results[0]["session_id"].is_null());
    }

    #[tokio::test]
    async fn antigravity_deduplicates_repeated_tool_done_and_error_frames() {
        let frames = [
            json!({"event":"init","conversation_id":"conv-1"}),
            json!({"event":"step_update","step_update":{
                "step_index":1,"step_type":"tool","state":"RUNNING",
                "tool_name":"Read","tool_info":{"parameters":{"path":"a.rs"}}
            }}),
            json!({"event":"step_update","step_update":{
                "step_index":1,"step_type":"tool","state":"DONE",
                "tool_name":"Read","tool_info":{"parameters":{"path":"a.rs"},"output":"ok"}
            }}),
            json!({"event":"step_update","step_update":{
                "step_index":1,"step_type":"tool","state":"DONE",
                "tool_name":"Read","tool_info":{"parameters":{"path":"a.rs"},"output":"ok"}
            }}),
            json!({"event":"step_update","step_update":{
                "step_index":2,"step_type":"tool","state":"ERROR",
                "tool_name":"Bash","tool_info":{"parameters":{"cmd":"false"},"error":{"message":"boom"}}
            }}),
            json!({"event":"step_update","step_update":{
                "step_index":2,"step_type":"tool","state":"ERROR",
                "tool_name":"Bash","tool_info":{"parameters":{"cmd":"false"},"error":{"message":"boom"}}
            }}),
            json!({"event":"result","result":{"status":"SUCCESS"}}),
        ];
        let input: String = frames.iter().map(|f| format!("{f}\n")).collect();
        let (tx, mut rx) = mpsc::channel(32);
        let summary = pump(
            input.as_bytes(),
            "output",
            tx,
            "antigravity".into(),
            vec![],
            None,
        )
        .await
        .unwrap();
        assert!(summary.terminal_success);
        let mut tool_results = Vec::new();
        while let Some((_, event)) = rx.recv().await {
            if event["type"] == "user" {
                for block in event["message"]["content"].as_array().into_iter().flatten() {
                    if block["type"] == "tool_result" {
                        tool_results.push((
                            block["tool_use_id"].as_str().unwrap().to_owned(),
                            block["is_error"].as_bool().unwrap(),
                        ));
                    }
                }
            }
        }
        assert_eq!(
            tool_results,
            vec![
                ("agy-tool-1".to_owned(), false),
                ("agy-tool-2".to_owned(), true),
            ]
        );
    }

    #[tokio::test]
    async fn initial_stdin_epipe_still_drains_stdout_error_json() {
        use std::process::Stdio;
        let (lease, _calls) = crate::tool_proxy::tests::live_input().await;
        // Child immediately closes stdin and exits so initial stdin write hits EPIPE.
        let mut child = tokio::process::Command::new("python3")
            .args(["-c", "import os; os.close(0)"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let _ = child.wait().await;

        let input = ClaudeInput::new(lease.config().clone(), stdin, "x".repeat(2048), false);
        let err_line = json!({
            "type": "result",
            "subtype": "error_during_execution",
            "is_error": true,
            "result": "API Error: 529 overloaded_error",
            "permission_denials": [],
        });
        let raw = format!("{err_line}\n");
        let (tx, mut rx) = mpsc::channel(16);
        let summary = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            pump_noting(
                raw.as_bytes(),
                "output",
                tx,
                "claude".into(),
                vec![],
                None,
                None,
                Some(input),
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(summary.failed);
        assert!(summary.upstream_error);
        let mut saw_result = false;
        while let Some((_, event)) = rx.recv().await {
            if event["type"] == "result" && event["is_error"] == true {
                saw_result = true;
            }
        }
        assert!(saw_result);
    }

    #[tokio::test]
    async fn large_initial_prompt_does_not_deadlock_when_stdout_fills_before_stdin_read() {
        use std::process::Stdio;
        let (lease, _calls) = crate::tool_proxy::tests::live_input().await;
        // Write >128 KiB to stdout BEFORE reading a >128 KiB initial prompt from stdin.
        let script = r#"
import json, sys
for i in range(40):
    print(json.dumps({"type":"assistant","message":{"content":[{"type":"text","text":"y"*4096}]}}), flush=True)
line = sys.stdin.readline()
msg = json.loads(line)
print(json.dumps({"type":"result","subtype":"success","result":f"len={len(msg['message']['content'])}"}), flush=True)
"#;
        let mut child = tokio::process::Command::new("python3")
            .args(["-u", "-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let big_prompt = "p".repeat(140_000);
        let input = ClaudeInput::new(lease.config().clone(), stdin, big_prompt, false);
        let (tx, mut rx) = mpsc::channel(128);
        let pump_task = tokio::spawn(pump_noting(
            stdout,
            "output",
            tx,
            "claude".into(),
            vec![],
            None,
            None,
            Some(input),
        ));
        let mut last_result = None;
        let drain = tokio::spawn(async move {
            while let Some((_, event)) = rx.recv().await {
                if event["type"] == "result" {
                    last_result = event["result"].as_str().map(str::to_owned);
                }
            }
            last_result
        });
        let summary = tokio::time::timeout(std::time::Duration::from_secs(10), pump_task)
            .await
            .expect("pump_noting deadlocked on >64 KiB pipes")
            .unwrap()
            .unwrap();
        assert!(summary.terminal_success);
        assert_eq!(drain.await.unwrap().as_deref(), Some("len=140000"));
        let _ = child.wait().await;
    }

    #[tokio::test]
    async fn claude_eof_recovers_deferred_result_and_declines_unaccepted_follow_up() {
        use std::process::Stdio;
        use tokio::io::{AsyncBufReadExt, BufReader};
        let long = std::time::Duration::from_secs(5);
        let (lease, mut calls) = crate::tool_proxy::tests::live_input().await;
        let mut child = tokio::process::Command::new("python3")
            .args([
                "-u",
                "-c",
                "import sys; sys.stdin.readline(); print('ready', flush=True); sys.stdin.readline(); print('got_follow_up', flush=True)",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut child_stdout = BufReader::new(child.stdout.take().unwrap());
        let input = ClaudeInput::new(
            lease.config().clone(),
            child.stdin.take().unwrap(),
            "first".into(),
            false,
        );
        let (mut out_writer, out_reader) = tokio::io::duplex(4096);
        let (tx, mut events) = mpsc::channel(32);
        let pump_task = tokio::spawn(pump_noting(
            out_reader,
            "output",
            tx,
            "claude".into(),
            vec![],
            None,
            None,
            Some(input),
        ));

        let mut line = String::new();
        tokio::time::timeout(long, child_stdout.read_line(&mut line))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(line.trim(), "ready");

        // Trigger follow-up send after init.
        let init = json!({"type":"system","subtype":"init","session_id":"sess-1"});
        out_writer
            .write_all(format!("{init}\n").as_bytes())
            .await
            .unwrap();
        assert_eq!(
            tokio::time::timeout(long, calls.recv())
                .await
                .unwrap()
                .unwrap(),
            json!({"wait":true})
        );
        line.clear();
        tokio::time::timeout(long, child_stdout.read_line(&mut line))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(line.trim(), "got_follow_up");

        // Emit a successful result without isReplay, then close stdout (EOF).
        let result = json!({
            "type": "result",
            "subtype": "success",
            "is_error": false,
            "result": "initial reply",
            "session_id": "sess-1",
            "usage": {"input_tokens": 11, "output_tokens": 7},
        });
        out_writer
            .write_all(format!("{result}\n").as_bytes())
            .await
            .unwrap();
        drop(out_writer);

        assert_eq!(
            tokio::time::timeout(long, calls.recv())
                .await
                .unwrap()
                .unwrap(),
            json!({"declined":"674f1c80-e5d2-4331-88f9-bfc23a1d6cf8"})
        );
        let summary = tokio::time::timeout(long, pump_task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(summary.terminal_success);
        let mut results = Vec::new();
        while let Some((_, event)) = events.recv().await {
            if event["type"] == "result" {
                results.push(event);
            }
        }
        assert_eq!(results.len(), 1);
        assert_eq!(results[0]["result"], "initial reply");
        assert_eq!(results[0]["session_id"], "sess-1");
        assert_eq!(results[0]["usage"]["input_tokens"], 11);
        let _ = child.wait().await;
    }

    #[tokio::test]
    async fn claude_error_result_waits_to_learn_whether_the_follow_up_ran() {
        for replayed in [false, true] {
            error_result_with_a_pending_follow_up(replayed).await;
        }
    }

    async fn error_result_with_a_pending_follow_up(replayed: bool) {
        use std::process::Stdio;
        use tokio::io::{AsyncBufReadExt, BufReader};
        let long = std::time::Duration::from_secs(5);
        let (lease, mut calls) = crate::tool_proxy::tests::live_input().await;
        let mut child = tokio::process::Command::new("python3")
            .args([
                "-u",
                "-c",
                "import sys; sys.stdin.readline(); print('ready', flush=True); sys.stdin.readline(); print('got_follow_up', flush=True)",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut child_stdout = BufReader::new(child.stdout.take().unwrap());
        let input = ClaudeInput::new(
            lease.config().clone(),
            child.stdin.take().unwrap(),
            "first".into(),
            false,
        );
        let (mut out_writer, out_reader) = tokio::io::duplex(4096);
        let (tx, mut events) = mpsc::channel(32);
        let pump_task = tokio::spawn(pump_noting(
            out_reader,
            "output",
            tx,
            "claude".into(),
            vec![],
            None,
            None,
            Some(input),
        ));

        let mut line = String::new();
        tokio::time::timeout(long, child_stdout.read_line(&mut line))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(line.trim(), "ready");

        let init = json!({"type":"system","subtype":"init","session_id":"sess-err"});
        out_writer
            .write_all(format!("{init}\n").as_bytes())
            .await
            .unwrap();
        assert_eq!(
            tokio::time::timeout(long, calls.recv())
                .await
                .unwrap()
                .unwrap(),
            json!({"wait":true})
        );
        line.clear();
        tokio::time::timeout(long, child_stdout.read_line(&mut line))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(line.trim(), "got_follow_up");

        // Claude may already hold the follow-up when the request fails.
        let err_result = json!({
            "type": "result",
            "subtype": "error_during_execution",
            "is_error": true,
            "result": "529 overloaded_error",
            "permission_denials": [],
        });
        out_writer
            .write_all(format!("{err_result}\n").as_bytes())
            .await
            .unwrap();
        let receipt = "674f1c80-e5d2-4331-88f9-bfc23a1d6cf8";
        if replayed {
            let replay = json!({"type":"user","isReplay":true,"uuid":receipt});
            let recovered = json!({"type":"result","subtype":"success","is_error":false,
                "result":"follow-up reply"});
            out_writer
                .write_all(format!("{replay}\n{recovered}\n").as_bytes())
                .await
                .unwrap();
        }
        drop(out_writer);
        let outcome = if replayed { "received" } else { "declined" };
        assert_eq!(
            tokio::time::timeout(long, calls.recv())
                .await
                .unwrap()
                .unwrap(),
            json!({(outcome):receipt})
        );

        let summary = tokio::time::timeout(long, pump_task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(summary.failed, !replayed);
        assert_eq!(summary.upstream_error, !replayed);
        assert_eq!(summary.terminal_success, replayed);
        let mut results = Vec::new();
        while let Some((_, event)) = events.recv().await {
            if event["type"] == "result" {
                results.push(event["result"].clone());
            }
        }
        let kept = if replayed {
            "follow-up reply"
        } else {
            "529 overloaded_error"
        };
        assert_eq!(results, [kept]);
        assert!(calls.try_recv().is_err());
        let _ = child.wait().await;
    }
}
