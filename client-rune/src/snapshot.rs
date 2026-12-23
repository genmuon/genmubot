//! Disk-only desktop cold-start snapshot for instant first-frame workspace rendering.
//!
//! No global or static cache holds snapshot data in memory:
//! - [`load`] reads `<profile>/.genmubot/app/snapshot.json`, validates freshness, language,
//!   and sign-out/account invariants, returns `Option<StartupSnapshot>`, and lets the caller
//!   hydrate [`State`] and drop the snapshot immediately.
//! - [`save`] builds a compact, secret-free [`StartupSnapshot`] from `&State`, enforces
//!   [`MAX_SNAPSHOT_BYTES`], writes atomically with `0o600` permissions on Unix, and drops
//!   the serialized buffer before returning.

use std::{
    collections::{HashMap, hash_map::DefaultHasher},
    fs,
    hash::{Hash, Hasher},
    io::Write,
    path::{Path, PathBuf},
    sync::{Condvar, Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};

use genmubot_client_core::PreferenceScope;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::model::State;

pub(crate) const SNAPSHOT_VERSION: u32 = 1;
pub(crate) const MAX_SNAPSHOT_BYTES: usize = 256 * 1024;
pub(crate) const MAX_SNAPSHOT_MESSAGES: usize = 24;

const MAX_SNAPSHOT_AGE_SECS: u64 = 30 * 24 * 60 * 60;
const MAX_FUTURE_SKEW_SECS: u64 = 5 * 60;
const MAX_PREVIEW_CHARS: usize = 512;
const MAX_PERSONALITY_CHARS: usize = 1024;

const SNAPSHOT_FILE: &str = ".genmubot/app/snapshot.json";
const ACCOUNT_LEFT_FILE: &str = ".genmubot/app/account-left";

const BOOT_ALLOWED_FIELDS: &[&str] = &["owner", "primary", "owner_avatar", "currency"];

const TEAM_ALLOWED_FIELDS: &[&str] = &[
    "company",
    "user",
    "me",
    "admin",
    "guest",
    "private",
    "name",
    "team_name",
    "role",
];

const BOT_ALLOWED_FIELDS: &[&str] = &[
    "id",
    "name",
    "avatar",
    "avatar_shape",
    "avatar_angle",
    "avatar_material",
    "avatar_body",
    "avatar_face",
    "avatar_emoji",
    "role",
    "kind",
    "main",
    "special",
    "hidden",
    "computer",
    "provider",
    "vendor",
    "model",
    "room",
    "room_mode",
    "members",
    "group_id",
    "pinned",
    "unread",
    "unread_cursor",
    "last_message_preview",
    "last_preview",
    "last_message_at",
    "last_failed",
    "created_at",
    "updated_at",
    "personality",
    "background",
    "sleeping",
    "chat_only",
];

const GROUP_ALLOWED_FIELDS: &[&str] = &[
    "id",
    "name",
    "emoji",
    "icon",
    "color",
    "order",
    "sort_order",
    "collapsed",
    "pinned",
    "kind",
];

const ISLAND_ALLOWED_FIELDS: &[&str] =
    &["id", "bot_id", "name", "emoji", "pinned", "kind", "frozen"];

const THREAD_ALLOWED_FIELDS: &[&str] = &[
    "id",
    "title",
    "name",
    "bot_id",
    "created_at",
    "updated_at",
    "last_message_at",
    "pinned",
    "unread",
    "private",
    "shared",
    "main",
    "kind",
    "provider",
    "vendor",
    "model",
    "archived",
];

mod scope_serde {
    use genmubot_client_core::PreferenceScope;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    struct WireScope<'a> {
        owner: &'a str,
        primary: &'a str,
    }

    #[derive(Deserialize)]
    struct OwnedWireScope {
        owner: String,
        primary: String,
    }

    pub fn serialize<S: Serializer>(
        scope: &PreferenceScope,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        WireScope {
            owner: &scope.owner,
            primary: &scope.primary,
        }
        .serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<PreferenceScope, D::Error> {
        let wire = OwnedWireScope::deserialize(deserializer)?;
        Ok(PreferenceScope {
            owner: wire.owner,
            primary: wire.primary,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct StartupSnapshot {
    pub version: u32,
    #[serde(with = "scope_serde")]
    pub scope: PreferenceScope,
    pub saved_at: u64,
    pub language: String,
    pub boot: Value,
    pub bots: Vec<Value>,
    pub groups: Vec<Value>,
    pub islands: Vec<Value>,
    pub selected: Option<String>,
    pub thread: Option<String>,
    pub threads: Vec<Value>,
    pub messages: Vec<Value>,
    /// The workbench settings, so text sizes and the dock stand as they will once connected.
    #[serde(default)]
    pub preferences: Value,
}

pub(crate) fn snapshot_path(profile: &Path) -> PathBuf {
    profile.join(SNAPSHOT_FILE)
}

#[derive(Default)]
struct SaverState {
    pending: Vec<(PathBuf, StartupSnapshot, u64)>,
    in_flight: Option<(PathBuf, u64)>,
    generations: HashMap<PathBuf, u64>,
    started: bool,
}

struct SnapshotSaver {
    state: Mutex<SaverState>,
    cvar: Condvar,
}

fn snapshot_saver() -> &'static SnapshotSaver {
    static SAVER: OnceLock<SnapshotSaver> = OnceLock::new();
    SAVER.get_or_init(|| SnapshotSaver {
        state: Mutex::new(SaverState::default()),
        cvar: Condvar::new(),
    })
}

fn ensure_saver_started(saver: &'static SnapshotSaver, state: &mut SaverState) {
    if state.started {
        return;
    }
    state.started = true;
    let _ = std::thread::Builder::new()
        .name("rune-snapshot-saver".into())
        .spawn(move || {
            loop {
                let next = {
                    let mut guard = saver
                        .state
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner());
                    while guard.pending.is_empty() {
                        guard = saver
                            .cvar
                            .wait(guard)
                            .unwrap_or_else(|poison| poison.into_inner());
                    }
                    let (profile, snapshot, generation) = guard.pending.remove(0);
                    guard.in_flight = Some((profile.clone(), generation));
                    (profile, snapshot, generation)
                };
                let (profile, mut snapshot, generation) = next;
                let still_current = {
                    let guard = saver
                        .state
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner());
                    guard.generations.get(&profile).copied().unwrap_or(0) == generation
                };
                if still_current
                    && !profile.as_os_str().is_empty()
                    && !has_account_left(&profile)
                    && valid_scope(&snapshot.scope)
                    && let Some(bytes) = encode_bounded(&mut snapshot)
                {
                    drop(snapshot);
                    let _ = write_snapshot_bytes(&profile, &bytes);
                }
                let mut guard = saver
                    .state
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                guard.in_flight = None;
                saver.cvar.notify_all();
            }
        });
}

fn bump_generation(state: &mut SaverState, profile: &Path) -> u64 {
    state.pending.retain(|(p, _, _)| p != profile);
    let next = state.generations.get(profile).copied().unwrap_or(0) + 1;
    state.generations.insert(profile.to_path_buf(), next);
    next
}

pub(crate) fn flush_profile(profile: &Path) {
    if profile.as_os_str().is_empty() {
        return;
    }
    let saver = snapshot_saver();
    let mut guard = saver
        .state
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    while guard.pending.iter().any(|(p, _, _)| p == profile)
        || guard.in_flight.as_ref().is_some_and(|(p, _)| p == profile)
    {
        guard = saver
            .cvar
            .wait(guard)
            .unwrap_or_else(|poison| poison.into_inner());
    }
}

#[cfg_attr(any(target_os = "ios", target_os = "android"), allow(dead_code))]
pub(crate) fn flush_all() {
    let saver = snapshot_saver();
    let mut guard = saver
        .state
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    while !guard.pending.is_empty() || guard.in_flight.is_some() {
        guard = saver
            .cvar
            .wait(guard)
            .unwrap_or_else(|poison| poison.into_inner());
    }
}

pub(crate) fn clear(profile: &Path) {
    if profile.as_os_str().is_empty() {
        return;
    }
    let saver = snapshot_saver();
    let mut guard = saver
        .state
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    bump_generation(&mut guard, profile);
    while guard.in_flight.as_ref().is_some_and(|(p, _)| p == profile) {
        guard = saver
            .cvar
            .wait(guard)
            .unwrap_or_else(|poison| poison.into_inner());
    }
    let _ = fs::remove_file(snapshot_path(profile));
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

fn valid_scope(scope: &PreferenceScope) -> bool {
    [&scope.owner, &scope.primary]
        .iter()
        .all(|part| !part.is_empty() && part.len() <= 200 && !part.chars().any(char::is_control))
}

fn has_account_left(profile: &Path) -> bool {
    fs::symlink_metadata(profile.join(ACCOUNT_LEFT_FILE)).is_ok()
}

fn profile_allows_snapshot(profile: &Path, hooks: &dyn crate::hooks::ClientHooks) -> bool {
    if profile.as_os_str().is_empty() || !profile.is_dir() {
        return false;
    }
    if has_account_left(profile) {
        return false;
    }
    hooks.session().allows_startup_snapshot(profile)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        prefix
    } else {
        text.to_owned()
    }
}

fn sanitize_team_obj(value: &Value) -> Option<Value> {
    let obj = value.as_object()?;
    let mut out = Map::new();
    for &key in TEAM_ALLOWED_FIELDS {
        if let Some(field) = obj.get(key)
            && (field.is_string() || field.is_boolean() || field.is_number())
        {
            out.insert(key.into(), field.clone());
        }
    }
    (!out.is_empty()).then_some(Value::Object(out))
}

fn sanitize_boot(boot: &Value) -> Value {
    let Some(obj) = boot.as_object() else {
        return Value::Null;
    };
    let mut out = Map::new();
    for &key in BOOT_ALLOWED_FIELDS {
        if let Some(field) = obj.get(key)
            && (field.is_string() || field.is_boolean() || field.is_number() || field.is_null())
        {
            out.insert(key.into(), field.clone());
        }
    }
    if let Some(team) = obj.get("team").and_then(sanitize_team_obj) {
        out.insert("team".into(), team);
    }
    if out.is_empty() {
        Value::Null
    } else {
        Value::Object(out)
    }
}

fn sanitize_bot(bot: &Value) -> Option<Value> {
    let obj = bot.as_object()?;
    if obj
        .get("id")
        .and_then(Value::as_str)
        .is_none_or(str::is_empty)
    {
        return None;
    }
    let mut out = Map::new();
    for &key in BOT_ALLOWED_FIELDS {
        let Some(field) = obj.get(key) else {
            continue;
        };
        match key {
            "last_message_preview" | "last_preview" => {
                if let Some(text) = field.as_str()
                    && !crate::composition::protected_chat_text(text)
                {
                    out.insert(
                        key.into(),
                        Value::String(truncate_chars(text, MAX_PREVIEW_CHARS)),
                    );
                }
            }
            "personality" => {
                if let Some(text) = field.as_str()
                    && !crate::composition::protected_chat_text(text)
                {
                    out.insert(
                        key.into(),
                        Value::String(truncate_chars(text, MAX_PERSONALITY_CHARS)),
                    );
                }
            }
            "members" => {
                if let Some(items) = field.as_array() {
                    let safe_members: Vec<Value> = items
                        .iter()
                        .filter_map(|member| {
                            if let Some(id) = member.as_str() {
                                Some(Value::String(id.to_owned()))
                            } else if let Some(m) = member.as_object() {
                                let mut trimmed = Map::new();
                                for k in ["id", "name", "avatar", "avatar_shape", "avatar_emoji"] {
                                    if let Some(v) = m.get(k) {
                                        trimmed.insert(k.into(), v.clone());
                                    }
                                }
                                (!trimmed.is_empty()).then_some(Value::Object(trimmed))
                            } else {
                                None
                            }
                        })
                        .collect();
                    out.insert(key.into(), Value::Array(safe_members));
                }
            }
            _ => {
                out.insert(key.into(), field.clone());
            }
        }
    }
    if let Some(team) = obj.get("team").and_then(sanitize_team_obj) {
        out.insert("team".into(), team);
    }
    // Never render fake active spinners, queues, or mutable-provider states in preview.
    out.insert("working".into(), Value::Bool(false));
    out.insert("queued".into(), Value::from(0));
    out.insert("running".into(), Value::from(0));
    out.insert("can_change_provider".into(), Value::Bool(false));
    Some(Value::Object(out))
}

fn sanitize_group(group: &Value) -> Option<Value> {
    let obj = group.as_object()?;
    let mut out = Map::new();
    for &key in GROUP_ALLOWED_FIELDS {
        if let Some(field) = obj.get(key) {
            out.insert(key.into(), field.clone());
        }
    }
    if let Some(team) = obj.get("team").and_then(sanitize_team_obj) {
        out.insert("team".into(), team);
    }
    (!out.is_empty()).then_some(Value::Object(out))
}

fn sanitize_island(island: &Value) -> Option<Value> {
    let obj = island.as_object()?;
    let mut out = Map::new();
    for &key in ISLAND_ALLOWED_FIELDS {
        if let Some(field) = obj.get(key) {
            out.insert(key.into(), field.clone());
        }
    }
    (!out.is_empty()).then_some(Value::Object(out))
}

fn sanitize_thread(thread: &Value) -> Option<Value> {
    let obj = thread.as_object()?;
    let mut out = Map::new();
    for &key in THREAD_ALLOWED_FIELDS {
        if let Some(field) = obj.get(key) {
            out.insert(key.into(), field.clone());
        }
    }
    out.insert("working".into(), Value::Bool(false));
    out.insert("running".into(), Value::Bool(false));
    (!out.is_empty()).then_some(Value::Object(out))
}

fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "secret"
            | "secrets"
            | "password"
            | "passwd"
            | "passphrase"
            | "token"
            | "csrf_token"
            | "access_token"
            | "refresh_token"
            | "id_token"
            | "api_key"
            | "apikey"
            | "authorization"
            | "cookie"
            | "credentials"
            | "private_key"
            | "client_secret"
            | "action"
    ) || lower.ends_with("_secret")
        || lower.ends_with("_token")
        || lower.ends_with("_password")
        || lower.ends_with("_api_key")
}

