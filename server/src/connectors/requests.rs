//! Connector requests, read classification and response handling.
use super::*;
use crate::credentials::op;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

pub(super) const RESPONSE_LIMIT: usize = 256 * 1024;
pub(super) const MCP_LIMIT: usize = 4 * RESPONSE_LIMIT;
const GITHUB_PAGE_SIZE: usize = 100;
const TOOLS_SECONDS: u64 = 600;
const SESSION_SECONDS: u64 = 600;
/// About 8k tokens of tool list; past it a Bot gets the short list.
const TOOLS_FOR_BOT: usize = 32 * 1024;
/// A tool may think for a while. The run's bridge gives each call 120 seconds, so stay inside it.
const CALL_TIMEOUT: Duration = Duration::from_secs(110);
const STDIO_MAX_LINE_BYTES: usize = MCP_LIMIT;
pub(super) const STDIO_MAX_TOTAL_BYTES: usize = 4 * 1024 * 1024;
pub(super) const STDIO_MAX_LINES: usize = 2000;
const STDIO_INIT_TIMEOUT: Duration = Duration::from_secs(20);
const STDIO_CALL_TIMEOUT: Duration = Duration::from_secs(30);
const STDIO_ALLOWED_HOST_ENV_VARS: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "LANG",
    "TMPDIR",
    "TMP",
    "TEMP",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NODE_EXTRA_CA_CERTS",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    // Windows system essentials
    "SYSTEMROOT",
    "COMSPEC",
    "WINDIR",
    "APPDATA",
    "LOCALAPPDATA",
    "USERPROFILE",
    "PROGRAMFILES",
    "PROGRAMFILES(X86)",
    "PATHEXT",
    "NUMBER_OF_PROCESSORS",
    "OS",
];

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub connector: String,
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub query: BTreeMap<String, Value>,
    #[serde(default)]
    pub body: Option<Value>,
}
impl Request {
    fn pairs(&self) -> Result<Vec<(String, String)>, String> {
        let text = |v: &Value| match v {
            Value::String(s) => Ok(s.clone()),
            Value::Number(_) | Value::Bool(_) => Ok(v.to_string()),
            _ => Err("Query values must be strings, numbers or booleans".to_string()),
        };
        let mut pairs = Vec::new();
        for (key, value) in &self.query {
            match value {
                Value::Array(values) => {
                    for item in values {
                        pairs.push((key.clone(), text(item)?));
                    }
                }
                value => pairs.push((key.clone(), text(value)?)),
            }
        }
        Ok(pairs)
    }
}

/// Read endpoints in the official X Ads MCP reference, including POST audience estimates.
/// Newly introduced tools take the write approval path until their behavior is known.
fn x_ads_read(name: &str) -> bool {
    matches!(
        name,
        "list_ads_accounts"
            | "list_campaigns"
            | "get_campaign"
            | "list_line_items"
            | "get_line_item"
            | "list_line_item_placements"
            | "list_funding_instruments"
            | "get_funding_instrument"
            | "list_promoted_posts"
            | "get_promoted_post"
            | "list_account_posts"
            | "get_active_entities"
            | "get_account_stats"
            | "get_campaign_reach"
            | "search_targeting_interests"
            | "search_targeting_locations"
            | "list_targeting_criteria"
            | "get_targeting_criterion"
            | "estimate_audience"
            | "list_custom_audiences"
            | "get_custom_audience"
            | "list_custom_audience_targeted"
            | "list_do_not_reach_lists"
            | "list_cards"
            | "get_card"
            | "list_media_library"
            | "get_media_library_item"
            | "list_account_media"
            | "get_account_media"
            | "list_media_creatives"
            | "get_media_creative"
            | "list_post_previews"
            | "list_web_event_tags"
            | "get_web_event_tag"
            | "list_app_event_tags"
            | "get_app_event_tag"
            | "list_tracking_tags"
            | "get_tracking_tag"
            | "list_app_lists"
            | "get_app_list"
    )
}

/// The path stays under a fixed host: nothing here can steer the request anywhere else.
pub(super) fn check_path(c: &Connector, path: &str) -> Result<(), String> {
    let lower = path.to_ascii_lowercase();
    if !path.starts_with('/')
        || path.len() > 2000
        || path.contains("//")
        || (path.contains("..") && !(c.id == "github" && pinned_comparison(path)))
        || path.contains(['\\', '?', '#'])
        || path.chars().any(char::is_control)
        || ["%2e", "%2f", "%5c", "%00"]
            .iter()
            .any(|s| lower.contains(s))
        || !c.prefixes.iter().any(|p| path.starts_with(p))
    {
        return Err(format!(
            "Invalid path for {}; send the query in `query`, and use a path such as {}",
            c.name, c.hint
        ));
    }
    Ok(())
}

/// GitHub names an immutable comparison with three dots between the two commit hashes.
fn pinned_comparison(path: &str) -> bool {
    let Some((repo, range)) = path
        .strip_prefix("/repos/")
        .and_then(|rest| rest.split_once("/compare/"))
    else {
        return false;
    };
    let Some((owner, name)) = repo.split_once('/') else {
        return false;
    };
    let valid_name = |part: &str| {
        !part.is_empty()
            && part != "."
            && !part.contains("..")
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
    };
    let sha = |part: &str| part.len() == 40 && part.bytes().all(|b| b.is_ascii_hexdigit());
    valid_name(owner)
        && valid_name(name)
        && range
            .split_once("...")
            .is_some_and(|(base, head)| sha(base) && sha(head))
}
impl Hub {
    /// True for a read, which runs at once; everything else waits for the owner's approval.
    pub fn classify(&self, request: &Request) -> Result<bool, String> {
        if request.connector == crate::mail::CONNECTOR {
            return Ok(["GET", "HEAD"].contains(&request.method.as_str()));
        }
        let c = self.connector(&request.connector)?;
        check_path(c, &request.path)?;
        request.pairs()?;
        let method = request.method.as_str();
        if !["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE"].contains(&method) {
            return Err("Unsupported HTTP method".into());
        }
        if c.auth == Auth::OnePassword && method != "GET" {
            return Err("1Password access is list-only".into());
        }
        // Slack uses RPC methods; even GET can mutate remote state.
        if c.id == "slack" {
            return Ok(["GET", "HEAD", "POST"].contains(&method)
                && matches!(
                    request.path.as_str(),
                    "/auth.test"
                        | "/conversations.info"
                        | "/conversations.history"
                        | "/conversations.replies"
                        | "/conversations.members"
                        | "/conversations.list"
                        | "/users.info"
                        | "/users.list"
                        | "/search.all"
                        | "/search.messages"
                        | "/search.files"
                ));
        }
        if ["GET", "HEAD"].contains(&method) {
            return Ok(true);
        }
        if method != "POST"
            || !c
                .read_posts
                .iter()
                .any(|p| genmubot_widget::fits(p, &request.path))
        {
            return Ok(false);
        }
        if c.id == "github" {
            let document = request.body.as_ref().and_then(|b| b["query"].as_str());
            return Ok(document.is_some_and(|d| !d.to_ascii_lowercase().contains("mutation")));
        }
        Ok(true)
    }
}

fn unauthorized(c: &Connector) -> String {
    format!("{} answered HTTP 401", c.name)
}

/// `error` came of what is asked before the request itself, which then never left.
fn unsent(c: &Connector, error: String) -> String {
    if crate::connector_widgets::answer_lost(&error) {
        format!("Could not reach {}: {error}", c.name)
    } else {
        error
    }
}
/// The tool an MCP request names; a REST-style request has no meaning there.
fn tool_name<'a>(c: &Connector, request: &'a Request) -> Result<&'a str, String> {
    request
        .path
        .strip_prefix('/')
        .filter(|name| request.method == "TOOL" && !name.is_empty())
        .ok_or_else(|| format!("{}: use connector_tools and connector_call", c.name))
}

fn hostinger_operation(arguments: &serde_json::Map<String, Value>) -> Option<&str> {
    if arguments
        .keys()
        .any(|key| !matches!(key.as_str(), "operation" | "params"))
        || arguments
            .get("params")
            .is_some_and(|params| !params.is_object())
    {
        return None;
    }
    arguments
        .get("operation")?
        .as_str()
        .filter(|name| !name.trim().is_empty())
}

/// An MCP session that later calls with the same token may use.
pub(super) struct McpSession {
    token: String,
    /// None where the vendor keeps no sessions: there is only the handshake to save.
    id: Option<String>,
    /// JSON-RPC ids are not repeated within a session.
    next: u64,
    until: Instant,
}

/// MCP servers may keep sending events after the requested reply. Count all bytes,
/// including unrelated events, but stop as soon as the matching response is complete.
async fn mcp_event(mut response: reqwest::Response, id: &Value) -> Result<Option<Value>, String> {
    let mut decoder = crate::bridge_shared::SseDecoder::default();
    let mut remaining = MCP_LIMIT;
    loop {
        let chunk = response
            .chunk()
            .await
            .map_err(|_| "MCP stream interrupted")?;
        let events = if let Some(bytes) = &chunk {
            let len = remaining.min(bytes.len());
            remaining -= len;
            decoder.push_chunk(&bytes[..len])?
        } else {
            decoder.finish()?
        };
        let reply = events
            .iter()
            .filter_map(|event| serde_json::from_str::<Value>(&event.data).ok())
            .find(|msg| {
                msg.get("id") == Some(id)
                    && (msg.get("result").is_some() || msg.get("error").is_some())
            });
        if reply.is_some() || chunk.is_none() || remaining == 0 {
            return Ok(reply);
        }
    }
}

