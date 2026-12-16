//! Built-in native Gemini runtime (`genmubot gemini-bridge`).
//! Talks directly to Google AI Studio and Google Vertex AI (Express API Key & GCP Service Account
//! RS256 JWT OAuth2) over SSE streaming, runs the local workspace + Genmubot MCP agentic tool loop,
//! persists multi-turn sessions, and emits Claude-compatible `stream-json` events on stdout.

use crate::bridge_extras::progress::{self, ModelCall};
#[cfg(test)]
use crate::bridge_shared::MAX_SSE_LINE_BYTES;
use crate::bridge_shared::{
    self, decode_pkcs8_pem_bytes, read_bridge_launch, resolve_mcp_lease, run_agent_turn_loop,
    scrub_json_value, scrub_single_line_error, scrub_with_secrets, AdapterStep, AdapterToolCall,
    AdapterToolReply, BridgeUsage, BuiltinSchemaStyle, CallError, EventSink, FnEventSink, GrepOpts,
    LocalBoxFuture, LoopOpts, NoopEventSink, ProviderAdapter, ReadFileOpts, SecretString,
    SseLineBuffer, StreamBlockEmitter, COMPACT_TOOL_RESULT_THRESHOLD_BYTES,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use ring::{rand::SystemRandom, signature};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::{
    collections::HashSet,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use crate::bridge_extras::{
    classify_reqwest_error, finish_conversation_summary, finish_summary, read_response_capped,
    remember_tool_name, start_conversation_summary, start_summary, zeroize_bytes, zeroize_string,
    COMPACT_STEPS_CONTINUE, COMPACT_STEP_SUMMARY_PREFIX, COMPACT_SUMMARY_MAX_BYTES,
    COMPACT_SUMMARY_PREFIX,
};
#[cfg(test)]
use crate::bridge_extras::{is_sensitive_env_key, strip_sensitive_env};
use crate::runner::Access;

pub const CREDENTIAL_ENV: &str = "GENMUBOT_GEMINI_CREDENTIAL";
pub const LAUNCH_ENVELOPE_PREFIX: &str = "GENMUBOT_GEMINI_LAUNCH_V1\n";
pub const DEFAULT_GOOGLE_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";
pub const DEFAULT_VERTEX_BASE_URL: &str = "https://aiplatform.googleapis.com/v1";
const DEFAULT_TOKEN_URI: &str = "https://oauth2.googleapis.com/token";
const ALLOWED_TOKEN_URIS: &[&str] = &[
    DEFAULT_TOKEN_URI,
    "https://accounts.google.com/o/oauth2/token",
];
const CLOUD_PLATFORM_SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";

const MAX_ITERATIONS: usize = 40;
const MAX_HISTORY_TURNS: usize = 80;
const MAX_TOOL_OUTPUT_BYTES: usize = 64 * 1024;
const MAX_HTTP_ERROR_BODY_BYTES: usize = 64 * 1024;
const MAX_TOKEN_BODY_BYTES: usize = 64 * 1024;
const MAX_READ_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_LIST_ENTRIES: usize = 500;
const MAX_GREP_MATCHES: usize = 200;
const HTTP_TIMEOUT: Duration = Duration::from_secs(300);
const TOKEN_REFRESH_MARGIN: Duration = Duration::from_secs(60);

pub use crate::bridge_extras::LaunchEnvelope;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VendorKind {
    Google,
    Vertex,
}

impl VendorKind {
    fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "google" => Ok(Self::Google),
            "vertex" => Ok(Self::Vertex),
            other => Err(format!("Unsupported Gemini vendor: {other}")),
        }
    }
}

#[derive(Debug, Clone)]
struct CliArgs {
    model: String,
    vendor: VendorKind,
    base_url: String,
    access: Access,
    offline_commands: bool,
    effort: Option<String>,
    resume: Option<String>,
    lease: Option<PathBuf>,
    sessions_dir: PathBuf,
    key_file: Option<PathBuf>,
}

/// Strips any leading `google/` or `models/` prefix cleanly.
pub fn normalize_model_id(model: &str) -> String {
    let mut current = model.trim();
    loop {
        if let Some(rest) = current.strip_prefix("google/") {
            current = rest;
        } else if let Some(rest) = current.strip_prefix("models/") {
            current = rest;
        } else if let Some(rest) = current.strip_prefix("publishers/google/models/") {
            current = rest;
        } else {
            break;
        }
    }
    current.to_owned()
}

/// Validates a normalized Gemini model ID before interpolating it into an API URL path segment.
pub fn valid_model_id(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= 128
        && !model.starts_with('.')
        && !model.contains("..")
        && model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Maps a model’s supported effort to Gemini `generationConfig.thinkingConfig`.
/// Gemini 2.5 uses `thinkingBudget`; Gemini 3+ and newer models use `thinkingLevel`.
pub fn thinking_config(model: &str, effort: Option<&str>) -> Option<Value> {
    let effort = effort?.trim().to_ascii_lowercase();
    let clean = normalize_model_id(model).to_ascii_lowercase();
    if clean.contains("2.5") {
        let budget = match effort.as_str() {
            "low" => 1024,
            "medium" => 8192,
            "high" => 24576,
            _ => return None,
        };
        Some(json!({
            "includeThoughts": true,
            "thinkingBudget": budget,
        }))
    } else {
        let level = match effort.as_str() {
            "minimal" => "MINIMAL",
            "low" => "LOW",
            "medium" => "MEDIUM",
            "high" => "HIGH",
            "xhigh" => "XHIGH",
            _ => return None,
        };
        Some(json!({
            "includeThoughts": true,
            "thinkingLevel": level,
        }))
    }
}

fn parse_args(args: &[String]) -> Result<CliArgs, String> {
    let mut it = args.iter();
    let mut model = None;
    let mut vendor = VendorKind::Google;
    let mut base_url = None;
    let mut access = Access::ReadOnly;
    let mut offline_commands = false;
    let mut effort = None;
    let mut resume = None;
    let mut lease = None;
    let mut sessions_dir = None;
    let mut key_file = None;

    while let Some(flag) = it.next() {
        let mut next_val = || {
            it.next()
                .cloned()
                .ok_or_else(|| format!("Missing value for {flag}"))
        };
        match flag.as_str() {
            "--model" => model = Some(normalize_model_id(&next_val()?)),
            "--vendor" => vendor = VendorKind::parse(&next_val()?)?,
            "--base-url" => base_url = Some(next_val()?),
            "--access" => {
                let raw = next_val()?;
                access =
                    Access::parse(&raw).ok_or_else(|| format!("Invalid access level: {raw}"))?;
            }
            "--offline-commands" => offline_commands = true,
            "--effort" => {
                let val = next_val()?;
                if !val.trim().is_empty() {
                    effort = Some(val.trim().to_owned());
                }
            }
            "--resume" => {
                let id = next_val()?;
                if !crate::runner::valid_session_id(&id) {
                    return Err("Invalid native session ID".into());
                }
                resume = Some(id);
            }
            "--lease" => lease = Some(PathBuf::from(next_val()?)),
            "--sessions-dir" => sessions_dir = Some(PathBuf::from(next_val()?)),
            "--key-file" => key_file = Some(PathBuf::from(next_val()?)),
            other => return Err(format!("Unexpected gemini-bridge flag: {other}")),
        }
    }

    let model = model
        .filter(|m| !m.is_empty())
        .ok_or("Missing required --model flag")?;
    if !valid_model_id(&model) {
        return Err("Invalid Gemini model ID".into());
    }
    let default_base = match vendor {
        VendorKind::Google => DEFAULT_GOOGLE_BASE_URL,
        VendorKind::Vertex => DEFAULT_VERTEX_BASE_URL,
    };
    let base_url = base_url
        .map(|u| u.trim().trim_end_matches('/').to_owned())
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| default_base.to_owned());
    let sessions_dir =
        sessions_dir.unwrap_or_else(|| std::env::temp_dir().join(".genmubot-gemini-sessions"));

    Ok(CliArgs {
        model,
        vendor,
        base_url,
        access,
        offline_commands,
        effort,
        resume,
        lease,
        sessions_dir,
        key_file,
    })
}

#[derive(Debug, PartialEq, Eq)]
pub enum TokenExchangeError {
    AuthRejected(u16),
    Network(String),
    InvalidResponse,
}

#[derive(Clone)]
pub struct ServiceAccount {
    project_id: String,
    client_email: String,
    private_key_der: Vec<u8>,
    private_key_pem: String,
    token_uri: String,
    location: String,
}

impl Drop for ServiceAccount {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.private_key_der);
        zeroize_string(&mut self.private_key_pem);
    }
}

#[derive(Deserialize)]
struct RawServiceAccount {
    #[serde(rename = "type")]
    account_type: Option<String>,
    project_id: Option<String>,
    client_email: Option<String>,
    private_key: Option<String>,
    token_uri: Option<String>,
    location: Option<String>,
}

fn valid_gcp_project_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value != "."
        && value != ".."
        && !value.contains("..")
        && !value.starts_with('.')
        && !value.ends_with('.')
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':' | b'.'))
}

/// Validates a Vertex AI location as a strict lowercase DNS label (`[a-z0-9][a-z0-9-]{0,61}[a-z0-9]` or single `[a-z0-9]`).
fn valid_gcp_location(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 63 {
        return false;
    }
    let is_alnum = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    is_alnum(bytes[0])
        && is_alnum(bytes[bytes.len() - 1])
        && bytes.iter().all(|&b| is_alnum(b) || b == b'-')
}

