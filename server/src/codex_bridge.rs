//! `codex exec --json` prints a reply only once it is whole. Codex's app server streams it, so this
//! drives one turn there and prints what exec would have, with the reply's pieces in between, told
//! the way Claude streams them.
use serde_json::{json, Map, Value};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

const VAULT_PROFILE_UNVERIFIED: &str = "没能确认 Codex 的安全设置，所以没有启动。";
/// Matches `COMMAND_WAIT (615) + 30` in `runner/command.rs` so approval-gated MCP calls do not time out at 120s.
const MANAGED_MCP_TOOL_TIMEOUT_SEC: u64 = 645;

/// What the runner asked exec for: its global flags, then `exec [resume ID] -- PROMPT`.
#[derive(Debug, PartialEq)]
struct Ask {
    globals: Vec<String>,
    managed_mcp: bool,
    full: bool,
    resume: Option<String>,
    prompt: String,
}
fn parse(args: &[String]) -> Result<Ask, String> {
    let mut it = args.iter();
    let mut globals = Vec::new();
    let mut managed_mcp = false;
    let mut full = false;
    loop {
        match it.next().map(String::as_str) {
            Some("exec") => break,
            Some("--dangerously-bypass-approvals-and-sandbox") => full = true,
            Some("--managed-mcp") => managed_mcp = true,
            Some("--strict-config") => globals.push("--strict-config".into()),
            Some("-c") => {
                let value = it.next().ok_or("-c needs a value")?;
                globals.extend(["-c".to_string(), value.clone()]);
            }
            other => return Err(format!("Unexpected Codex flag {other:?}")),
        }
    }
    let mut resume = None;
    loop {
        match it.next().map(String::as_str) {
            Some("--json" | "--skip-git-repo-check") => {}
            Some("resume") => resume = Some(it.next().ok_or("resume needs an ID")?.clone()),
            Some("--") => break,
            other => return Err(format!("Unexpected exec flag {other:?}")),
        }
    }
    // Absent when it is piped (`runner::command::pipe_prompt`); on Windows always empty.
    let prompt = it.next().cloned().unwrap_or_default();
    Ok(Ask {
        globals,
        managed_mcp,
        full,
        resume,
        prompt,
    })
}