impl Hub {
    /// One message to the vendor's MCP server, over plain JSON or an event stream.
    async fn mcp_send(
        &self,
        test_mode: bool,
        c: &Connector,
        token: &str,
        session: Option<&str>,
        message: Value,
    ) -> Result<(Value, Option<String>), String> {
        let mut builder = self
            .http_for(
                test_mode,
                reqwest::Method::POST,
                self.base_for(c, test_mode),
            )
            .header("Accept", "application/json, text/event-stream")
            .json(&message);
        if !token.is_empty() {
            builder = builder.bearer_auth(token);
        }
        if let Some(session) = session {
            builder = builder.header("Mcp-Session-Id", session);
        }
        if message["method"] == "tools/call" {
            builder = builder.timeout(CALL_TIMEOUT);
        }
        let response = builder.send().await.map_err(|e| {
            // Never sent, as nothing was connected to send it over.
            if e.is_connect() {
                format!("Could not reach {}", c.name)
            } else {
                format!("{} did not answer", c.name)
            }
        })?;
        let status = response.status();
        let header = |name: &str| {
            response
                .headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        };
        let session = header("mcp-session-id");
        let events = header("content-type").is_some_and(|t| t.starts_with("text/event-stream"));
        if !status.is_success() {
            return Err(format!("{} answered HTTP {}", c.name, status.as_u16()));
        }
        let incomplete = |_| format!("{} did not finish its answer", c.name);
        let reply = if events {
            match message.get("id") {
                Some(id) => mcp_event(response, id).await.map_err(incomplete)?,
                None => None,
            }
        } else {
            let (bytes, _) = capped(response, MCP_LIMIT).await.map_err(incomplete)?;
            serde_json::from_str(&String::from_utf8_lossy(&bytes)).ok()
        };
        Ok((reply.unwrap_or(Value::Null), session))
    }
    pub(super) async fn mcp(
        &self,
        a: &crate::App,
        c: &Connector,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        if c.id.starts_with(ADDED) {
            if let Some(saved) = self.store.get(c.vault) {
                if saved.fields.get("transport").map(String::as_str) == Some("stdio") {
                    if a.in_team() {
                        return Err("团队里的连接器由管理员在权限页添加".into());
                    }
                    let command = saved
                        .fields
                        .get("command")
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| format!("{}: missing stdio command", c.name))?;
                    let args: Vec<String> = saved
                        .fields
                        .get("args")
                        .and_then(|raw| serde_json::from_str(raw).ok())
                        .unwrap_or_default();
                    let env_map: BTreeMap<String, String> = saved
                        .fields
                        .get("env")
                        .and_then(|raw| serde_json::from_str(raw).ok())
                        .unwrap_or_default();
                    return mcp_stdio(c.name, command, &args, &env_map, method, params).await;
                }
            }
        }
        let refused = |answer: &Result<Value, String>| {
            answer
                .as_ref()
                .is_err_and(|error| *error == unauthorized(c))
        };
        let test_mode = self.allow_test(a);
        let mut token = self.token(a, c).await?;
        let mut answer = self
            .mcp_with_token(test_mode, c, method, params.clone(), &token)
            .await;
        // The token may only be stale, whatever its expiry said. Nothing ran on a 401, so asking
        // again repeats no work.
        if refused(&answer) {
            if let Some(next) = self.next_token(a, c, &token, false).await? {
                token = next;
                answer = self
                    .mcp_with_token(test_mode, c, method, params, &token)
                    .await;
            }
        }
        if refused(&answer) {
            self.turned_away(c, &token);
        }
        answer
    }
    /// The token to ask once more with after a 401 on `used`: the refresh token is traded while
    /// `used` is still the stored one. Another request may have traded it already, and what it
    /// got is used as it is, unless the caller is `bound` to the sign-in `used` came from.
    async fn next_token(
        &self,
        a: &crate::App,
        c: &Connector,
        used: &str,
        bound: bool,
    ) -> Result<Option<String>, String> {
        let replaced = || {
            self.store.with_entry(c.vault, |e| {
                e.and_then(|e| e.fields.get("access_token"))
                    .is_some_and(|token| token != used)
            })
        };
        if !self.expire(c, Some(used)) && (bound || !replaced()) {
            return Ok(None);
        }
        self.token_from(a, c, bound.then_some(used)).await.map(Some)
    }
    /// A 401 on `used` says nothing about a sign-in stored since. A pasted key has no access
    /// token to compare.
    fn turned_away(&self, c: &Connector, used: &str) {
        let saved = self.store.get(c.vault).filter(|e| {
            e.fields
                .get("access_token")
                .is_none_or(|token| token == used)
        });
        if let Some(saved) = saved {
            self.lost(c, &unauthorized(c), Some(&saved.fields));
        }
    }
    /// Use the token we checked, including on a retry after a 401. A second administrator
    /// can replace the Notion workspace while the first one still has a page open.
    pub(crate) async fn notion_page_tool(
        &self,
        a: &crate::App,
        tool: &str,
        body: Value,
        grant_id: Option<uuid::Uuid>,
    ) -> Result<Value, String> {
        let c = self.connector("notion")?;
        let params = json!({"name":tool, "arguments":body});
        let mut token = self.token(a, c).await?;
        let mut retried = false;
        loop {
            let saved = self
                .store
                .get(c.vault)
                .filter(|e| {
                    notion_grant(e) == grant_id && e.fields.get("access_token") == Some(&token)
                })
                .ok_or("授权会话已经改变。")?;
            let result = self
                .mcp_with_token(self.allow_test(a), c, "tools/call", params.clone(), &token)
                .await;
            if !result
                .as_ref()
                .is_err_and(|error| *error == unauthorized(c))
            {
                return result;
            }
            if retried || !self.expire(c, Some(&token)) {
                self.lost(c, &unauthorized(c), Some(&saved.fields));
                return result;
            }
            token = self.token_from(a, c, Some(&token)).await?;
            retried = true;
        }
    }
    async fn mcp_with_token(
        &self,
        test_mode: bool,
        c: &Connector,
        method: &str,
        params: Value,
        token: &str,
    ) -> Result<Value, String> {
        let call = |id: u64| json!({"jsonrpc":"2.0","id":id,"method":method,"params":&params});
        // Known limit: only Notion's session is kept. A session may hold state, and what one Bot
        // does with another vendor must not reach the next.
        let mut reply = if c.id == "notion" {
            let (mut session, mut id, kept) = self.notion_session(test_mode, c, token).await?;
            let mut sent = self
                .mcp_send(test_mode, c, token, session.as_deref(), call(id))
                .await;
            if let Err(error) = &sent {
                let ended = *error == format!("{} answered HTTP 404", c.name);
                self.drop_notion_session(&session).await;
                // The vendor ended the session, so nothing ran: ask once more in a new one.
                if kept && ended {
                    (session, id, _) = self.notion_session(test_mode, c, token).await?;
                    sent = self
                        .mcp_send(test_mode, c, token, session.as_deref(), call(id))
                        .await;
                }
            }
            let (reply, _) = sent?;
            if !reply["error"].is_null() {
                self.drop_notion_session(&session).await;
            }
            reply
        } else {
            let session = self.mcp_hello(test_mode, c, token).await?;
            self.mcp_send(test_mode, c, token, session.as_deref(), call(2))
                .await?
                .0
        };
        redact(&mut reply, token);
        if let Some(message) = reply["error"]["message"].as_str() {
            return Err(format!("{}: {message}", c.name));
        }
        reply
            .get_mut("result")
            .map(Value::take)
            .ok_or_else(|| format!("{} returned an unreadable answer", c.name))
    }
    /// The session to call Notion in, the call's id there, and whether it was already open.
    async fn notion_session(
        &self,
        test_mode: bool,
        c: &Connector,
        token: &str,
    ) -> Result<(Option<String>, u64, bool), String> {
        let mut held = self.notion_session.lock().await;
        if let Some(open) = held
            .as_mut()
            .filter(|open| open.token == token && Instant::now() < open.until)
        {
            open.next += 1;
            return Ok((open.id.clone(), open.next, true));
        }
        *held = None;
        let id = self.mcp_hello(test_mode, c, token).await?;
        *held = Some(McpSession {
            token: token.to_owned(),
            id: id.clone(),
            next: 2,
            until: Instant::now() + Duration::from_secs(SESSION_SECONDS),
        });
        Ok((id, 2, false))
    }
    async fn drop_notion_session(&self, id: &Option<String>) {
        self.notion_session
            .lock()
            .await
            .take_if(|open| open.id == *id);
    }
    /// The handshake that opens an MCP session; the vendor's id for it, if it keeps one.
    async fn mcp_hello(
        &self,
        test_mode: bool,
        c: &Connector,
        token: &str,
    ) -> Result<Option<String>, String> {
        let hello = json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"genmubot","version":env!("CARGO_PKG_VERSION")}});
        let (_, session) = self
            .mcp_send(
                test_mode,
                c,
                token,
                None,
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":hello}),
            )
            .await
            .map_err(|e| unsent(c, e))?;
        self.mcp_send(
            test_mode,
            c,
            token,
            session.as_deref(),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        )
        .await
        .map_err(|e| unsent(c, e))?;
        Ok(session)
    }
    pub(super) async fn list_tools(
        &self,
        a: &crate::App,
        c: &'static Connector,
    ) -> Result<ToolCatalog, String> {
        if let Some((tools, until)) = self.tools.lock().unwrap().get(c.id) {
            if Instant::now() < *until {
                return Ok(tools.clone());
            }
        }
        let tools: ToolCatalog = self.fetch_tools(a, c, false).await?.into();
        let until = Instant::now() + Duration::from_secs(TOOLS_SECONDS);
        self.tools
            .lock()
            .unwrap()
            .insert(c.id, (tools.clone(), until));
        Ok(tools)
    }
    pub(super) async fn fetch_tools(
        &self,
        a: &crate::App,
        c: &Connector,
        bare: bool,
    ) -> Result<Vec<Value>, String> {
        let mut tools = Vec::new();
        let mut params = json!({});
        let mut cursors = std::collections::HashSet::new();
        for page_index in 0..10 {
            let page = if bare {
                self.mcp_with_token(self.allow_test(a), c, "tools/list", params, "")
                    .await
            } else {
                self.mcp(a, c, "tools/list", params).await
            };
            let mut page = page.map_err(|error| unsent(c, error))?;
            let items = page
                .get_mut("tools")
                .and_then(Value::as_array_mut)
                .ok_or_else(|| {
                    format!("{}: missing tools array in page {}", c.name, page_index + 1)
                })?;
            if items.iter().any(|item| {
                item["name"]
                    .as_str()
                    .is_none_or(|name| name.trim().is_empty())
            }) {
                return Err(format!(
                    "{}: invalid tool name in page {}",
                    c.name,
                    page_index + 1
                ));
            }
            tools.append(items);
            match &page["nextCursor"] {
                Value::Null => break,
                Value::String(cursor) if !cursor.is_empty() && cursors.insert(cursor.clone()) => {
                    if page_index == 9 {
                        return Err(format!("{} tool pagination exceeds 10 pages", c.name));
                    }
                    params = json!({"cursor":cursor});
                }
                _ => {
                    return Err(format!(
                        "{}: invalid or repeated tool pagination cursor",
                        c.name
                    ))
                }
            }
        }
        if matches!(c.id, "x_ads" | "meta_ads") {
            for tool in tools.iter_mut().filter_map(Value::as_object_mut) {
                let name = tool.get("name").and_then(Value::as_str).unwrap_or_default();
                let read = if c.id == "x_ads" {
                    x_ads_read(name)
                } else {
                    matches!(
                        name,
                        "ads_get_ad_accounts"
                            | "ads_get_ad_entities"
                            | "ads_get_field_context"
                            | "ads_insights_performance_trend"
                    )
                };
                let hints = tool.entry("annotations").or_insert_with(|| json!({}));
                if let Some(hints) = hints.as_object_mut() {
                    let allowed = read
                        && hints.get("readOnlyHint").is_none_or(|v| *v == true)
                        && hints.get("destructiveHint").is_none_or(|v| *v != true);
                    hints.insert("readOnlyHint".into(), json!(allowed));
                }
            }
        }
        Ok(tools)
    }
    /// What a bot may call on an MCP-backed connector.
    pub async fn tools(&self, a: &crate::App, id: &str) -> Result<Vec<Value>, String> {
        Ok(self.tool_catalog(a, id).await?.to_vec())
    }
    pub(crate) async fn tool_catalog(
        &self,
        a: &crate::App,
        id: &str,
    ) -> Result<ToolCatalog, String> {
        let c = self.connector(id)?;
        if c.auth != Auth::Mcp {
            return Err(format!("{}: use connector_request", c.name));
        }
        self.list_tools(a, c).await
    }
    /// The tool list as a Bot can take it in. A CLI drops a tool answer past ~25k tokens, and
    /// Futu's 100-odd tools are ~200 KB, so a long list comes as names and one-line summaries;
    /// the Bot then asks for the few it will call by name, with their full parameters.
    #[cfg(test)]
    pub async fn tools_for_bot(
        &self,
        a: &crate::App,
        id: &str,
        wanted: &Value,
    ) -> Result<Value, String> {
        self.tools_for_bot_page(a, id, wanted, &Value::Null).await
    }

    pub(crate) async fn tools_for_bot_page(
        &self,
        a: &crate::App,
        id: &str,
        wanted: &Value,
        cursor: &Value,
    ) -> Result<Value, String> {
        let tools = self.tool_catalog(a, id).await?;
        tool_page(&tools, wanted, cursor)
    }
    /// What a standing yes to one MCP tool is tied to: the tool exactly as its server describes
    /// it now. A server that later rewrites the tool no longer matches, and the owner is asked.
    pub async fn tool_mark(&self, a: &crate::App, request: &Request) -> Result<String, String> {
        use sha2::{Digest, Sha256};
        let c = self.connector(&request.connector)?;
        if c.auth != Auth::Mcp {
            return Err(format!("{}: use connector_request", c.name));
        }
        let name = tool_name(c, request)?;
        let tools = self.list_tools(a, c).await?;
        let tool = tools
            .iter()
            .find(|t| t["name"] == name)
            .ok_or_else(|| format!("{} has no tool named {name}", c.name))?;
        Ok(format!("{:x}", Sha256::digest(tool.to_string().as_bytes())))
    }
    /// Known reads run directly; everything else waits for the owner.
    pub async fn is_read(&self, a: &crate::App, request: &Request) -> Result<bool, String> {
        if request.connector == crate::mail::CONNECTOR {
            return self.classify(request);
        }
        let c = self.connector(&request.connector)?;
        if c.auth != Auth::Mcp {
            return self.classify(request);
        }
        let name = tool_name(c, request)?;
        let tools = self.list_tools(a, c).await?;
        let tool = tools
            .iter()
            .find(|t| t["name"] == name)
            .ok_or_else(|| format!("{} has no tool named {name}", c.name))?;
        // A built-in vendor's own word that a tool only reads is taken. A server added by its
        // address is anyone's, so its word is not: every call to it still waits for the owner.
        if c.id.starts_with(ADDED) {
            return Ok(false);
        }
        if c.id == "hostinger" && matches!(name, "execute" | "multi-execute") {
            return Ok(self.operations_read(a, c, &tools, name, request).await);
        }
        Ok(tool["annotations"]["readOnlyHint"] == true)
    }
    /// Hostinger's execute reads a top-level operation. Multi-execute reads only its steps.
    async fn operations_read(
        &self,
        a: &crate::App,
        c: &Connector,
        tools: &[Value],
        name: &str,
        request: &Request,
    ) -> bool {
        if !tools
            .iter()
            .any(|t| t["name"] == "search" && t["annotations"]["readOnlyHint"] == true)
        {
            return false;
        }
        let Some(body) = request.body.as_ref().and_then(Value::as_object) else {
            return false;
        };
        let operations = match name {
            "execute" => hostinger_operation(body).map(|operation| vec![operation]),
            "multi-execute" if body.len() == 1 => body
                .get("steps")
                .and_then(Value::as_array)
                .filter(|steps| (1..=20).contains(&steps.len()))
                .and_then(|steps| {
                    steps
                        .iter()
                        .map(|step| hostinger_operation(step.as_object()?))
                        .collect::<Option<Vec<_>>>()
                }),
            _ => None,
        };
        let Some(mut operations) = operations else {
            return false;
        };
        operations.sort_unstable();
        operations.dedup();
        for operation in operations {
            let Ok(found) = self
                .mcp(
                    a,
                    c,
                    "tools/call",
                    json!({"name":"search","arguments":{"query":operation,"limit":20}}),
                )
                .await
            else {
                return false;
            };
            if !matches!(found.get("isError"), None | Some(Value::Bool(false))) {
                return false;
            }
            let Some([content]) = found["content"].as_array().map(Vec::as_slice) else {
                return false;
            };
            let Some(listed) = content["text"]
                .as_str()
                .filter(|_| content["type"] == "text")
                .and_then(|text| serde_json::from_str::<Vec<Value>>(text).ok())
            else {
                return false;
            };
            let mut matches = listed.iter().filter(|op| op["operation"] == operation);
            if !matches
                .next()
                .is_some_and(|op| op["readOnly"] == true && op["destructive"] != true)
                || matches.next().is_some()
            {
                return false;
            }
        }
        true
    }
    pub async fn request(&self, a: &crate::App, request: &Request) -> Result<Value, String> {
        self.request_with_rest_timeout(a, request, None).await
    }
    /// An MCP tool's whole result, up to what one MCP answer may hold. `request` cuts it to
    /// what a bot can read; the owner's own cards (a long Notion page) take it whole.
    pub async fn call_tool(&self, a: &crate::App, request: &Request) -> Result<Value, String> {
        let c = self.connector(&request.connector)?;
        if c.auth != Auth::Mcp {
            return Err(format!("{}: use connector_request", c.name));
        }
        let name = tool_name(c, request)?;
        let arguments = request.body.clone().unwrap_or_else(|| json!({}));
        self.mcp(
            a,
            c,
            "tools/call",
            json!({"name":name,"arguments":arguments}),
        )
        .await
    }
    pub async fn request_with_rest_timeout(
        &self,
        a: &crate::App,
        request: &Request,
        timeout: Option<Duration>,
    ) -> Result<Value, String> {
        self.request_scoped(a, request, timeout, None, RESPONSE_LIMIT)
            .await
    }
    /// For the owner's own widgets, which read more than a Bot is handed: a busy calendar week.
    pub(crate) async fn request_whole(
        &self,
        a: &crate::App,
        request: &Request,
    ) -> Result<Value, String> {
        self.request_scoped(a, request, None, None, MCP_LIMIT).await
    }

    /// Only trusted server queries with fixed GraphQL documents may enter here. The named input
    /// repositories come from the same arguments as the document's variables.
    pub(crate) async fn github_graphql(
        &self,
        a: &crate::App,
        repositories: &[&str],
        body: Value,
        directory: Option<&GitHubDirectory>,
    ) -> Result<Value, String> {
        self.request_scoped(
            a,
            &Request {
                connector: "github".into(),
                method: "POST".into(),
                path: "/graphql".into(),
                query: BTreeMap::new(),
                body: Some(body),
            },
            Some(PROJECT_UPDATES_TIMEOUT),
            Some(GitHubQuery {
                repositories,
                directory,
            }),
            // Read by this server, never handed to a Bot whole. One comment may run to 64 KiB.
            8 * MCP_LIMIT,
        )
        .await
    }

    async fn request_scoped(
        &self,
        a: &crate::App,
        request: &Request,
        timeout: Option<Duration>,
        github_query: Option<GitHubQuery<'_>>,
        limit: usize,
    ) -> Result<Value, String> {
        let c = self.connector(&request.connector)?;
        if c.auth == Auth::Mcp {
            let result = self.call_tool(a, request).await?;
            let status = if result["isError"] == true { 500 } else { 200 };
            let text = result.to_string();
            return Ok(if text.len() <= limit {
                json!({"status": status, "data": result, "truncated": false})
            } else {
                let cut = text.floor_char_boundary(limit);
                json!({"status": status, "data": text[..cut], "truncated": true})
            });
        }
        self.classify(request)?;
        if c.auth == Auth::OnePassword {
            return self.onepassword(a, request).await;
        }
        let reply = self
            .rest(a, c, request, timeout, github_query, limit)
            .await?;
        reply.view(request)
    }

    /// A Git command may use precisely the credential that just authorized this repository.
    pub async fn github_repo_for_git(
        &self,
        app: &crate::App,
        request: &Request,
    ) -> Result<(Value, GitHubGrant), String> {
        let github = self.connector("github")?;
        self.classify(request)?;
        let reply = self
            .rest(app, github, request, None, None, RESPONSE_LIMIT)
            .await
            .map_err(|e| unsent(github, e))?;
        let data = reply.view(request)?;
        let grant = GitHubGrant {
            token: reply.token,
            installation: reply.installation,
        };
        self.github_token_for_git(&grant)?;
        Ok((data, grant))
    }

    pub fn github_token_for_git<'a>(&self, grant: &'a GitHubGrant) -> Result<&'a str, String> {
        if let Some(id) = grant.installation {
            self.team_github_entry(&grant.token, id)?;
        } else if !self
            .store
            .get("github")
            .is_some_and(|entry| entry.fields.get("access_token") == Some(&grant.token))
        {
            return Err("GitHub 连接已切换，请重试。".into());
        }
        Ok(&grant.token)
    }

    /// Opening a PR after a push uses the same grant, including the chosen installation.
    pub async fn github_pull_for_git(
        &self,
        grant: &GitHubGrant,
        request: &Request,
    ) -> Result<Value, String> {
        let github = self.connector("github")?;
        self.classify(request)?;
        let token = self.github_token_for_git(grant)?;
        let response = self
            .rest_scoped(
                self.test_mode,
                github,
                request,
                token,
                None,
                grant.installation,
                None,
            )
            .await?
            .ok_or("GitHub 安装已不可用，请重新连接团队 GitHub。")?;
        let reply = Reply::read(
            response,
            RESPONSE_LIMIT,
            token.to_owned(),
            grant.installation,
        )
        .await?;
        // The sign-in was renewed or replaced meanwhile. The pull request may well have been made.
        self.github_token_for_git(grant)
            .map_err(|_| format!("{} did not finish its answer", github.name))?;
        reply.view(request)
    }

    /// A read's reply as the bytes it came in (an image, a PDF, a zip), for a Bot to save as a
    /// file: up to 25 MiB, the most a file in the chat may be. Gives the status, the content type
    /// and the bytes.
    pub async fn download(
        &self,
        a: &crate::App,
        request: &Request,
    ) -> Result<(u16, Option<String>, Vec<u8>), String> {
        let c = self.connector(&request.connector)?;
        // An MCP answer is JSON, so its files arrive as base64 text and are not garbled.
        if matches!(c.auth, Auth::Mcp | Auth::OnePassword) {
            return Err(format!("{} 不支持 save_to", c.name));
        }
        if !self.classify(request)? {
            return Err("save_to 只能用在读请求上".into());
        }
        let reply = self
            .rest(a, c, request, None, None, crate::attachments::FILE_LIMIT)
            .await?;
        if reply.truncated {
            return Err("文件超过 25 MiB，没有存".into());
        }
        // Some services echo the request; the sign-in must not end up in a file the Bot reads.
        let token = reply.token.as_bytes();
        if !token.is_empty() && reply.bytes.windows(token.len()).any(|w| w == token) {
            return Err("回复里有登录凭据，没有存".into());
        }
        Ok((reply.status, reply.content_type, reply.bytes))
    }

    /// One REST request, refreshed once on a 401, read up to `limit` bytes.
    async fn rest(
        &self,
        a: &crate::App,
        c: &'static Connector,
        request: &Request,
        timeout: Option<Duration>,
        github_query: Option<GitHubQuery<'_>>,
        limit: usize,
    ) -> Result<Reply, String> {
        let _written = (c.id == "calendar" && !["GET", "HEAD"].contains(&request.method.as_str()))
            .then(|| CalendarWrite(self));
        let team_github = c.auth == Auth::GitHub && a.shared();
        let mut token = self.token(a, c).await?;
        let installation = team_github
            .then(|| self.team_github_installation(&token))
            .transpose()?;
        let directory = github_query.and_then(|query| query.directory);
        if directory.is_some_and(|d| d.grant.token != token || d.grant.installation != installation)
        {
            return Err("GitHub 连接已切换，请重试。".into());
        }
        let test_mode = self.allow_test(a);
        let mut response = self
            .rest_scoped(
                test_mode,
                c,
                request,
                &token,
                timeout,
                installation,
                github_query,
            )
            .await?;
        let refused = |response: &Option<reqwest::Response>| {
            response
                .as_ref()
                .is_none_or(|response| response.status() == 401)
        };
        // A 401 from the selected installation list or the actual request gets one refresh.
        if refused(&response) {
            let bound = team_github || directory.is_some();
            if let Some(next) = self.next_token(a, c, &token, bound).await? {
                token = next;
                response = self
                    .rest_scoped(
                        test_mode,
                        c,
                        request,
                        &token,
                        timeout,
                        installation,
                        github_query,
                    )
                    .await?;
            }
        }
        if refused(&response) {
            if let Some(id) = installation {
                self.team_github_entry(&token, id)?;
            } else if directory.is_some() {
                self.github_grant(&token).ok_or("授权会话已经改变。")?;
            }
            self.turned_away(c, &token);
        }
        let response = response.ok_or("GitHub 安装已不可用，请重新连接团队 GitHub。")?;
        let reply = Reply::read(response, limit, token, installation).await?;
        if let Some(id) = installation {
            if let Err(error) = self.team_github_entry(&reply.token, id) {
                // The sign-in was renewed or replaced meanwhile. A write may well have been made.
                return Err(match self.classify(request)? {
                    true => error,
                    false => format!("{} did not finish its answer", c.name),
                });
            }
        } else if directory.is_some() {
            self.github_grant(&reply.token)
                .ok_or("授权会话已经改变。")?;
        }
        Ok(reply)
    }

    #[allow(clippy::too_many_arguments)]
    async fn rest_scoped(
        &self,
        test_mode: bool,
        c: &Connector,
        request: &Request,
        token: &str,
        timeout: Option<Duration>,
        installation: Option<u64>,
        github_query: Option<GitHubQuery<'_>>,
    ) -> Result<Option<reqwest::Response>, String> {
        let Some(installation) = installation else {
            return self
                .rest_once(test_mode, c, request, token, timeout)
                .await
                .map(Some);
        };
        self.team_github_entry(token, installation)?;
        match (request.method.as_str(), request.path.as_str()) {
            ("GET" | "HEAD", "/user") => {
                return self
                    .rest_once(test_mode, c, request, token, timeout)
                    .await
                    .map(Some)
            }
            ("GET", "/user/repos") => {
                let mut request = request.clone();
                request.path = format!("/user/installations/{installation}/repositories");
                request
                    .query
                    .retain(|key, _| matches!(key.as_str(), "page" | "per_page"));
                request.body = None;
                return self
                    .rest_once(test_mode, c, &request, token, timeout)
                    .await
                    .map(Some);
            }
            _ => {}
        }
        let repo;
        let needed = if request.path == "/graphql" {
            github_query
                .map(|query| query.repositories)
                .filter(|repos| !repos.is_empty())
        } else {
            repo = [github_rest_repository(request).unwrap_or_default()];
            (!repo[0].is_empty()).then_some(repo.as_slice())
        }
        .ok_or("团队 GitHub 仅能访问已绑定组织安装中的仓库")?;
        // A widget feed already fetched this installation. A token refresh, other
        // GraphQL queries and all REST operations still require a fresh lookup.
        let fresh;
        let allowed = match github_query.and_then(|query| query.directory) {
            Some(directory)
                if directory.grant.token == token
                    && directory.grant.installation == Some(installation) =>
            {
                &directory.names
            }
            _ => {
                let Some((names, _)) = self
                    .team_github_repositories(test_mode, c, token, installation, timeout)
                    .await
                    .map_err(|e| unsent(c, e))?
                else {
                    return Ok(None);
                };
                fresh = names;
                &fresh
            }
        };
        if needed
            .iter()
            .any(|repo| !allowed.iter().any(|name| name.eq_ignore_ascii_case(repo)))
        {
            return Err("此仓库不在 GitHub 授权范围内。".into());
        }
        self.team_github_entry(token, installation)?;
        self.rest_once(test_mode, c, request, token, timeout)
            .await
            .map(Some)
    }

    fn team_github_entry(
        &self,
        token: &str,
        installation: u64,
    ) -> Result<crate::credentials::Entry, String> {
        let (id, saved) = self.team_github_current(token)?;
        if id != installation {
            return Err("请重新连接团队 GitHub，单独授权团队仓库".into());
        }
        Ok(saved)
    }

    fn github_grant(&self, token: &str) -> Option<crate::credentials::Entry> {
        self.store.get("github").filter(|entry| {
            entry
                .fields
                .get("access_token")
                .is_some_and(|current| current == token)
        })
    }

    fn team_github_current(&self, token: &str) -> Result<(u64, crate::credentials::Entry), String> {
        let saved = self
            .github_grant(token)
            .ok_or("请重新连接团队 GitHub，单独授权团队仓库")?;
        let id =
            oauth::github_installation(&saved).ok_or("请重新连接团队 GitHub，单独授权团队仓库")?;
        Ok((id, saved))
    }

    fn team_github_installation(&self, token: &str) -> Result<u64, String> {
        Ok(self.team_github_current(token)?.0)
    }

    async fn team_github_repositories(
        &self,
        test_mode: bool,
        c: &Connector,
        token: &str,
        installation: u64,
        timeout: Option<Duration>,
    ) -> Result<Option<(Vec<String>, bool)>, String> {
        let mut names = Vec::new();
        let mut incomplete = false;
        let started = Instant::now();
        for page in 1..=10 {
            let remaining = timeout.map(|limit| limit.saturating_sub(started.elapsed()));
            let Some(data) = self
                .github_repository_page(
                    test_mode,
                    c,
                    token,
                    format!("/user/installations/{installation}/repositories"),
                    Some(page),
                    remaining,
                    MCP_LIMIT,
                )
                .await?
            else {
                return Ok(None);
            };
            let (Some(repos), Some(total)) = (
                data["repositories"].as_array(),
                data["total_count"].as_u64(),
            ) else {
                return Err("GitHub returned an unreadable installation repository list".into());
            };
            if repos.len() > GITHUB_PAGE_SIZE {
                return Err("GitHub returned an unreadable installation repository list".into());
            }
            for repo in repos {
                if let Some(name) = repo["full_name"]
                    .as_str()
                    .filter(|name| github_full_name(name))
                {
                    names.push(name.into());
                } else {
                    incomplete = true;
                }
            }
            if total <= ((page - 1) * GITHUB_PAGE_SIZE + repos.len()) as u64 {
                return Ok(Some((names, incomplete)));
            }
            if repos.is_empty() {
                break;
            }
        }
        Ok(Some((names, true)))
    }

    /// Approved ad changes run once with the credential checked by the campaign card.
    pub(super) async fn send_campaign(
        &self,
        a: &crate::App,
        c: &Connector,
        request: &Request,
        token: &str,
    ) -> Result<Value, String> {
        let test = self.allow_test(a);
        if c.auth == Auth::Mcp {
            let name = tool_name(c, request)?;
            return self
                .mcp_with_token(
                    test,
                    c,
                    "tools/call",
                    json!({"name":name,"arguments":request.body}),
                    token,
                )
                .await;
        }
        self.classify(request)?;
        let response = self.rest_once(test, c, request, token, None).await?;
        if response.status().is_client_error() {
            return Ok(json!({"rejected":true}));
        }
        if !response.status().is_success() {
            return Err("No receipt".into());
        }
        let (bytes, cut) = capped(response, RESPONSE_LIMIT).await?;
        if cut {
            return Err("Incomplete receipt".into());
        }
        serde_json::from_slice(&bytes).map_err(|_| "No receipt".into())
    }

    async fn rest_once(
        &self,
        test_mode: bool,
        c: &Connector,
        request: &Request,
        token: &str,
        timeout: Option<Duration>,
    ) -> Result<reqwest::Response, String> {
        self.rest_request(test_mode, c, request, token, timeout)?
            .send()
            .await
            .map_err(|e| {
                if e.is_connect() {
                    format!("Could not reach {}", c.name)
                } else {
                    "Connector request failed (network, TLS or timeout)".into()
                }
            })
    }

    fn rest_request(
        &self,
        test_mode: bool,
        c: &Connector,
        request: &Request,
        token: &str,
        timeout: Option<Duration>,
    ) -> Result<reqwest::RequestBuilder, String> {
        let method = reqwest::Method::from_bytes(request.method.as_bytes())
            .map_err(|_| "Unsupported HTTP method")?;
        let mut pairs = request.pairs()?;
        let mut builder = self
            .http_for(
                test_mode,
                method,
                format!("{}{}", self.base_for(c, test_mode), request.path),
            )
            .header("Accept", "application/json");
        if c.id == "google_ads" && request.query.contains_key("login_customer_id") {
            let id = request.query["login_customer_id"]
                .as_str()
                .map(str::to_owned)
                .or_else(|| {
                    request.query["login_customer_id"]
                        .as_u64()
                        .map(|id| id.to_string())
                })
                .map(|id| id.replace('-', ""))
                .filter(|id| id.len() == 10 && id.bytes().all(|b| b.is_ascii_digit()))
                .ok_or("Google Ads 经理账号 ID 必须是 10 位数字。")?;
            pairs.retain(|(key, _)| key != "login_customer_id");
            builder = builder.header("login-customer-id", id);
        }
        builder = builder.query(&pairs);
        builder = match c.id {
            "figma" => builder.header("X-Figma-Token", token),
            "discord" => builder.header("Authorization", format!("Bot {token}")),
            _ => builder.bearer_auth(token),
        };
        if c.id == "github" {
            builder = builder.header("X-GitHub-Api-Version", "2022-11-28");
        }
        if let Some(body) = &request.body {
            builder = builder.json(body);
        }
        if let Some(timeout) = timeout {
            builder = builder.timeout(timeout);
        }
        Ok(builder)
    }
    async fn onepassword(&self, a: &crate::App, request: &Request) -> Result<Value, String> {
        let token = self
            .field(a, "1password", "service_account_token")
            .await
            .ok();
        let token = token.as_deref();
        let bytes = match request.path.as_str() {
            "/vaults" => op(a, token, &["vault", "list", "--format", "json"]).await?,
            "/items" => {
                let vault = request
                    .query
                    .get("vault")
                    .and_then(Value::as_str)
                    .filter(|v| {
                        !v.is_empty()
                            && v.len() <= 100
                            && !v.starts_with('-')
                            && v.chars().all(|c| c.is_alphanumeric() || " _-".contains(c))
                    })
                    .ok_or("Give a vault ID or name in query.vault")?;
                op(
                    a,
                    token,
                    &["item", "list", "--vault", vault, "--format", "json"],
                )
                .await?
            }
            _ => return Err("1Password supports only GET /vaults and GET /items".into()),
        };
        let source: Value =
            serde_json::from_slice(&bytes).map_err(|_| "Invalid 1Password response")?;
        let mut data: Value = source
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .take(200)
                    .map(|item| pick(item, &["id", "name", "title", "category", "updated_at"]))
                    .collect()
            })
            .ok_or("Invalid 1Password response")?;
        if let Some(token) = token {
            redact(&mut data, token);
        }
        Ok(json!({"status": 200, "data": data, "truncated": false}))
    }
    /// GitHub returns full repository metadata even when the picker only needs names.
    /// Request compression just for these pages and cap both the wire and decoded bytes.
    /// Only a 401 returns None so callers can refresh the grant once.
    #[allow(clippy::too_many_arguments)]
    async fn github_repository_page(
        &self,
        test_mode: bool,
        c: &Connector,
        token: &str,
        path: String,
        page: Option<usize>,
        timeout: Option<Duration>,
        limit: usize,
    ) -> Result<Option<Value>, String> {
        self.github_grant(token).ok_or("授权会话已经改变。")?;
        let mut query = BTreeMap::from([("per_page".into(), json!(GITHUB_PAGE_SIZE))]);
        if let Some(page) = page {
            query.insert("page".into(), json!(page));
        }
        let request = Request {
            connector: c.id.into(),
            method: "GET".into(),
            path,
            query,
            body: None,
        };
        let response = self
            .rest_request(test_mode, c, &request, token, timeout)?
            .header(reqwest::header::ACCEPT_ENCODING, "gzip")
            .send()
            .await
            .map_err(|_| "Connector request failed (network, TLS or timeout)")?;
        if response.status() == 401 {
            return Ok(None);
        }
        if response.status() != 200 {
            return Err(if page.is_some() {
                "GitHub 安装已不可用，请重新连接团队 GitHub。".into()
            } else {
                "GitHub installation list is unavailable".into()
            });
        }
        let gzip = response
            .headers()
            .get(reqwest::header::CONTENT_ENCODING)
            .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"gzip"));
        let (body, truncated) = capped(response, limit).await?;
        if truncated {
            return Err("GitHub returned an unreadable installation repository list".into());
        }
        github_page_json(&body, gzip, limit).map(Some)
    }

    /// Verified names and whether any installation or repository entries could not be checked.
    pub async fn github_project_repositories(
        &self,
        a: &crate::App,
    ) -> Result<(Vec<String>, bool), String> {
        let mut grant = self.github_directory_grant(a).await?;
        self.read_github_directory(a, &mut grant).await
    }

    async fn github_directory_grant(&self, a: &crate::App) -> Result<GitHubGrant, String> {
        let token = self.token(a, self.connector("github")?).await?;
        let installation = a
            .shared()
            .then(|| self.team_github_installation(&token))
            .transpose()?;
        Ok(GitHubGrant {
            token,
            installation,
        })
    }

    /// Share only an in-flight read from the same workbench, connection and installation.
    /// A later refresh must see changes made on GitHub, even with an unchanged token.
    pub(crate) async fn github_widget_directory(
        &self,
        a: &crate::App,
    ) -> Result<Arc<GitHubDirectory>, String> {
        let grant = self.github_directory_grant(a).await?;
        let listing = {
            let mut current = self.github_listing.lock().unwrap();
            match current.upgrade() {
                Some(read) if read.grant == grant && !read.result.initialized() => read,
                _ => {
                    let read = Arc::new(GitHubListing {
                        grant,
                        result: Default::default(),
                    });
                    *current = Arc::downgrade(&read);
                    read
                }
            }
        };
        let directory = listing
            .result
            .get_or_init(|| self.github_directory(a, listing.grant.clone()))
            .await
            .clone()?;
        self.github_token_for_git(&directory.grant)?;
        Ok(directory)
    }

    /// The directory as of this call, never one whose read began earlier: what a write is
    /// allowed by.
    pub(crate) async fn github_current_directory(
        &self,
        a: &crate::App,
    ) -> Result<Arc<GitHubDirectory>, String> {
        let grant = self.github_directory_grant(a).await?;
        let directory = self.github_directory(a, grant).await?;
        self.github_token_for_git(&directory.grant)?;
        Ok(directory)
    }

    async fn github_directory(
        &self,
        a: &crate::App,
        mut grant: GitHubGrant,
    ) -> Result<Arc<GitHubDirectory>, String> {
        let (names, incomplete) = self.read_github_directory(a, &mut grant).await?;
        Ok(Arc::new(GitHubDirectory {
            grant,
            names,
            incomplete,
        }))
    }

    async fn read_github_directory(
        &self,
        a: &crate::App,
        grant: &mut GitHubGrant,
    ) -> Result<(Vec<String>, bool), String> {
        let test_mode = self.allow_test(a);
        let timeout = Some(PROJECT_UPDATES_TIMEOUT);
        let c = self.connector("github")?;
        let token = &mut grant.token;
        if let Some(installation) = grant.installation {
            let mut answer = self
                .team_github_repositories(test_mode, c, token, installation, timeout)
                .await?;
            if answer.is_none() && self.expire(c, Some(token)) {
                *token = self.token_from(a, c, Some(token)).await?;
                self.team_github_entry(token, installation)?;
                answer = self
                    .team_github_repositories(test_mode, c, token, installation, timeout)
                    .await?;
            }
            let expected = self.team_github_entry(token, installation)?;
            if answer.is_none() {
                self.lost(c, &unauthorized(c), Some(&expected.fields));
            }
            return answer.ok_or_else(|| "GitHub 安装已不可用，请重新连接团队 GitHub。".into());
        }
        let mut found = self
            .github_repository_page(
                test_mode,
                c,
                token,
                "/user/installations".into(),
                None,
                timeout,
                RESPONSE_LIMIT,
            )
            .await?;
        if found.is_none() && self.expire(c, Some(token)) {
            *token = self.token_from(a, c, Some(token)).await?;
            found = self
                .github_repository_page(
                    test_mode,
                    c,
                    token,
                    "/user/installations".into(),
                    None,
                    timeout,
                    RESPONSE_LIMIT,
                )
                .await?;
        }
        let Some(found) = found else {
            let grant = self.github_grant(token).ok_or("授权会话已经改变。")?;
            self.lost(c, &unauthorized(c), Some(&grant.fields));
            return Err(unauthorized(c));
        };
        let token = token.as_str();
        let (installs, mut incomplete) = github_page_items(&found, "installations")
            .ok_or("GitHub installation list is unavailable")?;
        let pages = futures_util::future::join_all(installs.iter().map(|install| async move {
            let id = install["id"].as_u64().filter(|&id| id > 0)?;
            self.github_repository_page(
                test_mode,
                c,
                token,
                format!("/user/installations/{id}/repositories"),
                None,
                timeout,
                RESPONSE_LIMIT,
            )
            .await
            .ok()?
        }))
        .await;
        let mut names = Vec::new();
        for page in pages {
            let Some((repositories, more)) = page
                .as_ref()
                .and_then(|page| github_page_items(page, "repositories"))
            else {
                incomplete = true;
                continue;
            };
            incomplete |= more;
            for repo in repositories {
                if let Some(name) = repo["full_name"]
                    .as_str()
                    .filter(|name| github_full_name(name))
                {
                    names.push(name.to_owned());
                } else {
                    incomplete = true;
                }
            }
        }
        // A new authorization may use the same GitHub account or the other App on this workbench.
        self.github_grant(token).ok_or("授权会话已经改变。")?;
        Ok((names, incomplete))
    }
}