fn strip_sensitive_keys(value: &mut Value) {
    match value {
        Value::Object(map) => {
            map.retain(|k, _| !is_sensitive_key(k));
            for v in map.values_mut() {
                strip_sensitive_keys(v);
            }
        }
        Value::Array(items) => {
            for item in items {
                strip_sensitive_keys(item);
            }
        }
        _ => {}
    }
}

fn is_forbidden_message(message: &Value) -> bool {
    let Some(obj) = message.as_object() else {
        return true;
    };
    if obj
        .get("role")
        .and_then(Value::as_str)
        .is_some_and(|role| matches!(role, "question" | "approval"))
    {
        return true;
    }
    if obj.get("action").is_some_and(|action| !action.is_null()) {
        return true;
    }
    if let Some(secret) = obj.get("secret")
        && (secret == &Value::Bool(true) || secret.as_str().is_some_and(|text| !text.is_empty()))
    {
        return true;
    }
    if let Some(kind) = obj.get("kind").and_then(Value::as_str) {
        let lower = kind.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "secret" | "password" | "approval" | "question" | "action" | "pending_action"
        ) || lower.contains("secret")
            || lower.contains("password")
        {
            return true;
        }
    }
    obj.get("text")
        .and_then(Value::as_str)
        .is_some_and(crate::composition::protected_chat_text)
}