fn valid_token_uri(uri: &str, allow_loopback: bool) -> bool {
    let Ok(parsed) = reqwest::Url::parse(uri) else {
        return false;
    };
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return false;
    }
    if ALLOWED_TOKEN_URIS.contains(&parsed.as_str()) {
        return true;
    }
    allow_loopback
        && parsed.scheme() == "http"
        && matches!(parsed.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
}

fn decode_pkcs8_pem(pem: &str) -> Result<Vec<u8>, String> {
    let der = decode_pkcs8_pem_bytes(pem).map_err(str::to_owned)?;
    signature::RsaKeyPair::from_pkcs8(&der).map_err(|_| "Invalid RSA PKCS#8 private key")?;
    Ok(der)
}

impl ServiceAccount {
    pub fn parse(raw: &str) -> Result<Self, String> {
        Self::parse_with_options(raw, cfg!(test))
    }

    fn parse_with_options(raw: &str, allow_loopback: bool) -> Result<Self, String> {
        let parsed: RawServiceAccount =
            serde_json::from_str(raw.trim()).map_err(|_| "Invalid service account JSON")?;
        if parsed.account_type.as_deref() != Some("service_account") {
            return Err("Service account JSON type must be service_account".into());
        }
        let project_id = parsed
            .project_id
            .map(|s| s.trim().to_owned())
            .filter(|s| valid_gcp_project_id(s))
            .ok_or("Missing or invalid project_id in service account JSON")?;
        let client_email = parsed
            .client_email
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty() && s.contains('@') && !s.chars().any(char::is_control))
            .ok_or("Missing or invalid client_email in service account JSON")?;
        let private_key = parsed
            .private_key
            .ok_or("Missing private_key in service account JSON")?;
        let private_key_der = decode_pkcs8_pem(&private_key)?;
        let token_uri = parsed
            .token_uri
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_TOKEN_URI.to_owned());
        if !valid_token_uri(&token_uri, allow_loopback) {
            return Err("token_uri must be an official Google OAuth2 endpoint".into());
        }
        let location = parsed
            .location
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "global".to_owned());
        if !valid_gcp_location(&location) {
            return Err("Invalid location in service account JSON".into());
        }
        Ok(Self {
            project_id,
            client_email,
            private_key_der,
            private_key_pem: private_key,
            token_uri,
            location,
        })
    }

    #[cfg(test)]
    pub fn project_id(&self) -> &str {
        &self.project_id
    }

    #[cfg(test)]
    pub fn location(&self) -> &str {
        &self.location
    }

    pub fn sign_jwt(&self, now_secs: u64) -> Result<String, String> {
        let key_pair = signature::RsaKeyPair::from_pkcs8(&self.private_key_der)
            .map_err(|_| "Failed to load RSA PKCS#8 key")?;
        let header = json!({"alg": "RS256", "typ": "JWT"});
        let claims = json!({
            "iss": self.client_email,
            "scope": CLOUD_PLATFORM_SCOPE,
            "aud": self.token_uri,
            "iat": now_secs.saturating_sub(30),
            "exp": now_secs.saturating_add(3600),
        });
        let header_b64 = URL_SAFE_NO_PAD.encode(header.to_string().as_bytes());
        let claims_b64 = URL_SAFE_NO_PAD.encode(claims.to_string().as_bytes());
        let signing_input = format!("{header_b64}.{claims_b64}");
        let rng = SystemRandom::new();
        let mut sig = vec![0u8; key_pair.public().modulus_len()];
        key_pair
            .sign(
                &signature::RSA_PKCS1_SHA256,
                &rng,
                signing_input.as_bytes(),
                &mut sig,
            )
            .map_err(|_| "Failed to sign RS256 JWT")?;
        let sig_b64 = URL_SAFE_NO_PAD.encode(&sig);
        Ok(format!("{signing_input}.{sig_b64}"))
    }

    pub async fn exchange_token(
        &self,
        client: &reqwest::Client,
    ) -> Result<(String, u64), TokenExchangeError> {
        let (token, expires_in, _jwt) = self.exchange_token_with_jwt(client).await?;
        Ok((token, expires_in))
    }

    async fn exchange_token_with_jwt(
        &self,
        client: &reqwest::Client,
    ) -> Result<(String, u64, String), TokenExchangeError> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let jwt = self
            .sign_jwt(now)
            .map_err(|_| TokenExchangeError::InvalidResponse)?;
        let resp = client
            .post(&self.token_uri)
            .timeout(Duration::from_secs(15))
            .form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
                ("assertion", jwt.as_str()),
            ])
            .send()
            .await
            .map_err(|e| TokenExchangeError::Network(classify_reqwest_error(&e)))?;
        let status = resp.status().as_u16();
        if matches!(status, 400 | 401 | 403) {
            return Err(TokenExchangeError::AuthRejected(status));
        }
        if !resp.status().is_success() {
            return Err(TokenExchangeError::Network(format!("HTTP {status}")));
        }
        let body_bytes = read_response_capped(resp, MAX_TOKEN_BODY_BYTES + 1)
            .await
            .map_err(|_| TokenExchangeError::InvalidResponse)?;
        if body_bytes.len() > MAX_TOKEN_BODY_BYTES {
            return Err(TokenExchangeError::InvalidResponse);
        }
        let body: Value =
            serde_json::from_slice(&body_bytes).map_err(|_| TokenExchangeError::InvalidResponse)?;
        let token = body["access_token"]
            .as_str()
            .filter(|t| !t.is_empty())
            .ok_or(TokenExchangeError::InvalidResponse)?
            .to_owned();
        let expires_in = body["expires_in"].as_u64().unwrap_or(3600);
        Ok((token, expires_in, jwt))
    }

    pub fn models_endpoint(&self, base_override: Option<&str>) -> String {
        #[cfg(test)]
        if let Some(base) = base_override.filter(|b| is_local_http(b)) {
            return format!(
                "{}/projects/{}/locations/{}/publishers/google/models",
                base.trim_end_matches('/'),
                self.project_id,
                self.location
            );
        }
        #[cfg(not(test))]
        let _ = base_override;
        let host = if self.location == "global" {
            "https://aiplatform.googleapis.com".to_owned()
        } else {
            format!("https://{}-aiplatform.googleapis.com", self.location)
        };
        format!(
            "{host}/v1/projects/{}/locations/{}/publishers/google/models",
            self.project_id, self.location
        )
    }
}

#[cfg(test)]
fn is_local_http(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|u| {
        u.scheme() == "http" && matches!(u.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
    })
}

enum AuthMode {
    ApiKey(String),
    ServiceAccount {
        account: ServiceAccount,
        cached: Option<(String, Instant)>,
        last_jwt: Option<String>,
    },
}

impl Drop for AuthMode {
    fn drop(&mut self) {
        match self {
            AuthMode::ApiKey(key) => zeroize_string(key),
            AuthMode::ServiceAccount {
                cached, last_jwt, ..
            } => {
                if let Some((token, _)) = cached.as_mut() {
                    zeroize_string(token);
                }
                if let Some(jwt) = last_jwt.as_mut() {
                    zeroize_string(jwt);
                }
            }
        }
    }
}

struct AuthState {
    vendor: VendorKind,
    base_url: String,
    mode: AuthMode,
}

impl AuthState {
    fn new(vendor: VendorKind, base_url: String, credential: String) -> Result<Self, String> {
        let cred = SecretString(credential);
        let trimmed = cred.0.trim();
        if trimmed.is_empty() {
            return Err("Missing Gemini API credential".into());
        }
        let mode = if vendor == VendorKind::Vertex && trimmed.starts_with('{') {
            AuthMode::ServiceAccount {
                account: ServiceAccount::parse(trimmed)?,
                cached: None,
                last_jwt: None,
            }
        } else {
            AuthMode::ApiKey(trimmed.to_owned())
        };
        Ok(Self {
            vendor,
            base_url,
            mode,
        })
    }

    fn secrets_to_scrub(&self) -> Vec<String> {
        let mut secrets = match &self.mode {
            AuthMode::ApiKey(key) if !key.is_empty() => vec![key.clone()],
            AuthMode::ServiceAccount {
                account,
                cached,
                last_jwt,
            } => {
                let mut secrets = Vec::new();
                if let Some((token, _)) = cached {
                    if !token.is_empty() {
                        secrets.push(token.clone());
                    }
                }
                if let Some(jwt) = last_jwt {
                    if !jwt.is_empty() {
                        secrets.push(jwt.clone());
                    }
                }
                if !account.private_key_pem.is_empty() {
                    secrets.push(account.private_key_pem.clone());
                }
                secrets
            }
            _ => Vec::new(),
        };
        for secret in crate::bridge_extras::web_search_secret_values() {
            if !secrets.contains(&secret) {
                secrets.push(secret);
            }
        }
        secrets
    }