fn snake(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_uppercase() {
            out.push('_');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}
/// The app server's items in exec's words: snake_case names, a file change's kind as a plain word.
fn item(v: &Value) -> Option<Value> {
    let kind = v["type"].as_str()?;
    if kind == "userMessage" {
        return None;
    }
    let mut out: Map<String, Value> = v
        .as_object()?
        .iter()
        .map(|(k, x)| (snake(k), x.clone()))
        .collect();
    out.insert("type".into(), json!(snake(kind)));
    if let Some(status) = v["status"].as_str() {
        out.insert("status".into(), json!(snake(status)));
    }
    // The picture itself, in base64: megabytes on one line. It is on disk at saved_path.
    if kind == "imageGeneration" {
        out.remove("result");
    }
    if kind == "reasoning" {
        let text: Vec<&str> = v["summary"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        out.insert("text".into(), json!(text.join("\n")));
    }
    if let Some(changes) = v["changes"].as_array().filter(|_| kind == "fileChange") {
        let changes: Vec<Value> = changes
            .iter()
            .map(|c| json!({"path": c["path"], "kind": c["kind"]["type"]}))
            .collect();
        out.insert("changes".into(), json!(changes));
    }
    Some(Value::Object(out))
}
fn delta(event: Value) -> Value {
    json!({"type":"stream_event","event":event})
}

const MCP_UNVERIFIED: &str = "无法核对 Codex 的 MCP 配置，本次团队任务没有启动。";

#[derive(Default)]
struct McpCheck {
    cursor: Option<String>,
    proxy_seen: bool,
}

struct RequestIds {
    init: Option<u64>,
    thread: Option<u64>,
    turn: Option<u64>,
    config: Option<u64>,
    mcp: Option<u64>,
}

impl Default for RequestIds {
    fn default() -> Self {
        Self {
            init: Some(0),
            thread: Some(1),
            turn: Some(2),
            config: Some(3),
            mcp: Some(4),
        }
    }
}

impl RequestIds {
    fn warm() -> Self {
        Self {
            init: None,
            thread: None,
            turn: None,
            config: None,
            mcp: None,
        }
    }
}

/// An approval Codex's app server asks for, to be put on a card (`approvals::permission`).
#[derive(Debug)]
struct Asking {
    id: Value,
    method: String,
    params: Value,
    tool: &'static str,
    input: Value,
}

#[derive(Default)]
struct Bridge {
    thread: Value,
    /// The run's tool lease, which the cards are asked through; none, and nothing is allowed.
    lease: Option<std::path::PathBuf>,
    /// The files each change item writes, for the card that asks to write them.
    files: std::collections::HashMap<String, Value>,
    managed_mcp: bool,
    mcp_proxy: Option<(Value, Value)>,
    mcp_check: Option<McpCheck>,
    resume: Option<String>,
    prompt: String,
    /// Ours: a sub-agent's turn has its own thread, and its end is not ours.
    id: Option<String>,
    /// Input, cached input, output and reasoning over the turn's calls, then the last call's input
    /// and the model's context window.
    usage: [i64; 6],
    ids: RequestIds,
    monotonic: bool,
    next_id: u64,
    turn_acked: bool,
    active_turn_id: Option<String>,
    steer_id: Option<u64>,
}
#[derive(Default, Debug)]
struct Step {
    send: Vec<Value>,
    print: Vec<Value>,
    done: Option<bool>,
    asking: Option<Asking>,
}
impl Bridge {
    fn new(ask: &Ask, cwd: &std::path::Path) -> Self {
        // The runner's `approval_policy`: "on-request" where a step may ask on a card.
        let policy = ask
            .globals
            .iter()
            .rev()
            .find_map(|arg| arg.strip_prefix("approval_policy="))
            .filter(|value| *value == "\"on-request\"" && !ask.full)
            .map_or("never", |_| "on-request");
        let mut thread = json!({
            "cwd": cwd,
            "approvalPolicy": policy,
            "sandbox": ask.full.then_some("danger-full-access"),
        });
        // Only local restricted profiles use strict config. Require the named profile even
        // when resuming a conversation previously run at another tier.
        if !ask.full && ask.globals.iter().any(|arg| arg == "--strict-config") {
            thread["permissions"] = json!("genmubot");
        }
        // A resumed thread can have its own configuration. Apply the runner's selected
        // model to this launch, using the start/resume override in the app-server protocol.
        if let Some(model) = ask
            .globals
            .iter()
            .rev()
            .find_map(|arg| arg.strip_prefix("model="))
            .and_then(|value| serde_json::from_str::<String>(value).ok())
        {
            thread["model"] = json!(model);
        }
        let flag = |prefix| {
            ask.globals
                .iter()
                .rev()
                .find_map(|arg| arg.strip_prefix(prefix))
                .and_then(|value| serde_json::from_str::<Value>(value).ok())
        };
        let mcp_proxy = flag("mcp_servers.genmubot.command=")
            .filter(Value::is_string)
            .zip(flag("mcp_servers.genmubot.args=").filter(Value::is_array));
        let lease = mcp_proxy
            .as_ref()
            .and_then(|(_, args)| args[2].as_str())
            .map(std::path::PathBuf::from);
        Self {
            thread,
            lease,
            files: Default::default(),
            managed_mcp: ask.managed_mcp,
            mcp_proxy,
            mcp_check: None,
            resume: ask.resume.clone(),
            prompt: ask.prompt.clone(),
            id: None,
            usage: [0; 6],
            ids: RequestIds::default(),
            monotonic: false,
            next_id: 5,
            turn_acked: false,
            active_turn_id: None,
            steer_id: None,
        }
    }
    fn new_warm(ask: &Ask, cwd: &std::path::Path) -> Self {
        let mut bridge = Self::new(ask, cwd);
        bridge.ids = RequestIds::warm();
        bridge.monotonic = true;
        bridge.next_id = 1;
        bridge
    }
    fn reset_turn(&mut self, prompt: &str) {
        self.usage = [0; 6];
        self.files.clear();
        self.prompt = prompt.to_owned();
        self.ids.turn = None;
        self.turn_acked = false;
        self.active_turn_id = None;
        self.steer_id = None;
    }
    fn alloc_id(&mut self, fallback: u64) -> u64 {
        if self.monotonic {
            let id = self.next_id;
            self.next_id += 1;
            id
        } else {
            fallback
        }
    }
    fn hello(&mut self) -> Value {
        let id = self.alloc_id(0);
        self.ids.init = Some(id);
        let mut hello = json!({"id":id,"method":"initialize","params":{"clientInfo":{"name":"genmubot","version":env!("CARGO_PKG_VERSION")}}});
        if self.thread["permissions"].is_string() {
            hello["params"]["capabilities"] = json!({"experimentalApi":true});
        }
        hello
    }
    fn config_read(&mut self) -> Value {
        let id = self.alloc_id(3);
        self.ids.config = Some(id);
        json!({"id":id,"method":"config/read","params":{"cwd":self.thread["cwd"]}})
    }
    fn start(&mut self, mut thread: Value) -> Value {
        let id = self.alloc_id(1);
        self.ids.thread = Some(id);
        let method = match &self.resume {
            Some(resume_id) => {
                thread["threadId"] = json!(resume_id);
                "thread/resume"
            }
            None => "thread/start",
        };
        json!({"id":id,"method":method,"params":thread})
    }
    /// Codex merges profiles with the same name. Vault permissions must come from the
    /// runner's flags, since a user or project profile could add paths to the allowlist.
    fn local_profile_is_intact(result: &Value) -> bool {
        let Some(origins) = result["origins"].as_object() else {
            return false;
        };
        let mut fields = origins
            .iter()
            .filter(|(key, _)| key.starts_with("permissions.genmubot."))
            .peekable();
        fields.peek().is_some()
            && fields.all(|(_, origin)| origin["name"]["type"] == "sessionFlags")
    }

    // Codex merges config tables. Use its resolved configuration to disable the exact
    // server keys, including names with dots, before a fresh or resumed thread starts.
    fn managed_config(&self, config: &Value) -> Option<Value> {
        let config = config.as_object()?;
        let mut servers = Map::new();
        if let Some(supplied) = config.get("mcp_servers") {
            for (name, server) in supplied.as_object()? {
                if let Some((command, args)) =
                    self.mcp_proxy.as_ref().filter(|_| name == "genmubot")
                {
                    // The bridge owns this reserved name and supplies its command and args.
                    // Inherited stdio settings must not modify the proxy's environment.
                    if server["command"] != *command
                        || server["args"] != *args
                        || !server["url"].is_null()
                        || ["cwd", "env", "env_vars"]
                            .into_iter()
                            .any(|key| match &server[key] {
                                Value::Object(value) => !value.is_empty(),
                                Value::Array(value) => !value.is_empty(),
                                Value::Null => false,
                                _ => true,
                            })
                    {
                        return None;
                    }
                    // A thread's MCP overrides replace the CLI layer's MCP entries.
                    // Bring across just the runner's local Genmubot transport.
                    servers.insert(
                        name.clone(),
                        json!({
                            "command": command,
                            "args": args,
                            "enabled": true,
                            "required": true,
                            "tool_timeout_sec": MANAGED_MCP_TOOL_TIMEOUT_SEC,
                            "default_tools_approval_mode": "approve",
                        }),
                    );
                } else {
                    servers.insert(name.clone(), json!({"enabled":false}));
                }
            }
        }
        if self.mcp_proxy.is_some() && !servers.contains_key("genmubot") {
            return None;
        }
        Some(json!({"mcp_servers": servers}))
    }
    fn mcp_status(&mut self, thread: &str, cursor: Option<&str>) -> Value {
        let id = self.alloc_id(4);
        self.ids.mcp = Some(id);
        json!({"id":id,"method":"mcpServerStatus/list","params":{
            "threadId":thread,"detail":"toolsAndAuthOnly","cursor":cursor
        }})
    }
    // The inherited settings are disabled before the thread exists. Verify the running
    // thread's own inventory as well, including on resume, before giving Codex any task input.
    fn check_mcp(&mut self, step: &mut Step, result: &Value) -> Option<()> {
        let thread = self.id.clone()?;
        let check = self.mcp_check.as_mut()?;
        for server in result["data"].as_array()? {
            let name = server["name"].as_str()?;
            let tools = server["tools"].as_object()?;
            if name == "genmubot" && self.mcp_proxy.is_some() {
                if check.proxy_seen
                    || server["runtimeStatus"] != "connected"
                    || server["serverInfo"]["name"] != "genmubot"
                    || server.get("pluginId") != Some(&Value::Null)
                    || server.get("httpOrigin") != Some(&Value::Null)
                    || !server["environmentId"].is_null()
                    || server.get("toolsError") != Some(&Value::Null)
                {
                    return None;
                }
                check.proxy_seen = true;
            } else if name.trim().is_empty()
                || server["runtimeStatus"] != "disabled"
                || !tools.is_empty()
            {
                return None;
            }
        }
        match result.get("nextCursor")? {
            Value::String(cursor)
                if !cursor.is_empty() && check.cursor.as_ref() != Some(cursor) =>
            {
                let next = cursor.clone();
                check.cursor = Some(next.clone());
                step.send.push(self.mcp_status(&thread, Some(&next)));
            }
            Value::Null if check.proxy_seen == self.mcp_proxy.is_some() => {
                self.mcp_check = None;
                if self.monotonic {
                    self.ids.mcp = None;
                }
                self.start_turn(step, &json!(thread));
            }
            _ => return None,
        }
        Some(())
    }
    fn start_turn(&mut self, step: &mut Step, thread: &Value) {
        let id = self.alloc_id(2);
        self.ids.turn = Some(id);
        self.turn_acked = false;
        self.active_turn_id = None;
        let mut started = json!({"type":"thread.started","thread_id":thread});
        if self.lease.is_some() {
            started["step_follow_up"] = true.into();
        }
        step.print.push(started);
        step.send.push(json!({"id":id,"method":"turn/start","params":{"threadId":thread,"input":[{"type":"text","text":self.prompt}]}}));
    }
    fn steering_ready(&self) -> bool {
        self.id.is_some() && self.active_turn_id.is_some() && self.steer_id.is_none()
    }
    fn steer(&mut self, text: String) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.steer_id = Some(id);
        json!({"id":id,"method":"turn/steer","params":{
            "threadId":self.id, "expectedTurnId":self.active_turn_id,
            "input":[{"type":"text","text":text}]
        }})
    }
    async fn live_step(
        &mut self,
        message: &Value,
        inputs: &mut crate::tool_proxy::TurnInput,
    ) -> Step {
        if message.get("method").is_none() && self.steer_id.is_some_and(|id| message["id"] == id) {
            self.steer_id = None;
            // An unsupported method or a turn that just ended leaves the
            // follow-up on the queue. It does not fail the original task.
            if message.get("error").is_none()
                && self
                    .active_turn_id
                    .as_deref()
                    .is_some_and(|active| message["result"]["turnId"].as_str() == Some(active))
            {
                inputs.finish(true).await;
            } else {
                inputs.finish(false).await;
            }
            return Step::default();
        }
        let step = self.step(message);
        if step.done.is_some() && (self.steer_id.is_some() || inputs.pending().is_some()) {
            inputs.finish(false).await;
        }
        step
    }
    fn failed(step: &mut Step, message: &Value) {
        step.print
            .push(json!({"type":"turn.failed","error":{"message":message}}));
        step.done = Some(false);
    }
    /// Codex saves a picture under its own home; the chat can only send what is in the workspace.
    fn keep(&self, saved: &Value) -> Option<String> {
        let from = std::path::Path::new(saved.as_str()?);
        let to = std::path::Path::new("images").join(from.file_name()?);
        let cwd = std::path::Path::new(self.thread["cwd"].as_str()?);
        std::fs::create_dir_all(cwd.join("images")).ok()?;
        std::fs::copy(from, cwd.join(&to)).ok()?;
        Some(to.to_string_lossy().into_owned())
    }
    fn match_id(&mut self, slot: fn(&mut RequestIds) -> &mut Option<u64>, id: &Value) -> bool {
        let target = slot(&mut self.ids);
        if target.is_some_and(|expected| id == expected) {
            if self.monotonic {
                *target = None;
            }
            true
        } else {
            false
        }
    }
    fn step(&mut self, m: &Value) -> Step {
        let mut step = Step::default();
        let params = &m["params"];
        let theirs =
            matches!((&self.id, params["threadId"].as_str()), (Some(ours), Some(id)) if ours != id);
        if theirs && m["id"].is_null() && m["method"] != "thread/tokenUsage/updated" {
            return step;
        }
        if let Some(asking) = Self::asking(m, &self.files) {
            if self.lease.is_some()
                && (self.thread["permissions"].is_null()
                    || self.thread["approvalPolicy"] == "on-request")
            {
                step.asking = Some(asking);
            } else {
                step.send.push(reply(&asking, false));
            }
            return step;
        }
        match (m.get("method").and_then(Value::as_str), &m["id"]) {
            // Nothing here can answer a question, and with approvals off none should come.
            (Some(_), id) if !id.is_null() => step.send.push(
                json!({"id":id,"error":{"code":-32601,"message":"Genmubot cannot answer this"}}),
            ),
            (None, id) if self.match_id(|i| &mut i.config, id) => {
                let result = &m["result"];
                let local = self.thread["permissions"].is_string();
                if m.get("error").is_some() {
                    let message = if local { VAULT_PROFILE_UNVERIFIED } else { MCP_UNVERIFIED };
                    Self::failed(&mut step, &json!(message));
                } else if local && !Self::local_profile_is_intact(result) {
                    Self::failed(&mut step, &json!(VAULT_PROFILE_UNVERIFIED));
                } else if self.managed_mcp {
                    if let Some(config) = self.managed_config(&result["config"]) {
                        let mut thread = self.thread.clone();
                        thread["config"] = config;
                        step.send.push(self.start(thread));
                    } else {
                        Self::failed(&mut step, &json!(MCP_UNVERIFIED));
                    }
                } else if local {
                    step.send.push(self.start(self.thread.clone()));
                }
            }
            (None, id)
                if self.managed_mcp && self.ids.mcp.is_some_and(|expected| id == expected) =>
            {
                if m.get("error").is_some() || self.check_mcp(&mut step, &m["result"]).is_none() {
                    Self::failed(&mut step, &json!(MCP_UNVERIFIED));
                }
            }
            (None, _) if m.get("error").is_some() => {
                Self::failed(&mut step, &m["error"]["message"]);
            }
            (None, id) if self.match_id(|i| &mut i.init, id) => {
                step.send.push(json!({"method":"initialized"}));
                let local = self.thread["permissions"].is_string();
                if self.managed_mcp || local {
                    step.send.push(self.config_read());
                } else {
                    step.send.push(self.start(self.thread.clone()));
                }
            }
            (None, id) if self.match_id(|i| &mut i.thread, id) => {
                let result = &m["result"];
                if self.thread["permissions"].is_string()
                    && (result["activePermissionProfile"]["id"] != self.thread["permissions"]
                        || result["approvalPolicy"] != self.thread["approvalPolicy"])
                {
                    Self::failed(&mut step, &json!(VAULT_PROFILE_UNVERIFIED));
                    return step;
                }
                let thread = &result["thread"]["id"];
                self.id = thread.as_str().map(String::from);
                if self.managed_mcp {
                    if let Some(thread) = self.id.clone().filter(|id| !id.is_empty()) {
                        self.mcp_check = Some(McpCheck::default());
                        step.send.push(self.mcp_status(&thread, None));
                    } else {
                        Self::failed(&mut step, &json!(MCP_UNVERIFIED));
                    }
                } else {
                    self.start_turn(&mut step, thread);
                }
            }
            (None, id) if self.match_id(|i| &mut i.turn, id) => {
                self.turn_acked = true;
                self.active_turn_id = m["result"]["turn"]["id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(String::from);
            }
            (Some("turn/started"), _) => step.print.push(json!({"type":"turn.started"})),
            (Some("item/started"), _) if params["item"]["type"] == "agentMessage" => {
                step.print.extend([
                    delta(json!({"type":"message_start","message":{"id":params["item"]["id"]}})),
                    delta(json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}})),
                ]);
            }
            (Some("item/agentMessage/delta"), _) => step.print.push(delta(json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":params["delta"]}}))),
            (Some(kind @ ("item/started" | "item/completed")), _) => {
                let done = kind == "item/completed";
                if done && params["item"]["type"] == "agentMessage" {
                    step.print.extend([
                        delta(json!({"type":"content_block_stop","index":0})),
                        delta(json!({"type":"message_stop"})),
                    ]);
                }
                if params["item"]["type"] == "fileChange" {
                    if let Some(id) = params["item"]["id"].as_str() {
                        let paths = params["item"]["changes"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(|change| change["path"].clone())
                            .collect();
                        self.files.insert(id.to_owned(), Value::Array(paths));
                    }
                }
                let mut made = params["item"].clone();
                if done && made["type"] == "imageGeneration" {
                    if let Some(saved) = self.keep(&made["savedPath"]) {
                        made["savedPath"] = json!(saved);
                    }
                }
                if let Some(item) = item(&made) {
                    let kind = if done { "item.completed" } else { "item.started" };
                    step.print.push(json!({"type":kind,"item":item}));
                }
            }
            // Codex's own plan, in the words exec uses for it.
            (Some("turn/plan/updated"), _) => {
                let items: Vec<Value> = params["plan"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|step| json!({"text":step["step"],"status":snake(step["status"].as_str().unwrap_or(""))}))
                    .collect();
                step.print.push(json!({"type":"item.updated","item":{"type":"todo_list","id":params["turnId"],"items":items}}));
            }
            // `thread/resume` replays the last call of an earlier turn, under that turn's id.
            (Some("thread/tokenUsage/updated"), _)
                if !theirs
                    && params["turnId"]
                        .as_str()
                        .is_some_and(|id| self.active_turn_id.as_deref() != Some(id)) => {}
            (Some("thread/tokenUsage/updated"), _) => {
                let last = &params["tokenUsage"]["last"];
                let n = |k: &str| last[k].as_i64().unwrap_or(0);
                for (sum, k) in self.usage.iter_mut().zip([
                    "inputTokens",
                    "cachedInputTokens",
                    "outputTokens",
                    "reasoningOutputTokens",
                ]) {
                    *sum += n(k);
                }
                if !theirs {
                    self.usage[4] = n("inputTokens");
                    if let Some(window) = params["tokenUsage"]["modelContextWindow"].as_i64() {
                        self.usage[5] = window;
                    }
                }
            }
            // A reconnect Codex will try again (`willRetry`) is not why a turn failed.
            (Some("error"), _) if params["willRetry"] == true => {}
            (Some("error"), _) => step
                .print
                .push(json!({"type":"error","message":params["error"]["message"]})),
            (Some("turn/completed"), _) => {
                let turn = &params["turn"];
                let completed_turn_id = turn["id"]
                    .as_str()
                    .or_else(|| params["turnId"].as_str())
                    .filter(|s| !s.is_empty());
                if self.monotonic && !self.turn_acked {
                    Self::failed(
                        &mut step,
                        &json!("Unexpected turn/completed before turn/start ack"),
                    );
                    return step;
                }
                if let Some(expected) = self.active_turn_id.as_deref() {
                    let mismatched = if self.monotonic {
                        completed_turn_id != Some(expected)
                    } else {
                        completed_turn_id.is_some_and(|got| got != expected)
                    };
                    if mismatched {
                        Self::failed(&mut step, &json!("Mismatched turn ID in turn/completed"));
                        return step;
                    }
                }
                if turn["status"] == "completed" {
                    let [input, cached, output, reasoning, context, window] = self.usage;
                    step.print.push(json!({"type":"turn.completed","usage":{
                        "input_tokens": input,
                        "cached_input_tokens": cached,
                        "output_tokens": output,
                        "reasoning_output_tokens": reasoning,
                        "context_tokens": context,
                        "context_window": (window > 0).then_some(window),
                    }}));
                    step.done = Some(true);
                } else {
                    let message = turn["error"]["message"]
                        .as_str()
                        .map_or_else(|| json!(turn["status"]), |s| json!(s));
                    Self::failed(&mut step, &message);
                }
            }
            _ => {}
        }
        step
    }
}

impl Bridge {
    /// What the app server asks to do, in the words the card uses. A network approval is about
    /// a host the walls keep closed (the owner's API, the LAN), so it is never put to anyone.
    fn asking(m: &Value, files: &std::collections::HashMap<String, Value>) -> Option<Asking> {
        let method = m["method"].as_str()?;
        let params = &m["params"];
        let (tool, input) = match method {
            "item/commandExecution/requestApproval"
                if params["networkApprovalContext"].is_null() =>
            {
                (
                    "Bash",
                    json!({"command":params["command"],"cwd":params["cwd"],"reason":params["reason"],"dangerouslyDisableSandbox":true}),
                )
            }
            "item/commandExecution/requestApproval" => ("Network", Value::Null),
            "item/fileChange/requestApproval" => (
                "Files",
                json!({"files":files.get(params["itemId"].as_str()?).cloned().unwrap_or_default(),"reason":params["reason"],"grant_root":params["grantRoot"]}),
            ),
            "item/permissions/requestApproval" if !params["permissions"]["network"].is_null() => {
                ("Network", Value::Null)
            }
            "item/permissions/requestApproval" => (
                "Permissions",
                json!({"permissions":params["permissions"],"reason":params["reason"]}),
            ),
            _ => return None,
        };
        (!m["id"].is_null()).then(|| Asking {
            id: m["id"].clone(),
            method: method.into(),
            params: params.clone(),
            tool,
            input,
        })
    }
}

/// The app server's answer to an approval: yes, for this once (a kept yes is Genmubot's), or no.
fn reply(asking: &Asking, allowed: bool) -> Value {
    let result = if asking.method == "item/permissions/requestApproval" {
        if allowed {
            json!({"permissions":asking.params["permissions"],"scope":"turn"})
        } else {
            json!({"permissions":{}})
        }
    } else {
        json!({"decision": if allowed { "accept" } else { "decline" }})
    };
    json!({"id":asking.id,"result":result})
}

/// Puts the approval on a card through the run's lease and waits for the answer.
async fn decide(lease: &std::path::Path, asking: &Asking) -> bool {
    if asking.tool == "Network" {
        return false;
    }
    let Ok(proxy) = crate::tool_proxy::ProxyConfig::from_lease(lease) else {
        return false;
    };
    let answer = proxy
        .call(
            crate::approvals::permission::TOOL,
            json!({"tool_name":asking.tool,"input":asking.input}),
        )
        .await;
    answer.is_ok_and(|answer| answer["behavior"] == "allow")
}

fn configure_app_server(command: &mut Command, ask: &Ask) {
    command
        .args(&ask.globals)
        .arg("app-server")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true);
}

#[derive(Debug, PartialEq, Eq)]
pub enum TurnError {
    Stopped,
    PolicyChanged,
    RunLimit,
    TurnFailed,
    Closed(String),
    Io(String),
}

#[derive(Debug, PartialEq, Eq)]
pub struct TurnResult {
    pub thread_id: Option<String>,
}

const STDERR_MAX_LINE: usize = 1024 * 1024;
const STDERR_CHANNEL_CAPACITY: usize = 256;

async fn read_bounded_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    max_len: usize,
) -> std::io::Result<Option<String>> {
    let mut buf = Vec::new();
    let mut any = false;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if !any {
                return Ok(None);
            }
            break;
        }
        any = true;
        let (take, consume, done) = match available.iter().position(|&b| b == b'\n') {
            Some(pos) => (&available[..pos], pos + 1, true),
            None => (available, available.len(), false),
        };
        if buf.len() < max_len {
            buf.extend_from_slice(&take[..take.len().min(max_len - buf.len())]);
        }
        reader.consume(consume);
        if done {
            break;
        }
    }
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
}