fn sanitize_message(message: &Value) -> Option<Value> {
    if is_forbidden_message(message) {
        return None;
    }
    let mut cleaned = message.clone();
    strip_sensitive_keys(&mut cleaned);
    if let Some(obj) = cleaned.as_object_mut() {
        if obj.contains_key("streaming") {
            obj.insert("streaming".into(), Value::Bool(false));
        }
        if obj.contains_key("running") {
            obj.insert("running".into(), Value::Bool(false));
        }
    }
    Some(cleaned)
}

fn sanitize_messages(messages: &[Value]) -> Vec<Value> {
    let mut kept = Vec::new();
    for message in messages.iter().rev() {
        if kept.len() >= MAX_SNAPSHOT_MESSAGES {
            break;
        }
        if let Some(clean) = sanitize_message(message) {
            kept.push(clean);
        }
    }
    kept.reverse();
    kept
}

fn sanitize_snapshot_in_place(snap: &mut StartupSnapshot) {
    snap.boot = sanitize_boot(&snap.boot);
    snap.bots = snap.bots.iter().filter_map(sanitize_bot).collect();
    snap.groups = snap.groups.iter().filter_map(sanitize_group).collect();
    snap.islands = snap.islands.iter().filter_map(sanitize_island).collect();
    snap.threads = snap.threads.iter().filter_map(sanitize_thread).collect();
    snap.messages = sanitize_messages(&snap.messages);
    snap.preferences = genmubot_client_core::workbench_preferences(&snap.preferences);
}