/// Page each reply by encoded size. The continuation refers only to the
/// current authorized catalogue; it never grants access to a tool.
fn tool_page(tools: &[Value], wanted: &Value, cursor: &Value) -> Result<Value, String> {
    let invalid = "Invalid connector_tools cursor; restart the listing";
    let (start, byte) = match cursor {
        Value::Null => (0, 0),
        Value::String(s) => {
            let (index, offset) = s.split_once(':').ok_or(invalid)?;
            (
                index.parse::<usize>().map_err(|_| invalid)?,
                offset.parse::<usize>().map_err(|_| invalid)?,
            )
        }
        _ => return Err(invalid.into()),
    };
    let names = match wanted {
        Value::Null => None,
        Value::Array(names) if names.iter().all(Value::is_string) => Some(names),
        _ => return Err("Argument 'tools' must be a list of tool names".into()),
    };
    if names.is_none() && cursor.is_null() {
        // Size the small common case without allocating the entire remote catalogue.
        let mut room = vec![0u8; TOOLS_FOR_BOT - r#"{"tools":}"#.len()];
        if serde_json::to_writer(room.as_mut_slice(), tools).is_ok() {
            return Ok(json!({"tools":tools}));
        }
    }
    let mut page = json!({"tools":[]});
    if names.is_none() {
        page["note"] = json!("Summaries only. Request full parameters by name in tools.");
    }
    // Reserve space for the next cursor, quoting and the JSON envelope.
    let mut room = TOOLS_FOR_BOT - 256;
    for (i, tool) in tools
        .iter()
        .filter(|t| names.is_none_or(|n| n.contains(&t["name"])))
        .enumerate()
        .skip(start)
    {
        let brief;
        let entry = if names.is_some() {
            tool
        } else {
            let line = tool["description"]
                .as_str()
                .unwrap_or("")
                .lines()
                .next()
                .unwrap_or("");
            brief = json!({"name":tool["name"],"summary":line.chars().take(80).collect::<String>(),
                "read_only":tool["annotations"]["readOnlyHint"]==true});
            &brief
        };
        let encoded = entry.to_string();
        if i == start && (byte > 0 || encoded.len() + 1 > room) {
            // Even a single schema may exceed the whole page. Keep JSON fragments
            // UTF-8 aligned; JSON string escaping can at most double an encoded slice.
            let rest = encoded
                .get(byte..)
                .filter(|s| !s.is_empty())
                .ok_or(invalid)?;
            let part = crate::bridge_extras::utf8_prefix(rest, room / 2);
            page["definition_fragment"] = json!(part);
            if part.len() < rest.len() {
                page["next_cursor"] = json!(format!("{i}:{}", byte + part.len()));
                return Ok(page);
            }
            room -= part.len() * 2;
            continue;
        }
        if encoded.len() + 1 > room {
            page["next_cursor"] = json!(format!("{i}:0"));
            break;
        }
        room -= encoded.len() + 1;
        page["tools"].as_array_mut().unwrap().push(entry.clone());
    }
    if !cursor.is_null()
        && page["tools"].as_array().unwrap().is_empty()
        && page["definition_fragment"].is_null()
    {
        return Err(invalid.into());
    }
    Ok(page)
}

fn github_full_name(name: &str) -> bool {
    name.split_once('/').is_some_and(|(owner, repo)| {
        crate::bot_pulls::part(owner, b"") && crate::bot_pulls::part(repo, b"._")
    })
}

fn github_rest_repository(request: &Request) -> Option<&str> {
    let rest = request.path.strip_prefix("/repos/")?;
    // The HTTP client's URL parser removes dot segments before sending a request.
    if rest.split('/').any(|segment| matches!(segment, "." | "..")) {
        return None;
    }
    let (owner, tail) = rest.split_once('/')?;
    let (repo, resource) = tail.split_once('/').unwrap_or((tail, ""));
    let name = &rest[..owner.len() + repo.len() + 1];
    if !github_full_name(name) {
        return None;
    }
    let family = resource.split('/').next()?;
    if !matches!(request.method.as_str(), "GET" | "HEAD") {
        // Repository administration (transfers, forks and access changes) is not a team Bot tool.
        if !matches!(
            family,
            "git" | "contents" | "issues" | "pulls" | "labels" | "statuses" | "check-runs"
        ) {
            return None;
        }
        if request.method == "POST"
            && resource == "pulls"
            && request.body.as_ref().is_some_and(|body| {
                body.get("head_repo").is_some_and(|value| {
                    !value.is_null()
                        && value
                            .as_str()
                            .is_none_or(|name| !name.eq_ignore_ascii_case(repo))
                }) || body["head"]
                    .as_str()
                    .and_then(|head| head.split_once(':'))
                    .is_some_and(|(name, _)| !name.eq_ignore_ascii_case(owner))
            })
        {
            return None;
        }
    }
    Some(name)
}

fn github_page_json(body: &[u8], gzip: bool, limit: usize) -> Result<Value, String> {
    use std::io::Read;
    const INVALID: &str = "GitHub returned an unreadable installation repository list";
    let mut decoded = Vec::new();
    let bytes = if gzip {
        flate2::read::MultiGzDecoder::new(body)
            .take(limit as u64 + 1)
            .read_to_end(&mut decoded)
            .map_err(|_| INVALID)?;
        decoded.as_slice()
    } else {
        body
    };
    if bytes.len() > limit {
        return Err(INVALID.into());
    }
    serde_json::from_slice(bytes).map_err(|_| INVALID.into())
}

fn github_page_items<'a>(reply: &'a Value, key: &str) -> Option<(&'a [Value], bool)> {
    let items = reply[key].as_array()?;
    // Keep the existing first-page limit. An unseen page cannot prove a name is unauthorized.
    let more = reply["total_count"]
        .as_u64()
        .is_some_and(|count| count > items.len() as u64);
    Some((items, more))
}

