//! Gemini wire protocol adapter (`Protocol::Gemini`) and `genmubot gemini-bridge` CLI entrypoint.
//!
//! Handles Google AI Studio and Vertex AI (Express API Key & GCP Service Account RS256 JWT OAuth2)
//! authentication, Gemini JSON Schema sanitization, `Turn`/`Step` <-> `contents` translation with
//! verbatim `thoughtSignature` round-tripping, alternating-role normalization, and SSE streaming
//! over the shared `api_bridge` engine (`BridgeToolset`, `Turn`/`Step` compaction, `send_sse`,
//! and unified subagent runner).

use crate::api_bridge::{self, Protocol};
use crate::bridge_extras::progress::ModelCall;
use crate::bridge_extras::{
    classify_reqwest_error, read_response_capped, zeroize_bytes, zeroize_string, InlineAttachment,
    NO_HISTORY,
};
pub(crate) use crate::bridge_shared::invalid_gemini_api_key as invalid_api_key;
use crate::bridge_shared::{
    self, decode_pkcs8_pem_bytes, read_bridge_launch, scrub_single_line_error, BridgeToolset,
    CallError, ContentBlock, EventSink, SecretString, SseDecoder, Step, StepOutcome,
    StreamBlockEmitter, ToolResultBlock, Turn, UsageTotals,
};
use crate::runner::Access;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use ring::{rand::SystemRandom, signature};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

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
const MAX_TOKEN_BODY_BYTES: usize = 64 * 1024;
const TOKEN_REFRESH_MARGIN: Duration = Duration::from_secs(60);
const STREAM_CHUNK_TIMEOUT: Duration = Duration::from_secs(300);

pub(crate) const SYNTHETIC_MODEL_BRIDGE: &str =
    "(Acknowledged tool results; continuing with the user's update.)";

pub use crate::bridge_extras::LaunchEnvelope;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VendorKind {
    Google,
    Vertex,
}

impl VendorKind {
    pub(crate) fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "google" => Ok(Self::Google),
            "vertex" => Ok(Self::Vertex),
            other => Err(format!("Unsupported Gemini vendor: {other}")),
        }
    }

    pub(crate) fn default_base_url(self) -> &'static str {
        match self {
            Self::Google => DEFAULT_GOOGLE_BASE_URL,
            Self::Vertex => DEFAULT_VERTEX_BASE_URL,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct CliArgs {
    pub(crate) model: String,
    pub(crate) vendor: VendorKind,
    pub(crate) base_url: String,
    pub(crate) access: Access,
    pub(crate) offline_commands: bool,
    pub(crate) effort: Option<String>,
    pub(crate) resume: Option<String>,
    pub(crate) lease: Option<PathBuf>,
    pub(crate) sessions_dir: PathBuf,
}

/// Strips any leading `google/`, `models/`, or `publishers/google/models/` prefix cleanly.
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

/// Maps a model's supported effort to Gemini `generationConfig.thinkingConfig`.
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
            other => return Err(format!("Unexpected gemini-bridge flag: {other}")),
        }
    }

    let model = model
        .filter(|m| !m.is_empty())
        .ok_or("Missing required --model flag")?;
    if !valid_model_id(&model) {
        return Err("Invalid Gemini model ID".into());
    }
    let raw_base_url = base_url
        .map(|u| u.trim().trim_end_matches('/').to_owned())
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| vendor.default_base_url().to_owned());
    let base_url = api_bridge::validate_base_url(&raw_base_url)?;
    api_bridge::validate_loopback_target(&base_url, &[crate::port()])?;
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

/// Validates a Vertex AI location as a strict lowercase DNS label.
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
        /// The token and the wall-clock time it expires: `Instant` stands still while the
        /// computer sleeps.
        cached: Option<(String, SystemTime)>,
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

pub(crate) struct AuthState {
    vendor: VendorKind,
    base_url: String,
    mode: AuthMode,
}

