//! HTTP security guard (Origin/CSRF/host/auth), conditional ETag caching, and gzip compression.
use crate::*;
use axum::{
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use std::{
    collections::HashMap,
    sync::{atomic::Ordering, Mutex},
};
use tokio::sync::watch;

/// A vendor's sign-in coming back (a one-time state guards it), and anyone opening the app itself.
fn may_arrive_cross_site(req: &Request) -> bool {
    let path = req.uri().path();
    let dest = req
        .headers()
        .get("sec-fetch-dest")
        .and_then(|x| x.to_str().ok());
    path.starts_with("/api/oauth/")
        || (req.method() == Method::GET
            && match dest {
                Some("document") => !path.starts_with("/api/"),
                _ => false,
            })
}
/// Whether this request may reach this machine at all. Its reply if not.
fn reachable(a: &App, req: &Request) -> Option<Response> {
    if a.shutting_down.load(Ordering::SeqCst)
        && !a.storage_failed.load(Ordering::SeqCst)
        && req.uri().path() != RETIRE
    {
        return Some(
            ApiError(StatusCode::SERVICE_UNAVAILABLE, "服务器正在关闭".into()).into_response(),
        );
    }
    let host = req
        .headers()
        .get("host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let origins = a.origins();
    // Microsoft matches a desktop app's redirect by the name `localhost`, so the browser comes
    // back from its sign-in page to the desktop listener under that name. Only that one request
    // may use it; from here on it counts as the listener's own address.
    let listener = a
        .desktop_origin
        .as_deref()
        .and_then(|origin| origin.strip_prefix("http://"))
        .filter(|listener| {
            oauth_html::oauth_callback(req)
                && listener
                    .strip_prefix("127.0.0.1:")
                    .is_some_and(|port| host == format!("localhost:{port}"))
        });
    let host = listener.unwrap_or(host);
    if !origins
        .iter()
        .any(|o| o.split_once("://").map(|(_, h)| h == host).unwrap_or(false))
    {
        return Some(
            ApiError(StatusCode::FORBIDDEN, "这个主机地址不在允许名单里".into()).into_response(),
        );
    }
    if !access::permits(host, req.headers(), a.desktop_origin.as_deref()) {
        return Some(
            ApiError(StatusCode::FORBIDDEN, "这个主机地址不在允许名单里".into()).into_response(),
        );
    }
    let path = req
        .extensions()
        .get::<axum::extract::OriginalUri>()
        .map_or(req.uri().path(), |uri| uri.0.path());
    if a.storage_failed.load(Ordering::SeqCst)
        && (path.starts_with("/api/") || !matches!(*req.method(), Method::GET | Method::HEAD))
    {
        return Some(
            ApiError(StatusCode::SERVICE_UNAVAILABLE, STORAGE_FAILURE.into()).into_response(),
        );
    }
    None
}
pub fn supports_conditional_etag(method: &Method, path: &str) -> bool {
    if *method != Method::GET {
        return false;
    }
    matches!(path, "/api/bots" | "/api/islands" | "/api/bot-groups")
        || path
            .strip_prefix("/api/bots/")
            .and_then(|rest| rest.strip_suffix("/chat"))
            .is_some_and(|id| !id.is_empty() && !id.contains('/'))
}

pub fn extract_if_none_match(headers: &axum::http::HeaderMap) -> Option<String> {
    let mut values = headers
        .get_all(axum::http::header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let first = values.next()?;
    let mut combined = first.to_owned();
    for next in values {
        combined.push_str(", ");
        combined.push_str(next);
    }
    Some(combined)
}

pub fn compute_weak_etag(bytes: &[u8]) -> String {
    use ring::digest::{digest, SHA256};
    use std::fmt::Write as _;

    let digest = digest(&SHA256, bytes);
    let mut etag = String::with_capacity(3 + 32 + 1);
    etag.push_str("W/\"");
    for byte in &digest.as_ref()[..16] {
        let _ = write!(&mut etag, "{byte:02x}");
    }
    etag.push('"');
    etag
}

fn extract_opaque_etag(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    let quoted = trimmed.strip_prefix("W/").unwrap_or(trimmed);
    if quoted.len() >= 2 && quoted.starts_with('"') && quoted.ends_with('"') {
        Some(quoted)
    } else {
        None
    }
}

/// RFC 9110 §13.1.2 weak `If-None-Match` comparison.
pub fn etag_matches(if_none_match: &str, etag: &str) -> bool {
    let Some(target) = extract_opaque_etag(etag) else {
        return false;
    };
    let bytes = if_none_match.as_bytes();
    let mut in_quotes = false;
    let mut start = 0;
    for i in 0..=bytes.len() {
        if i < bytes.len() && bytes[i] == b'"' {
            in_quotes = !in_quotes;
            continue;
        }
        if i == bytes.len() || (!in_quotes && bytes[i] == b',') {
            let item = if_none_match[start..i].trim();
            if item == "*" || extract_opaque_etag(item) == Some(target) {
                return true;
            }
            start = i + 1;
        }
    }
    false
}

pub async fn apply_conditional_etag(res: Response, if_none_match: Option<&str>) -> Response {
    if res.status() != StatusCode::OK {
        return res;
    }
    let (mut parts, body) = res.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, 32 << 20).await else {
        return ApiError(StatusCode::INTERNAL_SERVER_ERROR, "响应体过大".into()).into_response();
    };
    let etag = compute_weak_etag(&bytes);
    if let Ok(value) = axum::http::HeaderValue::from_str(&etag) {
        parts.headers.insert(axum::http::header::ETAG, value);
    }
    if if_none_match.is_some_and(|inm| etag_matches(inm, &etag)) {
        parts.status = StatusCode::NOT_MODIFIED;
        parts.headers.remove(axum::http::header::CONTENT_LENGTH);
        parts.headers.remove(axum::http::header::CONTENT_TYPE);
        return Response::from_parts(parts, axum::body::Body::empty());
    }
    Response::from_parts(parts, axum::body::Body::from(bytes))
}

fn etag_request_scope_hash(headers: &axum::http::HeaderMap) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut pairs: Vec<(&str, &[u8])> = headers
        .iter()
        .filter_map(|(name, value)| {
            let n = name.as_str();
            if n == "authorization" || n == "cookie" || n.starts_with("x-") {
                Some((n, value.as_bytes()))
            } else {
                None
            }
        })
        .collect();
    pairs.sort_unstable();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    pairs.len().hash(&mut hasher);
    for (name, value) in pairs {
        name.hash(&mut hasher);
        0xffu8.hash(&mut hasher);
        value.hash(&mut hasher);
        0xfeu8.hash(&mut hasher);
    }
    hasher.finish()
}

fn stops_fingerprint(stops: &Mutex<HashMap<String, watch::Sender<bool>>>) -> u64 {
    use std::hash::{Hash, Hasher};
    let map = stops.lock().unwrap_or_else(|e| e.into_inner());
    if map.is_empty() {
        return 0;
    }
    let mut acc = (map.len() as u64).rotate_left(32) | 1;
    for key in map.keys() {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        key.hash(&mut h);
        acc ^= h.finish();
    }
    acc
}

fn conditional_etag_stamp(
    a: &App,
    path: &str,
) -> Option<(sync_hub::EtagStamp, Option<std::time::Duration>)> {
    match path {
        "/api/bot-groups" => {
            let (db_gen, db_changes) = a.read_db.db_change_token(&a.db);
            Some((
                sync_hub::EtagStamp {
                    db_gen,
                    db_changes,
                    rev_a: a.sync.groups_revision(),
                    rev_b: 0,
                    rev_c: 0,
                    rev_d: 0,
                    rev_e: 0,
                },
                None,
            ))
        }
        "/api/islands" => {
            let (db_gen, db_changes) = a.read_db.db_change_token(&a.db);
            Some((
                sync_hub::EtagStamp {
                    db_gen,
                    db_changes,
                    rev_a: a.sync.islands_revision(),
                    rev_b: a.schedule_errors.revision(),
                    rev_c: a.connectors.store.revision(),
                    rev_d: 0,
                    rev_e: 0,
                },
                None,
            ))
        }
        "/api/bots" => {
            if a.hooks.policy().in_team(a) || a.hooks.policy().shared(a) || !a.reminders.is_empty()
            {
                return None;
            }
            let (db_gen, db_changes) = a.read_db.db_change_token(&a.db);
            Some((
                sync_hub::EtagStamp {
                    db_gen,
                    db_changes,
                    rev_a: a.sync.bots_revision(),
                    rev_b: a.sync.waiting_revision(),
                    rev_c: a.sync.boot_revision() ^ a.sync.groups_revision().rotate_left(32),
                    rev_d: a.live_previews.revision(),
                    rev_e: bot_config::soul_cache_revision()
                        ^ stops_fingerprint(&a.stops).rotate_left(17),
                },
                Some(std::time::Duration::from_secs(30)),
            ))
        }
        _ => {
            let bot_id = path
                .strip_prefix("/api/bots/")
                .and_then(|rest| rest.strip_suffix("/chat"))
                .filter(|id| !id.is_empty() && !id.contains('/'))?;
            if a.hooks.policy().in_team(a) || a.hooks.policy().shared(a) {
                return None;
            }
            if a.virtual_browser.status_for(bot_id).is_some() {
                return None;
            }
            let (db_gen, db_changes) = a.read_db.db_change_token(&a.db);
            Some((
                sync_hub::EtagStamp {
                    db_gen,
                    db_changes,
                    rev_a: a.sync.chat_revision(bot_id),
                    rev_b: a.sync.bots_revision(),
                    rev_c: a.sync.waiting_revision(),
                    rev_d: bot_config::soul_cache_revision(),
                    rev_e: stops_fingerprint(&a.stops),
                },
                Some(std::time::Duration::from_secs(30)),
            ))
        }
    }
}

pub(crate) async fn conditional_etag(State(a): State<App>, req: Request, next: Next) -> Response {
    if !supports_conditional_etag(req.method(), req.uri().path())
        || req
            .uri()
            .query()
            .is_some_and(|q| q.contains("delta_only=true"))
    {
        return next.run(req).await;
    }
    let path = req.uri().path().to_owned();
    let query = req.uri().query().unwrap_or("").to_owned();
    let scope_hash = etag_request_scope_hash(req.headers());
    let if_none_match = extract_if_none_match(req.headers());
    let stamp_before = conditional_etag_stamp(&a, &path);

    if let (Some((ref stamp, max_age)), Some(inm)) = (&stamp_before, if_none_match.as_deref()) {
        let key = sync_hub::EtagRouteKey {
            path: path.clone(),
            query: query.clone(),
            scope_hash,
        };
        if let Some(cached_etag) = a.sync.lookup_etag(&key, stamp, *max_age) {
            if etag_matches(inm, &cached_etag) {
                let mut builder = Response::builder().status(StatusCode::NOT_MODIFIED);
                if let Ok(value) = axum::http::HeaderValue::from_str(&cached_etag) {
                    builder = builder.header(axum::http::header::ETAG, value);
                }
                if let Ok(res) = builder.body(axum::body::Body::empty()) {
                    return res;
                }
            }
        }
    }

    let res = next.run(req).await;
    let res = apply_conditional_etag(res, if_none_match.as_deref()).await;
    if matches!(res.status(), StatusCode::OK | StatusCode::NOT_MODIFIED) {
        if let (Some((stamp_before, _)), Some(etag)) = (
            stamp_before,
            res.headers()
                .get(axum::http::header::ETAG)
                .and_then(|v| v.to_str().ok()),
        ) {
            if let Some((stamp_after, _)) = conditional_etag_stamp(&a, &path) {
                if stamp_before == stamp_after {
                    a.sync.store_etag(
                        sync_hub::EtagRouteKey {
                            path,
                            query,
                            scope_hash,
                        },
                        stamp_before,
                        etag.to_owned(),
                    );
                }
            }
        }
    }
    res
}

pub(crate) async fn guard(State(a): State<App>, req: Request, next: Next) -> Response {
    if let Some(refused) = reachable(&a, &req) {
        return refused;
    }
    let origins = a.origins();
    if let Some(origin) = req.headers().get("origin") {
        if !origin
            .to_str()
            .map(|o| origins.iter().any(|x| x == o))
            .unwrap_or(false)
        {
            return ApiError(StatusCode::FORBIDDEN, "这个来源不在允许名单里".into())
                .into_response();
        }
    }
    if !may_arrive_cross_site(&req)
        && req
            .headers()
            .get("sec-fetch-site")
            .and_then(|x| x.to_str().ok())
            == Some("cross-site")
    {
        return ApiError(StatusCode::FORBIDDEN, "已拦下跨站请求".into()).into_response();
    }
    let remote = req.extensions().get::<hooks::RemoteTarget>().cloned();
    let csrf = remote.as_ref().map_or(&a.csrf, |target| &target.csrf);
    if (remote.is_some()
        || vault::path_is_personal(req.uri().path())
        || (req.method() != Method::GET && req.method() != Method::HEAD))
        && !(a.desktop && oauth_html::oauth_callback(&req))
        && req
            .headers()
            .get("x-csrf-token")
            .and_then(|x| x.to_str().ok())
            != Some(csrf)
    {
        return ApiError(StatusCode::FORBIDDEN, "CSRF 令牌缺失或无效".into()).into_response();
    }
    // SQLite rolled back whatever a panic was doing, so one bad request must not end every other.
    a.db.clear_poison();
    // The app says which language it shows; bots write to the owner in it, routines included.
    // Reads count too: after a switch the client may only poll bootstrap. A web page on another
    // site cannot send this header without passing CORS.
    if let Some((code, _)) = req
        .headers()
        .get("x-genmubot-language")
        .and_then(|x| x.to_str().ok())
        .and_then(|code| {
            settings::LANGUAGES
                .iter()
                .find(|(c, _)| *c == code)
                .copied()
        })
        .filter(|_| {
            a.hooks
                .lifecycle()
                .should_persist_language(&a, remote.is_some())
        })
    {
        let epoch = settings::language_epoch();
        let cached_matches = matches!(
            *a.cached_language.read().unwrap_or_else(|e| e.into_inner()),
            Some((seen_epoch, Some(lang))) if seen_epoch == epoch && lang == code
        );
        if !cached_matches {
            let mut bumped = false;
            {
                let c = a.db();
                let before_epoch = settings::language_epoch();
                let current = settings::language(&c).map(|(c, _)| c);
                if current != Some(code) {
                    if settings::set_language(&c, code).is_ok() {
                        let after_epoch = settings::language_epoch();
                        *a.cached_language.write().unwrap_or_else(|e| e.into_inner()) =
                            Some((after_epoch, Some(code)));
                        bumped = true;
                    }
                } else if settings::language_epoch() == before_epoch {
                    *a.cached_language.write().unwrap_or_else(|e| e.into_inner()) =
                        Some((before_epoch, current));
                }
            }
            if bumped {
                a.sync.bump_prefs();
            }
        }
    }
    let selected = remote.clone();
    let github_launch = a.desktop && a.hooks.lifecycle().is_team_github_browser(&req);
    let mut res = if let Some(target) = remote.filter(|target| !target.local) {
        a.hooks.lifecycle().forward_remote(&a, target, req).await
    } else {
        next.run(req).await
    };
    if let Some(target) = selected {
        if !a.hooks.lifecycle().is_remote_target_current(&a, &target)
            || a.hooks.policy().account(&a).as_deref() != Some(&target.owner)
        {
            return ApiError(StatusCode::UNAUTHORIZED, "主服务器会话已结束".into()).into_response();
        }
    }
    let page = res
        .headers()
        .get("content-type")
        .is_some_and(|x| x.as_bytes().starts_with(b"text/html"));
    // Only the app's own page runs as the app: a reply opened in a browser gets no origin of its own.
    if !page {
        res.headers_mut()
            .insert("content-security-policy", "sandbox".parse().unwrap());
    }
    res.headers_mut()
        .entry("cache-control")
        .or_insert("no-store".parse().unwrap());
    res.headers_mut()
        .insert("x-content-type-options", "nosniff".parse().unwrap());
    // The local GitHub launcher sends its origin with its form POST. Other routes keep
    // suppressing referrers, including every response forwarded from a workbench.
    let policy = if github_launch {
        "origin"
    } else {
        "no-referrer"
    };
    res.headers_mut()
        .insert("referrer-policy", policy.parse().unwrap());
    res
}

const GZIP_MIN_BYTES: usize = 1024;

fn accepts_gzip(headers: &HeaderMap) -> bool {
    headers
        .get_all(axum::http::header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|part| {
            let mut pieces = part.trim().split(';');
            let Some(encoding) = pieces.next().map(str::trim) else {
                return false;
            };
            if !encoding.eq_ignore_ascii_case("gzip") {
                return false;
            }
            for param in pieces {
                if let Some((k, v)) = param.trim().split_once('=') {
                    if k.trim().eq_ignore_ascii_case("q")
                        && v.trim().parse::<f32>().ok().is_some_and(|q| q <= 0.0)
                    {
                        return false;
                    }
                }
            }
            true
        })
}

/// Compresses buffered `application/json` responses >= 1 KiB with gzip when the client
/// advertises `Accept-Encoding: gzip`. Uses `Body::size_hint().exact()` so streaming/SSE
/// responses and tiny payloads bypass with zero buffering or allocation overhead.
pub async fn gzip_response(req: Request<axum::body::Body>, next: Next) -> Response {
    use axum::body::Body;
    use axum::http::{header, HeaderValue};

    let want_gzip = accepts_gzip(req.headers());
    let response = next.run(req).await;
    if !want_gzip || !response.status().is_success() {
        return response;
    }
    if response.headers().contains_key(header::CONTENT_ENCODING)
        || response.headers().contains_key(header::CONTENT_RANGE)
    {
        return response;
    }
    let is_json = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| {
            ct.split(';')
                .next()
                .map(str::trim)
                .is_some_and(|mime| mime.eq_ignore_ascii_case("application/json"))
        });
    if !is_json {
        return response;
    }
    let Some(exact_len) = axum::body::HttpBody::size_hint(response.body()).exact() else {
        return response;
    };
    let Ok(exact_len) = usize::try_from(exact_len) else {
        return response;
    };
    if exact_len < GZIP_MIN_BYTES {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let Ok(raw) = axum::body::to_bytes(body, exact_len.saturating_add(1)).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let mut encoder = flate2::write::GzEncoder::new(
        Vec::with_capacity(raw.len() / 4),
        flate2::Compression::fast(),
    );
    let compressed = if std::io::Write::write_all(&mut encoder, &raw).is_ok() {
        encoder.finish().ok()
    } else {
        None
    };
    if let Some(gz) = compressed {
        if gz.len() < raw.len() {
            parts
                .headers
                .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
            if let Ok(len) = HeaderValue::from_str(&gz.len().to_string()) {
                parts.headers.insert(header::CONTENT_LENGTH, len);
            } else {
                parts.headers.remove(header::CONTENT_LENGTH);
            }
            let has_vary_ae = parts
                .headers
                .get_all(header::VARY)
                .iter()
                .filter_map(|v| v.to_str().ok())
                .flat_map(|v| v.split(','))
                .any(|tok| tok.trim().eq_ignore_ascii_case("accept-encoding"));
            if !has_vary_ae {
                parts
                    .headers
                    .append(header::VARY, HeaderValue::from_static("accept-encoding"));
            }
            return Response::from_parts(parts, Body::from(gz));
        }
    }
    Response::from_parts(parts, Body::from(raw))
}
