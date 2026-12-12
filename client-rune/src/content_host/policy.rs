use genmubot_client_core::SandboxedPage;
use url::Url;

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub const PROTOCOL: &str = "genmubot-content";
pub const DOCUMENT_LIMIT: usize = 8 * 1024 * 1024;
pub const LOCAL_DOCUMENT_LIMIT: usize = 40 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub enum ContentSpec {
    Mail {
        island: String,
        letter: String,
        folder: String,
        address: String,
    },
    /// A document produced by the bundled safe file renderer. Its bytes are supplied
    /// separately through `Document::from_local`; this key grants no file access.
    LocalDocument { key: String },
    /// An offline code-block preview (HTML/SVG/Mermaid/LaTeX). Its bytes are supplied
    /// separately through `Document::from_code_preview`; zero network or backend access.
    CodePreview { key: String },
}

pub(super) fn segment(value: &str) -> Result<String, String> {
    if value.is_empty()
        || value.len() > 1024
        || matches!(value, "." | "..")
        || value
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\'))
    {
        return Err("内容编号无效。".into());
    }
    let mut url = Url::parse("https://invalid.test/").expect("constant URL");
    url.path_segments_mut()
        .expect("hierarchical URL")
        .push(value);
    Ok(url.path()[1..].to_string())
}

impl ContentSpec {
    pub fn backend_path(&self) -> Result<Option<String>, String> {
        Ok(match self {
            Self::Mail {
                island,
                letter,
                folder,
                address,
            } => {
                if folder.len() > 1024
                    || folder.chars().any(char::is_control)
                    || address.is_empty()
                    || address.len() > 1024
                    || address.chars().any(char::is_control)
                {
                    return Err("邮箱目录无效。".into());
                }
                let query = url::form_urlencoded::Serializer::new(String::new())
                    .append_pair("folder", folder)
                    .append_pair("desktop", "1")
                    .finish();
                Some(format!(
                    "/mail/{}/page/{}?{query}",
                    segment(island)?,
                    segment(letter)?
                ))
            }
            Self::LocalDocument { key } | Self::CodePreview { key } => {
                segment(key)?;
                None
            }
        })
    }
}

/// The exact document URL contains a per-host scope, so an old page cannot speak for a
/// replacement document even when the same island/version is shown again.
#[derive(Clone, Debug)]
pub struct ContentPolicy {
    spec: ContentSpec,
    scope: String,
    document: Url,
    resource: Url,
}