    fn stream_endpoint(&self, model: &str) -> Result<String, String> {
        let model = normalize_model_id(model);
        if !valid_model_id(&model) {
            return Err("Invalid Gemini model ID".into());
        }
        let base = self.base_url.trim_end_matches('/');
        Ok(match (&self.vendor, &self.mode) {
            (VendorKind::Google, _) => {
                format!("{base}/models/{model}:streamGenerateContent?alt=sse")
            }
            (VendorKind::Vertex, AuthMode::ServiceAccount { account, .. }) => {
                let models_base = account.models_endpoint(Some(base));
                format!("{models_base}/{model}:streamGenerateContent?alt=sse")
            }
            (VendorKind::Vertex, AuthMode::ApiKey(_)) => {
                format!("{base}/publishers/google/models/{model}:streamGenerateContent?alt=sse")
            }
        })
    }

    async fn auth_header(
        &mut self,
        client: &reqwest::Client,
    ) -> Result<(&'static str, String), (u16, String)> {
        match &mut self.mode {
            AuthMode::ApiKey(key) => Ok(("x-goog-api-key", key.clone())),
            AuthMode::ServiceAccount {
                account,
                cached,
                last_jwt,
            } => {
                if let Some((token, expires_at)) = cached.as_ref() {
                    if Instant::now() + TOKEN_REFRESH_MARGIN < *expires_at {
                        return Ok(("authorization", format!("Bearer {token}")));
                    }
                }
                let (token, expires_in, jwt) = account
                    .exchange_token_with_jwt(client)
                    .await
                    .map_err(|err| match err {
                        TokenExchangeError::AuthRejected(status) => (
                            if status == 400 { 401 } else { status },
                            "Service account authentication failed".to_owned(),
                        ),
                        TokenExchangeError::Network(msg) => (502, msg),
                        TokenExchangeError::InvalidResponse => {
                            (502, "Invalid OAuth2 token response".to_owned())
                        }
                    })?;
                if let Some(prev) = last_jwt.as_mut() {
                    zeroize_string(prev);
                }
                *last_jwt = Some(jwt);
                let expires_at = Instant::now() + Duration::from_secs(expires_in.max(60));
                if let Some((prev, _)) = cached.as_mut() {
                    zeroize_string(prev);
                }
                *cached = Some((token.clone(), expires_at));
                Ok(("authorization", format!("Bearer {token}")))
            }
        }
    }
}

/// Sanitizes an arbitrary JSON Schema for Gemini `functionDeclarations.parameters`.
/// Strips unsupported keywords (`additionalProperties`, `$schema`, `default`, `const`, etc.)
/// without panicking on deeply nested or unusual JSON structures.
pub fn sanitize_gemini_schema(schema: &Value) -> Value {
    sanitize_schema_inner(schema, 0)
}