fn build_snapshot(state: &State, scope: &PreferenceScope, now: u64) -> StartupSnapshot {
    let language = if !state.language.is_empty() {
        state.language.clone()
    } else {
        genmubot_client_core::i18n::current().to_owned()
    };
    StartupSnapshot {
        version: SNAPSHOT_VERSION,
        scope: scope.clone(),
        saved_at: now,
        language,
        boot: sanitize_boot(&state.boot),
        bots: state.bots.iter().filter_map(sanitize_bot).collect(),
        groups: state.groups.iter().filter_map(sanitize_group).collect(),
        islands: state.islands.iter().filter_map(sanitize_island).collect(),
        selected: state.selected.clone(),
        thread: state.thread.clone(),
        threads: state.threads.iter().filter_map(sanitize_thread).collect(),
        messages: sanitize_messages(&state.messages),
        preferences: crate::controller::shared_preferences(state),
    }
}

fn trim_bot_previews(bots: &mut [Value]) -> bool {
    let mut removed = false;
    for bot in bots {
        if let Some(obj) = bot.as_object_mut() {
            for key in ["last_message_preview", "last_preview", "personality"] {
                if obj.remove(key).is_some() {
                    removed = true;
                }
            }
        }
    }
    removed
}

fn encode_bounded(snapshot: &mut StartupSnapshot) -> Option<Vec<u8>> {
    loop {
        let bytes = serde_json::to_vec(snapshot).ok()?;
        if bytes.len() <= MAX_SNAPSHOT_BYTES {
            return Some(bytes);
        }
        if !snapshot.messages.is_empty() {
            // Drop oldest messages first, keeping the newest tail down to 0 messages.
            let drop_count = snapshot.messages.len().div_ceil(2);
            snapshot.messages.drain(0..drop_count);
            continue;
        }
        if !snapshot.threads.is_empty() {
            snapshot.threads.clear();
            continue;
        }
        if !snapshot.islands.is_empty() {
            snapshot.islands.clear();
            continue;
        }
        if !snapshot.groups.is_empty() {
            snapshot.groups.clear();
            continue;
        }
        if trim_bot_previews(&mut snapshot.bots) {
            continue;
        }
        return None;
    }
}