impl ContentPolicy {
    pub fn new(spec: ContentSpec, scope: String) -> Result<Self, String> {
        if scope.len() < 16 || scope.len() > 128 || !scope.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("内容视图凭据无效。".into());
        }
        let path = spec.backend_path()?;
        let base = if cfg!(target_os = "windows") {
            "http://genmubot-content.localhost/"
        } else {
            "genmubot-content://localhost/"
        };
        let mut document = Url::parse(base).expect("constant URL");
        document.set_path(&format!("/{scope}"));
        if let Some(path) = path {
            document.set_query(path.split_once('?').map(|(_, query)| query));
        }
        let mut resource = Url::parse("genmubot-content://localhost/").expect("constant URL");
        resource.set_path(document.path());
        resource.set_query(document.query());
        Ok(Self {
            spec,
            scope,
            document,
            resource,
        })
    }

    pub fn spec(&self) -> &ContentSpec {
        &self.spec
    }
    pub fn scope(&self) -> &str {
        &self.scope
    }
    pub fn document_url(&self) -> &str {
        self.document.as_str()
    }

    pub fn matches_document(&self, raw: &str) -> bool {
        let Ok(mut candidate) = Url::parse(raw) else {
            return false;
        };
        candidate.set_fragment(None);
        candidate == self.document
    }

    /// Navigation requests allowed by the native WebView: the exact document URL, plus
    /// `about:srcdoc` exclusively for isolated `CodePreview` iframes.
    pub fn allows_navigation(&self, raw: &str) -> bool {
        self.matches_document(raw) || self.allows_subframe_navigation(raw)
    }

    /// Subframe navigation requests allowed by the native WebView: `about:srcdoc`
    /// exclusively for isolated `CodePreview` iframes.
    pub fn allows_subframe_navigation(&self, raw: &str) -> bool {
        matches!(self.spec, ContentSpec::CodePreview { .. })
            && raw.eq_ignore_ascii_case("about:srcdoc")
    }

    /// Resource requests for the shell are never forwarded. Only this one GET is
    /// fulfilled; CSP controls the untrusted page's allowed images/network resources.
    pub fn accepts_request(&self, method: &str, raw: &str) -> bool {
        // Wry restores the original custom scheme for a WebView2 resource callback,
        // while navigation and IPC report its http://<scheme>.localhost workaround.
        method == "GET"
            && !raw.contains('#')
            && Url::parse(raw).is_ok_and(|url| url == self.resource)
    }

    #[cfg(test)]
    pub(super) fn resource_url(&self) -> &str {
        self.resource.as_str()
    }

    /// An offer is data, never permission to navigate or launch an application. The
    /// caller displays it in Rune and waits for a fresh owner click.
    pub fn proposed_link(&self, raw: &str) -> Option<String> {
        if matches!(self.spec, ContentSpec::CodePreview { .. }) {
            return None;
        }
        if raw.len() > 8192 || raw.chars().any(char::is_control) {
            return None;
        }
        let url = Url::parse(raw).ok()?;
        if matches!(self.spec, ContentSpec::LocalDocument { .. }) && url.scheme() == "mailto" {
            return (!url.path().is_empty() && !url.as_str().contains(['\r', '\n']))
                .then(|| url.into());
        }
        if !matches!(url.scheme(), "http" | "https")
            || url.host().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.origin() == self.document.origin()
            || url.host().is_some_and(|host| match host {
                url::Host::Domain(host) => {
                    let host = host.trim_end_matches('.');
                    host == "localhost" || host.ends_with(".localhost")
                }
                url::Host::Ipv4(ip) => ip.is_loopback() || ip.is_unspecified(),
                url::Host::Ipv6(ip) => {
                    ip.is_loopback()
                        || ip.is_unspecified()
                        || ip
                            .to_ipv4_mapped()
                            .is_some_and(|ip| ip.is_loopback() || ip.is_unspecified())
                }
            })
        {
            return None;
        }
        Some(url.into())
    }
}

/// An HTML response accepted for this content kind. Header values are preserved byte-for-byte
/// (apart from header-name case).
#[derive(Clone)]
pub struct Document {
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

fn directives(policy: &str) -> Result<std::collections::BTreeMap<&str, Vec<&str>>, String> {
    let mut directives = std::collections::BTreeMap::new();
    for rule in policy.split(';') {
        let mut parts = rule.split_ascii_whitespace();
        if let Some(name) = parts.next()
            && directives.insert(name, parts.collect()).is_some()
        {
            return Err("内容安全策略重复。".into());
        }
    }
    Ok(directives)
}

impl Document {
    pub fn from_backend(spec: &ContentSpec, page: SandboxedPage) -> Result<Self, String> {
        let failed = || "后台返回了不安全的内容视图。".to_string();
        if matches!(
            spec,
            ContentSpec::LocalDocument { .. } | ContentSpec::CodePreview { .. }
        ) || page.body.len() > DOCUMENT_LIMIT
        {
            return Err(failed());
        }
        let header = |name: &str| {
            let mut found = page
                .headers
                .iter()
                .filter(|(key, _)| key.eq_ignore_ascii_case(name));
            let (_, value) = found.next()?;
            if found.next().is_some() || value.contains(['\r', '\n']) {
                None
            } else {
                Some(value.as_str())
            }
        };
        if header("content-type") != Some("text/html; charset=utf-8")
            || header("referrer-policy") != Some("no-referrer")
            || header("cache-control") != Some("no-store")
        {
            return Err(failed());
        }
        let policy = directives(header("content-security-policy").ok_or_else(failed)?)?;
        let sandbox = policy.get("sandbox").ok_or_else(failed)?;
        let none = |name| {
            policy
                .get(name)
                .is_some_and(|values| values.as_slice() == ["'none'"])
        };
        if !none("frame-src") {
            return Err(failed());
        }
        match spec {
            ContentSpec::Mail { .. } => {
                if !sandbox.contains(&"allow-same-origin")
                    || sandbox.iter().any(|flag| {
                        ![
                            "allow-same-origin",
                            "allow-popups",
                            "allow-popups-to-escape-sandbox",
                        ]
                        .contains(flag)
                    })
                    || !none("script-src")
                    || !none("object-src")
                {
                    return Err(failed());
                }
            }
            ContentSpec::LocalDocument { .. } | ContentSpec::CodePreview { .. } => unreachable!(),
        }
        Ok(Self {
            headers: page.headers,
            body: page.body,
        })
    }