struct TurnCancel<'a, F> {
    stop: &'a mut tokio::sync::watch::Receiver<bool>,
    policy_changed: std::pin::Pin<&'a mut F>,
    run_limit: std::pin::Pin<&'a mut tokio::time::Sleep>,
}

impl<F: std::future::Future<Output = ()>> TurnCancel<'_, F> {
    async fn io(
        &mut self,
        operation: impl std::future::Future<Output = std::io::Result<()>>,
    ) -> Result<(), TurnError> {
        tokio::select! {
            biased;
            _ = self.stop.changed() => Err(TurnError::Stopped),
            _ = self.policy_changed.as_mut() => Err(TurnError::PolicyChanged),
            _ = self.run_limit.as_mut() => Err(TurnError::RunLimit),
            res = operation => res.map_err(|e| TurnError::Io(e.to_string())),
        }
    }

    async fn best_effort(
        &mut self,
        operation: impl std::future::Future<Output = std::io::Result<()>>,
    ) -> Result<(), TurnError> {
        match self.io(operation).await {
            Ok(()) | Err(TurnError::Io(_)) => Ok(()),
            Err(e) => Err(e),
        }
    }

    async fn with_stderr<Out: tokio::io::AsyncWrite + Unpin, T>(
        &mut self,
        fut: impl std::future::Future<Output = T>,
        err_rx: &mut tokio::sync::mpsc::Receiver<String>,
        err: &mut Out,
    ) -> Result<T, TurnError> {
        tokio::pin!(fut);
        loop {
            tokio::select! {
                biased;
                _ = self.stop.changed() => return Err(TurnError::Stopped),
                _ = self.policy_changed.as_mut() => return Err(TurnError::PolicyChanged),
                _ = self.run_limit.as_mut() => return Err(TurnError::RunLimit),
                Some(stderr_line) = err_rx.recv() => {
                    self.best_effort(err.write_all(format!("{stderr_line}\n").as_bytes())).await?;
                }
                res = &mut fut => return Ok(res),
            }
        }
    }

    async fn drain_stderr<Out: tokio::io::AsyncWrite + Unpin>(
        &mut self,
        err_rx: &mut tokio::sync::mpsc::Receiver<String>,
        err: &mut Out,
    ) -> Result<(), TurnError> {
        while let Ok(stderr_line) = err_rx.try_recv() {
            self.best_effort(err.write_all(format!("{stderr_line}\n").as_bytes()))
                .await?;
        }
        Ok(())
    }
}

enum StdoutSource<'a> {
    Cold(tokio::io::Lines<BufReader<tokio::process::ChildStdout>>),
    Warm(&'a mut tokio::sync::mpsc::Receiver<StdoutItem>),
}

impl StdoutSource<'_> {
    async fn next_line(&mut self) -> Result<String, TurnError> {
        let closed = || TurnError::Closed("Codex app server closed before the turn ended".into());
        match self {
            Self::Cold(lines) => match lines.next_line().await {
                Ok(Some(line)) => Ok(line),
                Ok(None) => Err(closed()),
                Err(e) => Err(TurnError::Io(e.to_string())),
            },
            Self::Warm(rx) => match rx.recv().await {
                Some(Ok(Some(line))) => Ok(line),
                Some(Ok(None)) | None => Err(closed()),
                Some(Err(e)) => Err(TurnError::Io(e)),
            },
        }
    }
}

/// Shared I/O host for both cold `codex_bridge::run` and in-process `WarmCodex::run_turn`.
struct TurnHost<'a, F, Out, Err> {
    stdin: &'a mut tokio::process::ChildStdin,
    stdout: StdoutSource<'a>,
    out: &'a mut Out,
    flush_each_event: bool,
    stderr: Option<(&'a mut tokio::sync::mpsc::Receiver<String>, &'a mut Err)>,
    cancel: Option<TurnCancel<'a, F>>,
    warm_lease: Option<&'a crate::tool_proxy::WarmToolLease>,
}