struct Reply {
    status: u16,
    content_type: Option<String>,
    bytes: Vec<u8>,
    truncated: bool,
    token: String,
    installation: Option<u64>,
}

impl Reply {
    async fn read(
        response: reqwest::Response,
        limit: usize,
        token: String,
        installation: Option<u64>,
    ) -> Result<Self, String> {
        let status = response.status().as_u16();
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let (bytes, truncated) = capped(response, limit).await?;
        Ok(Self {
            status,
            content_type,
            bytes,
            truncated,
            token,
            installation,
        })
    }

    fn view(&self, request: &Request) -> Result<Value, String> {
        let (status, truncated, token) = (self.status, self.truncated, &self.token);
        let mut data = if let Some(note) = binary_note(self) {
            note.into()
        } else {
            (!truncated)
                .then(|| serde_json::from_slice(&self.bytes).ok())
                .flatten()
                .unwrap_or_else(|| Value::String(String::from_utf8_lossy(&self.bytes).into_owned()))
        };
        if status == 200
            && !truncated
            && self.installation.is_some()
            && request.path == "/user/repos"
        {
            data = data
                .get_mut("repositories")
                .filter(|repos| repos.is_array())
                .map(Value::take)
                .ok_or("GitHub returned an unreadable installation repository list")?;
        }
        redact(&mut data, token);
        let mut view = json!({"status": status, "truncated": truncated});
        view["data"] = data;
        Ok(view)
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct GitHubGrant {
    token: String,
    installation: Option<u64>,
}

pub(crate) struct GitHubDirectory {
    grant: GitHubGrant,
    pub(crate) names: Vec<String>,
    pub(crate) incomplete: bool,
}

pub(super) struct GitHubListing {
    grant: GitHubGrant,
    result: tokio::sync::OnceCell<Result<Arc<GitHubDirectory>, String>>,
}

#[derive(Clone, Copy)]
struct GitHubQuery<'a> {
    repositories: &'a [&'a str],
    directory: Option<&'a GitHubDirectory>,
}