/// Zero-allocation fingerprint of the display state persisted into `snapshot.json`, used to
/// skip redundant disk writes during opportunistic debounced saves and close/quit flushes.
pub(crate) fn fingerprint(state: &State, scope: &PreferenceScope) -> u64 {
    let mut h = DefaultHasher::new();
    scope.owner.hash(&mut h);
    scope.primary.hash(&mut h);
    state.language.hash(&mut h);
    state.selected.hash(&mut h);
    state.thread.hash(&mut h);
    state.boot["owner"].as_str().hash(&mut h);
    state.boot["owner_avatar"].as_str().hash(&mut h);
    state.boot["team"]["company"].as_str().hash(&mut h);
    state.boot["team"]["user"].as_str().hash(&mut h);
    state.bots.len().hash(&mut h);
    for bot in &state.bots {
        bot["id"].as_str().hash(&mut h);
        bot["name"].as_str().hash(&mut h);
        bot["group_id"].as_str().hash(&mut h);
        bot["pinned"].as_bool().hash(&mut h);
        bot["unread"].as_bool().hash(&mut h);
        bot["last_message_at"].as_str().hash(&mut h);
        bot["last_message_preview"].as_str().hash(&mut h);
    }
    state.groups.len().hash(&mut h);
    for group in &state.groups {
        group["id"].as_str().hash(&mut h);
        group["name"].as_str().hash(&mut h);
    }
    state.islands.len().hash(&mut h);
    for island in &state.islands {
        island["id"].as_str().hash(&mut h);
        island["name"].as_str().hash(&mut h);
        island["pinned"].as_bool().hash(&mut h);
    }
    state.threads.len().hash(&mut h);
    for thread in &state.threads {
        thread["id"].as_str().hash(&mut h);
        thread["title"].as_str().hash(&mut h);
        thread["name"].as_str().hash(&mut h);
    }
    state.messages.len().hash(&mut h);
    let tail_start = state.messages.len().saturating_sub(MAX_SNAPSHOT_MESSAGES);
    for msg in &state.messages[tail_start..] {
        msg["id"].as_str().hash(&mut h);
        msg["id"].as_i64().hash(&mut h);
        msg["role"].as_str().hash(&mut h);
        msg["text"].as_str().hash(&mut h);
    }
    crate::controller::shared_preferences(state)
        .to_string()
        .hash(&mut h);
    h.finish()
}

fn write_snapshot_bytes(profile: &Path, bytes: &[u8]) -> bool {
    let target = snapshot_path(profile);
    let Some(parent) = target.parent() else {
        return false;
    };
    if fs::create_dir_all(parent).is_err() {
        return false;
    }
    let Ok(mut temp) = tempfile::NamedTempFile::new_in(parent) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if temp
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))
            .is_err()
        {
            return false;
        }
    }
    if temp.write_all(bytes).is_err() || temp.flush().is_err() {
        return false;
    }
    temp.persist(&target).is_ok()
}

/// Build, sanitize, cap, and atomically write `<profile>/.genmubot/app/snapshot.json`.
/// Drops the snapshot struct and serialized bytes immediately before returning.
pub(crate) fn save(profile: &Path, state: &State, scope: &PreferenceScope) -> bool {
    if profile.as_os_str().is_empty() || has_account_left(profile) || !valid_scope(scope) {
        return false;
    }
    let now = unix_now_secs();
    if now == 0 {
        return false;
    }
    let mut snapshot = build_snapshot(state, scope, now);
    let saver = snapshot_saver();
    {
        let mut guard = saver
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        bump_generation(&mut guard, profile);
        while guard.in_flight.as_ref().is_some_and(|(p, _)| p == profile) {
            guard = saver
                .cvar
                .wait(guard)
                .unwrap_or_else(|poison| poison.into_inner());
        }
    }
    let Some(bytes) = encode_bounded(&mut snapshot) else {
        return false;
    };
    drop(snapshot);
    let ok = write_snapshot_bytes(profile, &bytes);
    drop(bytes);
    ok
}

/// Build the sanitized snapshot on the caller thread and offload JSON serialization,
/// size-bounding, and atomic disk write to the coalescing background saver thread.
#[cfg_attr(any(target_os = "ios", target_os = "android"), allow(dead_code))]
pub(crate) fn save_async(profile: &Path, state: &State, scope: &PreferenceScope) -> bool {
    if profile.as_os_str().is_empty() || has_account_left(profile) || !valid_scope(scope) {
        return false;
    }
    let now = unix_now_secs();
    if now == 0 {
        return false;
    }
    let snapshot = build_snapshot(state, scope, now);
    let saver = snapshot_saver();
    let mut guard = saver
        .state
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let generation = bump_generation(&mut guard, profile);
    guard
        .pending
        .push((profile.to_path_buf(), snapshot, generation));
    ensure_saver_started(saver, &mut guard);
    saver.cvar.notify_all();
    true
}