impl<
        F: std::future::Future<Output = ()>,
        Out: tokio::io::AsyncWrite + Unpin,
        Err: tokio::io::AsyncWrite + Unpin,
    > TurnHost<'_, F, Out, Err>
{
    async fn io(
        cancel: Option<&mut TurnCancel<'_, F>>,
        operation: impl std::future::Future<Output = std::io::Result<()>>,
    ) -> Result<(), TurnError> {
        match cancel {
            Some(c) => c.io(operation).await,
            None => operation.await.map_err(|e| TurnError::Io(e.to_string())),
        }
    }

    async fn send_rpc(&mut self, pending: &mut Vec<Value>) -> Result<(), TurnError> {
        for message in pending.drain(..) {
            Self::io(
                self.cancel.as_mut(),
                self.stdin.write_all(format!("{message}\n").as_bytes()),
            )
            .await?;
        }
        Self::io(self.cancel.as_mut(), self.stdin.flush()).await
    }

    async fn emit_events(&mut self, events: &[Value]) -> Result<(), TurnError> {
        for printed in events {
            Self::io(
                self.cancel.as_mut(),
                self.out.write_all(format!("{printed}\n").as_bytes()),
            )
            .await?;
        }
        if self.flush_each_event {
            Self::io(self.cancel.as_mut(), self.out.flush()).await?;
        }
        Ok(())
    }

    async fn await_with_stderr<T>(
        cancel: Option<&mut TurnCancel<'_, F>>,
        stderr: Option<&mut (&mut tokio::sync::mpsc::Receiver<String>, &mut Err)>,
        fut: impl std::future::Future<Output = T>,
    ) -> Result<T, TurnError> {
        match (cancel, stderr) {
            (Some(c), Some((err_rx, err))) => c.with_stderr(fut, err_rx, *err).await,
            _ => Ok(fut.await),
        }
    }

    async fn drive_turn(
        &mut self,
        bridge: &mut Bridge,
        inputs: &mut crate::tool_proxy::TurnInput,
        mut pending: Vec<Value>,
        mut on_step: impl FnMut(&Bridge, &Step),
    ) -> Result<bool, TurnError> {
        loop {
            self.send_rpc(&mut pending).await?;
            enum Event {
                Steer(String),
                Line(Result<String, TurnError>),
            }
            let steering_ready = bridge.steering_ready();
            let event =
                Self::await_with_stderr(self.cancel.as_mut(), self.stderr.as_mut(), async {
                    tokio::select! {
                        biased;
                        input = inputs.next(), if steering_ready => Event::Steer(input.text),
                        line = self.stdout.next_line() => Event::Line(line),
                    }
                })
                .await?;
            let line = match event {
                Event::Steer(text) => {
                    pending.push(bridge.steer(text));
                    continue;
                }
                Event::Line(res) => res?,
            };
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let step = bridge.live_step(&message, inputs).await;
            on_step(bridge, &step);
            self.emit_events(&step.print).await?;
            pending = step.send;
            if let Some(asking) = &step.asking {
                let decision = if let Some(lease) = self.warm_lease {
                    let allowed = if asking.tool == "Network" {
                        false
                    } else {
                        Self::await_with_stderr(
                            self.cancel.as_mut(),
                            self.stderr.as_mut(),
                            lease.ask_permission(asking.tool, asking.input.clone()),
                        )
                        .await?
                    };
                    Some(allowed)
                } else if let Some(lease) = &bridge.lease {
                    Some(decide(lease, asking).await)
                } else {
                    None
                };
                if let Some(allowed) = decision {
                    pending.push(reply(asking, allowed));
                }
            }
            if let Some(ok) = step.done {
                return Ok(ok);
            }
        }
    }
}

pub async fn run(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    if !crate::runner::enabled("codex") {
        return Err(crate::runner::UNAVAILABLE.into());
    }
    let mut ask = parse(args)?;
    #[cfg(not(windows))]
    if ask.prompt.is_empty() {
        use tokio::io::AsyncReadExt;
        tokio::io::stdin().read_to_string(&mut ask.prompt).await?;
    }
    #[cfg(windows)]
    let executable = {
        use crate::runner::{windows, Access};
        use tokio::io::AsyncReadExt;
        crate::runner::check_launch(
            "codex",
            if ask.full {
                Access::Full
            } else {
                Access::ReadOnly
            },
            false,
            false,
        )?;
        let mut stdin = windows::await_launch().await?;
        ask.prompt.clear();
        stdin.read_to_string(&mut ask.prompt).await?;
        crate::readiness::windows_codex().ok_or_else(|| {
            crate::runner::launch_error("codex", &std::io::ErrorKind::NotFound.into())
        })?
    };
    #[cfg(not(windows))]
    let executable = "codex";
    let mut bridge = Bridge::new(&ask, &std::env::current_dir()?);
    let mut command = Command::new(executable);
    #[cfg(windows)]
    command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    configure_app_server(&mut command, &ask);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.as_std_mut().process_group(0);
    }
    let mut child = command
        .spawn()
        .map_err(|error| crate::runner::launch_error("codex", &error))?;
    #[cfg(unix)]
    let _process_group =
        crate::runner::ProcessTreeGuard(crate::runner::ProcessGroupGuard(child.id()));
    let mut stdin = child.stdin.take().ok_or("No app server stdin")?;
    let lines = BufReader::new(child.stdout.take().ok_or("No app server stdout")?).lines();
    let mut out = tokio::io::stdout();
    let mut inputs = crate::tool_proxy::TurnInput::new(
        bridge
            .lease
            .as_deref()
            .and_then(|path| crate::tool_proxy::ProxyConfig::from_lease(path).ok()),
    );
    let pending = vec![bridge.hello()];
    let mut host = TurnHost::<std::future::Pending<()>, _, tokio::io::Sink> {
        stdin: &mut stdin,
        stdout: StdoutSource::Cold(lines),
        out: &mut out,
        flush_each_event: true,
        stderr: None,
        cancel: None,
        warm_lease: None,
    };
    let outcome = host
        .drive_turn(&mut bridge, &mut inputs, pending, |_, _| {})
        .await;
    bridge.steer_id = None;
    match outcome {
        Ok(true) => Ok(()),
        Err(TurnError::Closed(msg) | TurnError::Io(msg)) => Err(msg.into()),
        _ => Err("Codex turn failed".into()),
    }
}

type StdoutItem = Result<Option<String>, String>;

struct StdoutState {
    sink: Option<tokio::sync::mpsc::Sender<StdoutItem>>,
    dirty: bool,
    on_idle_activity: Option<Box<dyn FnOnce() + Send>>,
}

fn mark_stdout_dirty(state: &std::sync::Mutex<StdoutState>) {
    let cb = {
        let mut guard = state.lock().unwrap();
        guard.dirty = true;
        guard.on_idle_activity.take()
    };
    if let Some(cb) = cb {
        cb();
    }
}

struct StdoutDetach(std::sync::Arc<std::sync::Mutex<StdoutState>>);

impl Drop for StdoutDetach {
    fn drop(&mut self) {
        self.0.lock().unwrap().sink = None;
    }
}

struct StderrDetach(std::sync::Arc<std::sync::Mutex<Option<tokio::sync::mpsc::Sender<String>>>>);

impl Drop for StderrDetach {
    fn drop(&mut self) {
        *self.0.lock().unwrap() = None;
    }
}

/// Reusable in-process driver for a warm `codex app-server` child process.
/// Keeps persistent `stdout`/`stderr` drainers and one slot-scoped
/// [`crate::tool_proxy::WarmToolLease`], arming tools only for the duration of an active turn.
pub struct WarmCodex {
    // Drop order: kill process group & child first, then abort drainers,
    // then unlink slot-scoped vendor key & warm tool lease.
    #[cfg(unix)]
    process_group: crate::runner::ProcessGroupGuard,
    child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
    stdout_state: std::sync::Arc<std::sync::Mutex<StdoutState>>,
    initial_stdout_rx: Option<tokio::sync::mpsc::Receiver<StdoutItem>>,
    stdout_task: tokio::task::JoinHandle<()>,
    stderr_sink: std::sync::Arc<std::sync::Mutex<Option<tokio::sync::mpsc::Sender<String>>>>,
    stderr_task: tokio::task::JoinHandle<()>,
    bridge: Bridge,
    initialized: bool,
    active_thread_id: Option<String>,
    _vendor_key: Option<crate::runner::command::VendorKey>,
    lease: crate::tool_proxy::WarmToolLease,
}

impl Drop for WarmCodex {
    fn drop(&mut self) {
        self.stdout_task.abort();
        self.stderr_task.abort();
        {
            let mut guard = self.stdout_state.lock().unwrap();
            guard.sink = None;
            guard.on_idle_activity = None;
        }
        *self.stderr_sink.lock().unwrap() = None;
        #[cfg(unix)]
        self.process_group.terminate_tree();
        let _ = self.child.start_kill();
    }
}