#[cfg(test)]
#[test]
fn github_directory_bytes_are_bounded_before_json_parsing() {
    use std::io::Write;
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut page = br#"{"repositories":[{"full_name":"org/repo"}]}"#.to_vec();
    page.resize(4096, b' ');
    encoder.write_all(&page).unwrap();
    let compressed = encoder.finish().unwrap();
    assert_eq!(
        github_page_json(&compressed, true, page.len()).unwrap(),
        github_page_json(&page, false, page.len()).unwrap()
    );
    assert!(github_page_json(&compressed, true, page.len() - 1).is_err());
    assert!(github_page_json(&compressed[..compressed.len() - 1], true, page.len()).is_err());
    assert!(github_page_json(&page, true, page.len()).is_err());
}

#[cfg(test)]
#[test]
fn git_grant_requires_the_same_token_and_team_installation() {
    let hub = Hub::new(Store::memory());
    let connect = |token: &str, installation: u64| {
        hub.store
            .update("github", |saved| {
                saved.fields.insert("access_token".into(), token.into());
                saved
                    .fields
                    .insert("github_installation_id".into(), installation.to_string());
            })
            .unwrap();
    };
    let grant = GitHubGrant {
        token: "initial".into(),
        installation: Some(21),
    };
    connect("initial", 21);
    assert_eq!(hub.github_token_for_git(&grant).unwrap(), "initial");
    connect("initial", 22);
    assert!(hub.github_token_for_git(&grant).is_err());
    connect("different", 21);
    assert!(hub.github_token_for_git(&grant).is_err());
}