impl AuthState {
    pub(crate) fn new(
        vendor: VendorKind,
        base_url: String,
        credential: String,
    ) -> Result<Self, String> {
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

    pub(crate) fn secrets_to_scrub(&self) -> Vec<String> {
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

    pub(crate) fn stream_endpoint(&self, model: &str) -> Result<String, String> {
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

    pub(crate) async fn auth_header(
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
                    if SystemTime::now() + TOKEN_REFRESH_MARGIN < *expires_at {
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
                let expires_at = SystemTime::now() + Duration::from_secs(expires_in.max(60));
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

    for key in ["minimum", "maximum"] {
        if let Some(num) = obj.get(key).filter(|v| v.is_number()) {
            if matches!(resolved_type.as_deref(), Some("number" | "integer")) {
                out.insert(key.into(), num.clone());
            }
        }
    }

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

pub(crate) fn gemini_declarations(toolset: &BridgeToolset) -> Vec<Value> {
    toolset
        .tools
        .iter()
        .map(|t| {
            if t.mcp_name.is_none() {
                return json!({
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.parameters,
                });
            }
            let mut decl = json!({
                "name": t.name,
                "description": t.description,
            });
            if let Some(schema) = &t.raw_schema {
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
            decl
        })
        .collect()
}

/// Resolves a tool path strictly within `root` when `access != Access::Full`.
pub fn resolve_tool_path(
    root: &Path,
    raw: &str,
    access: Access,
    allow_missing_leaf: bool,
) -> Result<PathBuf, String> {
    bridge_shared::resolve_tool_path(root, raw, access, allow_missing_leaf)
}

/// Ensures adjacent `user` entries (e.g. after checkpoint follow-up or resume) are separated by a
/// synthetic model bridge so Gemini's strict alternating-role requirement is always satisfied.
pub(crate) fn normalize_alternating_contents(contents: &[Value]) -> Vec<Value> {
    let mut normalized = Vec::with_capacity(contents.len());
    for entry in contents {
        if normalized
            .last()
            .is_some_and(|prev: &Value| prev["role"] == "user")
            && entry["role"] == "user"
        {
            normalized.push(json!({
                "role": "model",
                "parts": [{"text": SYNTHETIC_MODEL_BRIDGE}],
            }));
        }
        normalized.push(entry.clone());
    }
    normalized
}

/// Renders unified `Turn`/`Step` history into Gemini `contents`, preserving `thoughtSignature`
/// verbatim on thinking, text, standalone signature, and `functionCall` parts while omitting
/// verbose `thought: true` reasoning text from finished prior turns.
pub(crate) fn build_gemini_contents(
    turns: &[Turn],
    active_attachments: &[InlineAttachment],
) -> Vec<Value> {
    let mut contents = Vec::new();
    for (turn_idx, turn) in turns.iter().enumerate() {
        let is_active = turn_idx + 1 == turns.len();
        let mut user_parts = Vec::new();
        if !turn.user.is_empty() {
            user_parts.push(json!({"text": turn.user}));
        }
        if turn.has_inline_attachments && !active_attachments.is_empty() {
            user_parts.extend(crate::bridge_extras::gemini_attachment_parts(
                active_attachments,
            ));
        } else {
            for path in &turn.attachments {
                user_parts.push(json!({"text": format!("[Attachment: {path}]")}));
            }
        }
        if user_parts.is_empty() {
            user_parts.push(json!({"text": ""}));
        }
        contents.push(json!({"role": "user", "parts": user_parts}));

        for step in &turn.steps {
            let mut model_parts = Vec::new();
            for block in &step.assistant {
                match block {
                    ContentBlock::Thinking {
                        thinking,
                        signature,
                    } => {
                        if is_active && !thinking.is_empty() {
                            let mut part = json!({"thought": true, "text": thinking});
                            if let Some(sig) = signature.as_deref().filter(|s| !s.is_empty()) {
                                part["thoughtSignature"] = json!(sig);
                            }
                            model_parts.push(part);
                        } else if let Some(sig) = signature.as_deref().filter(|s| !s.is_empty()) {
                            model_parts.push(json!({"thoughtSignature": sig}));
                        }
                    }
                    ContentBlock::RedactedThinking { .. } => {}
                    ContentBlock::Text {
                        text,
                        thought_signature,
                    } => {
                        if !text.is_empty() || thought_signature.is_some() {
                            let mut part = json!({"text": text});
                            if let Some(sig) = thought_signature {
                                part["thoughtSignature"] = json!(sig);
                            }
                            model_parts.push(part);
                        }
                    }
                    ContentBlock::ToolUse {
                        name,
                        input,
                        thought_signature,
                        ..
                    } => {
                        let mut part = json!({
                            "functionCall": {
                                "name": name,
                                "args": input,
                            }
                        });
                        if let Some(sig) = thought_signature {
                            part["thoughtSignature"] = json!(sig);
                        }
                        model_parts.push(part);
                    }
                }
            }
            if !model_parts.is_empty() {
                contents.push(json!({"role": "model", "parts": model_parts}));
            }
            if !step.tool_results.is_empty() {
                let fr_parts: Vec<Value> = step
                    .tool_results
                    .iter()
                    .map(|r| {
                        let name = step
                            .assistant
                            .iter()
                            .find_map(|b| match b {
                                ContentBlock::ToolUse { id, name, .. } if id == &r.tool_use_id => {
                                    Some(name.as_str())
                                }
                                _ => None,
                            })
                            .unwrap_or("tool");
                        let response = if r.is_error {
                            json!({"error": r.content})
                        } else {
                            // Always text: parsing a JSON file's contents would lose its
                            // formatting, key order and large numbers.
                            json!({"result": r.content})
                        };
                        json!({
                            "functionResponse": {
                                "name": name,
                                "response": response,
                            }
                        })
                    })
                    .collect();
                contents.push(json!({"role": "user", "parts": fr_parts}));
            }
        }
    }
    normalize_alternating_contents(&contents)
}

/// Converts a legacy raw Gemini `contents` JSON array saved by older builds into unified `Turn`s.
pub(crate) fn legacy_contents_to_turns(contents: &[Value]) -> Result<Vec<Turn>, String> {
    if contents.is_empty()
        || contents.iter().any(|entry| {
            !matches!(entry["role"].as_str(), Some("user" | "model"))
                || !entry["parts"]
                    .as_array()
                    .is_some_and(|parts| !parts.is_empty())
        })
    {
        return Err(NO_HISTORY.into());
    }
    let normalized = normalize_alternating_contents(contents);
    let mut turns: Vec<Turn> = Vec::new();
    for entry in &normalized {
        let role = entry["role"].as_str().unwrap_or_default();
        let parts = entry["parts"].as_array().ok_or(NO_HISTORY)?;
        if role == "user" {
            let has_fr = parts.iter().any(|p| p.get("functionResponse").is_some());
            if has_fr {
                let Some(step) = turns.last_mut().and_then(|t| t.steps.last_mut()) else {
                    return Err(NO_HISTORY.into());
                };
                let tool_ids: Vec<(String, String)> = step
                    .assistant
                    .iter()
                    .filter_map(|b| match b {
                        ContentBlock::ToolUse { id, name, .. } => Some((id.clone(), name.clone())),
                        _ => None,
                    })
                    .collect();
                for (ord, fr) in parts
                    .iter()
                    .filter_map(|p| p.get("functionResponse"))
                    .enumerate()
                {
                    let name = fr["name"].as_str().unwrap_or("tool");
                    let tool_use_id = tool_ids
                        .get(ord)
                        .map(|(id, _)| id.clone())
                        .or_else(|| {
                            tool_ids
                                .iter()
                                .find(|(_, n)| n == name)
                                .map(|(id, _)| id.clone())
                        })
                        .unwrap_or_else(|| format!("legacy-fr-{ord}"));
                    let resp = &fr["response"];
                    let (content, is_error) = if let Some(err) = resp.get("error") {
                        let msg = err
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| err.to_string());
                        (msg, true)
                    } else if let Some(text) = resp.get("result").and_then(Value::as_str) {
                        (text.to_owned(), false)
                    } else {
                        (resp.to_string(), false)
                    };
                    step.tool_results.push(ToolResultBlock {
                        tool_use_id,
                        content,
                        is_error,
                    });
                }
            } else {
                let mut texts = Vec::new();
                for part in parts {
                    if let Some(t) = part.get("text").and_then(Value::as_str) {
                        texts.push(t.to_owned());
                    } else if let Some(inline) =
                        part.get("inlineData").or_else(|| part.get("inline_data"))
                    {
                        let mime = inline
                            .get("mimeType")
                            .or_else(|| inline.get("mime_type"))
                            .and_then(Value::as_str)
                            .unwrap_or("application/octet-stream");
                        texts.push(format!("[attached file: {mime}]"));
                    }
                }
                turns.push(Turn {
                    user: texts.join("\n"),
                    attachments: Vec::new(),
                    steps: Vec::new(),
                    has_inline_attachments: false,
                });
            }
        } else if role == "model" {
            let turn_idx = turns.len();
            let Some(turn) = turns.last_mut() else {
                return Err(NO_HISTORY.into());
            };
            let step_idx = turn.steps.len() + 1;
            let mut blocks = Vec::new();
            for (p_idx, part) in parts.iter().enumerate() {
                let sig = part
                    .get("thoughtSignature")
                    .or_else(|| part.get("thought_signature"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                if let Some(fc) = part.get("functionCall").and_then(Value::as_object) {
                    let name = fc
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    if name.is_empty() {
                        continue;
                    }
                    let input = fc.get("args").cloned().unwrap_or_else(|| json!({}));
                    blocks.push(ContentBlock::ToolUse {
                        id: format!("legacy-{turn_idx}-{step_idx}-{p_idx}"),
                        name,
                        input,
                        thought_signature: sig,
                    });
                } else if part["thought"] == true {
                    let thinking = part["text"].as_str().unwrap_or_default().to_owned();
                    blocks.push(ContentBlock::Thinking {
                        thinking,
                        signature: sig,
                    });
                } else if let Some(text) = part.get("text").and_then(Value::as_str) {
                    blocks.push(ContentBlock::Text {
                        text: text.to_owned(),
                        thought_signature: sig,
                    });
                } else if let Some(sig) = sig {
                    attach_or_push_standalone_signature(&mut blocks, sig);
                }
            }
            turn.steps.push(Step {
                assistant: blocks,
                tool_results: Vec::new(),
            });
        }
    }
    Ok(turns)
}

fn attach_or_push_standalone_signature(blocks: &mut Vec<ContentBlock>, sig: String) {
    match blocks.last_mut() {
        Some(ContentBlock::ToolUse {
            thought_signature: slot @ None,
            ..
        })
        | Some(ContentBlock::Text {
            thought_signature: slot @ None,
            ..
        }) => {
            *slot = Some(sig);
        }
        _ => {
            blocks.push(ContentBlock::Thinking {
                thinking: String::new(),
                signature: Some(sig),
            });
        }
    }
}

pub(crate) fn build_request_body(
    base_system: &str,
    contents: &[Value],
    declarations: &[Value],
    model: &str,
    effort: Option<&str>,
    max_output_tokens: Option<u64>,
) -> Value {
    let normalized = normalize_alternating_contents(contents);
    let mut body = json!({
        "contents": normalized,
    });
    if !base_system.is_empty() {
        body["systemInstruction"] = json!({
            "parts": [{"text": base_system}],
        });
    }
    if !declarations.is_empty() {
        body["tools"] = json!([{
            "functionDeclarations": declarations,
        }]);
    }
    let mut gen_cfg = Map::new();
    if let Some(max_toks) = max_output_tokens {
        gen_cfg.insert("maxOutputTokens".into(), json!(max_toks));
    }
    if let Some(thinking) = thinking_config(model, effort) {
        gen_cfg.insert("thinkingConfig".into(), thinking);
    }
    if !gen_cfg.is_empty() {
        body["generationConfig"] = Value::Object(gen_cfg);
    }
    body
}

pub(crate) fn resolve_effective_gemini_effort(
    model: &str,
    configured: Option<&str>,
    active_prompt: &str,
    has_attachments: bool,
) -> Option<String> {
    if let Some(level) = configured {
        return Some(level.to_owned());
    }
    let clean = normalize_model_id(model).to_ascii_lowercase();
    let is_adaptive = (clean.starts_with("gemini-2.5-pro")
        || clean.starts_with("gemini-2.5-flash")
        || clean.starts_with("gemini-3")
        || clean.starts_with("gemini-4"))
        && !clean.contains("flash-lite");
    if !is_adaptive {
        return None;
    }
    let inferred = bridge_shared::infer_adaptive_effort(active_prompt, has_attachments);
    if clean.starts_with("gemini-3-pro") && inferred == "medium" {
        Some("low".into())
    } else {
        Some(inferred.to_owned())
    }
}

pub(crate) fn subagent_scout_model_gemini(
    vendor: VendorKind,
    base_url: &str,
    parent_model: &str,
) -> Option<String> {
    if vendor != VendorKind::Google {
        return None;
    }
    let host = reqwest::Url::parse(base_url.trim())
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))?;
    if host != "generativelanguage.googleapis.com" {
        return None;
    }
    let clean = normalize_model_id(parent_model).to_ascii_lowercase();
    let candidate = if clean.starts_with("gemini-2.5-pro") {
        Some("gemini-2.5-flash".to_owned())
    } else if clean.starts_with("gemini-3-pro") || clean.starts_with("gemini-3.1-pro") {
        Some("gemini-3-flash".to_owned())
    } else {
        None
    };
    candidate.filter(|c| !c.eq_ignore_ascii_case(&clean))
}

pub(crate) fn rejected_thinking(body: &str) -> bool {
    let Ok(parsed) = serde_json::from_str::<Value>(body) else {
        return false;
    };
    let root = parsed.get(0).unwrap_or(&parsed);
    let error = &root["error"];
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

#[derive(Clone, Copy, Debug)]
pub(crate) struct GeminiCompat {
    pub(crate) thinking: bool,
}

impl Default for GeminiCompat {
    fn default() -> Self {
        Self { thinking: true }
    }
}

#[derive(Default)]
pub(crate) struct SseAssembler {
    decoder: SseDecoder,
    emitter: StreamBlockEmitter,
    pub(crate) thinking_text: String,
    pub(crate) answer_text: String,
    pub(crate) blocks: Vec<ContentBlock>,
    pub(crate) malformed_tools: std::collections::BTreeMap<String, String>,
    call_count: usize,
    pub(crate) last_usage: Option<Value>,
    pub(crate) stream_error: Option<(bool, String)>,
    pub(crate) block_reason: Option<String>,
    pub(crate) finish_reason: Option<String>,
    msg_id: String,
    pub(crate) done_marker: bool,
}

impl SseAssembler {
    pub(crate) fn new(msg_id: String) -> Self {
        Self {
            emitter: StreamBlockEmitter::with_message_id(msg_id.clone()),
            msg_id,
            ..Default::default()
        }
    }

    pub(crate) fn shown_event_blocks(&self) -> Vec<Value> {
        self.emitter.shown_event_blocks()
    }

    #[cfg(test)]
    pub(crate) fn feed_bytes(&mut self, chunk: &[u8], out: &mut Vec<Value>) -> Result<(), String> {
        let sse_events = self.decoder.push_chunk(chunk)?;
        for ev in sse_events {
            self.process_sse_data(&ev.data, out);
            if self.done_marker || self.stream_error.is_some() {
                break;
            }
        }
        Ok(())
    }

    fn flush_buffered_events(&mut self, out: &mut Vec<Value>) {
        if !self.done_marker {
            if let Ok(sse_events) = self.decoder.finish() {
                for ev in sse_events {
                    self.process_sse_data(&ev.data, out);
                    if self.done_marker || self.stream_error.is_some() {
                        break;
                    }
                }
            }
        }
    }

    pub(crate) fn finish_stream(&mut self, out: &mut Vec<Value>) {
        self.flush_buffered_events(out);
        self.emitter.push_finish(out);
    }

    fn emit_delta(&mut self, kind: &'static str, text: &str, out: &mut Vec<Value>) {
        self.emitter.push_delta(kind, text, true, out);
    }

    fn process_sse_data(&mut self, data: &str, out: &mut Vec<Value>) {
        let payload = data.trim();
        if payload == "[DONE]" {
            self.done_marker = true;
            self.emitter.push_finish(out);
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

    pub(crate) fn process_chunk(&mut self, chunk: &Value, out: &mut Vec<Value>) {
        if let Some(err_obj) = chunk.get("error").filter(|v| v.is_object()) {
            let code = err_obj["code"].as_i64();
            let status_str = err_obj["status"].as_str().unwrap_or_default();
            let is_invalid_key = invalid_api_key(err_obj);
            let msg = if is_invalid_key {
                "invalid_api_key"
            } else {
                err_obj["message"]
                    .as_str()
                    .or_else(|| err_obj["status"].as_str())
                    .unwrap_or("Upstream stream error")
            };
            let formatted = match code {
                Some(c) => format!("API Error: {c} {msg}"),
                None => format!("API Error: 502 {msg}"),
            };
            // Replay transient in-stream 5xx / overload errors once, matching Anthropic/OpenAI.
            let transient = !is_invalid_key
                && (code.is_some_and(|c| c >= 500)
                    || matches!(status_str, "UNAVAILABLE" | "INTERNAL"));
            self.stream_error = Some((transient, formatted));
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
            let sig = part
                .get("thoughtSignature")
                .or_else(|| part.get("thought_signature"))
                .and_then(Value::as_str)
                .map(str::to_owned);

            if let Some(fc) = part.get("functionCall").and_then(Value::as_object) {
                let name = fc
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                if name.is_empty() {
                    continue;
                }
                self.call_count += 1;
                let id = format!("{}-call-{}", self.msg_id, self.call_count);
                let args = fc.get("args").cloned().unwrap_or_else(|| json!({}));
                let input = if args.is_object() {
                    args
                } else {
                    self.malformed_tools.insert(
                        id.clone(),
                        format!("Arguments for tool '{name}' must be a JSON object"),
                    );
                    json!({})
                };
                self.blocks.push(ContentBlock::ToolUse {
                    id,
                    name,
                    input,
                    thought_signature: sig,
                });
                continue;
            }

            let is_thought = part["thought"] == true;
            if let Some(text) = part.get("text").and_then(Value::as_str) {
                if is_thought {
                    self.thinking_text.push_str(text);
                    self.emit_delta("thinking", text, out);
                    if let Some(ContentBlock::Thinking {
                        thinking,
                        signature,
                    }) = self.blocks.last_mut()
                    {
                        if signature.is_none() && !thinking.is_empty() {
                            thinking.push_str(text);
                            if sig.is_some() {
                                *signature = sig;
                            }
                            continue;
                        }
                    }
                    self.blocks.push(ContentBlock::Thinking {
                        thinking: text.to_owned(),
                        signature: sig,
                    });
                } else {
                    self.answer_text.push_str(text);
                    self.emit_delta("text", text, out);
                    if let Some(ContentBlock::Text {
                        text: existing,
                        thought_signature,
                    }) = self.blocks.last_mut()
                    {
                        if thought_signature.is_none() {
                            existing.push_str(text);
                            if sig.is_some() {
                                *thought_signature = sig;
                            }
                            continue;
                        }
                    }
                    self.blocks.push(ContentBlock::Text {
                        text: text.to_owned(),
                        thought_signature: sig,
                    });
                }
            } else if let Some(sig) = sig {
                // Attach trailing standalone thoughtSignature to preceding ToolUse/Text when
                // unsigned, or preserve as a signature-only block in model history.
                attach_or_push_standalone_signature(&mut self.blocks, sig);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn call_gemini(
    client: &reqwest::Client,
    auth: &Arc<tokio::sync::Mutex<AuthState>>,
    model: &str,
    system: &str,
    turns: &[Turn],
    active_attachments: &[InlineAttachment],
    declarations: &[Value],
    effort: Option<&str>,
    max_output_tokens: Option<u64>,
    compat: &mut GeminiCompat,
    call: &mut ModelCall,
    msg_id: &str,
    toolset: &BridgeToolset,
    out: &mut dyn EventSink,
) -> Result<(StepOutcome<UsageTotals>, Vec<Value>, Vec<String>), CallError> {
    let (endpoint, hdr_name, hdr_val, secrets) = {
        let mut guard = auth.lock().await;
        let ep = guard.stream_endpoint(model).map_err(CallError::Other)?;
        let hdr = guard.auth_header(client).await;
        let secrets = guard.secrets_to_scrub();
        match hdr {
            Ok((name, val)) => (ep, name, val, secrets),
            Err((status, msg)) => {
                return Err(CallError::Other(format!(
                    "API Error: {status} {}",
                    scrub_single_line_error(&msg, &secrets, 300)
                )));
            }
        }
    };

    let contents = build_gemini_contents(turns, active_attachments);
    let mut response = api_bridge::send_sse(
        "",
        &secrets,
        compat,
        call,
        |compat| {
            let eff = effort.filter(|_| compat.thinking);
            let body = build_request_body(
                system,
                &contents,
                declarations,
                model,
                eff,
                max_output_tokens,
            );
            let had_thinking = body["generationConfig"]["thinkingConfig"].is_object();
            let req = client
                .post(&endpoint)
                .header(hdr_name, &hdr_val)
                .header(reqwest::header::ACCEPT, "text/event-stream")
                .json(&body);
            (req, had_thinking)
        },
        |compat, had_thinking, text| {
            if compat.thinking && had_thinking && rejected_thinking(text) {
                compat.thinking = false;
                true
            } else {
                false
            }
        },
    )
    .await?;

    let mut assembler = SseAssembler::new(msg_id.to_owned());
    let mut events = Vec::new();
    let mut interrupted = false;
    loop {
        events.clear();
        let eof = match assembler
            .decoder
            .read_batch(&mut response, STREAM_CHUNK_TIMEOUT)
            .await
        {
            Ok((sse_events, done_stream)) => {
                for ev in sse_events {
                    assembler.process_sse_data(&ev.data, &mut events);
                    if assembler.done_marker || assembler.stream_error.is_some() {
                        break;
                    }
                }
                if done_stream || assembler.done_marker {
                    assembler.finish_stream(&mut events);
                }
                done_stream
            }
            Err(CallError::Interrupted(err)) if err.contains("timed out") => {
                return Err(CallError::Interrupted(err));
            }
            Err(CallError::Interrupted(_)) => {
                assembler.flush_buffered_events(&mut events);
                if assembler.finish_reason.is_some() || assembler.done_marker {
                    // Proxy dropped TLS without close_notify after completion; keep the response.
                    assembler.emitter.push_finish(&mut events);
                    out.emit_batch(&events).await.map_err(CallError::Other)?;
                    break;
                }
                if assembler.stream_error.is_some() {
                    out.emit_batch(&events).await.map_err(CallError::Other)?;
                    break;
                }
                interrupted = true;
                break;
            }
            Err(
                CallError::Other(error)
                | CallError::ContextLength(error)
                | CallError::NotFound(error),
            ) => {
                assembler.stream_error = Some((false, format!("API Error: 502 {error}")));
                false
            }
        };
        out.emit_batch(&events).await.map_err(CallError::Other)?;
        if eof || assembler.done_marker || assembler.stream_error.is_some() {
            break;
        }
    }

    if let Some((transient, err_msg)) = assembler.stream_error {
        return Err(if transient {
            CallError::Interrupted(err_msg)
        } else {
            CallError::Other(err_msg)
        });
    }
    // Any end but a normal or a length-limited one broke the answer off, whatever came before it.
    if let Some(reason) = assembler.finish_reason.as_deref().filter(|r| {
        !matches!(
            r.to_ascii_uppercase().as_str(),
            "STOP" | "MAX_TOKENS" | "CONTINUATION" | "FINISH_REASON_UNSPECIFIED"
        )
    }) {
        return Err(CallError::Other(format!(
            "Gemini response stopped by upstream (finishReason: {reason})"
        )));
    }
    if let Some(reason) = assembler.block_reason {
        return Err(CallError::Other(format!(
            "Response blocked by Gemini ({reason})"
        )));
    }
    if interrupted || (!assembler.done_marker && assembler.finish_reason.is_none()) {
        return Err(CallError::Interrupted(
            "API Error: incomplete model stream".into(),
        ));
    }

    let mut usage = UsageTotals::default();
    if let Some(meta) = &assembler.last_usage {
        usage.add_metadata(meta);
    }

    let mut content = assembler.shown_event_blocks();
    for block in &assembler.blocks {
        if let ContentBlock::ToolUse {
            id, name, input, ..
        } = block
        {
            let display_name = if toolset.is_mcp(name) && !name.starts_with("mcp__genmubot__") {
                format!("mcp__genmubot__{name}")
            } else {
                name.clone()
            };
            content.push(json!({
                "type": "tool_use",
                "id": id,
                "name": display_name,
                "input": input,
            }));
        }
    }

    let outcome = StepOutcome {
        blocks: assembler.blocks,
        usage,
        malformed_tools: assembler.malformed_tools,
        truncated: matches!(
            assembler.finish_reason.as_deref(),
            Some("MAX_TOKENS" | "CONTINUATION")
        ),
    }
    .checked()?;
    Ok((outcome, content, secrets))
}

pub(crate) fn cli_args_to_run_config(cli: CliArgs) -> api_bridge::Config {
    api_bridge::Config {
        protocol: Protocol::Gemini,
        fallback_protocols: Vec::new(),
        gemini_vendor: Some(cli.vendor),
        base_url: cli.base_url,
        model: cli.model,
        access: cli.access,
        offline_commands: cli.offline_commands,
        no_builtin_tools: false,
        effort: cli.effort,
        resume: cli.resume,
        lease: cli.lease,
        sessions_dir: Some(cli.sessions_dir),
        blocked_loopback_ports: vec![crate::port()],
    }
}

pub async fn run(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let cli = parse_args(args)?;
    let mut launch = read_bridge_launch(
        LAUNCH_ENVELOPE_PREFIX,
        "Gemini",
        Some(CREDENTIAL_ENV),
        Some("Missing Gemini API credential"),
    )
    .await?;
    let credential = std::mem::take(&mut launch.credential.0);
    let cwd = std::env::current_dir()?;
    let config = cli_args_to_run_config(cli);
    crate::usage::set_context_window(&config.model, launch.context_window);
    let mut stdout = tokio::io::stdout();
    api_bridge::execute_bridge(
        config,
        &cwd,
        &launch.prompt,
        credential,
        launch.lease_config,
        &mut stdout,
    )
    .await
    .map_err(|e| -> Box<dyn std::error::Error> { e.into() })
}

#[cfg(test)]
mod tests;