fn sanitize_schema_inner(schema: &Value, depth: usize) -> Value {
    if depth >= 32 {
        return json!({"type": "string"});
    }
    let Some(obj) = schema.as_object() else {
        return json!({"type": "object", "properties": {}});
    };
    let mut out = Map::new();

    // Handle JSON Schema `type` (string or union array like ["string", "null"]).
    let mut nullable = obj
        .get("nullable")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut resolved_type: Option<String> = None;
    if let Some(ty) = obj.get("type") {
        match ty {
            Value::String(s) => {
                let lower = s.to_ascii_lowercase();
                if matches!(
                    lower.as_str(),
                    "string" | "number" | "integer" | "boolean" | "array" | "object"
                ) {
                    resolved_type = Some(lower);
                }
            }
            Value::Array(arr) => {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        let lower = s.to_ascii_lowercase();
                        if lower == "null" {
                            nullable = true;
                        } else if resolved_type.is_none()
                            && matches!(
                                lower.as_str(),
                                "string" | "number" | "integer" | "boolean" | "array" | "object"
                            )
                        {
                            resolved_type = Some(lower);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    // Handle `const` by converting string constants to single-element `enum`.
    if let Some(const_val) = obj.get("const").and_then(Value::as_str) {
        if resolved_type.is_none() {
            resolved_type = Some("string".into());
        }
        if resolved_type.as_deref() == Some("string") {
            out.insert("enum".into(), json!([const_val]));
        }
    }

    if let Some(desc) = obj.get("description").and_then(Value::as_str) {
        out.insert("description".into(), json!(desc));
    }
    if let Some(title) = obj.get("title").and_then(Value::as_str) {
        out.insert("title".into(), json!(title));
    }
    if let Some(fmt) = obj.get("format").and_then(Value::as_str) {
        if matches!(
            fmt,
            "enum" | "date-time" | "int32" | "int64" | "float" | "double"
        ) {
            out.insert("format".into(), json!(fmt));
        }
    }
    if nullable {
        out.insert("nullable".into(), json!(true));
    }

    // Gemini only allows string enum values on string schemas.
    if !out.contains_key("enum") {
        if let Some(values) = obj.get("enum").and_then(Value::as_array) {
            let strings: Vec<Value> = values
                .iter()
                .filter_map(|v| v.as_str().map(|s| json!(s)))
                .collect();
            if !strings.is_empty() && strings.len() == values.len() {
                if resolved_type.is_none() {
                    resolved_type = Some("string".into());
                }
                if resolved_type.as_deref() == Some("string") {
                    out.insert("enum".into(), Value::Array(strings));
                }
            }
        }
    }

    // Numeric bounds
    for key in ["minimum", "maximum"] {
        if let Some(num) = obj.get(key).filter(|v| v.is_number()) {
            if matches!(resolved_type.as_deref(), Some("number" | "integer")) {
                out.insert(key.into(), num.clone());
            }
        }
    }

    // Array bounds & items
    if let Some(items) = obj.get("items") {
        if resolved_type.is_none() {
            resolved_type = Some("array".into());
        }
        if resolved_type.as_deref() == Some("array") {
            let sanitized_items = if items.is_object() {
                sanitize_schema_inner(items, depth + 1)
            } else {
                json!({"type": "string"})
            };
            out.insert("items".into(), sanitized_items);
        }
    }
    if resolved_type.as_deref() == Some("array") {
        if !out.contains_key("items") {
            out.insert("items".into(), json!({"type": "string"}));
        }
        for key in ["minItems", "maxItems"] {
            if let Some(n) = obj.get(key).and_then(Value::as_u64) {
                out.insert(key.into(), json!(n));
            }
        }
    }

    // Object properties & required
    if let Some(props) = obj.get("properties").and_then(Value::as_object) {
        if resolved_type.is_none() {
            resolved_type = Some("object".into());
        }
        if resolved_type.as_deref() == Some("object") && !props.is_empty() {
            let mut clean_props = Map::new();
            for (k, v) in props {
                clean_props.insert(k.clone(), sanitize_schema_inner(v, depth + 1));
            }
            if let Some(req) = obj.get("required").and_then(Value::as_array) {
                let valid_req: Vec<Value> = req
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|name| clean_props.contains_key(*name))
                    .map(|name| json!(name))
                    .collect();
                if !valid_req.is_empty() {
                    out.insert("required".into(), Value::Array(valid_req));
                }
            }
            out.insert("properties".into(), Value::Object(clean_props));
        }
    }

    // anyOf support (sanitized recursively, skipping empty/null-only branches)
    if resolved_type.is_none() {
        if let Some(branches) = obj.get("anyOf").and_then(Value::as_array) {
            let clean_branches: Vec<Value> = branches
                .iter()
                .filter(|b| b.get("type").and_then(Value::as_str) != Some("null"))
                .map(|b| sanitize_schema_inner(b, depth + 1))
                .collect();
            if clean_branches.len() == 1 {
                let mut single = clean_branches.into_iter().next().unwrap();
                if nullable {
                    if let Some(m) = single.as_object_mut() {
                        m.insert("nullable".into(), json!(true));
                    }
                }
                return single;
            } else if !clean_branches.is_empty() {
                out.insert("anyOf".into(), Value::Array(clean_branches));
                return Value::Object(out);
            }
        }
    }

    out.insert(
        "type".into(),
        json!(resolved_type.unwrap_or_else(|| "string".into())),
    );
    Value::Object(out)
}

#[cfg(test)]
fn builtin_tool_declarations(access: Access, offline_commands: bool) -> Vec<Value> {
    builtin_tool_declarations_with_options(access, offline_commands, 0)
}

fn builtin_tool_declarations_with_options(
    access: Access,
    offline_commands: bool,
    subagent_depth: u8,
) -> Vec<Value> {
    bridge_shared::builtin_tool_specs(
        access,
        offline_commands,
        subagent_depth,
        BuiltinSchemaStyle::Gemini,
    )
    .into_iter()
    .map(|spec| {
        json!({
            "name": spec.name,
            "description": spec.description,
            "parameters": spec.parameters,
        })
    })
    .collect()
}

/// Resolves a tool path strictly within `root` when `access != Access::Full`.
/// Prevents escaping `root` via `..`, absolute paths, Windows drive/UNC prefixes, `\`, or symlinks.
pub fn resolve_tool_path(
    root: &Path,
    raw: &str,
    access: Access,
    allow_missing_leaf: bool,
) -> Result<PathBuf, String> {
    bridge_shared::resolve_tool_path(root, raw, access, allow_missing_leaf)
}

#[cfg(test)]
fn tool_read_file(root: &Path, args: &Value, access: Access) -> Result<Value, String> {
    read_versioned(root, args, access, &Default::default())
}

fn read_versioned(
    root: &Path,
    args: &Value,
    access: Access,
    files: &crate::bridge_extras::FileVersions,
) -> Result<Value, String> {
    let outcome = bridge_shared::read_file_sync(
        root,
        access,
        args,
        files,
        ReadFileOpts {
            max_file_bytes: MAX_READ_FILE_BYTES as usize,
            max_scan_bytes: MAX_READ_FILE_BYTES as usize,
            max_output_bytes: MAX_TOOL_OUTPUT_BYTES,
            always_numbered: true,
            strict_plain_cap: true,
            scan_limit_label: "...[truncated at 4 MiB]",
        },
    )?;
    Ok(json!({
        "path": outcome.raw_path,
        "total_lines": outcome.total_lines,
        "content": outcome.content,
    }))
}

fn tool_list_files(root: &Path, args: &Value, access: Access) -> Result<Value, String> {
    let (entries, truncated) =
        bridge_shared::list_files_sync(root, access, args, 4, 8, MAX_LIST_ENTRIES, false, false)?;
    Ok(json!({
        "entries": entries,
        "truncated": truncated,
    }))
}

fn tool_grep_search(root: &Path, args: &Value, access: Access) -> Result<Value, String> {
    let (matches, truncated) = bridge_shared::grep_search_sync(
        root,
        access,
        args,
        GrepOpts {
            default_max_matches: 50,
            max_matches_cap: MAX_GREP_MATCHES,
            max_output_bytes: None,
            rel_to_workspace: true,
            clip_bytes: 512,
            skip_node_modules_target: false,
            skip_all_symlinks: false,
            strict_utf8: false,
        },
    )?;
    let matches: Vec<Value> = matches
        .into_iter()
        .map(|m| json!({ "file": m.file, "line": m.line, "text": m.text }))
        .collect();
    Ok(json!({
        "matches": matches,
        "truncated": truncated,
    }))
}

fn tool_write_file(
    root: &Path,
    args: &Value,
    access: Access,
    files: &crate::bridge_extras::FileVersions,
) -> Result<Value, String> {
    let (raw_path, bytes_written) = bridge_shared::write_file_sync(root, access, args, files)?;
    Ok(json!({
        "path": raw_path,
        "bytes_written": bytes_written,
    }))
}

fn tool_edit_file(
    root: &Path,
    args: &Value,
    access: Access,
    files: &crate::bridge_extras::FileVersions,
) -> Result<Value, String> {
    let (raw_path, replacements) = bridge_shared::edit_file_sync(root, access, args, files, false)?;
    Ok(json!({
        "path": raw_path,
        "replacements": replacements,
    }))
}

#[cfg(test)]
async fn tool_run_command(
    root: &Path,
    args: &Value,
    access: Access,
    offline_commands: bool,
) -> Result<Value, String> {
    tool_run_command_scrubbed(
        root,
        args,
        access,
        offline_commands,
        &[],
        &Default::default(),
    )
    .await
}

async fn tool_run_command_scrubbed(
    root: &Path,
    args: &Value,
    access: Access,
    offline_commands: bool,
    secrets: &[String],
    local: &crate::bridge_extras::WorkspaceTools,
) -> Result<Value, String> {
    use crate::bridge_extras::CommandReply;
    let output =
        match bridge_shared::run_command_raw(root, access, offline_commands, args, local, false)
            .await?
        {
            CommandReply::Finished(output) => output,
            CommandReply::State(info) => return Ok(info),
        };
    let stdout_raw = scrub_multiline(&String::from_utf8_lossy(&output.stdout), secrets);
    let stderr_raw = scrub_multiline(&String::from_utf8_lossy(&output.stderr), secrets);
    let stdout = crate::bridge_extras::compact_tool_output(&stdout_raw, MAX_TOOL_OUTPUT_BYTES);
    let stderr = crate::bridge_extras::compact_tool_output(&stderr_raw, MAX_TOOL_OUTPUT_BYTES / 2);
    Ok(json!({
        "exit_code": output.exit_code,
        "truncated": output.truncated || stdout_raw.len()>MAX_TOOL_OUTPUT_BYTES || stderr_raw.len()>MAX_TOOL_OUTPUT_BYTES/2,
        "stdout": stdout,
        "stderr": stderr,
    }))
}

#[derive(Default, Debug, Clone)]
struct UsageTotals {
    input_tokens: i64,
    output_tokens: i64,
    cache_read_input_tokens: i64,
}

impl BridgeUsage for UsageTotals {
    fn add_from(&mut self, other: &Self) {
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        self.cache_read_input_tokens = self
            .cache_read_input_tokens
            .saturating_add(other.cache_read_input_tokens);
    }

    fn to_json(&self) -> Value {
        json!({
            "input_tokens": self.input_tokens,
            "output_tokens": self.output_tokens,
            "cache_read_input_tokens": self.cache_read_input_tokens,
        })
    }
}

impl UsageTotals {
    fn add_metadata(&mut self, meta: &Value) {
        let prompt = meta["promptTokenCount"].as_i64().unwrap_or(0).max(0);
        let cached = meta["cachedContentTokenCount"]
            .as_i64()
            .unwrap_or(0)
            .clamp(0, prompt);
        let candidates = meta["candidatesTokenCount"].as_i64().unwrap_or(0).max(0);
        let thoughts = meta["thoughtsTokenCount"].as_i64().unwrap_or(0).max(0);
        let uncached_input = prompt - cached;
        self.input_tokens = self.input_tokens.saturating_add(uncached_input);
        self.cache_read_input_tokens = self.cache_read_input_tokens.saturating_add(cached);
        self.output_tokens = self
            .output_tokens
            .saturating_add(candidates.saturating_add(thoughts));
    }
}

#[derive(Debug, Clone)]
struct FunctionCall {
    id: String,
    name: String,
    args: Value,
}

#[derive(Default)]
struct SseAssembler {
    lines: SseLineBuffer,
    emitter: StreamBlockEmitter,
    thinking_text: String,
    answer_text: String,
    model_parts: Vec<Value>,
    function_calls: Vec<FunctionCall>,
    last_usage: Option<Value>,
    stream_error: Option<String>,
    block_reason: Option<String>,
    finish_reason: Option<String>,
    msg_id: String,
    done_marker: bool,
}

impl SseAssembler {
    fn new(msg_id: String) -> Self {
        Self {
            emitter: StreamBlockEmitter::with_message_id(msg_id.clone()),
            msg_id,
            ..Default::default()
        }
    }

    fn feed_bytes(&mut self, chunk: &[u8], out: &mut Vec<Value>) -> Result<(), String> {
        let mut lines = std::mem::take(&mut self.lines);
        let res = lines.feed_bytes(chunk, "SSE event line exceeded 4 MiB limit", |line| {
            self.process_line(line, out);
            Ok(())
        });
        self.lines = lines;
        res
    }

    fn finish_stream(&mut self, out: &mut Vec<Value>) {
        let mut lines = std::mem::take(&mut self.lines);
        let _ = lines.flush_remaining(|line| {
            self.process_line(line, out);
            Ok(())
        });
        self.lines = lines;
        self.emitter.push_finish(out);
    }

    fn emit_delta(&mut self, kind: &'static str, text: &str, out: &mut Vec<Value>) {
        self.emitter.push_delta(kind, text, true, out);
    }

    fn process_line(&mut self, text: &str, out: &mut Vec<Value>) {
        let Some(payload) = text.strip_prefix("data:") else {
            return;
        };
        let payload = payload.trim();
        if payload == "[DONE]" {
            self.done_marker = true;
            return;
        }
        if payload.is_empty() {
            return;
        }
        let Ok(chunk) = serde_json::from_str::<Value>(payload) else {
            return;
        };
        self.process_chunk(&chunk, out);
    }

    fn process_chunk(&mut self, chunk: &Value, out: &mut Vec<Value>) {
        if let Some(err_obj) = chunk.get("error").filter(|v| v.is_object()) {
            let code = err_obj["code"].as_i64();
            let msg = if invalid_api_key(err_obj) {
                "invalid_api_key"
            } else {
                err_obj["message"]
                    .as_str()
                    .or_else(|| err_obj["status"].as_str())
                    .unwrap_or("Upstream stream error")
            };
            self.stream_error = Some(match code {
                Some(c) => format!("API Error: {c} {msg}"),
                None => format!("API Error: 502 {msg}"),
            });
        }
        if let Some(reason) = chunk
            .pointer("/promptFeedback/blockReason")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && *s != "BLOCK_REASON_UNSPECIFIED")
        {
            self.block_reason = Some(reason.to_owned());
        }
        if let Some(reason) = chunk
            .pointer("/candidates/0/finishReason")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            self.finish_reason = Some(reason.to_owned());
        }
        if chunk["usageMetadata"].is_object() {
            self.last_usage = Some(chunk["usageMetadata"].clone());
        }
        let Some(parts) = chunk
            .pointer("/candidates/0/content/parts")
            .and_then(Value::as_array)
        else {
            return;
        };
        for part in parts {
            let sig = ["thoughtSignature", "thought_signature"]
                .into_iter()
                .find(|key| part.get(*key).is_some());

            if let Some(fc) = part.get("functionCall").and_then(Value::as_object) {
                let name = fc
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                if name.is_empty() {
                    continue;
                }
                let args = fc.get("args").cloned().unwrap_or_else(|| json!({}));
                let id = format!("{}-call-{}", self.msg_id, self.function_calls.len() + 1);
                self.function_calls.push(FunctionCall { id, name, args });
                // Preserve exact part verbatim (including thoughtSignature / thought_signature!).
                self.model_parts.push(part.clone());
                continue;
            }

            let is_thought = part["thought"] == true;
            if let Some(text) = part.get("text").and_then(Value::as_str) {
                if is_thought {
                    self.thinking_text.push_str(text);
                    self.emit_delta("thinking", text, out);
                } else {
                    self.answer_text.push_str(text);
                    self.emit_delta("text", text, out);
                }
                // A signature closes a part. Append in place so a long stream never
                // copies its entire accumulated answer for each incoming delta.
                if let Some(last) = self.model_parts.last_mut().filter(|last| {
                    last.get("functionCall").is_none()
                        && (last["thought"] == true) == is_thought
                        && last.get("thoughtSignature").is_none()
                        && last.get("thought_signature").is_none()
                }) {
                    if let Some(Value::String(existing)) = last.get_mut("text") {
                        existing.push_str(text);
                        if let Some(key) = sig {
                            last[key] = part[key].clone();
                        }
                        continue;
                    }
                }
                self.model_parts.push(part.clone());
            } else if sig.is_some() {
                // Standalone thoughtSignature part: preserve verbatim in model history!
                self.model_parts.push(part.clone());
            }
        }
    }
}

fn emit_json(value: &Value) -> std::io::Result<()> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{value}")?;
    out.flush()
}