/// What a Bot reads instead of a file's bytes decoded as text, which would come out garbled.
fn binary_note(reply: &Reply) -> Option<String> {
    let kind = reply.content_type.as_deref().unwrap_or("");
    let media = kind.split(';').next().unwrap_or("").trim();
    let binary = ["image/", "audio/", "video/", "font/"]
        .iter()
        .any(|p| media.starts_with(p))
        || matches!(
            media,
            "application/octet-stream" | "application/pdf" | "application/zip" | "application/gzip"
        )
        || media.starts_with("application/vnd.openxmlformats")
        // An error past the end is only a character the cap cut in two.
        || std::str::from_utf8(&reply.bytes).is_err_and(|e| e.error_len().is_some());
    binary.then(|| {
        let size = reply.bytes.len();
        let size = if reply.truncated {
            format!("超过 {size} 字节")
        } else {
            format!("{size} 字节")
        };
        let kind = if media.is_empty() { "未知类型" } else { media };
        format!("这是一个文件（{kind}，{size}），不是文字，直接读会是乱码。要拿到它，同一个请求加 save_to（工作目录里的文件路径），服务器会原样存下来。")
    })
}

pub async fn capped(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<(Vec<u8>, bool), String> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Connector response could not be read")?
    {
        let room = limit - bytes.len();
        bytes.extend_from_slice(&chunk[..chunk.len().min(room)]);
        if chunk.len() > room {
            return Ok((bytes, true));
        }
    }
    Ok((bytes, false))
}
pub(super) fn preview(value: &Value) -> String {
    let text = value
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| value.to_string());
    text.chars().take(200).collect()
}
pub(super) fn pick(source: &Value, keys: &[&str]) -> Value {
    let mut result = Map::new();
    for key in keys {
        if let Some(value) = source.get(*key).filter(|v| !v.is_array() && !v.is_object()) {
            result.insert((*key).to_string(), value.clone());
        }
    }
    Value::Object(result)
}
fn redact(value: &mut Value, secret: &str) {
    // An added server may run without any: an empty needle would match between every letter.
    if secret.is_empty() {
        return;
    }
    match value {
        Value::String(s) => *s = s.replace(secret, "[REDACTED]"),
        Value::Array(values) => values.iter_mut().for_each(|v| redact(v, secret)),
        Value::Object(values) => values.values_mut().for_each(|v| redact(v, secret)),
        _ => {}
    }
}

