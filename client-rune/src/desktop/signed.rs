//! What every signed manifest on the update feed shares: where the feed is, the two pinned keys,
//! the signature check and the small bounded downloads. The desktop updater builds on it; a
//! phone, which has no packages to install, reads only the text pack (`text.rs`).

use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::{
    StatusCode,
    blocking::{Client, RequestBuilder, Response},
    redirect::Policy,
};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde_json::Value;
use std::{io::Read, time::Duration};
use url::Url;

pub(super) const FEED_SUFFIX: &str = "/stable/latest.json";
pub(super) const CHANNEL: &str = "stable";
pub(super) const MAX_METADATA: u64 = 64 * 1024;
pub(super) const META_TIMEOUT: Duration = Duration::from_secs(20);
// RFC 8410 SubjectPublicKeyInfo prefix for an unparameterized Ed25519 public key.
pub(super) const ED25519_SPKI: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];

#[derive(Clone)]
pub(super) struct Config {
    pub(super) feed: Url,
    /// The signing key and its offline backup; a manifest signed by either is trusted.
    pub(super) public_keys: [[u8; 32]; 2],
    /// The Windows installer's signer: the common name (CN) of its Authenticode certificate, as
    /// Windows shows it for the verified publisher. A name, not a thumbprint, so a renewed or
    /// rotated certificate for the same publisher still installs.
    pub(super) certificate: Option<String>,
}

/// A configured signer name: not blank, no surrounding spaces or control characters.
pub(super) fn signer_name(s: &str) -> bool {
    !s.is_empty() && s.trim() == s && !s.chars().any(char::is_control)
}

pub(super) fn hex_string(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

pub(super) fn ed25519_key(pem: &str) -> Option<[u8; 32]> {
    let mut lines = pem.trim_end().lines();
    if lines.next()? != "-----BEGIN PUBLIC KEY-----" {
        return None;
    }
    let mut rest: Vec<_> = lines.collect();
    if rest.pop()? != "-----END PUBLIC KEY-----" {
        return None;
    }
    let der = STANDARD.decode(rest.concat()).ok()?;
    der.strip_prefix(&ED25519_SPKI)?.try_into().ok()
}

impl Config {
    pub(super) fn parse(bytes: &[u8]) -> Option<Self> {
        let input: Value = serde_json::from_slice(bytes).ok()?;
        let input = input.as_object()?;
        if input.len() != 4 {
            return None;
        }
        let feed = Url::parse(input.get("feedUrl")?.as_str()?).ok()?;
        if feed.scheme() != "https"
            || feed.host().is_none()
            || !feed.username().is_empty()
            || feed.password().is_some()
            || feed.query().is_some()
            || feed.fragment().is_some()
            || !feed.path().ends_with(FEED_SUFFIX)
        {
            return None;
        }
        let public_keys = [
            ed25519_key(input.get("manifestPublicKey")?.as_str()?)?,
            ed25519_key(input.get("backupPublicKey")?.as_str()?)?,
        ];
        let certificate = match input.get("certificateSubject")? {
            // Explicit null is internal QA only; the manifest key remains pinned.
            Value::Null => None,
            Value::String(name) if signer_name(name) => Some(name.clone()),
            _ => return None,
        };
        Some(Self {
            feed,
            public_keys,
            certificate,
        })
    }
}

/// The manifest, once one of the pinned keys has signed exactly these bytes.
pub(super) fn verified(config: &Config, bytes: &[u8], sig: &[u8]) -> Result<Value, String> {
    let signature = std::str::from_utf8(sig)
        .map_err(|_| "Invalid update signature")?
        .trim();
    let raw = STANDARD
        .decode(signature)
        .map_err(|_| "Invalid update signature")?;
    if raw.len() != 64 || STANDARD.encode(&raw) != signature {
        return Err("Invalid update signature".into());
    }
    if !config.public_keys.iter().any(|key| {
        UnparsedPublicKey::new(&ED25519, key)
            .verify(bytes, &raw)
            .is_ok()
    }) {
        return Err("Invalid update signature".into());
    }
    serde_json::from_slice(bytes).map_err(|_| "Invalid update manifest".into())
}

pub(super) fn send(request: RequestBuilder) -> Result<Response, String> {
    request.send().map_err(|error| {
        if error.is_timeout() {
            "Update request timed out"
        } else if error.is_connect() {
            "Could not connect to the update server"
        } else {
            "Update request failed"
        }
        .into()
    })
}

pub(super) fn fetch(client: &Client, url: Url, timeout: Duration) -> Result<Response, String> {
    let reply = send(client.get(url).timeout(timeout))?;
    if reply.status() != StatusCode::OK {
        return Err(format!(
            "Update server returned HTTP {}",
            reply.status().as_u16()
        ));
    }
    Ok(reply)
}

pub(super) fn metadata(client: &Client, url: Url) -> Result<Vec<u8>, String> {
    limited(client, url, MAX_METADATA)
}

pub(super) fn limited(client: &Client, url: Url, most: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    fetch(client, url, META_TIMEOUT)?
        .take(most + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Could not read update metadata")?;
    if bytes.len() as u64 > most {
        return Err("Update metadata is too large".into());
    }
    Ok(bytes)
}

/// Proxies configured in the system are used; the manifest signature and the package hash, not
/// the connection, decide what is trusted.
/// One for the process, so each check reuses its connection pool rather than building another.
/// Known limit: the system proxy is read once; build per check again if proxy changes must apply
/// without a restart.
pub(super) fn client() -> Result<Client, String> {
    static CLIENT: std::sync::OnceLock<Client> = std::sync::OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client.clone());
    }
    let client = Client::builder()
        .https_only(true)
        .connect_timeout(META_TIMEOUT)
        .redirect(Policy::none())
        .retry(reqwest::retry::never())
        .build()
        .map_err(|_| "Could not initialize the update connection")?;
    Ok(CLIENT.get_or_init(|| client).clone())
}