fn scrub_multiline(text: &str, secrets: &[String]) -> String {
    scrub_with_secrets(text, "", secrets)
}

fn scrub_error(text: &str, secrets: &[String]) -> String {
    scrub_single_line_error(text, secrets, 300)
}

pub(crate) fn invalid_api_key(error: &Value) -> bool {
    error["details"]
        .as_array()
        .is_some_and(|details| details.iter().any(|d| d["reason"] == "API_KEY_INVALID"))
}

fn extract_api_error_message(body: &str, secrets: &[String]) -> String {
    let parsed = serde_json::from_str::<Value>(body).unwrap_or_default();
    let error = &parsed.get(0).unwrap_or(&parsed)["error"];
    if invalid_api_key(error) {
        return "invalid_api_key".into();
    }
    scrub_error(error["message"].as_str().unwrap_or(body), secrets)
}

fn load_session(dir: &Path, id: &str) -> Result<Vec<Value>, String> {
    let contents: Vec<Value> = crate::bridge_extras::read_session(dir, id)?;
    if contents.is_empty()
        || contents.iter().any(|turn| {
            !matches!(turn["role"].as_str(), Some("user" | "model"))
                || !turn["parts"]
                    .as_array()
                    .is_some_and(|parts| !parts.is_empty())
        })
    {
        return Err(crate::bridge_extras::NO_HISTORY.into());
    }
    Ok(contents)
}

fn strip_inline_data_for_persistence(contents: &mut [Value]) {
    for turn in contents.iter_mut() {
        let Some(parts) = turn.get_mut("parts").and_then(Value::as_array_mut) else {
            continue;
        };
        for part in parts.iter_mut() {
            let mime = part
                .get("inlineData")
                .or_else(|| part.get("inline_data"))
                .and_then(|inline| {
                    inline
                        .get("mimeType")
                        .or_else(|| inline.get("mime_type"))
                        .and_then(Value::as_str)
                        .or(Some("application/octet-stream"))
                })
                .map(str::to_owned);
            if let Some(mime) = mime {
                *part = json!({"text": format!("[attached file: {mime}]")});
            }
        }
    }
}

fn build_user_content(workspace_root: &Path, prompt: &str) -> Value {
    let (user, _, loaded) = crate::bridge_extras::prepare_attachments(workspace_root, prompt);
    let mut parts = vec![json!({"text": user})];
    parts.extend(crate::bridge_extras::gemini_attachment_parts(&loaded));
    json!({
        "role": "user",
        "parts": parts,
    })
}