fn redact_env(value: &mut Value, env_map: &BTreeMap<String, String>) {
    for secret in env_map.values() {
        if secret.len() >= 4 {
            redact(value, secret);
        }
    }
}

fn redact_str_env(mut text: String, env_map: &BTreeMap<String, String>) -> String {
    for secret in env_map.values() {
        if secret.len() >= 4 {
            text = text.replace(secret, "[REDACTED]");
        }
    }
    text
}

pub(super) fn stdio_host_env_allowed(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    STDIO_ALLOWED_HOST_ENV_VARS.contains(&upper.as_str())
        || upper.starts_with("LC_")
        || upper.starts_with("XDG_")
}

pub(super) fn filtered_stdio_host_env(
    host_env: impl IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    host_env
        .into_iter()
        .filter(|(key, _)| stdio_host_env_allowed(&key.to_string_lossy()))
        .collect()
}

#[cfg(any(windows, test))]
pub(super) fn is_windows_batch_path(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
}

#[cfg(any(windows, test))]
pub(super) fn validate_windows_batch_arg(value: &str) -> Result<(), String> {
    if value.chars().any(|c| {
        matches!(
            c,
            '&' | '|' | '<' | '>' | '^' | '%' | '!' | '"' | '\r' | '\n' | '\0'
        )
    }) {
        return Err(
            "Windows .cmd/.bat shims do not allow shell metacharacters in arguments".into(),
        );
    }
    Ok(())
}