impl WarmCodex {
    pub fn spawn(
        mut command: Command,
        args: &[String],
        cwd: &std::path::Path,
        lease: crate::tool_proxy::WarmToolLease,
        vendor_key: Option<crate::runner::command::VendorKey>,
    ) -> Result<Self, String> {
        let ask = parse(args)?;
        let bridge = Bridge::new_warm(&ask, cwd);
        configure_app_server(&mut command, &ask);
        command.current_dir(cwd).stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.as_std_mut().process_group(0);
        }
        let mut child = command
            .spawn()
            .map_err(|error| crate::runner::launch_error("codex", &error))?;
        #[cfg(unix)]
        let process_group = crate::runner::ProcessGroupGuard(child.id());
        let stdin = child.stdin.take().ok_or("No app server stdin")?;
        let stdout = child.stdout.take().ok_or("No app server stdout")?;
        let stderr = child.stderr.take().ok_or("No app server stderr")?;
        let (initial_tx, initial_rx) = tokio::sync::mpsc::channel(64);
        let stdout_state = std::sync::Arc::new(std::sync::Mutex::new(StdoutState {
            sink: Some(initial_tx),
            dirty: false,
            on_idle_activity: None,
        }));
        let stdout_state_clone = stdout_state.clone();
        let stdout_task = tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            loop {
                let item = match lines.next_line().await {
                    Ok(Some(line)) => Ok(Some(line)),
                    Ok(None) => Ok(None),
                    Err(e) => Err(e.to_string()),
                };
                let eof_or_err = !matches!(item, Ok(Some(_)));
                let tx = stdout_state_clone.lock().unwrap().sink.clone();
                let sent = match tx {
                    Some(tx) => tx.send(item).await.is_ok(),
                    None => false,
                };
                if !sent {
                    mark_stdout_dirty(&stdout_state_clone);
                    break;
                }
                if eof_or_err {
                    break;
                }
            }
        });
        let stderr_sink: std::sync::Arc<
            std::sync::Mutex<Option<tokio::sync::mpsc::Sender<String>>>,
        > = std::sync::Arc::new(std::sync::Mutex::new(None));
        let sink_clone = stderr_sink.clone();
        let stderr_task = tokio::spawn(async move {
            let mut reader = BufReader::new(stderr);
            while let Ok(Some(line)) = read_bounded_line(&mut reader, STDERR_MAX_LINE).await {
                let tx = sink_clone.lock().unwrap().clone();
                if let Some(tx) = tx {
                    let _ = tx.try_send(line);
                }
            }
        });
        Ok(Self {
            #[cfg(unix)]
            process_group,
            child,
            stdin,
            stdout_state,
            initial_stdout_rx: Some(initial_rx),
            stdout_task,
            stderr_sink,
            stderr_task,
            bridge,
            initialized: false,
            active_thread_id: None,
            _vendor_key: vendor_key,
            lease,
        })
    }

    /// On Unix also its process group.
    pub fn pid(&self) -> Option<u32> {
        self.child.id()
    }

    pub fn active_thread_id(&self) -> Option<&str> {
        self.active_thread_id.as_deref()
    }

    pub fn lease_token(&self) -> &str {
        self.lease.token()
    }

    pub fn is_dirty(&self) -> bool {
        self.stdout_state.lock().unwrap().dirty
    }

    pub fn arm_idle_evict(&self, cb: Box<dyn FnOnce() + Send>) -> bool {
        let mut guard = self.stdout_state.lock().unwrap();
        if guard.dirty {
            return false;
        }
        guard.on_idle_activity = Some(cb);
        true
    }

    pub fn disarm_idle_evict(&self) -> bool {
        let mut guard = self.stdout_state.lock().unwrap();
        guard.on_idle_activity = None;
        guard.dirty
    }

    pub fn is_alive(&mut self) -> bool {
        if self.is_dirty() {
            return false;
        }
        #[cfg(unix)]
        {
            if let Some(pid) = self.child.id() {
                // Probe without reaping (`WNOWAIT`) so the PID/PGID cannot be reused
                // before `process_group.terminate_tree()` kills any remaining descendants.
                // SAFETY: siginfo_t is a plain C struct for which all-zero bytes are valid.
                let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
                let rc = loop {
                    // SAFETY: `info` is a valid, writable siginfo_t that outlives the call; the
                    // pid is our own unreaped child, and WNOWAIT leaves it unreaped.
                    let rc = unsafe {
                        libc::waitid(
                            libc::P_PID,
                            pid as libc::id_t,
                            &mut info,
                            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                        )
                    };
                    if rc == -1
                        && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR)
                    {
                        continue;
                    }
                    break rc;
                };
                if rc == 0 {
                    if info.si_signo == 0 {
                        return true;
                    }
                    self.process_group.terminate_tree();
                    let _ = self.child.try_wait();
                    return false;
                }
                self.process_group.disarm();
                let _ = self.child.try_wait();
                return false;
            }
            self.process_group.disarm();
            false
        }
        #[cfg(not(unix))]
        {
            matches!(self.child.try_wait(), Ok(None))
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn run_turn(
        &mut self,
        prompt: &str,
        tools: Value,
        execute: crate::tool_proxy::Executor,
        stop: &mut tokio::sync::watch::Receiver<bool>,
        policy_changed: impl std::future::Future<Output = ()>,
        mut out: impl tokio::io::AsyncWrite + Unpin,
        mut err: impl tokio::io::AsyncWrite + Unpin,
    ) -> Result<TurnResult, TurnError> {
        if *stop.borrow() {
            return Err(TurnError::Stopped);
        }
        let mut stdout_rx = {
            let mut guard = self.stdout_state.lock().unwrap();
            if guard.dirty {
                return Err(TurnError::Closed(
                    "Warm Codex received unexpected stdout while idle".into(),
                ));
            }
            self.initial_stdout_rx.take().unwrap_or_else(|| {
                let (tx, rx) = tokio::sync::mpsc::channel(64);
                guard.sink = Some(tx);
                rx
            })
        };
        let _stdout_detach = StdoutDetach(self.stdout_state.clone());

        self.bridge.reset_turn(prompt);
        let mut inputs = crate::tool_proxy::TurnInput::new(
            crate::tool_proxy::ProxyConfig::from_lease(self.lease.lease_path()).ok(),
        );
        let _turn_guard = self.lease.arm(tools, execute, stop.clone());
        let (err_tx, mut err_rx) = tokio::sync::mpsc::channel(STDERR_CHANNEL_CAPACITY);
        *self.stderr_sink.lock().unwrap() = Some(err_tx);
        let _stderr_detach = StderrDetach(self.stderr_sink.clone());

        tokio::pin!(policy_changed);
        let run_limit = tokio::time::sleep(crate::runner::RUN_LIMIT);
        tokio::pin!(run_limit);

        let mut host = TurnHost {
            stdin: &mut self.stdin,
            stdout: StdoutSource::Warm(&mut stdout_rx),
            out: &mut out,
            flush_each_event: false,
            stderr: Some((&mut err_rx, &mut err)),
            cancel: Some(TurnCancel {
                stop,
                policy_changed,
                run_limit,
            }),
            warm_lease: Some(&self.lease),
        };

        let pending = if self.initialized {
            let Some(thread_id) = self.active_thread_id.clone() else {
                return Err(TurnError::Closed(
                    "Warm Codex missing active thread ID".into(),
                ));
            };
            let mut step = Step::default();
            self.bridge.start_turn(&mut step, &json!(thread_id));
            host.emit_events(&step.print).await?;
            step.send
        } else {
            vec![self.bridge.hello()]
        };

        let initialized = &mut self.initialized;
        let active_thread_id = &mut self.active_thread_id;
        let ok = host
            .drive_turn(&mut self.bridge, &mut inputs, pending, |bridge, step| {
                if !*initialized
                    && bridge.id.is_some()
                    && bridge.mcp_check.is_none()
                    && step.send.iter().any(|m| m["method"] == "turn/start")
                {
                    *active_thread_id = bridge.id.clone();
                    *initialized = true;
                }
            })
            .await?;

        let mut cancel = host.cancel.unwrap();
        let (err_rx, err) = host.stderr.unwrap();
        let StdoutSource::Warm(stdout_rx) = host.stdout else {
            unreachable!()
        };
        if ok {
            if let Some(steer_id) = self.bridge.steer_id.take() {
                // Drain the late turn/steer RPC reply briefly so it does not mark the
                // warm app-server dirty after the turn sink detaches.
                let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(200);
                let drained = tokio::select! {
                    biased;
                    _ = cancel.stop.changed() => None,
                    _ = tokio::time::sleep_until(deadline) => None,
                    item = stdout_rx.recv() => Some(item),
                };
                if let Some(next) = drained {
                    let matched = matches!(
                        next,
                        Some(Ok(Some(late)))
                            if serde_json::from_str::<Value>(&late).is_ok_and(|msg| {
                                msg.get("method").is_none() && msg["id"] == steer_id
                            })
                    );
                    if !matched {
                        self.stdout_state.lock().unwrap().dirty = true;
                    }
                }
            }
            {
                let mut guard = self.stdout_state.lock().unwrap();
                guard.sink = None;
                if stdout_rx.try_recv().is_ok() {
                    guard.dirty = true;
                }
            }
            cancel.drain_stderr(err_rx, err).await?;
            cancel.best_effort(host.out.flush()).await?;
            cancel.best_effort(err.flush()).await?;
            Ok(TurnResult {
                thread_id: self.active_thread_id.clone(),
            })
        } else {
            self.bridge.steer_id = None;
            cancel.drain_stderr(err_rx, err).await?;
            let _ = cancel.io(host.out.flush()).await;
            let _ = cancel.io(err.flush()).await;
            Err(TurnError::TurnFailed)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn args(s: &[&str]) -> Vec<String> {
        s.iter().map(|s| s.to_string()).collect()
    }
    #[test]
    fn reads_the_exec_command_the_runner_builds() {
        let ask = parse(&args(&[
            "-c",
            "model=\"x\"",
            "--dangerously-bypass-approvals-and-sandbox",
            "exec",
            "--json",
            "--skip-git-repo-check",
            "resume",
            "abc",
            "--",
            "-a prompt",
        ]))
        .unwrap();
        assert_eq!(
            ask,
            Ask {
                globals: args(&["-c", "model=\"x\""]),
                managed_mcp: false,
                full: true,
                resume: Some("abc".into()),
                prompt: "-a prompt".into()
            }
        );
        assert!(parse(&args(&["--yolo", "exec", "--", "p"])).is_err());
        assert_eq!(parse(&args(&["exec", "--"])).unwrap().prompt, "");
    }
    #[test]
    fn a_selected_model_is_applied_when_resuming_a_codex_thread() {
        let launch = |flags: &[&str]| {
            let mut launch = args(flags);
            launch.extend(args(&["exec", "resume", "t1", "--", "hi"]));
            let mut bridge = Bridge::new(&parse(&launch).unwrap(), std::path::Path::new("/p"));
            bridge.step(&json!({"id":0,"result":{}})).send[1].clone()
        };
        let selected = launch(&["-c", "model=\"test-model\""]);
        assert_eq!(selected["method"], "thread/resume");
        assert_eq!(selected["params"]["model"], "test-model");
        assert!(launch(&[])["params"].get("model").is_none());
    }

    #[test]
    fn a_team_codex_thread_only_enables_the_genmubot_proxy() {
        for resume in [false, true] {
            let mut launch = args(&[
                "--managed-mcp",
                "-c",
                "mcp_servers.genmubot.command=\"fixture\"",
                "-c",
                "mcp_servers.genmubot.args=[]",
                "exec",
            ]);
            if resume {
                launch.extend(args(&["resume", "t1"]));
            }
            launch.extend(args(&["--", "hello"]));
            let ask = parse(&launch).unwrap();
            let mut bridge = Bridge::new(&ask, std::path::Path::new("/bot"));
            let step = bridge.step(&json!({"id":0,"result":{}}));
            assert_eq!(
                step.send[1],
                json!({
                    "id":3, "method":"config/read", "params":{"cwd":"/bot"}
                })
            );
            let step = bridge.step(&json!({"id":3,"result":{"config":{"mcp_servers":{
                "genmubot":{"command":"fixture","args":[]},
                "personal.github":{"command":"unused"},
                "repo": {"enabled":true}
            }}}}));
            assert_eq!(
                step.send[0]["method"],
                if resume {
                    "thread/resume"
                } else {
                    "thread/start"
                }
            );
            assert_eq!(
                step.send[0]["params"]["config"]["mcp_servers"],
                json!({
                    "genmubot":{
                        "command":"fixture", "args":[], "enabled":true, "required":true,
                        "tool_timeout_sec":MANAGED_MCP_TOOL_TIMEOUT_SEC, "default_tools_approval_mode":"approve"
                    },
                    "personal.github":{"enabled":false},
                    "repo":{"enabled":false}
                })
            );
            let read = bridge.step(&json!({"id":1,"result":{"thread":{"id":"t1"}}}));
            assert!(read.print.is_empty());
            assert_eq!(
                read.send,
                [json!({"id":4,"method":"mcpServerStatus/list","params":{
                    "threadId":"t1","detail":"toolsAndAuthOnly","cursor":null
                }})]
            );
            let page = bridge.step(&json!({"id":4,"result":{
                "data":[{"name":"repo","runtimeStatus":"disabled","tools":{}}],
                "nextCursor":"next"
            }}));
            assert!(page.print.is_empty());
            assert_eq!(page.send[0]["params"]["cursor"], "next");
            let verified = bridge.step(&json!({"id":4,"result":{
                "data":[proxy_status()],
                "nextCursor":null
            }}));
            assert_eq!(verified.print[0]["thread_id"], "t1");
            assert_eq!(verified.send[0]["method"], "turn/start");
            assert_eq!(verified.send[0]["params"]["input"][0]["text"], "hello");
        }
    }

    fn proxy_status() -> Value {
        json!({
            "name":"genmubot","runtimeStatus":"connected","tools":{},
            "serverInfo":{"name":"genmubot"},"pluginId":null,"environmentId":null,
            "httpOrigin":null,"toolsError":null
        })
    }

    #[test]
    fn a_team_codex_turn_stops_when_its_runtime_tools_cannot_be_verified() {
        let ask = parse(&args(&[
            "--managed-mcp",
            "-c",
            "mcp_servers.genmubot.command=\"fixture\"",
            "-c",
            "mcp_servers.genmubot.args=[]",
            "exec",
            "--",
            "hello",
        ]))
        .unwrap();
        let mut different_transport = proxy_status();
        different_transport["httpOrigin"] = json!("https://fixture.invalid");
        for response in [
            json!({"id":4,"error":{"message":"status unavailable"}}),
            json!({"id":4,"error":{"message":"invalid response"},"result":{
                "data":[proxy_status()],"nextCursor":null
            }}),
            json!({"id":4,"result":{"data":[proxy_status()]}}),
            json!({"id":4,"result":{"data":[],"nextCursor":null}}),
            json!({"id":4,"result":{"data":[different_transport],"nextCursor":null}}),
            json!({"id":4,"result":{"data":[proxy_status(), proxy_status()],"nextCursor":null}}),
            json!({"id":4,"result":{"data":[proxy_status(),
                {"name":"fixture","runtimeStatus":"connected","tools":{}}
            ],"nextCursor":null}}),
        ] {
            let mut bridge = Bridge::new(&ask, std::path::Path::new("/bot"));
            bridge.step(&json!({"id":1,"result":{"thread":{"id":"t1"}}}));
            let failed = bridge.step(&response);
            assert_eq!(failed.done, Some(false));
            assert_eq!(failed.print[0]["error"]["message"], MCP_UNVERIFIED);
            assert!(failed.send.is_empty());
        }
    }

    #[test]
    fn a_team_codex_turn_without_a_proxy_accepts_only_disabled_entries() {
        let ask = parse(&args(&["--managed-mcp", "exec", "--", "hello"])).unwrap();
        let mut bridge = Bridge::new(&ask, std::path::Path::new("/bot"));
        let read = bridge.step(&json!({"id":1,"result":{"thread":{"id":"t1"}}}));
        assert_eq!(read.send[0]["method"], "mcpServerStatus/list");
        let verified = bridge.step(&json!({"id":4,"result":{"data":[
            {"name":"fixture","runtimeStatus":"disabled","tools":{}}
        ],"nextCursor":null}}));
        assert_eq!(verified.send[0]["method"], "turn/start");
    }

    #[test]
    fn a_team_codex_thread_does_not_start_without_a_verifiable_mcp_config() {
        let ask = parse(&args(&[
            "--managed-mcp",
            "-c",
            "mcp_servers.genmubot.command=\"fixture\"",
            "-c",
            "mcp_servers.genmubot.args=[]",
            "exec",
            "--",
            "hello",
        ]))
        .unwrap();
        let mut bridge = Bridge::new(&ask, std::path::Path::new("/bot"));
        for response in [
            json!({"id":3,"error":{"message":"config unavailable"}}),
            json!({"id":3,"error":{"message":"invalid response"},"result":{
                "config":{"mcp_servers":{"genmubot":{"command":"fixture","args":[]}}}
            }}),
            json!({"id":3,"result":{"config":{"mcp_servers":{"genmubot":{"command":"fixture","args":[],"env":{"SAMPLE":"unused"}}}}}}),
            json!({"id":3,"result":{"config":{"mcp_servers":{"genmubot":{"command":"other","args":[]}}}}}),
            json!({"id":3,"result":{"config":{"mcp_servers":{"genmubot":{"command":"fixture","args":[],"url":"https://fixture.invalid"}}}}}),
        ] {
            let failed = bridge.step(&response);
            assert_eq!(failed.done, Some(false));
            assert!(failed.send.is_empty());
        }
    }

    #[test]
    fn a_local_vault_turn_requires_the_active_profile_and_no_escalation_on_resume() {
        let launch = args(&[
            "--strict-config",
            "exec",
            "resume",
            "old-thread",
            "--",
            "hello",
        ]);
        let bridge = || Bridge::new(&parse(&launch).unwrap(), std::path::Path::new("/p"));
        assert_eq!(
            bridge().hello()["params"]["capabilities"]["experimentalApi"],
            true
        );
        let config = bridge().step(&json!({"id":0,"result":{}}));
        assert_eq!(config.send[1]["method"], "config/read");
        let origins = json!({
            "permissions.genmubot.filesystem.:root":{"name":{"type":"sessionFlags"}},
            "permissions.genmubot.filesystem./local-staging":{"name":{"type":"sessionFlags"}},
        });
        let response = |origins| json!({"id":3,"result":{"origins":origins}});
        let start = bridge().step(&response(origins.clone()));
        assert_eq!(start.send[0]["method"], "thread/resume");
        assert_eq!(start.send[0]["params"]["permissions"], "genmubot");
        let mut merged = origins;
        merged["permissions.genmubot.filesystem./local-staging/other"] =
            json!({"name":{"type":"project"}});
        let refused = bridge().step(&response(merged));
        assert_eq!(refused.done, Some(false));
        assert!(refused.send.is_empty());
        for (profile, approval, ok) in [
            ("genmubot", "never", true),
            ("genmubot", "on-request", false),
            ("workspace-write", "never", false),
        ] {
            let step = bridge().step(&json!({"id":1,"result":{
                "thread":{"id":"old-thread"},
                "activePermissionProfile":{"id":profile},
                "approvalPolicy":approval,
            }}));
            assert_eq!(
                step.send.first().map(|m| &m["method"]),
                ok.then_some(&json!("turn/start"))
            );
            assert_eq!(step.done, if ok { None } else { Some(false) });
        }
    }

    #[test]
    fn an_approval_is_put_on_a_card_where_the_runner_asked_for_cards() {
        let launch = |policy: &str| {
            let mut launch = args(&[
                "-c",
                policy,
                "-c",
                "mcp_servers.genmubot.command=\"/bin/genmubot\"",
                "-c",
                r#"mcp_servers.genmubot.args=["mcp-proxy","--lease","/run/in/lease.json"]"#,
            ]);
            launch.extend(args(&["exec", "--", "hi"]));
            Bridge::new(&parse(&launch).unwrap(), std::path::Path::new("/p"))
        };
        let mut never = launch("approval_policy=\"never\"");
        assert_eq!(never.thread["approvalPolicy"], "never");
        let mut b = launch("approval_policy=\"on-request\"");
        assert_eq!(b.thread["approvalPolicy"], "on-request");
        assert_eq!(
            b.lease.as_deref(),
            Some(std::path::Path::new("/run/in/lease.json"))
        );
        let asked = |b: &mut Bridge, m: Value| b.step(&m).asking.unwrap();
        let request = json!({"id":12,"method":"item/commandExecution/requestApproval","params":{
            "itemId":"synthetic-command","command":"cargo check","cwd":"/p"
        }});
        for (policy, should_ask) in [("never", false), ("on-request", true)] {
            let mut bridge = launch(&format!(r#"approval_policy="{policy}""#));
            bridge.thread["permissions"] = json!("genmubot");
            assert_eq!(bridge.step(&request).asking.is_some(), should_ask);
        }

        let command = asked(
            &mut b,
            json!({"id":5,"method":"item/commandExecution/requestApproval","params":{"itemId":"c","command":"cargo build","cwd":"/p","reason":"needs ~/.cargo"}}),
        );
        assert_eq!(
            (command.tool, &command.input["command"]),
            ("Bash", &json!("cargo build"))
        );
        assert_eq!(
            reply(&command, true),
            json!({"id":5,"result":{"decision":"accept"}})
        );
        assert_eq!(
            reply(&command, false),
            json!({"id":5,"result":{"decision":"decline"}})
        );
        // A file change names the files its item writes.
        b.step(&json!({"method":"item/started","params":{"item":{"type":"fileChange","id":"f","changes":[{"path":"/etc/x","kind":{"type":"add"}}]}}}));
        let files = asked(
            &mut b,
            json!({"id":6,"method":"item/fileChange/requestApproval","params":{"itemId":"f"}}),
        );
        assert_eq!(
            (files.tool, &files.input["files"]),
            ("Files", &json!(["/etc/x"]))
        );
        let wider = asked(
            &mut b,
            json!({"id":7,"method":"item/permissions/requestApproval","params":{"permissions":{"fileSystem":{"read":["/tmp/docs"]}}}}),
        );
        assert_eq!(wider.tool, "Permissions");
        assert_eq!(
            reply(&wider, true)["result"],
            json!({"permissions":{"fileSystem":{"read":["/tmp/docs"]}},"scope":"turn"})
        );
        assert_eq!(reply(&wider, false)["result"], json!({"permissions":{}}));
        // Network permission expansion is never put to anyone either.
        let net_perm = asked(
            &mut b,
            json!({"id":10,"method":"item/permissions/requestApproval","params":{"permissions":{"network":{"enabled":true}}}}),
        );
        assert_eq!(net_perm.tool, "Network");
        // A host the walls keep closed is never put to anyone.
        let network = asked(
            &mut never,
            json!({"id":8,"method":"item/commandExecution/requestApproval","params":{"networkApprovalContext":{"host":"127.0.0.1","protocol":"http"}}}),
        );
        assert_eq!(network.tool, "Network");
        assert!(!tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(decide(std::path::Path::new("/nowhere"), &network)));
    }

    #[test]
    fn a_streamed_turn_reads_like_exec_with_claude_deltas() {
        let ask = parse(&args(&["exec", "resume", "t1", "--", "hi"])).unwrap();
        let mut b = Bridge::new(&ask, std::path::Path::new("/p"));
        let mut printed = Vec::new();
        let mut sent = Vec::new();
        let mut done = None;
        for m in [
            json!({"id":0,"result":{}}),
            json!({"id":1,"result":{"thread":{"id":"t1"}}}),
            json!({"id":7,"method":"item/tool/requestUserInput","params":{}}),
            json!({"method":"turn/started","params":{}}),
            json!({"method":"item/started","params":{"item":{"type":"agentMessage","id":"m1","text":""}}}),
            json!({"method":"item/agentMessage/delta","params":{"itemId":"m1","delta":"你"}}),
            json!({"method":"item/agentMessage/delta","params":{"itemId":"m1","delta":"好"}}),
            json!({"method":"item/completed","params":{"item":{"type":"agentMessage","id":"m1","text":"你好"}}}),
            json!({"method":"turn/plan/updated","params":{"threadId":"t1","turnId":"u1","plan":[{"step":"查","status":"completed"},{"step":"改","status":"inProgress"}]}}),
            json!({"method":"item/completed","params":{"item":{"type":"commandExecution","id":"c1","command":"ls","aggregatedOutput":"a","exitCode":0,"status":"completed"}}}),
            json!({"method":"item/completed","params":{"item":{"type":"fileChange","id":"f1","status":"completed","changes":[{"path":"a.txt","kind":{"type":"add"},"diff":""}]}}}),
            json!({"method":"thread/tokenUsage/updated","params":{"tokenUsage":{"last":{"inputTokens":100,"cachedInputTokens":80,"outputTokens":5,"reasoningOutputTokens":0},"modelContextWindow":258400}}}),
            json!({"method":"thread/tokenUsage/updated","params":{"tokenUsage":{"last":{"inputTokens":120,"cachedInputTokens":100,"outputTokens":7,"reasoningOutputTokens":1},"modelContextWindow":258400}}}),
            json!({"method":"item/completed","params":{"threadId":"sub","item":{"type":"agentMessage","id":"m2","text":"子任务的话"}}}),
            json!({"method":"thread/tokenUsage/updated","params":{"threadId":"sub","tokenUsage":{"last":{"inputTokens":30,"cachedInputTokens":0,"outputTokens":1,"reasoningOutputTokens":0},"modelContextWindow":128000}}}),
            json!({"id":9,"method":"item/commandExecution/requestApproval","params":{"threadId":"sub"}}),
            json!({"method":"turn/completed","params":{"threadId":"sub","turn":{"status":"completed"}}}),
            json!({"method":"turn/completed","params":{"threadId":"t1","turn":{"status":"completed"}}}),
        ] {
            let step = b.step(&m);
            printed.extend(step.print);
            sent.extend(step.send);
            done = done.or(step.done);
        }
        assert_eq!(sent[1]["method"], "thread/resume");
        assert_eq!(sent[1]["params"]["threadId"], "t1");
        assert_eq!(sent[1]["params"]["sandbox"], Value::Null);
        assert_eq!(sent[2]["params"]["input"][0]["text"], "hi");
        assert_eq!(sent[3]["id"], 7);
        assert!(sent[3]["error"].is_object());
        // Without a lease nobody can be asked: the approval is declined, and the turn goes on.
        assert_eq!(sent[4], json!({"id":9,"result":{"decision":"decline"}}));
        let text: String = printed
            .iter()
            .filter_map(|v| v.pointer("/event/delta/text").and_then(Value::as_str))
            .collect();
        assert_eq!(text, "你好");
        let line = |kind: &str| {
            printed
                .iter()
                .find(|v| v.pointer("/item/type") == Some(&json!(kind)))
                .unwrap()
                .clone()
        };
        assert_eq!(
            crate::runner::final_reply("codex", &line("agent_message")).as_deref(),
            Some("你好")
        );
        assert_eq!(line("command_execution")["item"]["aggregated_output"], "a");
        assert_eq!(line("command_execution")["item"]["exit_code"], 0);
        assert_eq!(line("file_change")["item"]["changes"][0]["kind"], "add");
        assert_eq!(
            line("todo_list")["item"]["items"],
            json!([{"text":"查","status":"completed"},{"text":"改","status":"in_progress"}])
        );
        assert_eq!(printed[0]["thread_id"], "t1");
        let end = printed.last().unwrap();
        assert_eq!(end["type"], "turn.completed");
        assert_eq!(end["usage"]["input_tokens"], 250);
        assert_eq!(end["usage"]["context_tokens"], 120);
        // The main thread's window, not the sub-agent's.
        assert_eq!(end["usage"]["context_window"], 258_400);
        assert_eq!(done, Some(true));
        assert_eq!(
            printed
                .iter()
                .filter(|v| v["type"] == "turn.completed")
                .count(),
            1
        );
        assert!(!printed
            .iter()
            .any(|v| v.pointer("/item/text") == Some(&json!("子任务的话"))));
    }
    #[test]
    fn a_drawn_picture_lands_in_the_workspace_without_its_base64() {
        let home = std::env::temp_dir().join(format!("bridge-{}", uuid::Uuid::new_v4()));
        let cwd = home.join("bot");
        std::fs::create_dir_all(&cwd).unwrap();
        let saved = home.join("exec-1.png");
        std::fs::write(&saved, b"png").unwrap();
        let ask = parse(&args(&["exec", "--", "hi"])).unwrap();
        let mut b = Bridge::new(&ask, &cwd);
        let step = b.step(&json!({"method":"item/completed","params":{"item":{"type":"imageGeneration","id":"exec-1","status":"completed","result":"aGVsbG8=","savedPath":saved}}}));
        let item = &step.print[0]["item"];
        assert_eq!(item["type"], "image_generation");
        assert_eq!(item["saved_path"], "images/exec-1.png");
        assert!(item.get("result").is_none());
        assert_eq!(
            std::fs::read(cwd.join("images/exec-1.png")).unwrap(),
            b"png"
        );
        std::fs::remove_dir_all(home).unwrap();
    }
    #[test]
    fn a_failed_turn_or_request_ends_as_exec_would() {
        let ask = parse(&args(&[
            "--dangerously-bypass-approvals-and-sandbox",
            "exec",
            "--",
            "hi",
        ]))
        .unwrap();
        let mut b = Bridge::new(&ask, std::path::Path::new("/p"));
        let start = b.step(&json!({"id":0,"result":{}}));
        assert_eq!(start.send[1]["method"], "thread/start");
        assert_eq!(start.send[1]["params"]["sandbox"], "danger-full-access");
        let failed = b.step(&json!({"method":"turn/completed","params":{"turn":{"status":"failed","error":{"message":"boom"}}}}));
        assert_eq!(failed.print[0]["type"], "turn.failed");
        assert_eq!(failed.done, Some(false));
        let gone = b.step(&json!({"id":1,"error":{"message":"no rollout"}}));
        assert_eq!(gone.print[0]["error"]["message"], "no rollout");
    }
    #[test]
    fn a_reconnect_codex_still_retries_is_not_an_error() {
        let ask = parse(&args(&["exec", "--", "hi"])).unwrap();
        let mut b = Bridge::new(&ask, std::path::Path::new("/p"));
        let error = |message: &str, retry: bool| json!({"method":"error","params":{"error":{"message":message},"willRetry":retry,"threadId":"t","turnId":"u"}});
        assert!(b.step(&error("Reconnecting... 2/5", true)).print.is_empty());
        let last = b.step(&error("unexpected status 401 Unauthorized", false));
        assert_eq!(last.print[0]["type"], "error");
        assert_eq!(
            last.print[0]["message"],
            "unexpected status 401 Unauthorized"
        );
    }

    #[tokio::test]
    async fn steering_is_bound_to_one_active_turn_and_requires_an_exact_receipt() {
        for result in [
            json!({"result":{"turnId":"active"}}),
            json!({"error":{"message":"turn finished"}}),
            json!({"result":{"turnId":"other"}}),
        ] {
            let (lease, mut calls) = crate::tool_proxy::tests::live_input().await;
            let mut updates = crate::tool_proxy::TurnInput::new(Some(lease.config().clone()));
            let ask = parse(&args(&["exec", "--", "first"])).unwrap();
            let mut bridge = Bridge::new_warm(&ask, std::path::Path::new("/p"));
            bridge.id = Some("thread".to_owned());
            let mut start = Step::default();
            bridge.start_turn(&mut start, &json!("thread"));
            assert!(!bridge.steering_ready());
            bridge.step(&json!({"id":start.send[0]["id"],"result":{"turn":{"id":"active"}}}));
            assert!(bridge.steering_ready());
            let input = tokio::time::timeout(std::time::Duration::from_secs(3), updates.next())
                .await
                .unwrap();
            assert_eq!(calls.try_recv().unwrap(), json!({"wait":true}));
            let steer = bridge.steer(input.text);
            assert!(!bridge.steering_ready());
            assert_eq!(steer["method"], "turn/steer");
            assert_eq!(
                steer["params"],
                json!({"threadId":"thread","expectedTurnId":"active","input":[{"type":"text","text":"second"}]})
            );
            let mut answer = result.clone();
            answer["id"] = steer["id"].clone();
            let step = bridge.live_step(&answer, &mut updates).await;
            assert!(step.done.is_none() && step.print.is_empty() && step.send.is_empty());
            let key = if result["result"]["turnId"] == "active" {
                "received"
            } else {
                "declined"
            };
            assert_eq!(calls.try_recv().unwrap(), json!({(key):input.receipt}));
            assert!(updates.pending().is_none());
            bridge.reset_turn("new");
            assert!(!bridge.steering_ready());
            bridge.live_step(&answer, &mut updates).await;
            assert!(calls.try_recv().is_err());
        }
    }

    #[tokio::test]
    async fn codex_turn_completed_before_steer_reply_declines_pending_follow_up() {
        for status in ["completed", "failed"] {
            let (lease, mut calls) = crate::tool_proxy::tests::live_input().await;
            let mut updates = crate::tool_proxy::TurnInput::new(Some(lease.config().clone()));
            let ask = parse(&args(&["exec", "--", "first"])).unwrap();
            let mut bridge = Bridge::new_warm(&ask, std::path::Path::new("/p"));
            bridge.id = Some("thread".to_owned());
            let mut start = Step::default();
            bridge.start_turn(&mut start, &json!("thread"));
            bridge.step(&json!({"id":start.send[0]["id"],"result":{"turn":{"id":"active"}}}));
            let input = tokio::time::timeout(std::time::Duration::from_secs(3), updates.next())
                .await
                .unwrap();
            assert_eq!(calls.try_recv().unwrap(), json!({"wait":true}));
            let _steer = bridge.steer(input.text);
            assert!(bridge.steer_id.is_some());
            assert!(updates.pending().is_some());

            // turn/completed arrives before the turn/steer RPC reply.
            let done = bridge
                .live_step(
                    &json!({
                        "method": "turn/completed",
                        "params": {"threadId": "thread", "turn": {"id": "active", "status": status}}
                    }),
                    &mut updates,
                )
                .await;
            assert_eq!(done.done, Some(status == "completed"));
            assert_eq!(
                calls.try_recv().unwrap(),
                json!({"declined": input.receipt})
            );
            assert!(updates.pending().is_none());
        }

        // A turn/steer reply missing turnId must decline even if active_turn_id is None.
        let (lease, mut calls) = crate::tool_proxy::tests::live_input().await;
        let mut updates = crate::tool_proxy::TurnInput::new(Some(lease.config().clone()));
        let ask = parse(&args(&["exec", "--", "first"])).unwrap();
        let mut bridge = Bridge::new_warm(&ask, std::path::Path::new("/p"));
        bridge.id = Some("thread".to_owned());
        bridge.active_turn_id = Some("active".to_owned());
        let input = tokio::time::timeout(std::time::Duration::from_secs(3), updates.next())
            .await
            .unwrap();
        assert_eq!(calls.try_recv().unwrap(), json!({"wait":true}));
        let steer = bridge.steer(input.text);
        bridge.active_turn_id = None;
        let _ = bridge
            .live_step(&json!({"id": steer["id"], "result": {}}), &mut updates)
            .await;
        assert_eq!(
            calls.try_recv().unwrap(),
            json!({"declined": input.receipt})
        );
        assert!(updates.pending().is_none());
    }

    #[test]
    fn warm_bridge_uses_monotonic_request_ids_and_resets_per_turn_state() {
        let ask = parse(&args(&["--strict-config", "exec", "--", "turn 1"])).unwrap();
        let mut bridge = Bridge::new_warm(&ask, std::path::Path::new("/p"));
        let hello = bridge.hello();
        assert_eq!(hello["id"], 1);
        assert_eq!(hello["method"], "initialize");

        let cfg = bridge.step(&json!({"id": 1, "result": {}}));
        assert_eq!(cfg.send[0]["method"], "initialized");
        assert_eq!(cfg.send[1]["method"], "config/read");
        assert_eq!(cfg.send[1]["id"], 2);

        let origins = json!({
            "permissions.genmubot.filesystem.:root": {"name": {"type": "sessionFlags"}},
        });
        let start = bridge.step(&json!({"id": 2, "result": {"origins": origins}}));
        assert_eq!(start.send[0]["method"], "thread/start");
        assert_eq!(start.send[0]["id"], 3);

        let turn1 = bridge.step(&json!({"id": 3, "result": {
            "thread": {"id": "t-warm"},
            "activePermissionProfile": {"id": "genmubot"},
            "approvalPolicy": "never"
        }}));
        assert_eq!(
            turn1.print[0],
            json!({"type": "thread.started", "thread_id": "t-warm"})
        );
        assert_eq!(turn1.send[0]["method"], "turn/start");
        assert_eq!(turn1.send[0]["id"], 4);

        // Reject turn/completed before turn/start ack.
        let premature = bridge.step(&json!({
            "method": "turn/completed",
            "params": {"threadId": "t-warm", "turn": {"id": "turn-0", "status": "completed"}}
        }));
        assert_eq!(premature.done, Some(false));

        // Acknowledge turn/start with active turn ID.
        let ack1 = bridge.step(&json!({"id": 4, "result": {"turn": {"id": "turn-1"}}}));
        assert!(ack1.done.is_none());

        // Reject turn/completed with mismatched turn ID.
        let mismatched = bridge.step(&json!({
            "method": "turn/completed",
            "params": {"threadId": "t-warm", "turn": {"id": "turn-wrong", "status": "completed"}}
        }));
        assert_eq!(mismatched.done, Some(false));

        // Accumulate usage & file change metadata during turn 1.
        bridge.step(&json!({"method": "item/started", "params": {"item": {"type": "fileChange", "id": "fc1", "changes": [{"path": "a.rs", "kind": {"type": "add"}}]}}}));
        bridge.step(&json!({"method": "thread/tokenUsage/updated", "params": {"tokenUsage": {"last": {"inputTokens": 77, "cachedInputTokens": 10, "outputTokens": 5, "reasoningOutputTokens": 2}}}}));
        let done1 = bridge.step(&json!({"method": "turn/completed", "params": {"threadId": "t-warm", "turn": {"id": "turn-1", "status": "completed"}}}));
        assert_eq!(done1.done, Some(true));
        assert_eq!(done1.print[0]["usage"]["input_tokens"], 77);
        assert!(!bridge.files.is_empty());

        // Turn 2 resets usage & files, emits synthetic thread.started, and allocates monotonic id 5.
        bridge.reset_turn("turn 2");
        assert_eq!(bridge.usage, [0; 6]);
        assert!(bridge.files.is_empty());
        let mut turn2 = Step::default();
        bridge.start_turn(&mut turn2, &json!("t-warm"));
        assert_eq!(
            turn2.print[0],
            json!({"type": "thread.started", "thread_id": "t-warm"})
        );
        assert_eq!(turn2.send[0]["method"], "turn/start");
        assert_eq!(turn2.send[0]["id"], 5);
        assert_eq!(turn2.send[0]["params"]["input"][0]["text"], "turn 2");
    }

    #[test]
    fn a_resumed_turn_does_not_count_the_replayed_usage_of_an_earlier_turn() {
        let ask = parse(&args(&["exec", "resume", "t1", "--", "hi"])).unwrap();
        let used = |turn: &str, input: u64| {
            json!({"method":"thread/tokenUsage/updated","params":{"threadId":"t1","turnId":turn,
                "tokenUsage":{"last":{"inputTokens":input,"cachedInputTokens":0,"outputTokens":3,"reasoningOutputTokens":0}}}})
        };
        let ack = json!({"id":2,"result":{"turn":{"id":"new"}}});
        for early in [true, false] {
            let mut b = Bridge::new(&ask, std::path::Path::new("/p"));
            b.step(&json!({"id":0,"result":{}}));
            b.step(&json!({"id":1,"result":{"thread":{"id":"t1"}}}));
            if early {
                b.step(&used("old", 200));
                b.step(&ack);
            } else {
                b.step(&ack);
                b.step(&used("old", 200));
            }
            b.step(&used("new", 70));
            let end = b.step(&json!({"method":"turn/completed","params":{"threadId":"t1","turn":{"id":"new","status":"completed"}}}));
            let usage = &end.print[0]["usage"];
            assert_eq!(usage["input_tokens"], 70, "early={early}");
            assert_eq!(usage["output_tokens"], 3);
            assert_eq!(usage["context_tokens"], 70);
        }
    }

    proptest::proptest! {
        #[test]
        fn sub_thread_events_never_truncate_main_turn_or_corrupt_context_and_will_retry_errors_are_ignored(
            events in proptest::collection::vec(
                (
                    proptest::bool::ANY, // is_sub_thread
                    0u8..6u8,            // kind
                    1u64..500u64,        // tokens
                    "[a-zA-Z0-9 ]{1,12}",
                    proptest::bool::ANY, // will_retry
                ),
                1..24,
            ),
            main_final_status in proptest::sample::select(vec!["completed", "failed"]),
        ) {
            let ask = Ask {
                globals: Vec::new(),
                managed_mcp: false,
                full: false,
                resume: None,
                prompt: "run".into(),
            };
            let mut bridge = Bridge::new(&ask, std::path::Path::new("/tmp"));
            bridge.id = Some("t-main".into());
            bridge.active_turn_id = Some("turn-main".into());

            let mut expected_in = 0u64;
            let mut expected_out = 0u64;
            let mut last_main_context = 0u64;
            let mut last_main_window = 0u64;
            let mut sub_texts = Vec::new();
            let mut req_id = 100i64;

            for (is_sub, kind, tokens, text, will_retry) in events {
                let tid = if is_sub { "t-sub-1" } else { "t-main" };
                let msg = match kind {
                    0 => {
                        if is_sub {
                            sub_texts.push(format!("SUBONLY:{text}"));
                        }
                        json!({
                            "method": "item/completed",
                            "params": {
                                "threadId": tid,
                                "item": {"type": "agentMessage", "id": "m1", "text": if is_sub { format!("SUBONLY:{text}") } else { text }}
                            }
                        })
                    }
                    1 => {
                        expected_in += tokens;
                        expected_out += tokens / 2;
                        // Some updates leave the window out; the last one known stands.
                        let window = (tokens % 4 != 0).then_some(tokens * 1_000);
                        if !is_sub {
                            last_main_context = tokens;
                            last_main_window = window.unwrap_or(last_main_window);
                        }
                        json!({
                            "method": "thread/tokenUsage/updated",
                            "params": {
                                "threadId": tid,
                                "tokenUsage": {"last": {
                                    "inputTokens": tokens,
                                    "cachedInputTokens": 0,
                                    "outputTokens": tokens / 2,
                                    "reasoningOutputTokens": 0
                                }, "modelContextWindow": window}
                            }
                        })
                    }
                    2 if is_sub => {
                        // Sub-thread turn/completed must NEVER end the main turn.
                        json!({
                            "method": "turn/completed",
                            "params": {"threadId": tid, "turn": {"id": "turn-sub", "status": "completed"}}
                        })
                    }
                    3 => {
                        // Error with willRetry=true never emits an error event; sub-thread error never emits.
                        json!({
                            "method": "error",
                            "params": {"threadId": tid, "willRetry": will_retry, "error": {"message": text}}
                        })
                    }
                    4 if is_sub => {
                        req_id += 1;
                        json!({
                            "id": req_id,
                            "method": "custom/subagentQuery",
                            "params": {"threadId": tid}
                        })
                    }
                    _ => {
                        if is_sub {
                            sub_texts.push(format!("SUBDELTA:{text}"));
                        }
                        json!({
                            "method": "item/agentMessage/delta",
                            "params": {"threadId": tid, "itemId": "m1", "delta": if is_sub { format!("SUBDELTA:{text}") } else { text }}
                        })
                    }
                };
                let step = bridge.step(&msg);
                proptest::prop_assert_eq!(step.done, None, "non-main event ended turn: {}", msg);
                for printed in &step.print {
                    let s = printed.to_string();
                    for sub_t in &sub_texts {
                        proptest::prop_assert!(!s.contains(sub_t), "sub-thread text leaked: {}", s);
                    }
                }
                if kind == 3 && !is_sub {
                    let emitted_err = step.print.iter().any(|p| p["type"] == "error");
                    proptest::prop_assert_eq!(emitted_err, !will_retry);
                }
                if kind == 4 && is_sub {
                    proptest::prop_assert_eq!(step.send.len(), 1);
                    proptest::prop_assert_eq!(&step.send[0]["id"], &json!(req_id));
                    proptest::prop_assert_eq!(&step.send[0]["error"]["code"], &json!(-32601));
                }
            }

            let done = bridge.step(&json!({
                "method": "turn/completed",
                "params": {"threadId": "t-main", "turn": {"id": "turn-main", "status": main_final_status}}
            }));
            proptest::prop_assert_eq!(done.done, Some(main_final_status == "completed"));
            if main_final_status == "completed" {
                let usage = &done.print[0]["usage"];
                proptest::prop_assert_eq!(&usage["input_tokens"], &json!(expected_in));
                proptest::prop_assert_eq!(&usage["output_tokens"], &json!(expected_out));
                proptest::prop_assert_eq!(&usage["context_tokens"], &json!(last_main_context));
                proptest::prop_assert_eq!(
                    &usage["context_window"],
                    &json!((last_main_window > 0).then_some(last_main_window))
                );
            }
        }
    }
}