/// Read and validate `<profile>/.genmubot/app/snapshot.json` directly from disk.
/// Returns `None` if missing, signed out, first-run, wrong language, stale, oversized, or corrupt.
pub(crate) fn load(
    profile: &Path,
    hooks: &dyn crate::hooks::ClientHooks,
) -> Option<StartupSnapshot> {
    if !profile_allows_snapshot(profile, hooks) {
        return None;
    }
    if crate::onboarding::first_run(profile) {
        return None;
    }
    let target = snapshot_path(profile);
    let metadata = fs::symlink_metadata(&target).ok()?;
    if !metadata.is_file() || metadata.len() as usize > MAX_SNAPSHOT_BYTES {
        return None;
    }
    let bytes = fs::read(&target).ok()?;
    let mut snapshot: StartupSnapshot = serde_json::from_slice(&bytes).ok()?;
    drop(bytes);
    if snapshot.version != SNAPSHOT_VERSION || !valid_scope(&snapshot.scope) {
        return None;
    }
    let now = unix_now_secs();
    if snapshot.saved_at == 0
        || snapshot.saved_at > now.saturating_add(MAX_FUTURE_SKEW_SECS)
        || now.saturating_sub(snapshot.saved_at) > MAX_SNAPSHOT_AGE_SECS
    {
        return None;
    }
    let current_lang = genmubot_client_core::i18n::current();
    if !snapshot.language.is_empty()
        && !current_lang.is_empty()
        && snapshot.language != current_lang
    {
        return None;
    }
    sanitize_snapshot_in_place(&mut snapshot);
    Some(snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn test_scope() -> PreferenceScope {
        PreferenceScope {
            owner: "owner-1".into(),
            primary: "primary-1".into(),
        }
    }

    fn prepare_profile(dir: &Path, signed_in: bool) {
        let scope = test_scope();
        let mut prefs = genmubot_client_core::Preferences::load(Some(dir)).unwrap();
        prefs
            .save_snapshot(&scope, &json!({"theme": "dark", "themeMode": "dark"}))
            .unwrap();
        if signed_in {
            let app_dir = dir.join(".genmubot/app");
            fs::create_dir_all(&app_dir).unwrap();
            fs::write(app_dir.join("account-name"), "alice@example.test").unwrap();
        }
    }

    fn sample_state() -> State {
        let lang = genmubot_client_core::i18n::current().to_owned();
        let mut state = State {
            language: lang,
            boot: json!({
                "owner": "owner-1",
                "primary": "primary-1",
                "owner_avatar": "avatar-url",
                "currency": "USD",
                "team": {
                    "company": "gen12345678",
                    "user": "alice",
                    "admin": true,
                    "csrf_token": "team-secret-should-strip"
                },
                "csrf_token": "super-secret-csrf",
                "redirect_uris": ["https://evil.example/cb"],
                "cli_jobs": [{"id": "job-1", "stage": "signing_in"}]
            }),
            bots: vec![json!({
                "id": "bot-1",
                "name": "Alpha",
                "avatar": "a.png",
                "avatar_shape": "shape_05",
                "role": "assistant",
                "kind": "chat",
                "provider": "codex",
                "model": "gpt-5",
                "group_id": "grp-1",
                "pinned": true,
                "unread": true,
                "last_message_preview": "Hello world",
                "last_message_at": "2026-12-09T10:00:00Z",
                "created_at": "2026-01-01T00:00:00Z",
                "updated_at": "2026-12-09T10:00:00Z",
                "personality": "Helpful",
                "background": "bg-hash",
                "sleeping": false,
                "working": true,
                "queued": 3,
                "running": 2,
                "can_change_provider": true,
                "reminders": [{"id": "rem-1"}],
                "work_preview": "Running secret script...",
                "folder_move": {"state": "moving"},
                "pending_actions": 4,
                "reader_pending": 2
            })],
            groups: vec![json!({"id": "grp-1", "name": "Work", "secret": "strip-me"})],
            islands: vec![json!({
                "id": "isl-1",
                "bot_id": "bot-1",
                "name": "Inbox",
                "emoji": "📬",
                "pinned": true,
                "kind": "mail",
                "frozen": false,
                "data": {"emails": ["private"]},
                "code": "console.log('secret')",
                "secrets": {"api_key": "sk-1234567890"},
                "asks": [{"id": "ask-1"}]
            })],
            selected: Some("bot-1".into()),
            thread: Some("thr-1".into()),
            threads: vec![json!({
                "id": "thr-1",
                "title": "Main Thread",
                "working": true,
                "running": true,
                "pending_approvals": 5
            })],
            ..State::default()
        };
        let mut messages = Vec::new();
        for i in 0..30 {
            messages.push(json!({
                "id": i,
                "role": if i % 2 == 0 { "user" } else { "assistant" },
                "text": format!("Message #{i}"),
                "streaming": i == 29
            }));
        }
        // Inject forbidden secret/action/approval cards that must be stripped.
        messages.push(json!({
            "id": 100,
            "role": "approval",
            "text": "Approve rm -rf",
            "action": {"id": "act-1", "status": "pending"}
        }));
        messages.push(json!({
            "id": 101,
            "role": "question",
            "text": "Enter your password",
            "action": {"id": "act-2", "status": "pending"}
        }));
        messages.push(json!({
            "id": 102,
            "role": "assistant",
            "kind": "secret",
            "text": "Prompting for secret",
            "secret": true
        }));
        messages.push(json!({
            "id": 103,
            "role": "assistant",
            "text": "Visible final message",
            "streaming": true
        }));
        state.replace_messages(messages);
        state
    }

    #[test]
    fn round_trip_sanitizes_secrets_caps_messages_and_sets_unix_mode() {
        let dir = tempfile::tempdir().unwrap();
        prepare_profile(dir.path(), true);
        let state = sample_state();
        let scope = test_scope();

        assert!(save(dir.path(), &state, &scope));
        let target = snapshot_path(dir.path());
        assert!(target.is_file());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "snapshot.json must have 0o600 permissions");
        }

        let hooks = crate::hooks::default_hooks();
        let loaded = load(dir.path(), hooks.as_ref()).expect("snapshot should load");
        assert_eq!(loaded.version, SNAPSHOT_VERSION);
        assert_eq!(loaded.scope, scope);
        assert_eq!(loaded.selected.as_deref(), Some("bot-1"));
        assert_eq!(loaded.thread.as_deref(), Some("thr-1"));

        // Boot keeps only minimal display fields, strips secrets/transient fields.
        assert_eq!(loaded.boot["owner"], "owner-1");
        assert_eq!(loaded.boot["primary"], "primary-1");
        assert_eq!(loaded.boot["owner_avatar"], "avatar-url");
        assert_eq!(loaded.boot["currency"], "USD");
        assert_eq!(loaded.boot["team"]["company"], "gen12345678");
        assert!(loaded.boot.get("csrf_token").is_none());
        assert!(loaded.boot.get("redirect_uris").is_none());
        assert!(loaded.boot.get("cli_jobs").is_none());
        assert!(loaded.boot["team"].get("csrf_token").is_none());

        // Bots preserve sidebar display fields and strip active/pending markers.
        assert_eq!(loaded.bots.len(), 1);
        let bot = &loaded.bots[0];
        assert_eq!(bot["id"], "bot-1");
        assert_eq!(bot["name"], "Alpha");
        assert_eq!(bot["last_message_preview"], "Hello world");
        assert_eq!(bot["working"], false);
        assert_eq!(bot["queued"], 0);
        assert_eq!(bot["running"], 0);
        assert_eq!(bot["can_change_provider"], false);
        assert!(bot.get("reminders").is_none());
        assert!(bot.get("work_preview").is_none());
        assert!(bot.get("folder_move").is_none());
        assert!(bot.get("pending_actions").is_none());
        assert!(bot.get("reader_pending").is_none());

        // Islands strip data, code, secrets, asks.
        assert_eq!(loaded.islands.len(), 1);
        let island = &loaded.islands[0];
        assert_eq!(island["id"], "isl-1");
        assert_eq!(island["name"], "Inbox");
        assert!(island.get("data").is_none());
        assert!(island.get("code").is_none());
        assert!(island.get("secrets").is_none());
        assert!(island.get("asks").is_none());

        // Groups strip unexpected fields.
        assert_eq!(loaded.groups.len(), 1);
        assert!(loaded.groups[0].get("secret").is_none());

        // Threads force idle markers.
        assert_eq!(loaded.threads.len(), 1);
        assert_eq!(loaded.threads[0]["working"], false);
        assert_eq!(loaded.threads[0]["running"], false);
        assert!(loaded.threads[0].get("pending_approvals").is_none());

        // Messages capped at <= 24, forbidden cards stripped, streaming forced false.
        assert_eq!(loaded.messages.len(), MAX_SNAPSHOT_MESSAGES);
        assert!(loaded.messages.iter().all(|m| m["role"] != "approval"
            && m["role"] != "question"
            && m.get("action").is_none()
            && m.get("secret").is_none()));
        assert_eq!(
            loaded.messages.last().unwrap()["text"],
            "Visible final message"
        );
        assert_eq!(loaded.messages.last().unwrap()["streaming"], false);
    }

    #[test]
    fn enforces_max_snapshot_bytes_by_trimming_messages() {
        let dir = tempfile::tempdir().unwrap();
        prepare_profile(dir.path(), true);
        let mut state = sample_state();
        let big_body = "x".repeat(25 * 1024);
        let messages: Vec<Value> = (0..24)
            .map(|i| {
                json!({
                    "id": i,
                    "role": "assistant",
                    "text": format!("msg-{i}-{big_body}")
                })
            })
            .collect();
        state.replace_messages(messages);

        assert!(save(dir.path(), &state, &test_scope()));
        let raw = fs::read(snapshot_path(dir.path())).unwrap();
        assert!(
            raw.len() <= MAX_SNAPSHOT_BYTES,
            "snapshot size {} exceeded cap {}",
            raw.len(),
            MAX_SNAPSHOT_BYTES
        );
        let hooks = crate::hooks::default_hooks();
        let loaded = load(dir.path(), hooks.as_ref()).expect("trimmed snapshot should still load");
        assert!(loaded.messages.len() < 24);
        assert!(!loaded.messages.is_empty());
        assert!(
            loaded.messages.last().unwrap()["text"]
                .as_str()
                .unwrap()
                .starts_with("msg-23-"),
            "trimming must preserve the newest messages"
        );
    }

    #[test]
    fn refuses_load_on_account_left_language_mismatch_stale_or_corrupt_json() {
        let dir = tempfile::tempdir().unwrap();
        prepare_profile(dir.path(), true);
        let state = sample_state();
        let hooks = crate::hooks::default_hooks();
        assert!(save(dir.path(), &state, &test_scope()));
        assert!(load(dir.path(), hooks.as_ref()).is_some());

        // 1. account-left refuses load.
        let left_path = dir.path().join(ACCOUNT_LEFT_FILE);
        fs::write(&left_path, "alice@example.test").unwrap();
        assert!(load(dir.path(), hooks.as_ref()).is_none());
        fs::remove_file(&left_path).unwrap();
        assert!(load(dir.path(), hooks.as_ref()).is_some());

        // 2. Language mismatch refuses load.
        let mut wrong_lang: StartupSnapshot =
            serde_json::from_slice(&fs::read(snapshot_path(dir.path())).unwrap()).unwrap();
        wrong_lang.language = if genmubot_client_core::i18n::current() == "ja" {
            "fr".into()
        } else {
            "ja".into()
        };
        fs::write(
            snapshot_path(dir.path()),
            serde_json::to_vec(&wrong_lang).unwrap(),
        )
        .unwrap();
        assert!(load(dir.path(), hooks.as_ref()).is_none());

        // 3. Stale timestamp (> 30 days) refuses load.
        let mut stale = wrong_lang.clone();
        stale.language = genmubot_client_core::i18n::current().to_owned();
        stale.saved_at = unix_now_secs().saturating_sub(MAX_SNAPSHOT_AGE_SECS + 60);
        fs::write(
            snapshot_path(dir.path()),
            serde_json::to_vec(&stale).unwrap(),
        )
        .unwrap();
        assert!(load(dir.path(), hooks.as_ref()).is_none());

        // 4. Corrupted JSON refuses load.
        fs::write(snapshot_path(dir.path()), b"{not-valid-json").unwrap();
        assert!(load(dir.path(), hooks.as_ref()).is_none());

        // 5. clear() removes file.
        clear(dir.path());
        assert!(!snapshot_path(dir.path()).exists());
    }

    #[test]
    fn hook_policy_controls_snapshot_loading_without_account_name() {
        struct DenySnapshotHooks;
        impl crate::hooks::SessionHooks for DenySnapshotHooks {
            fn allows_startup_snapshot(&self, _profile: &Path) -> bool {
                false
            }
        }
        impl crate::hooks::ClientHooks for DenySnapshotHooks {
            fn session(&self) -> &dyn crate::hooks::SessionHooks {
                self
            }
            fn navigation(&self) -> &dyn crate::hooks::NavigationHooks {
                &crate::hooks::NoopClientHooks
            }
            fn decorators(&self) -> &dyn crate::hooks::DecoratorHooks {
                &crate::hooks::NoopClientHooks
            }
            fn runtime(&self) -> &dyn crate::hooks::RuntimeHooks {
                &crate::hooks::NoopClientHooks
            }
        }

        let dir = tempfile::tempdir().unwrap();
        prepare_profile(dir.path(), false);
        let state = sample_state();
        assert!(save(dir.path(), &state, &test_scope()));

        assert!(
            load(dir.path(), &crate::hooks::NoopClientHooks).is_some(),
            "OSS local-only profile without account-name should load snapshot"
        );
        assert!(
            load(dir.path(), &DenySnapshotHooks).is_none(),
            "when session hook denies startup snapshot, load must return None"
        );
    }

    #[test]
    fn save_async_coalesces_writes_and_flush_completes_before_clear() {
        let dir = tempfile::tempdir().unwrap();
        prepare_profile(dir.path(), true);
        let mut state = sample_state();
        let scope = test_scope();

        assert!(save_async(dir.path(), &state, &scope));
        state.selected = Some("bot-2".into());
        assert!(save_async(dir.path(), &state, &scope));
        flush_profile(dir.path());

        let loaded = load(dir.path(), &crate::hooks::NoopClientHooks)
            .expect("flushed async snapshot must load");
        assert_eq!(loaded.selected.as_deref(), Some("bot-2"));

        assert!(save_async(dir.path(), &state, &scope));
        clear(dir.path());
        flush_profile(dir.path());
        assert!(
            !snapshot_path(dir.path()).exists(),
            "clear must wait for/cancel in-flight async save without resurrecting file"
        );
    }
}