#[cfg(windows)]
fn resolve_windows_command(
    command: &str,
    path_env: Option<&std::ffi::OsStr>,
) -> std::path::PathBuf {
    let raw = std::path::Path::new(command);
    let has_sep = command.contains('\\') || command.contains('/');
    let has_ext = raw.extension().is_some();
    if has_sep {
        if raw.is_file() || has_ext {
            return raw.to_path_buf();
        }
        for ext in ["exe", "cmd", "bat"] {
            let candidate = std::path::PathBuf::from(format!("{command}.{ext}"));
            if candidate.is_file() {
                return candidate;
            }
        }
        return raw.to_path_buf();
    }
    if let Some(path_env) = path_env {
        for dir in std::env::split_paths(path_env)
            .filter(|dir| !dir.as_os_str().is_empty() && dir.is_absolute())
        {
            if has_ext {
                let candidate = dir.join(command);
                if candidate.is_file() {
                    return candidate;
                }
            } else {
                for ext in ["exe", "cmd", "bat"] {
                    let candidate = dir.join(format!("{command}.{ext}"));
                    if candidate.is_file() {
                        return candidate;
                    }
                }
            }
        }
    }
    raw.to_path_buf()
}

#[cfg(windows)]
fn attach_kill_on_close_job(
    child: &tokio::process::Child,
) -> std::io::Result<std::os::windows::io::OwnedHandle> {
    crate::runner::windows::attach_kill_on_close_job(child, "Missing stdio MCP process handle")
}

fn is_jsonrpc_response(msg: &Value, expected_id: u64) -> bool {
    msg.get("id").and_then(Value::as_u64) == Some(expected_id)
        && msg.get("method").is_none()
        && (msg.get("result").is_some() || msg.get("error").is_some())
}

pub(super) fn jsonrpc_error_message(msg: &Value) -> Option<String> {
    let err = msg.get("error")?;
    if err.is_null() {
        return None;
    }
    Some(
        err.get("message")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| err.to_string()),
    )
}

async fn read_bounded_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    max_line_bytes: usize,
    remaining_total_bytes: &mut usize,
) -> Result<Option<String>, String> {
    let mut buf = Vec::new();
    loop {
        let chunk = reader
            .fill_buf()
            .await
            .map_err(|_| "Failed to read stdio MCP output".to_owned())?;
        if chunk.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            break;
        }
        if let Some(nl) = chunk.iter().position(|&b| b == b'\n') {
            if buf.len() + nl > max_line_bytes {
                return Err(format!("Stdio MCP response exceeds {MCP_LIMIT} byte limit"));
            }
            let consumed = nl + 1;
            if consumed > *remaining_total_bytes {
                return Err("Stdio MCP output exceeds cumulative byte limit".into());
            }
            *remaining_total_bytes -= consumed;
            buf.extend_from_slice(&chunk[..nl]);
            reader.consume(consumed);
            break;
        }
        let len = chunk.len();
        if buf.len() + len > max_line_bytes {
            return Err(format!("Stdio MCP response exceeds {MCP_LIMIT} byte limit"));
        }
        if len > *remaining_total_bytes {
            return Err("Stdio MCP output exceeds cumulative byte limit".into());
        }
        *remaining_total_bytes -= len;
        buf.extend_from_slice(chunk);
        reader.consume(len);
    }
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
}

pub(super) async fn read_stdio_response<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    expected_id: u64,
    name: &str,
) -> Result<Value, String> {
    let mut remaining_bytes = STDIO_MAX_TOTAL_BYTES;
    let mut lines_read = 0usize;
    loop {
        if lines_read >= STDIO_MAX_LINES {
            return Err(format!(
                "{name}: stdio MCP output exceeded {STDIO_MAX_LINES} lines without answering"
            ));
        }
        let Some(line) =
            read_bounded_line(reader, STDIO_MAX_LINE_BYTES, &mut remaining_bytes).await?
        else {
            return Err(format!("{name}: stdio process exited before answering"));
        };
        lines_read += 1;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
            // Skip non-JSON log lines that some stdio servers print to stdout.
            continue;
        };
        if is_jsonrpc_response(&msg, expected_id) {
            return Ok(msg);
        }
    }
}

async fn write_stdio_line(
    stdin: &mut tokio::process::ChildStdin,
    message: &Value,
    name: &str,
) -> Result<(), String> {
    let mut line = serde_json::to_string(message)
        .map_err(|_| format!("{name}: failed to serialize JSON-RPC request"))?;
    line.push('\n');
    stdin
        .write_all(line.as_bytes())
        .await
        .map_err(|_| format!("{name}: failed to write to stdio process"))?;
    stdin
        .flush()
        .await
        .map_err(|_| format!("{name}: failed to flush stdio process"))?;
    Ok(())
}

pub(super) async fn mcp_stdio(
    name: &str,
    command: &str,
    args: &[String],
    env_map: &BTreeMap<String, String>,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    mcp_stdio_with_timeouts(
        name,
        command,
        args,
        env_map,
        method,
        params,
        STDIO_INIT_TIMEOUT,
        STDIO_CALL_TIMEOUT,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn mcp_stdio_with_timeouts(
    name: &str,
    command: &str,
    args: &[String],
    env_map: &BTreeMap<String, String>,
    method: &str,
    params: Value,
    init_timeout: Duration,
    call_timeout: Duration,
) -> Result<Value, String> {
    #[cfg(windows)]
    let program = {
        let host_path = crate::service::resolved_path();
        let path_env = env_map
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
            .map(|(_, v)| std::ffi::OsStr::new(v.as_str()))
            .or(host_path.as_deref());
        let resolved = resolve_windows_command(command, path_env);
        if is_windows_batch_path(&resolved) {
            validate_windows_batch_arg(&resolved.to_string_lossy())?;
            for arg in args {
                validate_windows_batch_arg(arg)?;
            }
        }
        resolved
    };
    #[cfg(not(windows))]
    let program = command;

    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.as_std_mut().process_group(0);
    }
    #[cfg(windows)]
    cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);

    cmd.env_clear();
    for (key, value) in filtered_stdio_host_env(std::env::vars_os()) {
        cmd.env(key, value);
    }
    crate::service::apply_path(cmd.as_std_mut());
    for (k, v) in env_map {
        cmd.env(k, v);
    }

    let mut child = cmd.spawn().map_err(|err| {
        redact_str_env(
            format!("{name}: failed to spawn stdio command ({err})"),
            env_map,
        )
    })?;

    #[cfg(unix)]
    let mut process_group = crate::runner::ProcessGroupGuard(child.id());
    #[cfg(windows)]
    let process_job = match attach_kill_on_close_job(&child) {
        Ok(job) => Some(job),
        Err(err) => {
            if child.try_wait().ok().flatten().is_some() {
                None
            } else {
                let _ = child.start_kill();
                let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                return Err(redact_str_env(
                    format!("{name}: failed to contain stdio process ({err})"),
                    env_map,
                ));
            }
        }
    };

    let outcome = async {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| format!("{name}: stdio stdin unavailable"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| format!("{name}: stdio stdout unavailable"))?;
        let mut reader = BufReader::new(stdout);

        let init_req = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "genmubot", "version": env!("CARGO_PKG_VERSION")}
            }
        });
        let mut init_resp = tokio::time::timeout(init_timeout, async {
            write_stdio_line(&mut stdin, &init_req, name).await?;
            read_stdio_response(&mut reader, 1, name).await
        })
        .await
        .map_err(|_| format!("{name}: stdio MCP request timed out"))??;
        redact_env(&mut init_resp, env_map);
        if let Some(message) = jsonrpc_error_message(&init_resp) {
            return Err(redact_str_env(format!("{name}: {message}"), env_map));
        }
        if init_resp.get("result").is_none() {
            return Err(format!("{name} returned an unreadable initialize answer"));
        }

        let initialized = json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        });
        let call_req = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": method,
            "params": params
        });
        // Its work may be done by the time the answer to a call is lost.
        let lost = |why: String| match method {
            "tools/call" => format!("{why}; {name} did not finish its answer"),
            _ => why,
        };
        let mut reply = tokio::time::timeout(call_timeout, async {
            write_stdio_line(&mut stdin, &initialized, name).await?;
            write_stdio_line(&mut stdin, &call_req, name).await?;
            read_stdio_response(&mut reader, 2, name)
                .await
                .map_err(lost)
        })
        .await
        .map_err(|_| lost(format!("{name}: stdio MCP request timed out")))??;
        let listed = (method == "tools/list")
            .then(|| reply["result"]["tools"].as_array().cloned())
            .flatten();
        redact_env(&mut reply, env_map);
        // A tool is called by the name its server gave it, so that one stays as it came.
        for (index, tool) in listed.into_iter().flatten().enumerate() {
            if tool["name"].is_string() {
                reply["result"]["tools"][index]["name"] = tool["name"].clone();
            }
        }
        drop(stdin);

        if let Some(message) = jsonrpc_error_message(&reply) {
            return Err(redact_str_env(format!("{name}: {message}"), env_map));
        }
        reply
            .get_mut("result")
            .map(Value::take)
            .ok_or_else(|| format!("{name} returned an unreadable answer"))
    }
    .await;

    // Terminate the entire process group / Job Object before waiting so grandchildren never leak.
    #[cfg(unix)]
    process_group.terminate();
    #[cfg(windows)]
    drop(process_job);
    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;

    outcome
}