fn entry_first_text(entry: &Value) -> Option<&str> {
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

fn is_plain_user_turn(entry: &Value) -> bool {
    if entry["role"] != "user" {
        return false;
    }
    let has_func_resp = entry["parts"]
        .as_array()
        .is_some_and(|parts| parts.iter().any(|p| p.get("functionResponse").is_some()));
    !has_func_resp
}

fn is_compacted_summary_entry(entry: &Value) -> bool {
    entry["role"] == "user"
        && entry_first_text(entry).is_some_and(|t| t.starts_with(COMPACT_SUMMARY_PREFIX))
}

fn is_tool_steps_summary_entry(entry: &Value) -> bool {
    entry["role"] == "model"
        && entry_first_text(entry).is_some_and(|t| t.starts_with(COMPACT_STEP_SUMMARY_PREFIX))
}

fn is_tool_steps_continue_entry(entry: &Value) -> bool {
    entry["role"] == "user" && entry_first_text(entry) == Some(COMPACT_STEPS_CONTINUE)
}

fn is_real_user_turn(entry: &Value) -> bool {
    is_plain_user_turn(entry) && !is_tool_steps_continue_entry(entry)
}

// Completed turns have separate user/model summaries. Active tool steps stay in entry order.
fn append_gemini_entries(entries: &[Value], summary: &mut String, mut model: Option<&mut String>) {
    use std::fmt::Write;
    for entry in entries {
        if is_tool_steps_continue_entry(entry) {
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
                    texts.push(crate::bridge_extras::compact_tool_output(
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
                        progress::observation(summary, &result.to_string());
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

fn latest_plan(entries: &[Value]) -> Option<Value> {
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

fn summarize_gemini_prefix(prefix: &[Value]) -> (String, String) {
    let (prev_user, prev_model, entries) = match prefix {
        [user, model, rest @ ..] if is_compacted_summary_entry(user) => {
            (entry_first_text(user), entry_first_text(model), rest)
        }
        _ => (None, None, prefix),
    };
    let (mut user, mut model) = start_conversation_summary(prev_user, prev_model);
    append_gemini_entries(entries, &mut user, Some(&mut model));
    progress::pin_plan(&mut model, latest_plan(entries));
    finish_conversation_summary(user, model)
}

fn summarize_gemini_tool_steps(entries: &[Value], existing_summary: Option<&str>) -> String {
    let mut summary = start_summary(COMPACT_STEP_SUMMARY_PREFIX, existing_summary);
    append_gemini_entries(entries, &mut summary, None);
    progress::pin_plan(&mut summary, latest_plan(entries));
    finish_summary(
        summary,
        COMPACT_STEP_SUMMARY_PREFIX,
        COMPACT_SUMMARY_MAX_BYTES,
    )
}

/// Automatic in-loop context window compaction for Gemini `contents`.
/// Preserves valid alternating user/model roles, `functionCall`/`functionResponse` pairing,
/// and the active user turn prompt/instructions/attachments verbatim.
/// Returns `true` if any compaction occurred.
#[cfg(test)]
fn compact_gemini_contents_for_budget(contents: &mut Vec<Value>, budget_tokens: u64) -> bool {
    compact_gemini_contents_inner(contents, budget_tokens, 0, false)
}

/// Aggressive single-shot compaction triggered reactively on HTTP 400 context-length errors.
fn compact_gemini_contents_emergency(contents: &mut Vec<Value>) -> bool {
    compact_gemini_contents_inner(contents, 0, 0, true)
}

fn compact_gemini_contents_inner(
    contents: &mut Vec<Value>,
    budget_tokens: u64,
    declaration_bytes: usize,
    emergency: bool,
) -> bool {
    if contents.is_empty()
        || !bridge_shared::should_start_compaction(
            declaration_bytes.saturating_add(crate::bridge_extras::json_entries_bytes(contents)),
            budget_tokens,
            emergency,
        )
    {
        return false;
    }

    let mut compacted = crate::memory::compact_notes(
        contents
            .iter_mut()
            .rev()
            .filter(|entry| is_real_user_turn(entry))
            .filter_map(|entry| match entry.pointer_mut("/parts/0/text")? {
                Value::String(s) => Some(s),
                _ => None,
            }),
    );
    let keep_tail = if emergency { 2 } else { 4 };

    // Pass 1: Compact older `functionResponse.response` payloads (> 600 bytes) while strictly
    // keeping the latest `keep_tail` entries verbatim.
    let compact_limit = contents.len().saturating_sub(keep_tail);
    for entry in &mut contents[..compact_limit] {
        let Some(parts) = entry.get_mut("parts").and_then(Value::as_array_mut) else {
            continue;
        };
        for part in parts {
            let Some(fr) = part
                .get_mut("functionResponse")
                .and_then(Value::as_object_mut)
            else {
                continue;
            };
            let Some(resp) = fr.get_mut("response") else {
                continue;
            };
            if resp.get("compacted").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let serialized = resp.to_string();
            if serialized.len() > COMPACT_TOOL_RESULT_THRESHOLD_BYTES {
                let orig_len = serialized.len();
                let excerpt = progress::excerpt(&serialized);
                *resp = json!({
                    "compacted": true,
                    "original_bytes": orig_len,
                    "excerpt": excerpt,
                });
                compacted = true;
            }
        }
    }

    // Pass 2: If still > 80% of budget (or in emergency recovery), fold completed older turns
    // first (Step 2A), and if still over budget, fold middle tool steps inside the active turn
    // (Step 2B) WITHOUT ever modifying or truncating the active user prompt (`contents[0]` in
    // single-turn loops, or `contents[active_turn_start]` in multi-turn sessions).
    let over_pass2 = |entries: &[Value]| -> bool {
        bridge_shared::exceeds_pass2_budget(
            declaration_bytes.saturating_add(crate::bridge_extras::json_entries_bytes(entries)),
            budget_tokens,
            emergency,
        )
    };

    if contents.len() <= keep_tail + 2 || !over_pass2(contents) {
        return compacted;
    }

    // Step 2A: Fold completed turns only when another real user turn exists.
    // Replacing an existing summary must absorb at least one more entry.
    let real_users: Vec<_> = (0..contents.len())
        .filter(|&i| is_real_user_turn(&contents[i]))
        .collect();
    if real_users.len() >= 2 {
        let min_split = if is_compacted_summary_entry(&contents[0]) {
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
            // A single turn must shrink meaningfully to justify replacement.
            if split > 2
                || crate::bridge_extras::json_entries_bytes(&replacement).saturating_add(256)
                    < crate::bridge_extras::json_entries_bytes(&contents[..split])
            {
                contents.splice(..split, replacement);
                compacted = true;
                if !over_pass2(contents) {
                    return true;
                }
            }
        }
    }

    // Step 2B: Keep the active prompt with its attachments and the latest paired tool steps.
    if !emergency && contents.len() <= 6 {
        return compacted;
    }
    let active = contents.iter().rposition(is_real_user_turn).unwrap_or(0);
    let start = active + 1;
    let (steps_start, previous) = match &contents[start..] {
        [summary, continuation, ..]
            if is_tool_steps_summary_entry(summary)
                && is_tool_steps_continue_entry(continuation) =>
        {
            (start + 2, entry_first_text(summary))
        }
        _ => (start, None),
    };
    // Require a new model/user pair, even when extending a previous summary.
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
            || crate::bridge_extras::json_entries_bytes(&replacement)
                < crate::bridge_extras::json_entries_bytes(&contents[start..split])
        {
            contents.splice(start..split, replacement);
            compacted = true;
        }
    }

    compacted
}

#[cfg(test)]
async fn execute_builtin_tool(
    workspace_root: &Path,
    name: &str,
    args: &Value,
    access: Access,
    offline_commands: bool,
) -> Result<Value, String> {
    execute_builtin_tool_scrubbed(
        workspace_root,
        name,
        args,
        access,
        offline_commands,
        &[],
        &Default::default(),
    )
    .await
}

async fn execute_builtin_tool_scrubbed(
    workspace_root: &Path,
    name: &str,
    args: &Value,
    access: Access,
    offline_commands: bool,
    secrets: &[String],
    local: &crate::bridge_extras::WorkspaceTools,
) -> Result<Value, String> {
    match name {
        "read_file" | "list_files" | "grep_search" => {
            let root = workspace_root.to_path_buf();
            let args = args.clone();
            let files = local.files.clone();
            let name_owned = name.to_owned();
            tokio::task::spawn_blocking(move || match name_owned.as_str() {
                "read_file" => read_versioned(&root, &args, access, &files),
                "list_files" => tool_list_files(&root, &args, access),
                _ => tool_grep_search(&root, &args, access),
            })
            .await
            .unwrap_or_else(|_| Err(format!("{name} task failed")))
        }
        "fetch_url" | "web_search" => {
            bridge_shared::run_web_tool(name, args, access, offline_commands)
                .await
                .map(|content| json!({"content": content}))
        }
        "write_file" => tool_write_file(workspace_root, args, access, &local.files),
        "edit_file" => tool_edit_file(workspace_root, args, access, &local.files),
        "run_command" => {
            tool_run_command_scrubbed(
                workspace_root,
                args,
                access,
                offline_commands,
                secrets,
                local,
            )
            .await
        }
        other => Err(format!("Unknown tool: {other}")),
    }
}

fn save_session(dir: &Path, session_id: &str, contents: &[Value]) -> Result<(), String> {
    use std::borrow::Cow;
    let tail = &contents[contents.len().saturating_sub(MAX_HISTORY_TURNS)..];
    let mut history = if let Some(start) = tail.iter().position(is_real_user_turn) {
        Cow::Borrowed(&tail[start..])
    } else {
        // A single long turn can exceed the whole window. Preserve its prompt
        // and latest tool pairs with the same compactor used for requests.
        let start = contents
            .iter()
            .rposition(is_real_user_turn)
            .ok_or(crate::bridge_extras::NO_HISTORY)?;
        let mut active = contents[start..].to_vec();
        compact_gemini_contents_emergency(&mut active);
        Cow::Owned(active)
    };
    if history.iter().any(|turn| {
        turn["parts"].as_array().is_some_and(|parts| {
            parts
                .iter()
                .any(|p| p.get("inlineData").is_some() || p.get("inline_data").is_some())
        })
    }) {
        strip_inline_data_for_persistence(history.to_mut());
    }
    crate::bridge_extras::persist_session(dir, session_id, &history)
}

fn build_request_body(
    contents: &[Value],
    declarations: &[Value],
    model: &str,
    effort: Option<&str>,
) -> Value {
    let mut body = json!({
        "contents": contents,
    });
    if !declarations.is_empty() {
        body["tools"] = json!([{
            "functionDeclarations": declarations,
        }]);
    }
    if let Some(thinking) = thinking_config(model, effort) {
        body["generationConfig"] = json!({
            "thinkingConfig": thinking,
        });
    }
    body
}

fn rejected_thinking(body: &str) -> bool {
    let Ok(parsed) = serde_json::from_str::<Value>(body) else {
        return false;
    };
    let error = &parsed["error"];
    if invalid_api_key(error) || error["status"] != "INVALID_ARGUMENT" {
        return false;
    }
    let message = error["message"]
        .as_str()
        .unwrap_or_default()
        .to_ascii_lowercase()
        .replace([' ', '_'], "");
    [
        "thinkingconfig",
        "thinkinglevel",
        "thinkingbudget",
        "includethoughts",
    ]
    .iter()
    .any(|field| message.contains(field))
}

async fn run_spawn_subagent(
    parent_cli: &CliArgs,
    workspace_root: &Path,
    auth: Arc<tokio::sync::Mutex<AuthState>>,
    client: Arc<reqwest::Client>,
    tasks: Vec<crate::bridge_extras::SubagentTask>,
) -> (Result<Value, String>, UsageTotals) {
    let sub_cli = CliArgs {
        model: parent_cli.model.clone(),
        vendor: parent_cli.vendor,
        base_url: parent_cli.base_url.clone(),
        access: Access::ReadOnly,
        offline_commands: parent_cli.offline_commands,
        effort: parent_cli.effort.clone(),
        resume: None,
        lease: None,
        sessions_dir: parent_cli.sessions_dir.clone(),
        key_file: None,
    };
    let secrets = auth.lock().await.secrets_to_scrub();
    let (report, all_failed, rolled_usage) = bridge_shared::fan_out_subagents(
        tasks,
        |prompt, usage_acc| {
            let cli_clone = sub_cli.clone();
            let ws = workspace_root.to_path_buf();
            let auth_clone = auth.clone();
            let client_clone = client.clone();
            async move {
                let mut noop = NoopEventSink;
                run_bridge_inner(
                    cli_clone,
                    prompt,
                    ws,
                    auth_clone,
                    client_clone,
                    None,
                    &mut noop,
                    1,
                    crate::bridge_extras::SUBAGENT_MAX_ITERATIONS,
                    false,
                    Some(usage_acc),
                )
                .await
            }
        },
        |total: &mut UsageTotals, sub| total.add_from(&sub),
        |text| scrub_multiline(text, &secrets),
    )
    .await;
    if all_failed {
        (Err(report), rolled_usage)
    } else {
        (Ok(json!({ "report": report })), rolled_usage)
    }
}

struct GeminiHistoryStep {
    model_parts: Vec<Value>,
    thinking_empty: bool,
    block_reason: Option<String>,
    finish_reason: Option<String>,
}

struct GeminiAdapter {
    cli: CliArgs,
    workspace_root: PathBuf,
    auth: Arc<tokio::sync::Mutex<AuthState>>,
    secrets: Vec<String>,
    client: Arc<reqwest::Client>,
    declarations: Vec<Value>,
    declaration_bytes: usize,
    mcp_client: Option<crate::tool_proxy::ProxyConfig>,
    mcp_tools: HashSet<String>,
    local: crate::bridge_extras::WorkspaceTools,
    contents: Vec<Value>,
    effort: Option<String>,
}

impl GeminiAdapter {
    fn format_outcome(
        &self,
        call_name: &str,
        mut outcome: Result<Value, String>,
        secrets: &[String],
        is_subagent: bool,
    ) -> AdapterToolReply<Value> {
        let (is_error, response_obj, display_content) = match &mut outcome {
            Ok(val) => {
                scrub_json_value(val, secrets);
                let serialized = val.to_string();
                let display =
                    crate::bridge_extras::compact_tool_output(&serialized, MAX_TOOL_OUTPUT_BYTES);
                let obj = if serialized.len() > MAX_TOOL_OUTPUT_BYTES {
                    json!({
                        "result": display,
                        "truncated": true,
                    })
                } else if val.is_object() {
                    val.take()
                } else {
                    json!({"result": val.take()})
                };
                (false, obj, display)
            }
            Err(err) => {
                let clean = if is_subagent {
                    crate::bridge_extras::compact_tool_output(
                        &scrub_multiline(err, secrets),
                        MAX_TOOL_OUTPUT_BYTES,
                    )
                } else {
                    scrub_error(err, secrets)
                };
                (true, json!({"error": clean}), clean)
            }
        };
        AdapterToolReply {
            display_content,
            is_error,
            record: json!({
                "functionResponse": {
                    "name": call_name,
                    "response": response_obj,
                }
            }),
        }
    }
}

impl ProviderAdapter for GeminiAdapter {
    type Usage = UsageTotals;
    type HistoryStep = GeminiHistoryStep;
    type ToolRecord = Value;
    type BatchReadOutput = Result<Value, String>;

    fn compact_for_budget(&mut self, budget_tokens: u64) {
        compact_gemini_contents_inner(
            &mut self.contents,
            budget_tokens,
            self.declaration_bytes,
            false,
        );
    }

    fn compact_emergency(&mut self) -> bool {
        compact_gemini_contents_emergency(&mut self.contents)
    }

    fn call_model<'a>(
        &'a mut self,
        iteration: usize,
        hint: Option<&'static str>,
        suppress_stream: bool,
        model_call: &'a mut ModelCall,
        sink: &'a mut dyn EventSink,
    ) -> bridge_shared::ModelStepFuture<'a, Self::Usage, Self::HistoryStep> {
        let msg_id = format!("gemini-{}", iteration + 1);
        Box::pin(async move {
            let assembler = loop {
                let (endpoint, auth_res) = {
                    let mut guard = self.auth.lock().await;
                    let ep = guard
                        .stream_endpoint(&self.cli.model)
                        .map_err(CallError::Other)?;
                    let hdr = guard.auth_header(&self.client).await;
                    self.secrets = guard.secrets_to_scrub();
                    (ep, hdr)
                };
                let (hdr_name, hdr_val) = match auth_res {
                    Ok(pair) => pair,
                    Err((status, msg)) => {
                        return Err(CallError::Other(format!(
                            "API Error: {status} {}",
                            scrub_error(&msg, &self.secrets)
                        )));
                    }
                };

                let mut body = build_request_body(
                    &self.contents,
                    &self.declarations,
                    &self.cli.model,
                    self.effort.as_deref(),
                );
                if let Some(h) = hint {
                    body["systemInstruction"] = json!({"parts":[{"text":h}]});
                }
                model_call.requests += 1;
                let mut resp = self
                    .client
                    .post(&endpoint)
                    .header(hdr_name, hdr_val)
                    .header(reqwest::header::ACCEPT, "text/event-stream")
                    .json(&body)
                    .send()
                    .await
                    .map_err(|err| {
                        CallError::Other(format!("API Error: 502 {}", classify_reqwest_error(&err)))
                    })?;

                let status = resp.status();
                if !status.is_success() {
                    let status_code = status.as_u16();
                    let retry_after = resp.headers().get(reqwest::header::RETRY_AFTER).cloned();
                    let err_bytes = read_response_capped(resp, MAX_HTTP_ERROR_BODY_BYTES)
                        .await
                        .unwrap_or_default();
                    let err_body = String::from_utf8_lossy(&err_bytes);
                    if status_code == 429
                        && model_call
                            .retry_rate_limit(retry_after.as_ref(), &err_body)
                            .await
                    {
                        continue;
                    }
                    if status_code == 400
                        && body["generationConfig"]["thinkingConfig"].is_object()
                        && rejected_thinking(&err_body)
                    {
                        self.effort = None;
                        continue;
                    }
                    let short = extract_api_error_message(&err_body, &self.secrets);
                    let err_text = if short.is_empty() {
                        format!("API Error: {status_code}")
                    } else {
                        format!("API Error: {status_code} {short}")
                    };
                    if status_code == 400
                        && crate::bridge_extras::is_context_length_error(&err_body)
                    {
                        return Err(CallError::ContextLength(err_text));
                    }
                    return Err(CallError::Other(err_text));
                }

                let mut assembler = SseAssembler::new(msg_id.clone());
                let mut events = Vec::new();
                let mut interrupted = false;
                loop {
                    events.clear();
                    let eof = match resp.chunk().await {
                        Ok(Some(bytes)) => {
                            if let Err(error) = assembler.feed_bytes(&bytes, &mut events) {
                                assembler.stream_error = Some(format!("API Error: 502 {error}"));
                            }
                            false
                        }
                        Ok(None) => {
                            assembler.finish_stream(&mut events);
                            true
                        }
                        Err(_) => {
                            interrupted = true;
                            break;
                        }
                    };
                    for event in &events {
                        sink.emit(event).await.map_err(CallError::Other)?;
                    }
                    if eof || assembler.done_marker || assembler.stream_error.is_some() {
                        break;
                    }
                }
                if let Some(reason) = assembler
                    .finish_reason
                    .as_deref()
                    .filter(|r| crate::bridge_extras::provider_aborted(r))
                {
                    assembler.stream_error = Some(format!(
                        "Gemini response stopped by upstream (finishReason: {reason})"
                    ));
                }
                if assembler.stream_error.is_none()
                    && assembler.block_reason.is_none()
                    && (interrupted
                        || (!assembler.done_marker
                            && assembler.finish_reason.is_none()
                            && assembler.last_usage.is_none()))
                {
                    if !suppress_stream {
                        return Err(CallError::Interrupted(
                            "API Error: incomplete model stream".into(),
                        ));
                    }
                    assembler.stream_error = Some("API Error: incomplete model stream".into());
                }
                break assembler;
            };

            let step_usage = assembler.last_usage.as_ref().map(|meta| {
                let mut one = UsageTotals::default();
                one.add_metadata(meta);
                one
            });

            if assembler.stream_error.is_some() {
                return Ok(AdapterStep {
                    step_usage,
                    stream_error: assembler.stream_error,
                    step_text: String::new(),
                    assistant_message: None,
                    history_step: GeminiHistoryStep {
                        model_parts: Vec::new(),
                        thinking_empty: true,
                        block_reason: None,
                        finish_reason: None,
                    },
                    tool_calls: Vec::new(),
                });
            }

            let mut content_blocks = Vec::new();
            if !assembler.thinking_text.is_empty() {
                content_blocks.push(json!({
                    "type": "thinking",
                    "thinking": assembler.thinking_text,
                }));
            }
            if !assembler.answer_text.is_empty() {
                content_blocks.push(json!({
                    "type": "text",
                    "text": assembler.answer_text,
                }));
            }
            let mut tool_calls = Vec::with_capacity(assembler.function_calls.len());
            for call in assembler.function_calls {
                let display_name = if self.mcp_tools.contains(&call.name) {
                    format!("mcp__genmubot__{}", call.name)
                } else {
                    call.name.clone()
                };
                content_blocks.push(json!({
                    "type": "tool_use",
                    "id": call.id,
                    "name": display_name,
                    "input": call.args,
                }));
                let malformed_error = (!call.args.is_object())
                    .then(|| format!("Arguments for tool '{}' must be a JSON object", call.name));
                tool_calls.push(AdapterToolCall {
                    id: call.id,
                    name: call.name,
                    input: call.args,
                    malformed_error,
                });
            }
            let assistant_message = (!content_blocks.is_empty()).then(|| {
                json!({
                    "id": msg_id,
                    "role": "assistant",
                    "content": content_blocks,
                })
            });

            Ok(AdapterStep {
                step_usage,
                stream_error: None,
                step_text: assembler.answer_text,
                assistant_message,
                history_step: GeminiHistoryStep {
                    model_parts: assembler.model_parts,
                    thinking_empty: assembler.thinking_text.is_empty(),
                    block_reason: assembler.block_reason,
                    finish_reason: assembler.finish_reason,
                },
                tool_calls,
            })
        })
    }

    fn format_call_error(&self, raw_err: &str) -> String {
        scrub_error(raw_err, &self.secrets)
    }

    fn check_final_turn(
        &self,
        step: &AdapterStep<Self::Usage, Self::HistoryStep>,
        final_text: &str,
    ) -> Result<(), (String, bool)> {
        if step.step_text.is_empty() && final_text.is_empty() {
            let reason_msg = if let Some(reason) = &step.history_step.block_reason {
                Some(format!("Response blocked by Gemini ({reason})"))
            } else if let Some(reason) = step
                .history_step
                .finish_reason
                .as_deref()
                .filter(|r| *r != "STOP")
            {
                Some(format!(
                    "Gemini stopped without a reply (finishReason: {reason})"
                ))
            } else if step.history_step.model_parts.is_empty() && step.history_step.thinking_empty {
                Some("Gemini returned an empty response".to_owned())
            } else {
                None
            };
            if let Some(err_text) = reason_msg {
                return Err((err_text, step.assistant_message.is_none()));
            }
        }
        Ok(())
    }

    fn record_final_step(&mut self, history_step: Self::HistoryStep) {
        if !history_step.model_parts.is_empty() {
            self.contents.push(json!({
                "role": "model",
                "parts": history_step.model_parts,
            }));
        }
    }

    fn can_batch_builtin_read(&self, call: &AdapterToolCall) -> Option<String> {
        (call.malformed_error.is_none() && !self.mcp_tools.contains(&call.name))
            .then(|| call.name.clone())
    }

    fn run_batch_builtin_read<'a>(
        &'a self,
        name: String,
        input: Value,
    ) -> LocalBoxFuture<'a, Self::BatchReadOutput> {
        Box::pin(async move {
            execute_builtin_tool_scrubbed(
                &self.workspace_root,
                &name,
                &input,
                self.cli.access,
                self.cli.offline_commands,
                &[],
                &self.local,
            )
            .await
        })
    }

    fn finish_batch_read(
        &self,
        call: &AdapterToolCall,
        raw: Self::BatchReadOutput,
    ) -> AdapterToolReply<Self::ToolRecord> {
        self.format_outcome(&call.name, raw, &self.secrets, false)
    }

    fn is_builtin_subagent(&self, name: &str) -> bool {
        name == "spawn_subagent" && !self.mcp_tools.contains(name)
    }

    fn format_malformed_or_quota_error(
        &self,
        call: &AdapterToolCall,
        err: String,
        is_subagent: bool,
    ) -> AdapterToolReply<Self::ToolRecord> {
        self.format_outcome(&call.name, Err(err), &self.secrets, is_subagent)
    }

    fn run_subagents<'a>(
        &'a mut self,
        call: &'a AdapterToolCall,
        tasks: Vec<crate::bridge_extras::SubagentTask>,
    ) -> LocalBoxFuture<'a, (AdapterToolReply<Self::ToolRecord>, Self::Usage)> {
        Box::pin(async move {
            let (res, sub_usage) = run_spawn_subagent(
                &self.cli,
                &self.workspace_root,
                self.auth.clone(),
                self.client.clone(),
                tasks,
            )
            .await;
            self.secrets = self.auth.lock().await.secrets_to_scrub();
            (
                self.format_outcome(&call.name, res, &self.secrets, true),
                sub_usage,
            )
        })
    }

    fn execute_tool<'a>(
        &'a self,
        call: &'a AdapterToolCall,
    ) -> LocalBoxFuture<'a, AdapterToolReply<Self::ToolRecord>> {
        Box::pin(async move {
            let outcome = if self.mcp_tools.contains(&call.name) {
                if let Some(proxy) = &self.mcp_client {
                    proxy.call(&call.name, call.input.clone()).await
                } else {
                    Err("MCP tool proxy unavailable".into())
                }
            } else {
                execute_builtin_tool_scrubbed(
                    &self.workspace_root,
                    &call.name,
                    &call.input,
                    self.cli.access,
                    self.cli.offline_commands,
                    &self.secrets,
                    &self.local,
                )
                .await
            };
            self.format_outcome(&call.name, outcome, &self.secrets, false)
        })
    }

    fn is_builtin_for_progress(&self, name: &str) -> bool {
        !self.mcp_tools.contains(name)
    }

    fn record_tool_step(
        &mut self,
        history_step: Self::HistoryStep,
        records: Vec<Self::ToolRecord>,
    ) {
        if !history_step.model_parts.is_empty() {
            self.contents.push(json!({
                "role": "model",
                "parts": history_step.model_parts,
            }));
        }
        self.contents.push(json!({
            "role": "user",
            "parts": records,
        }));
    }

    fn user_tool_results_message(&self, result_blocks: Vec<Value>) -> Value {
        json!({
            "role": "user",
            "content": result_blocks,
        })
    }

    fn save_session_opt(&self, session_id: &str) -> Option<Result<(), String>> {
        Some(save_session(
            &self.cli.sessions_dir,
            session_id,
            &self.contents,
        ))
    }

    fn try_follow_up<'a>(
        &'a mut self,
        session_id: &'a str,
    ) -> LocalBoxFuture<'a, Result<bool, String>> {
        let sessions_dir = self.cli.sessions_dir.clone();
        Box::pin(async move {
            progress::follow_up(
                self.mcp_client.as_ref(),
                &mut self.contents,
                |text| json!({"role":"user","parts":[{"text":text}]}),
                |history| save_session(&sessions_dir, session_id, history),
            )
            .await
        })
    }

    fn scrub_final_text(&self, text: &str) -> String {
        scrub_multiline(text, &self.secrets)
    }

    fn max_turns_error(&self, max_iterations: usize, scrubbed_final: &str) -> (String, String) {
        let err = format!("Reached maximum tool-call iterations ({max_iterations})");
        let event_result = if scrubbed_final.is_empty() {
            err.clone()
        } else {
            scrubbed_final.to_owned()
        };
        (event_result, err)
    }
}