    /// Accepts only the bundled file renderer's isolated document envelope. This does
    /// not sanitize arbitrary attachment HTML: `documents.rs` must construct the DOM
    /// from parsed runs/blocks and keep all attachment strings out of executable code.
    pub fn from_local(page: SandboxedPage) -> Result<Self, String> {
        let failed = || "本地文件预览缺少隔离策略。".to_string();
        // A 25 MiB attachment becomes roughly 34 MiB of base64 plus the bundled renderer.
        if page.body.len() > LOCAL_DOCUMENT_LIMIT {
            return Err(failed());
        }
        let header = |name: &str| {
            let mut found = page
                .headers
                .iter()
                .filter(|(key, _)| key.eq_ignore_ascii_case(name));
            let (_, value) = found.next()?;
            if found.next().is_some() || value.contains(['\r', '\n']) {
                None
            } else {
                Some(value.as_str())
            }
        };
        if header("content-type") != Some("text/html; charset=utf-8")
            || header("referrer-policy") != Some("no-referrer")
            || header("cache-control") != Some("no-store")
        {
            return Err(failed());
        }
        let policy = directives(header("content-security-policy").ok_or_else(failed)?)?;
        let sandbox = policy.get("sandbox").ok_or_else(failed)?;
        if sandbox.iter().any(|flag| *flag != "allow-scripts") {
            return Err(failed());
        }
        for name in [
            "default-src",
            "connect-src",
            "frame-src",
            "object-src",
            "base-uri",
            "form-action",
        ] {
            if policy
                .get(name)
                .is_none_or(|values| values.as_slice() != ["'none'"])
            {
                return Err(failed());
            }
        }
        if let Some(scripts) = policy.get("script-src") {
            let safe_source = |source: &&str| {
                if *source == "'none'" {
                    return true;
                }
                ["'nonce-", "'sha256-", "'sha384-", "'sha512-"]
                    .iter()
                    .any(|prefix| {
                        source
                            .strip_prefix(prefix)
                            .and_then(|tail| tail.strip_suffix('\''))
                            .is_some_and(|token| {
                                !token.is_empty()
                                    && token.len() <= 256
                                    && token
                                        .bytes()
                                        .all(|b| b.is_ascii_alphanumeric() || b"+/=_-".contains(&b))
                            })
                    })
            };
            if scripts.is_empty() || scripts.iter().any(|source| !safe_source(source)) {
                return Err(failed());
            }
        } else if !sandbox.is_empty() {
            return Err(failed());
        }
        for name in ["img-src", "media-src", "font-src"] {
            if policy.get(name).is_some_and(|values| {
                values
                    .iter()
                    .any(|source| !["'none'", "data:", "blob:"].contains(source))
            }) {
                return Err(failed());
            }
        }
        if policy.get("worker-src").is_some_and(|values| {
            values
                .iter()
                .any(|source| !["'none'", "blob:"].contains(source))
        }) {
            return Err(failed());
        }
        Ok(Self {
            headers: page.headers,
            body: page.body,
        })
    }