async fn run_bridge(
    cli: CliArgs,
    prompt: String,
    workspace_root: PathBuf,
    credential: String,
    lease_config: Option<crate::tool_proxy::ProxyConfig>,
    emit: &mut dyn FnMut(&Value) -> std::io::Result<()>,
) -> Result<(), String> {
    let mut cred = SecretString(credential);
    if !valid_model_id(&cli.model) {
        return Err("Invalid Gemini model ID".into());
    }
    let auth = Arc::new(tokio::sync::Mutex::new(AuthState::new(
        cli.vendor,
        cli.base_url.clone(),
        std::mem::take(&mut cred.0),
    )?));
    let client = Arc::new(
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(HTTP_TIMEOUT)
            .build()
            .map_err(|_| "Failed to create HTTP client".to_owned())?,
    );
    let mut sink = FnEventSink(emit);
    run_bridge_inner(
        cli,
        prompt,
        workspace_root,
        auth,
        client,
        lease_config,
        &mut sink,
        0,
        MAX_ITERATIONS,
        true,
        None,
    )
    .await
    .map(|_| ())
}

#[allow(clippy::too_many_arguments)]
fn run_bridge_inner<'a>(
    cli: CliArgs,
    prompt: String,
    workspace_root: PathBuf,
    auth: Arc<tokio::sync::Mutex<AuthState>>,
    client: Arc<reqwest::Client>,
    lease_config: Option<crate::tool_proxy::ProxyConfig>,
    sink: &'a mut dyn EventSink,
    subagent_depth: u8,
    max_iterations: usize,
    persist_session: bool,
    usage_acc: Option<Arc<Mutex<UsageTotals>>>,
) -> LocalBoxFuture<'a, Result<String, String>> {
    Box::pin(async move {
        if !valid_model_id(&cli.model) {
            return Err("Invalid Gemini model ID".into());
        }

        let session_id = cli
            .resume
            .clone()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let mut contents = if persist_session && cli.resume.is_some() {
            load_session(&cli.sessions_dir, &session_id)?
        } else {
            Vec::new()
        };

        let mut declarations = builtin_tool_declarations_with_options(
            cli.access,
            cli.offline_commands,
            subagent_depth,
        );
        let mut declared_names: HashSet<String> = declarations
            .iter()
            .filter_map(|d| d["name"].as_str().map(str::to_owned))
            .collect();
        let mut mcp_tools: HashSet<String> = HashSet::new();
        let (mcp_client, raw_mcp_tools, can_follow_up) = resolve_mcp_lease(
            subagent_depth,
            lease_config,
            cli.lease.as_deref(),
            Some("gemini-bridge"),
        )
        .await;

        for tool in raw_mcp_tools {
            let Some(name) = tool["name"].as_str().filter(|n| !n.is_empty()) else {
                continue;
            };
            if !declared_names.insert(name.to_owned()) {
                continue;
            }
            let description = tool["description"].as_str().unwrap_or("");
            let raw_schema = tool.get("inputSchema").or_else(|| tool.get("parameters"));
            let mut decl = json!({
                "name": name,
                "description": description,
            });
            if let Some(schema) = raw_schema {
                let sanitized = sanitize_gemini_schema(schema);
                let has_props = sanitized
                    .get("properties")
                    .and_then(Value::as_object)
                    .is_some_and(|p| !p.is_empty());
                if has_props {
                    // MCP inputs can contain open maps (e.g. connector arguments or table rows).
                    // Gemini's OpenAPI parameters reject objects without named fields.
                    decl["parametersJsonSchema"] = sanitized;
                }
            }
            mcp_tools.insert(name.to_owned());
            declarations.push(decl);
        }

        contents.push(build_user_content(&workspace_root, &prompt));
        let declaration_bytes = crate::bridge_extras::json_entries_bytes(&declarations);
        let effort = cli.effort.clone();
        let model = cli.model.clone();

        let secrets = auth.lock().await.secrets_to_scrub();
        let mut adapter = GeminiAdapter {
            cli,
            workspace_root,
            auth,
            secrets,
            client,
            declarations,
            declaration_bytes,
            mcp_client,
            mcp_tools,
            local: crate::bridge_extras::WorkspaceTools::default(),
            contents,
            effort,
        };
        run_agent_turn_loop(
            &mut adapter,
            LoopOpts {
                model,
                session_id,
                subagent_depth,
                max_iterations,
                persist_session,
                no_builtin_tools: false,
                can_follow_up,
                api_bridge_init_flag: false,
                usage_acc,
            },
            sink,
        )
        .await
    })
}

pub async fn run(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let cli = parse_args(args)?;
    let mut launch = read_bridge_launch(
        LAUNCH_ENVELOPE_PREFIX,
        "Gemini",
        cli.key_file.as_deref(),
        "Cannot read Gemini credential key file",
        Some(CREDENTIAL_ENV),
        Some("Missing Gemini API credential"),
    )
    .await?;
    let credential = std::mem::take(&mut launch.credential.0);
    let cwd = std::env::current_dir()?;
    let mut emit = |v: &Value| emit_json(v);
    run_bridge(
        cli,
        launch.prompt,
        cwd,
        credential,
        launch.lease_config,
        &mut emit,
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests;