    /// Accepts only the bundled offline code-preview envelope: zero network, zero
    /// `allow-same-origin`, zero `unsafe-eval`, and strictly local `frame-src` for HTML `srcdoc`.
    pub fn from_code_preview(page: SandboxedPage) -> Result<Self, String> {
        let failed = || "代码预览缺少隔离策略。".to_string();
        if page.body.len() > LOCAL_DOCUMENT_LIMIT {
            return Err(failed());
        }
        let header = |name: &str| {
            let mut found = page
                .headers
                .iter()
                .filter(|(key, _)| key.eq_ignore_ascii_case(name));
            let (_, value) = found.next()?;
            if found.next().is_some() || value.contains(['\r', '\n']) {
                None
            } else {
                Some(value.as_str())
            }
        };
        if header("content-type") != Some("text/html; charset=utf-8")
            || header("referrer-policy") != Some("no-referrer")
            || header("cache-control") != Some("no-store")
        {
            return Err(failed());
        }
        let policy = directives(header("content-security-policy").ok_or_else(failed)?)?;
        let sandbox = policy.get("sandbox").ok_or_else(failed)?;
        if sandbox.iter().any(|flag| *flag != "allow-scripts") {
            return Err(failed());
        }
        for name in [
            "default-src",
            "connect-src",
            "object-src",
            "base-uri",
            "form-action",
        ] {
            if policy
                .get(name)
                .is_none_or(|values| values.as_slice() != ["'none'"])
            {
                return Err(failed());
            }
        }
        if policy.get("frame-src").is_none_or(|values| {
            values.is_empty()
                || (values.contains(&"'none'") && values.len() > 1)
                || values
                    .iter()
                    .any(|source| !["'none'", "'self'", "about:"].contains(source))
        }) {
            return Err(failed());
        }
        if let Some(scripts) = policy.get("script-src") {
            let safe_source = |source: &&str| {
                if *source == "'none'" {
                    return true;
                }
                ["'nonce-", "'sha256-", "'sha384-", "'sha512-"]
                    .iter()
                    .any(|prefix| {
                        source
                            .strip_prefix(prefix)
                            .and_then(|tail| tail.strip_suffix('\''))
                            .is_some_and(|token| {
                                !token.is_empty()
                                    && token.len() <= 256
                                    && token
                                        .bytes()
                                        .all(|b| b.is_ascii_alphanumeric() || b"+/=_-".contains(&b))
                            })
                    })
            };
            if scripts.is_empty() || scripts.iter().any(|source| !safe_source(source)) {
                return Err(failed());
            }
        } else if !sandbox.is_empty() {
            return Err(failed());
        }
        for name in ["img-src", "media-src", "font-src"] {
            if policy.get(name).is_some_and(|values| {
                values
                    .iter()
                    .any(|source| !["'none'", "data:", "blob:"].contains(source))
            }) {
                return Err(failed());
            }
        }
        if policy.get("worker-src").is_some_and(|values| {
            values
                .iter()
                .any(|source| !["'none'", "blob:"].contains(source))
        }) {
            return Err(failed());
        }
        Ok(Self {
            headers: page.headers,
            body: page.body,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn from_layout(rect: [f32; 4]) -> Self {
        Self {
            x: rect[0] as f64,
            y: rect[1] as f64,
            width: rect[2] as f64,
            height: rect[3] as f64,
        }
    }
    pub fn visible(self) -> bool {
        [self.x, self.y, self.width, self.height]
            .iter()
            .all(|value| value.is_finite() && value.abs() <= 1_000_000.0)
            && self.x >= 0.0
            && self.y >= 0.0
            && self.width > 1.0
            && self.height > 1.0
    }
}
