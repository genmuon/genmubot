//! In-process warm `codex app-server` pool keyed 1:1 by `(bot_id, thread_id)`.
//! Entries are checked out exclusively for the duration of a turn and only reused when the
//! complete security fingerprint (`WarmKey`), active thread ID, and child liveness all match.
use super::{command::Walls, Access, Command, Path, PathBuf, Vendor};
use crate::codex_bridge::WarmCodex;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    ffi::OsString,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

pub const MAX_ENTRIES: usize = 8;
pub const IDLE_TTL: Duration = Duration::from_secs(15 * 60);

pub type WarmSlot = (String, String);

/// Complete security fingerprint for a warm `codex app-server` process.
/// Any difference in any field triggers immediate eviction and cold respawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WarmKey {
    pub provider: String,
    pub bot_id: String,
    pub thread_id: String,
    pub project: PathBuf,
    pub executable_id: (PathBuf, SystemTime, u64),
    pub effective_access: Access,
    pub plan_mode: bool,
    pub compact_mode: bool,
    pub approval_policy: String,
    pub managed_mcp: bool,
    pub team_desktop: bool,
    pub scoped_api_profile: Option<PathBuf>,
    pub choice: (Option<String>, Option<String>, Option<String>),
    pub vendor_hash: Option<[u8; 32]>,
    pub walls_hash: [u8; 32],
    pub tools_schema_hash: [u8; 32],
    pub env_hash: [u8; 32],
    pub team_policy_epoch: u64,
    pub workspace_digest: u64,
}

fn update_len_bytes(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

#[cfg_attr(not(unix), allow(dead_code))]
fn update_opt_path(hasher: &mut Sha256, path: Option<&Path>) {
    match path {
        Some(path) => {
            hasher.update([1]);
            update_len_bytes(hasher, path.as_os_str().as_encoded_bytes());
        }
        None => hasher.update([0]),
    }
}

pub fn executable_identity(path: &Path) -> Option<(PathBuf, SystemTime, u64)> {
    let canonical = std::fs::canonicalize(path).ok()?;
    let meta = std::fs::metadata(&canonical).ok()?;
    Some((canonical, meta.modified().ok()?, meta.len()))
}

pub fn hash_vendor(vendor: &Vendor) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update([u8::from(vendor.company)]);
    update_len_bytes(&mut hasher, vendor.id.as_bytes());
    update_len_bytes(&mut hasher, vendor.name.as_bytes());
    update_len_bytes(&mut hasher, vendor.base_url.as_bytes());
    update_len_bytes(&mut hasher, vendor.key.as_bytes());
    hasher.update(vendor.version.to_le_bytes());
    hasher.finalize().into()
}

#[cfg_attr(not(unix), allow(dead_code))]
pub(super) fn hash_walls(
    walls: &Walls,
    sandbox_args: &[String],
    vault_boundary: Option<super::local_vault::Boundary>,
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update([match vault_boundary {
        None => 0,
        Some(super::local_vault::Boundary::Native) => 1,
        Some(super::local_vault::Boundary::Seatbelt) => 2,
        Some(super::local_vault::Boundary::Bubblewrap) => 3,
        Some(super::local_vault::Boundary::SeatbeltFallback) => 4,
        Some(super::local_vault::Boundary::BubblewrapFallback) => 5,
    }]);
    hasher.update((walls.paths.len() as u64).to_le_bytes());
    for path in &walls.paths {
        update_len_bytes(&mut hasher, path.as_os_str().as_encoded_bytes());
    }
    update_opt_path(&mut hasher, walls.shared.as_deref());
    hasher.update((walls.hosts.len() as u64).to_le_bytes());
    for host in &walls.hosts {
        update_len_bytes(&mut hasher, host.as_bytes());
    }
    hasher.update((walls.deployment_hosts.len() as u64).to_le_bytes());
    for host in &walls.deployment_hosts {
        update_len_bytes(&mut hasher, host.as_bytes());
    }
    hasher.update([
        u8::from(walls.managed_network),
        u8::from(walls.offline),
        u8::from(walls.exits),
    ]);
    update_opt_path(&mut hasher, walls.attachments.as_deref());
    update_opt_path(&mut hasher, walls.work.as_deref());
    update_opt_path(&mut hasher, walls.vault_root.as_deref());
    update_opt_path(&mut hasher, walls.vault.as_deref());
    hasher.update((sandbox_args.len() as u64).to_le_bytes());
    for arg in sandbox_args {
        update_len_bytes(&mut hasher, arg.as_bytes());
    }
    hasher.finalize().into()
}

fn hash_canonical_json(hasher: &mut Sha256, value: &Value) {
    match value {
        Value::Null => hasher.update([0]),
        Value::Bool(b) => hasher.update([1, u8::from(*b)]),
        Value::Number(n) => {
            hasher.update([2]);
            update_len_bytes(hasher, n.to_string().as_bytes());
        }
        Value::String(s) => {
            hasher.update([3]);
            update_len_bytes(hasher, s.as_bytes());
        }
        Value::Array(items) => {
            hasher.update([4]);
            hasher.update((items.len() as u64).to_le_bytes());
            for item in items {
                hash_canonical_json(hasher, item);
            }
        }
        Value::Object(map) => {
            hasher.update([5]);
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by_key(|(a, _)| *a);
            hasher.update((entries.len() as u64).to_le_bytes());
            for (k, v) in entries {
                update_len_bytes(hasher, k.as_bytes());
                hash_canonical_json(hasher, v);
            }
        }
    }
}

pub fn hash_tools_schema(tools: &Value) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hash_canonical_json(&mut hasher, tools);
    hasher.finalize().into()
}

/// Hash the effective environment that a child `Command` will inherit and override.
pub fn hash_command_env(command: &Command, env_cleared: bool) -> [u8; 32] {
    let mut effective: BTreeMap<OsString, OsString> = if env_cleared {
        BTreeMap::new()
    } else {
        std::env::vars_os().collect()
    };
    for (key, value) in command.as_std().get_envs() {
        match value {
            Some(val) => {
                effective.insert(key.to_os_string(), val.to_os_string());
            }
            None => {
                effective.remove(key);
            }
        }
    }
    let mut hasher = Sha256::new();
    hasher.update([u8::from(env_cleared)]);
    hasher.update((effective.len() as u64).to_le_bytes());
    for (key, value) in effective {
        update_len_bytes(&mut hasher, key.as_encoded_bytes());
        update_len_bytes(&mut hasher, value.as_encoded_bytes());
    }
    hasher.finalize().into()
}

pub fn team_policy_epoch(policy: Option<&Arc<crate::hooks::Caps>>) -> u64 {
    let Some(caps) = policy else {
        return 0;
    };
    let mut hasher = Sha256::new();
    hasher.update((Arc::as_ptr(caps) as usize as u64).to_le_bytes());
    if let Ok(bytes) = serde_json::to_vec(caps.as_ref()) {
        update_len_bytes(&mut hasher, &bytes);
    }
    let digest = hasher.finalize();
    u64::from_le_bytes(digest[..8].try_into().unwrap())
}

fn read_regular_bounded_no_follow(path: &Path, limit: usize) -> Option<Vec<u8>> {
    use std::io::Read;
    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .ok()?
    };
    #[cfg(not(unix))]
    let file = {
        let meta = std::fs::symlink_metadata(path).ok()?;
        if crate::attachments::workspace_files::is_link(&meta) || !meta.is_file() {
            return None;
        }
        std::fs::File::open(path).ok()?
    };
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(limit as u64).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

fn mtime_nanos(meta: &std::fs::Metadata) -> u128 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos())
}

type WorkspaceFileHashCache = Mutex<HashMap<PathBuf, (u64, u128, [u8; 32])>>;

const WORKSPACE_FILE_HASH_CACHE_CAP: usize = 2048;

fn workspace_file_hash_cache() -> &'static WorkspaceFileHashCache {
    static CACHE: std::sync::OnceLock<WorkspaceFileHashCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cached_regular_file_digest(
    path: &Path,
    meta: &std::fs::Metadata,
    limit: usize,
) -> Option<[u8; 32]> {
    let len = meta.len();
    let mtime = mtime_nanos(meta);
    if mtime > 0 {
        if let Some(&(cached_len, cached_mtime, digest)) = workspace_file_hash_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(path)
        {
            if cached_len == len && cached_mtime == mtime {
                return Some(digest);
            }
        }
    }
    let bytes = read_regular_bounded_no_follow(path, limit)?;
    let digest: [u8; 32] = Sha256::digest(&bytes).into();
    if mtime > 0 {
        let mut cache = workspace_file_hash_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if cache.len() >= WORKSPACE_FILE_HASH_CACHE_CAP && !cache.contains_key(path) {
            if let Some(first_key) = cache.keys().next().cloned() {
                cache.remove(&first_key);
            }
        }
        cache.insert(path.to_path_buf(), (len, mtime, digest));
    }
    Some(digest)
}

/// Fast fingerprint over `<project>/AGENTS.md` (metadata + bounded content) and
/// `<project>/skills/*.md` (sorted filenames + metadata + bounded content) so editing
/// instructions, switching Personality, or adding/editing/deleting workspace skills
/// invalidates stale warm processes immediately.
pub fn workspace_digest(project: &Path) -> u64 {
    const AGENTS_READ_LIMIT: usize = 256 * 1024;
    const SKILL_READ_LIMIT: usize = 64 * 1024;
    const MAX_SKILL_CONTENT_READS: usize = 512;

    let mut hasher = Sha256::new();
    let agents_path = project.join("AGENTS.md");
    match std::fs::symlink_metadata(&agents_path) {
        Ok(meta) if meta.file_type().is_file() => {
            hasher.update([1]);
            hasher.update(meta.len().to_le_bytes());
            hasher.update(mtime_nanos(&meta).to_le_bytes());
            if let Some(digest) = cached_regular_file_digest(&agents_path, &meta, AGENTS_READ_LIMIT)
            {
                hasher.update([1]);
                hasher.update(digest);
            } else {
                hasher.update([0]);
            }
        }
        Ok(_) => hasher.update([2]),
        Err(_) => hasher.update([0]),
    }

    let skills_dir = project.join("skills");
    match std::fs::symlink_metadata(&skills_dir) {
        Ok(dir_meta) if dir_meta.file_type().is_dir() => {
            let mut skills: Vec<(String, PathBuf, std::fs::Metadata)> =
                std::fs::read_dir(&skills_dir)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter_map(|entry| {
                        let os_name = entry.file_name();
                        let name = os_name.to_str()?;
                        if name.starts_with('.') || name.len() <= 3 {
                            return None;
                        }
                        let split = name.len() - 3;
                        if !name.is_char_boundary(split)
                            || !name[split..].eq_ignore_ascii_case(".md")
                        {
                            return None;
                        }
                        let path = entry.path();
                        let meta = std::fs::symlink_metadata(&path).ok()?;
                        if !meta.file_type().is_file() {
                            return None;
                        }
                        Some((name.to_owned(), path, meta))
                    })
                    .collect();
            skills.sort_by(|a, b| a.0.cmp(&b.0));
            hasher.update([1]);
            hasher.update((skills.len() as u64).to_le_bytes());
            for (idx, (name, path, meta)) in skills.into_iter().enumerate() {
                update_len_bytes(&mut hasher, name.as_bytes());
                hasher.update(meta.len().to_le_bytes());
                hasher.update(mtime_nanos(&meta).to_le_bytes());
                if idx < MAX_SKILL_CONTENT_READS && meta.len() <= SKILL_READ_LIMIT as u64 {
                    if let Some(digest) = cached_regular_file_digest(&path, &meta, SKILL_READ_LIMIT)
                    {
                        hasher.update([1]);
                        hasher.update(digest);
                        continue;
                    }
                }
                hasher.update([0]);
            }
        }
        Ok(_) => hasher.update([2]),
        Err(_) => hasher.update([0]),
    }

    let digest = hasher.finalize();
    u64::from_le_bytes(digest[..8].try_into().unwrap())
}

struct WarmEntry {
    id: u64,
    key: WarmKey,
    codex: WarmCodex,
    last_used: Instant,
}

struct PoolState {
    entries: HashMap<WarmSlot, WarmEntry>,
    closed: bool,
    next_id: u64,
}

fn sweep_expired(
    entries: &mut HashMap<WarmSlot, WarmEntry>,
    ttl: Duration,
    now: Instant,
) -> Vec<WarmEntry> {
    let expired_slots: Vec<WarmSlot> = entries
        .iter()
        .filter(|(_, entry)| now.saturating_duration_since(entry.last_used) >= ttl)
        .map(|(slot, _)| slot.clone())
        .collect();
    expired_slots
        .into_iter()
        .filter_map(|slot| entries.remove(&slot))
        .collect()
}

pub struct WarmPool {
    state: Arc<Mutex<PoolState>>,
    capacity: usize,
    ttl: Duration,
}

impl Default for WarmPool {
    fn default() -> Self {
        Self::new()
    }
}

impl WarmPool {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(PoolState {
                entries: HashMap::new(),
                closed: false,
                next_id: 1,
            })),
            capacity: MAX_ENTRIES,
            ttl: IDLE_TTL,
        }
    }

    #[cfg(all(test, unix))]
    fn with_limits(capacity: usize, ttl: Duration) -> Self {
        Self {
            capacity,
            ttl,
            ..Self::new()
        }
    }

    /// Spawn a lightweight background reaper that drops expired entries using a weak reference,
    /// stopping automatically when the owning `Arc<WarmPool>` is dropped.
    pub fn start_reaper(pool: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let weak = Arc::downgrade(pool);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(30));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            tick.tick().await;
            loop {
                tick.tick().await;
                let Some(pool) = weak.upgrade() else {
                    break;
                };
                pool.reap_expired();
            }
        })
    }

    /// Check out an existing warm process for `slot` exclusively.
    /// Returns `Some(WarmCodex)` ONLY if the security fingerprint (`key`), `expected_thread_id`,
    /// idle stdout cleanliness, and child process liveness all match; otherwise evicts & kills any
    /// mismatched/dead/dirty entry.
    pub fn checkout(
        &self,
        slot: &WarmSlot,
        key: &WarmKey,
        expected_thread_id: Option<&str>,
    ) -> Option<WarmCodex> {
        let now = Instant::now();
        let (candidate, expired) = {
            let mut state = self.state.lock().unwrap();
            let expired = sweep_expired(&mut state.entries, self.ttl, now);
            let candidate = state.entries.remove(slot);
            (candidate, expired)
        };
        drop(expired);
        let mut entry = candidate?;
        let dirty = entry.codex.disarm_idle_evict();
        let thread_matches =
            expected_thread_id.is_some() && expected_thread_id == entry.codex.active_thread_id();
        if !dirty && entry.key == *key && thread_matches && entry.codex.is_alive() {
            Some(entry.codex)
        } else {
            // Mismatch, dirty idle stdout, or dead child: drop immediately (kills process group & removes lease).
            drop(entry);
            None
        }
    }

    /// Return a healthy warm process to the pool, evicting expired entries and LRU entries over
    /// capacity (`MAX_ENTRIES`). Drops immediately if the pool is closed.
    pub fn checkin(&self, slot: WarmSlot, key: WarmKey, mut codex: WarmCodex) {
        if self.capacity == 0
            || codex.active_thread_id().is_none()
            || codex.is_dirty()
            || !codex.is_alive()
        {
            drop(codex);
            return;
        }
        let now = Instant::now();
        let (rejected, to_drop) = {
            let mut state = self.state.lock().unwrap();
            if state.closed {
                (Some(codex), Vec::new())
            } else {
                let entry_id = state.next_id;
                state.next_id = state.next_id.wrapping_add(1);
                let weak_state = Arc::downgrade(&self.state);
                let slot_for_evict = slot.clone();
                let armed = codex.arm_idle_evict(Box::new(move || {
                    let Some(state) = weak_state.upgrade() else {
                        return;
                    };
                    let removed = {
                        let mut guard = state.lock().unwrap();
                        if guard
                            .entries
                            .get(&slot_for_evict)
                            .is_some_and(|e| e.id == entry_id)
                        {
                            guard.entries.remove(&slot_for_evict)
                        } else {
                            None
                        }
                    };
                    drop(removed);
                }));
                if !armed {
                    (Some(codex), Vec::new())
                } else {
                    let mut evicted = sweep_expired(&mut state.entries, self.ttl, now);
                    if let Some(previous) = state.entries.remove(&slot) {
                        evicted.push(previous);
                    }
                    while state.entries.len() >= self.capacity {
                        let oldest = state
                            .entries
                            .iter()
                            .min_by_key(|(_, entry)| entry.last_used)
                            .map(|(k, _)| k.clone());
                        match oldest.and_then(|k| state.entries.remove(&k)) {
                            Some(entry) => evicted.push(entry),
                            None => break,
                        }
                    }
                    state.entries.insert(
                        slot,
                        WarmEntry {
                            id: entry_id,
                            key,
                            codex,
                            last_used: now,
                        },
                    );
                    (None, evicted)
                }
            }
        };
        drop(rejected);
        drop(to_drop);
    }

    /// The process groups kept warm between turns.
    #[cfg(unix)]
    pub(crate) fn groups(&self) -> Vec<u32> {
        let state = self.state.lock().unwrap();
        let entries = state.entries.values();
        entries.filter_map(|entry| entry.codex.pid()).collect()
    }

    pub fn evict_slot(&self, slot: &WarmSlot) {
        let removed = self.state.lock().unwrap().entries.remove(slot);
        drop(removed);
    }

    fn evict_where(&self, mut gone: impl FnMut(&WarmEntry) -> bool) {
        let removed: Vec<WarmEntry> = self
            .state
            .lock()
            .unwrap()
            .entries
            .extract_if(|_, entry| gone(entry))
            .map(|(_, entry)| entry)
            .collect();
        drop(removed);
    }

    pub fn evict_bot(&self, bot_id: &str) {
        self.evict_where(|entry| entry.key.bot_id == bot_id);
    }

    pub fn evict_provider(&self, provider: &str) {
        self.evict_where(|entry| entry.key.provider == provider);
    }

    /// Permanently close the pool (e.g. during shutdown/retirement), evicting all current entries
    /// and rejecting any subsequent `checkin` calls.
    pub fn close(&self) {
        let removed: Vec<WarmEntry> = {
            let mut state = self.state.lock().unwrap();
            state.closed = true;
            state.entries.drain().map(|(_, entry)| entry).collect()
        };
        drop(removed);
    }

    pub fn evict_all(&self) {
        self.evict_where(|_| true);
    }

    pub fn reap_expired(&self) -> usize {
        let now = Instant::now();
        let removed = {
            let mut state = self.state.lock().unwrap();
            sweep_expired(&mut state.entries, self.ttl, now)
        };
        let count = removed.len();
        drop(removed);
        count
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.state.lock().unwrap().entries.len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::{
        codex_bridge::TurnError,
        runner::command::protected_paths,
        tool_proxy::{Executor, WarmToolLease},
    };
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;
    use tokio::sync::watch;

    /// Tiny fake `codex app-server` script (Python 3) that:
    /// - handles `initialize`, `initialized`, `thread/start`, `thread/resume`, `turn/start`
    /// - records initialize count & turn count + request IDs + PID
    /// - supports special prompts:
    ///   - `"FAIL"` -> emits `turn/completed` with `status: "failed"`
    ///   - `"HANG"` -> sleeps forever (for cancellation test)
    ///   - `"ASK"` -> sends `item/commandExecution/requestApproval` and echoes decision in reply
    ///   - `"STDERR_FLOOD"` -> writes >128 KiB to stderr to prove background drainer prevents pipe deadlock
    fn write_fake_codex(dir: &Path) -> PathBuf {
        let script = dir.join("fake-codex");
        let body = r#"#!/usr/bin/env python3
import json, os, sys, time

pid = os.getpid()
init_count = 0
turn_count = 0
thread_id = f"thr-{pid}"

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    method = msg.get("method")
    req_id = msg.get("id")
    if method == "initialize":
        init_count += 1
        send({"id": req_id, "result": {"server": "fake", "pid": pid}})
    elif method == "initialized":
        pass
    elif method == "thread/start":
        send({"id": req_id, "result": {"thread": {"id": thread_id}}})
    elif method == "thread/resume":
        thread_id = msg["params"]["threadId"]
        send({"id": req_id, "result": {"thread": {"id": thread_id}}})
    elif method == "turn/start":
        turn_count += 1
        text = msg["params"]["input"][0]["text"]
        send({"id": req_id, "result": {"turn": {"id": f"turn-{turn_count}"}}})
        send({"method": "turn/started", "params": {"threadId": thread_id}})
        if text == "HANG":
            time.sleep(60)
            sys.exit(0)
        if text == "FAIL":
            send({"method": "turn/completed", "params": {"threadId": thread_id, "turn": {"id": f"turn-{turn_count}", "status": "failed", "error": {"message": "synthetic failure"}}}})
            continue
        if text == "IDLE_SPAM":
            send({"method": "item/started", "params": {"threadId": thread_id, "item": {"type": "agentMessage", "id": f"m-{turn_count}", "text": ""}}})
            send({"method": "item/agentMessage/delta", "params": {"threadId": thread_id, "itemId": f"m-{turn_count}", "delta": "ok"}})
            send({"method": "item/completed", "params": {"threadId": thread_id, "item": {"type": "agentMessage", "id": f"m-{turn_count}", "text": "ok"}}})
            send({"method": "turn/completed", "params": {"threadId": thread_id, "turn": {"id": f"turn-{turn_count}", "status": "completed"}}})
            time.sleep(0.05)
            send({"method": "turn/completed", "params": {"threadId": thread_id, "turn": {"id": f"turn-{turn_count}", "status": "completed"}}})
            continue
        if text == "STDERR_FLOOD":
            for i in range(256):
                sys.stderr.write(f"stderr-line-{i}-" + ("x" * 512) + "\n")
            sys.stderr.flush()
        decision = None
        if text == "ASK":
            send({"id": 900 + turn_count, "method": "item/commandExecution/requestApproval", "params": {"itemId": "c1", "command": "echo hi", "cwd": "/tmp"}})
            reply_raw = sys.stdin.readline()
            reply_msg = json.loads(reply_raw)
            decision = reply_msg.get("result", {}).get("decision")
        reply = f"pid={pid} init={init_count} turn={turn_count} req={req_id} prompt={text}"
        if decision is not None:
            reply += f" decision={decision}"
        send({"method": "item/started", "params": {"threadId": thread_id, "item": {"type": "agentMessage", "id": f"m-{turn_count}", "text": ""}}})
        send({"method": "item/agentMessage/delta", "params": {"threadId": thread_id, "itemId": f"m-{turn_count}", "delta": reply}})
        send({"method": "item/completed", "params": {"threadId": thread_id, "item": {"type": "agentMessage", "id": f"m-{turn_count}", "text": reply}}})
        send({"method": "thread/tokenUsage/updated", "params": {"threadId": thread_id, "tokenUsage": {"last": {"inputTokens": 10 * turn_count, "cachedInputTokens": 0, "outputTokens": 5, "reasoningOutputTokens": 0}}}})
        send({"method": "turn/completed", "params": {"threadId": thread_id, "turn": {"id": f"turn-{turn_count}", "status": "completed"}}})
"#;
        std::fs::write(&script, body).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        script
    }

    fn pid_alive(pid: u32) -> bool {
        // SAFETY: signal 0 only checks existence without sending a signal.
        unsafe { libc::kill(pid as i32, 0) == 0 }
    }

    async fn wait_pid_dead(pid: u32) -> bool {
        for _ in 0..40 {
            if !pid_alive(pid) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        !pid_alive(pid)
    }

    #[allow(clippy::too_many_arguments)]
    fn make_key(
        bin: &Path,
        project: &Path,
        bot_id: &str,
        thread_id: &str,
        plan_mode: bool,
        model: Option<&str>,
        walls_hash: [u8; 32],
        tools: &Value,
    ) -> WarmKey {
        WarmKey {
            provider: "codex".into(),
            bot_id: bot_id.into(),
            thread_id: thread_id.into(),
            project: project.to_path_buf(),
            executable_id: executable_identity(bin).unwrap(),
            effective_access: if plan_mode {
                Access::ReadOnly
            } else {
                Access::Workspace
            },
            plan_mode,
            compact_mode: false,
            approval_policy: "on-request".into(),
            managed_mcp: false,
            team_desktop: false,
            scoped_api_profile: None,
            choice: (model.map(str::to_owned), None, None),
            vendor_hash: None,
            walls_hash,
            tools_schema_hash: hash_tools_schema(tools),
            env_hash: [0u8; 32],
            team_policy_epoch: 0,
            workspace_digest: workspace_digest(project),
        }
    }

    async fn spawn_fake_warm(
        bin: &Path,
        leases_dir: &Path,
        project: &Path,
        resume: Option<&str>,
        approval_policy: &str,
    ) -> WarmCodex {
        let lease = WarmToolLease::start(leases_dir).await.unwrap();
        let lease_arg = format!(
            "mcp_servers.genmubot.args={}",
            json!(["mcp-proxy", "--lease", lease.lease_path().to_str().unwrap()])
        );
        let mut args = vec![
            "-c".into(),
            format!("approval_policy=\"{approval_policy}\""),
            "-c".into(),
            "mcp_servers.genmubot.command=\"/bin/true\"".into(),
            "-c".into(),
            lease_arg,
            "exec".into(),
            "--json".into(),
            "--skip-git-repo-check".into(),
        ];
        if let Some(id) = resume {
            args.push("resume".into());
            args.push(id.into());
        }
        args.push("--".into());
        args.push(String::new());
        WarmCodex::spawn(Command::new(bin), &args, project, lease, None).unwrap()
    }

    fn allow_executor() -> Executor {
        Arc::new(|name, args| {
            Box::pin(async move {
                if name == crate::approvals::permission::TOOL {
                    return Ok(json!({"behavior": "allow", "tool": args["tool_name"]}));
                }
                Ok(json!({"ok": true}))
            })
        })
    }

    impl WarmPool {
        pub async fn seed_for_test(&self, dir: &Path) -> u32 {
            let bin = write_fake_codex(dir);
            let project = dir.join("warm-bot");
            std::fs::create_dir_all(&project).unwrap();
            let leases = dir.join("warm-leases");
            let tools = json!([{"name": "echo"}]);
            let key = make_key(
                &bin, &project, "alpha", "t-warm", false, None, [1; 32], &tools,
            );
            let mut codex = spawn_fake_warm(&bin, &leases, &project, None, "never").await;
            let pid = codex.pid().unwrap();
            let (_stop_tx, mut stop_rx) = watch::channel(false);
            codex
                .run_turn(
                    "hello",
                    tools,
                    allow_executor(),
                    &mut stop_rx,
                    std::future::pending(),
                    tokio::io::sink(),
                    tokio::io::sink(),
                )
                .await
                .unwrap();
            self.checkin(("alpha".into(), "t-warm".into()), key, codex);
            pid
        }
    }

    #[tokio::test]
    async fn turn_2_reuses_exact_same_pid_without_re_initializing_and_resets_usage() {
        let dir = tempfile::tempdir().unwrap();
        let bin = write_fake_codex(dir.path());
        let project = dir.path().join("bot-a");
        std::fs::create_dir_all(&project).unwrap();
        let leases = dir.path().join("leases");
        let pool = WarmPool::new();
        let tools = json!([{"name": crate::approvals::permission::TOOL}]);
        let key = make_key(
            &bin,
            &project,
            "bot-a",
            "t-1",
            false,
            Some("gpt-5"),
            [1; 32],
            &tools,
        );
        let slot = ("bot-a".to_owned(), "t-1".to_owned());

        // Turn 1: pool miss -> spawn fresh WarmCodex.
        assert!(pool.checkout(&slot, &key, None).is_none());
        let mut codex = spawn_fake_warm(&bin, &leases, &project, None, "on-request").await;
        let pid1 = codex.pid().unwrap();
        let (_stop_tx, mut stop_rx) = watch::channel(false);
        let mut out1 = Vec::new();
        let mut err1 = Vec::new();
        let res1 = codex
            .run_turn(
                "ASK",
                tools.clone(),
                allow_executor(),
                &mut stop_rx,
                std::future::pending(),
                &mut out1,
                &mut err1,
            )
            .await
            .unwrap();
        let tid = res1.thread_id.clone().unwrap();
        let out1_text = String::from_utf8(out1).unwrap();
        assert!(out1_text.contains(&format!("\"thread_id\":\"{tid}\"")));
        assert!(out1_text.contains(&format!("pid={pid1} init=1 turn=1")));
        assert!(out1_text.contains("decision=accept"));
        assert!(out1_text.contains("\"input_tokens\":10"));

        pool.checkin(slot.clone(), key.clone(), codex);
        assert_eq!(pool.len(), 1);

        // Turn 2 in same thread: pool hit -> reuses EXACT same PID, init count stays 1!
        let mut codex2 = pool
            .checkout(&slot, &key, Some(&tid))
            .expect("should hit warm pool");
        assert_eq!(codex2.pid().unwrap(), pid1);
        let mut out2 = Vec::new();
        let mut err2 = Vec::new();
        let res2 = codex2
            .run_turn(
                "STDERR_FLOOD",
                tools.clone(),
                allow_executor(),
                &mut stop_rx,
                std::future::pending(),
                &mut out2,
                &mut err2,
            )
            .await
            .unwrap();
        assert_eq!(res2.thread_id.as_deref(), Some(tid.as_str()));
        let out2_text = String::from_utf8(out2).unwrap();
        // Synthetic thread.started emitted on warm reuse too!
        assert!(out2_text.contains(&format!("\"thread_id\":\"{tid}\"")));
        // init=1 (no second initialize!), turn=2, usage reset (20, NOT 10+20=30)!
        assert!(out2_text.contains(&format!("pid={pid1} init=1 turn=2")));
        assert!(out2_text.contains("\"input_tokens\":20"));
        assert!(String::from_utf8(err2).unwrap().contains("stderr-line-255"));

        // Verify monotonic request IDs (turn 2 req id > turn 1 req id).
        let req_id = |text: &str| -> u64 {
            text.split("req=")
                .nth(1)
                .unwrap()
                .split_whitespace()
                .next()
                .unwrap()
                .parse()
                .unwrap()
        };
        assert!(req_id(&out2_text) > req_id(&out1_text));

        drop(codex2);
        assert!(wait_pid_dead(pid1).await);
    }

    #[tokio::test]
    async fn security_fingerprint_or_resume_mismatch_evicts_and_respawns_new_pid() {
        let dir = tempfile::tempdir().unwrap();
        let bin = write_fake_codex(dir.path());
        let data = dir.path().join("data");
        let workspaces = dir.path().join("bots");
        let project = workspaces.join("bot-a");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        let leases = data.join("leases");
        let pool = WarmPool::new();
        let slot = ("bot-a".to_owned(), "t-1".to_owned());
        let (_stop_tx, mut stop_rx) = watch::channel(false);

        let compute_walls_hash = || {
            let paths = protected_paths(&data, &workspaces, &project).unwrap();
            let walls = Walls {
                paths,
                ..Default::default()
            };
            hash_walls(&walls, &[], None)
        };

        let tools_v1 = json!([{"name": "echo", "description": "v1"}]);
        let tools_v2 = json!([{"name": "echo", "description": "v2"}]);

        // Helper: seed the pool with a warm process and return (pid, thread_id).
        let seed = |key: &WarmKey| {
            let bin = bin.clone();
            let leases = leases.clone();
            let project = project.clone();
            let key = key.clone();
            let slot = slot.clone();
            let tools = tools_v1.clone();
            let pool_ref = &pool;
            let mut stop_rx = stop_rx.clone();
            async move {
                let mut codex = spawn_fake_warm(&bin, &leases, &project, None, "never").await;
                let pid = codex.pid().unwrap();
                let res = codex
                    .run_turn(
                        "hello",
                        tools,
                        allow_executor(),
                        &mut stop_rx,
                        std::future::pending(),
                        tokio::io::sink(),
                        tokio::io::sink(),
                    )
                    .await
                    .unwrap();
                let tid = res.thread_id.unwrap();
                pool_ref.checkin(slot, key, codex);
                (pid, tid)
            }
        };

        // 1. plan_mode change -> immediate eviction & kill.
        let base_key = make_key(
            &bin,
            &project,
            "bot-a",
            "t-1",
            false,
            Some("gpt-5"),
            compute_walls_hash(),
            &tools_v1,
        );
        let (pid, tid) = seed(&base_key).await;
        let mut plan_key = base_key.clone();
        plan_key.plan_mode = true;
        plan_key.effective_access = Access::ReadOnly;
        assert!(pool.checkout(&slot, &plan_key, Some(&tid)).is_none());
        assert!(wait_pid_dead(pid).await);

        // 2. tools_schema_hash change -> immediate eviction & kill.
        let (pid, tid) = seed(&base_key).await;
        let mut tools_key = base_key.clone();
        tools_key.tools_schema_hash = hash_tools_schema(&tools_v2);
        assert!(pool.checkout(&slot, &tools_key, Some(&tid)).is_none());
        assert!(wait_pid_dead(pid).await);

        // 3. walls_hash change (new sibling bot folder) -> immediate eviction & kill.
        let (pid, tid) = seed(&base_key).await;
        std::fs::create_dir_all(workspaces.join("bot-sibling")).unwrap();
        let mut walls_key = base_key.clone();
        walls_key.walls_hash = compute_walls_hash();
        assert_ne!(walls_key.walls_hash, base_key.walls_hash);
        assert!(pool.checkout(&slot, &walls_key, Some(&tid)).is_none());
        assert!(wait_pid_dead(pid).await);

        // 4. model change -> immediate eviction & kill.
        let (pid, tid) = seed(&walls_key).await;
        let mut model_key = walls_key.clone();
        model_key.choice.0 = Some("gpt-5-mini".into());
        assert!(pool.checkout(&slot, &model_key, Some(&tid)).is_none());
        assert!(wait_pid_dead(pid).await);

        // 5. resume_id mismatch -> immediate eviction & kill, and respawn yields a new PID.
        let (pid, _tid) = seed(&model_key).await;
        assert!(pool
            .checkout(&slot, &model_key, Some("different-thread-id"))
            .is_none());
        assert!(wait_pid_dead(pid).await);
        let mut respawned = spawn_fake_warm(&bin, &leases, &project, None, "never").await;
        let new_pid = respawned.pid().unwrap();
        assert_ne!(new_pid, pid);
        respawned
            .run_turn(
                "after-respawn",
                tools_v1,
                allow_executor(),
                &mut stop_rx,
                std::future::pending(),
                tokio::io::sink(),
                tokio::io::sink(),
            )
            .await
            .unwrap();
        drop(respawned);
        assert!(wait_pid_dead(new_pid).await);
    }

    #[tokio::test]
    async fn cancelling_or_failing_a_turn_kills_pid_and_never_returns_to_pool() {
        let dir = tempfile::tempdir().unwrap();
        let bin = write_fake_codex(dir.path());
        let project = dir.path().join("bot");
        std::fs::create_dir_all(&project).unwrap();
        let leases = dir.path().join("leases");
        let pool = WarmPool::new();
        let tools = json!([]);

        // Case A: turn.failed -> Err(TurnFailed), dropped & killed, never checked in.
        let mut codex = spawn_fake_warm(&bin, &leases, &project, None, "never").await;
        let fail_pid = codex.pid().unwrap();
        let (_tx, mut rx) = watch::channel(false);
        let err = codex
            .run_turn(
                "FAIL",
                tools.clone(),
                allow_executor(),
                &mut rx,
                std::future::pending(),
                tokio::io::sink(),
                tokio::io::sink(),
            )
            .await
            .unwrap_err();
        assert_eq!(err, TurnError::TurnFailed);
        drop(codex);
        assert!(wait_pid_dead(fail_pid).await);
        assert_eq!(pool.len(), 0);

        // Case B: stop_rx fires mid-turn -> Err(Stopped), dropped & killed, never checked in.
        let mut codex = spawn_fake_warm(&bin, &leases, &project, None, "never").await;
        let stop_pid = codex.pid().unwrap();
        let (stop_tx, mut stop_rx) = watch::channel(false);
        let stopper = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(80)).await;
            let _ = stop_tx.send(true);
        });
        let err = codex
            .run_turn(
                "HANG",
                tools,
                allow_executor(),
                &mut stop_rx,
                std::future::pending(),
                tokio::io::sink(),
                tokio::io::sink(),
            )
            .await
            .unwrap_err();
        stopper.await.unwrap();
        assert_eq!(err, TurnError::Stopped);
        drop(codex);
        assert!(wait_pid_dead(stop_pid).await);
        assert_eq!(pool.len(), 0);
    }

    #[tokio::test]
    async fn lru_cap_evicts_and_kills_oldest_pid_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let bin = write_fake_codex(dir.path());
        let project = dir.path().join("bot");
        std::fs::create_dir_all(&project).unwrap();
        let leases = dir.path().join("leases");
        let pool = WarmPool::new();
        let tools = json!([]);
        let (_tx, mut rx) = watch::channel(false);

        let mut spawned = Vec::new();
        for i in 0..(MAX_ENTRIES + 1) {
            let thread = format!("t-{i}");
            let slot = ("bot".to_owned(), thread.clone());
            let key = make_key(
                &bin,
                &project,
                "bot",
                &thread,
                false,
                None,
                [i as u8; 32],
                &tools,
            );
            let mut codex = spawn_fake_warm(&bin, &leases, &project, None, "never").await;
            let pid = codex.pid().unwrap();
            let res = codex
                .run_turn(
                    "hi",
                    tools.clone(),
                    allow_executor(),
                    &mut rx,
                    std::future::pending(),
                    tokio::io::sink(),
                    tokio::io::sink(),
                )
                .await
                .unwrap();
            let tid = res.thread_id.unwrap();
            pool.checkin(slot.clone(), key.clone(), codex);
            spawned.push((slot, key, pid, tid));
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        assert_eq!(pool.len(), MAX_ENTRIES);
        // Oldest entry (index 0) was evicted and its PID was killed.
        assert!(wait_pid_dead(spawned[0].2).await);
        assert!(pool
            .checkout(&spawned[0].0, &spawned[0].1, Some(&spawned[0].3))
            .is_none());
        // Remaining entries (1..=MAX_ENTRIES) are still alive and reusable.
        for (slot, key, pid, tid) in &spawned[1..] {
            let entry = pool
                .checkout(slot, key, Some(tid))
                .expect("newer entry must remain in pool");
            assert_eq!(entry.pid().unwrap(), *pid);
            pool.checkin(slot.clone(), key.clone(), entry);
        }

        // evict_provider kills all remaining entries.
        pool.evict_provider("codex");
        assert_eq!(pool.len(), 0);
        for (_, _, pid, _) in &spawned[1..] {
            assert!(wait_pid_dead(*pid).await);
        }
    }

    #[tokio::test]
    async fn idle_ttl_reaps_and_kills_expired_entries() {
        let dir = tempfile::tempdir().unwrap();
        let bin = write_fake_codex(dir.path());
        let project = dir.path().join("bot");
        std::fs::create_dir_all(&project).unwrap();
        let leases = dir.path().join("leases");
        let pool = WarmPool::with_limits(MAX_ENTRIES, Duration::from_millis(60));
        let tools = json!([]);
        let slot = ("bot".to_owned(), "t-ttl".to_owned());
        let key = make_key(&bin, &project, "bot", "t-ttl", false, None, [7; 32], &tools);
        let (_tx, mut rx) = watch::channel(false);

        let mut codex = spawn_fake_warm(&bin, &leases, &project, None, "never").await;
        let pid = codex.pid().unwrap();
        let tid = codex
            .run_turn(
                "hi",
                tools,
                allow_executor(),
                &mut rx,
                std::future::pending(),
                tokio::io::sink(),
                tokio::io::sink(),
            )
            .await
            .unwrap()
            .thread_id
            .unwrap();
        pool.checkin(slot.clone(), key.clone(), codex);
        assert_eq!(pool.len(), 1);

        tokio::time::sleep(Duration::from_millis(90)).await;
        assert!(pool.checkout(&slot, &key, Some(&tid)).is_none());
        assert_eq!(pool.len(), 0);
        assert!(wait_pid_dead(pid).await);
    }

    #[tokio::test]
    async fn dead_child_in_pool_is_evicted_on_checkout() {
        let dir = tempfile::tempdir().unwrap();
        let bin = write_fake_codex(dir.path());
        let project = dir.path().join("bot");
        std::fs::create_dir_all(&project).unwrap();
        let leases = dir.path().join("leases");
        let pool = WarmPool::new();
        let tools = json!([]);
        let slot = ("bot".to_owned(), "t-dead".to_owned());
        let key = make_key(
            &bin, &project, "bot", "t-dead", false, None, [9; 32], &tools,
        );
        let (_tx, mut rx) = watch::channel(false);

        let mut codex = spawn_fake_warm(&bin, &leases, &project, None, "never").await;
        let pid = codex.pid().unwrap();
        let tid = codex
            .run_turn(
                "hi",
                tools,
                allow_executor(),
                &mut rx,
                std::future::pending(),
                tokio::io::sink(),
                tokio::io::sink(),
            )
            .await
            .unwrap()
            .thread_id
            .unwrap();
        pool.checkin(slot.clone(), key.clone(), codex);
        assert_eq!(pool.len(), 1);

        // Simulate external crash of the idle warm process (becomes zombie until checkout's
        // `try_wait()` reaps it and detects exit).
        // SAFETY: kill takes no pointers; `pid` is the pooled child this test spawned, still
        // unreaped (the pool holds it), so the pid cannot have been reused.
        unsafe {
            libc::kill(pid as i32, libc::SIGKILL);
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(pool.checkout(&slot, &key, Some(&tid)).is_none());
        assert_eq!(pool.len(), 0);
        assert!(wait_pid_dead(pid).await);
    }

    #[tokio::test]
    async fn closed_pool_evicts_and_drops_post_close_checkin() {
        let dir = tempfile::tempdir().unwrap();
        let bin = write_fake_codex(dir.path());
        let project = dir.path().join("bot");
        std::fs::create_dir_all(&project).unwrap();
        let leases = dir.path().join("leases");
        let pool = WarmPool::new();
        let tools = json!([]);
        let slot1 = ("bot-a".to_owned(), "t-1".to_owned());
        let slot2 = ("bot-b".to_owned(), "t-2".to_owned());
        let key1 = make_key(&bin, &project, "bot-a", "t-1", false, None, [1; 32], &tools);
        let key2 = make_key(&bin, &project, "bot-b", "t-2", false, None, [2; 32], &tools);
        let (_tx, mut rx) = watch::channel(false);

        let mut codex1 = spawn_fake_warm(&bin, &leases, &project, None, "never").await;
        let pid1 = codex1.pid().unwrap();
        codex1
            .run_turn(
                "hi",
                tools.clone(),
                allow_executor(),
                &mut rx,
                std::future::pending(),
                tokio::io::sink(),
                tokio::io::sink(),
            )
            .await
            .unwrap();
        pool.checkin(slot1, key1, codex1);
        assert_eq!(pool.len(), 1);

        let mut codex2 = spawn_fake_warm(&bin, &leases, &project, None, "never").await;
        let pid2 = codex2.pid().unwrap();
        codex2
            .run_turn(
                "hi",
                tools,
                allow_executor(),
                &mut rx,
                std::future::pending(),
                tokio::io::sink(),
                tokio::io::sink(),
            )
            .await
            .unwrap();

        pool.close();
        assert_eq!(pool.len(), 0);
        assert!(wait_pid_dead(pid1).await);

        // Post-close checkin must immediately drop and kill the child.
        pool.checkin(slot2, key2, codex2);
        assert_eq!(pool.len(), 0);
        assert!(wait_pid_dead(pid2).await);
    }

    #[tokio::test]
    async fn unexpected_idle_stdout_evicts_and_kills_entry() {
        let dir = tempfile::tempdir().unwrap();
        let bin = write_fake_codex(dir.path());
        let project = dir.path().join("bot");
        std::fs::create_dir_all(&project).unwrap();
        let leases = dir.path().join("leases");
        let pool = WarmPool::new();
        let tools = json!([]);
        let slot = ("bot".to_owned(), "t-idle-spam".to_owned());
        let key = make_key(
            &bin,
            &project,
            "bot",
            "t-idle-spam",
            false,
            None,
            [3; 32],
            &tools,
        );
        let (_tx, mut rx) = watch::channel(false);

        let mut codex = spawn_fake_warm(&bin, &leases, &project, None, "never").await;
        let pid = codex.pid().unwrap();
        let tid = codex
            .run_turn(
                "IDLE_SPAM",
                tools,
                allow_executor(),
                &mut rx,
                std::future::pending(),
                tokio::io::sink(),
                tokio::io::sink(),
            )
            .await
            .unwrap()
            .thread_id
            .unwrap();
        pool.checkin(slot.clone(), key.clone(), codex);

        // Wait for unsolicited stdout emitted 50ms after turn/completed to trigger eviction.
        assert!(wait_pid_dead(pid).await);
        assert_eq!(pool.len(), 0);
        assert!(pool.checkout(&slot, &key, Some(&tid)).is_none());
    }

    #[tokio::test]
    async fn workspace_instructions_and_skills_changes_invalidate_and_evict_warm_codex() {
        let dir = tempfile::tempdir().unwrap();
        let bin = write_fake_codex(dir.path());
        let project = dir.path().join("bot");
        std::fs::create_dir_all(&project).unwrap();
        let leases = dir.path().join("leases");
        let pool = WarmPool::new();
        let tools = json!([]);
        let slot = ("bot".to_owned(), "t-instructions".to_owned());
        let (_tx, rx) = watch::channel(false);

        let seed_current = || {
            let bin = bin.clone();
            let leases = leases.clone();
            let project = project.clone();
            let tools = tools.clone();
            let slot = slot.clone();
            let pool_ref = &pool;
            let mut rx = rx.clone();
            async move {
                let key = make_key(
                    &bin,
                    &project,
                    "bot",
                    "t-instructions",
                    false,
                    None,
                    [5; 32],
                    &tools,
                );
                let mut codex = spawn_fake_warm(&bin, &leases, &project, None, "never").await;
                let pid = codex.pid().unwrap();
                let tid = codex
                    .run_turn(
                        "hi",
                        tools,
                        allow_executor(),
                        &mut rx,
                        std::future::pending(),
                        tokio::io::sink(),
                        tokio::io::sink(),
                    )
                    .await
                    .unwrap()
                    .thread_id
                    .unwrap();
                pool_ref.checkin(slot, key.clone(), codex);
                (key, pid, tid)
            }
        };

        // 1. Creating AGENTS.md invalidates and evicts the warm process.
        let (k0, pid0, tid0) = seed_current().await;
        std::fs::write(project.join("AGENTS.md"), "Personality: Alpha\n").unwrap();
        let k1 = make_key(
            &bin,
            &project,
            "bot",
            "t-instructions",
            false,
            None,
            [5; 32],
            &tools,
        );
        assert_ne!(k0.workspace_digest, k1.workspace_digest);
        assert!(pool.checkout(&slot, &k1, Some(&tid0)).is_none());
        assert_eq!(pool.len(), 0);
        assert!(wait_pid_dead(pid0).await);

        // 2. Same-length edit to AGENTS.md (e.g. switching Personality within the same mtime tick)
        // still changes workspace_digest and evicts immediately.
        let (k1, pid1, tid1) = seed_current().await;
        std::fs::write(project.join("AGENTS.md"), "Personality: Bravo\n").unwrap();
        let k2 = make_key(
            &bin,
            &project,
            "bot",
            "t-instructions",
            false,
            None,
            [5; 32],
            &tools,
        );
        assert_ne!(k1.workspace_digest, k2.workspace_digest);
        assert!(pool.checkout(&slot, &k2, Some(&tid1)).is_none());
        assert_eq!(pool.len(), 0);
        assert!(wait_pid_dead(pid1).await);

        // 3. Adding, editing, and deleting `<project>/skills/*.md` each invalidates & evicts.
        let (k2, pid2, tid2) = seed_current().await;
        let skills_dir = project.join("skills");
        std::fs::create_dir(&skills_dir).unwrap();
        std::fs::write(skills_dir.join("deploy.md"), "step 1: test\n").unwrap();
        let k3 = make_key(
            &bin,
            &project,
            "bot",
            "t-instructions",
            false,
            None,
            [5; 32],
            &tools,
        );
        assert_ne!(k2.workspace_digest, k3.workspace_digest);
        assert!(pool.checkout(&slot, &k3, Some(&tid2)).is_none());
        assert!(wait_pid_dead(pid2).await);

        let (k3, pid3, tid3) = seed_current().await;
        std::fs::write(skills_dir.join("deploy.md"), "step 1: lint\n").unwrap();
        let k4 = make_key(
            &bin,
            &project,
            "bot",
            "t-instructions",
            false,
            None,
            [5; 32],
            &tools,
        );
        assert_ne!(k3.workspace_digest, k4.workspace_digest);
        assert!(pool.checkout(&slot, &k4, Some(&tid3)).is_none());
        assert!(wait_pid_dead(pid3).await);

        let (k4, pid4, tid4) = seed_current().await;
        std::fs::remove_file(skills_dir.join("deploy.md")).unwrap();
        let k5 = make_key(
            &bin,
            &project,
            "bot",
            "t-instructions",
            false,
            None,
            [5; 32],
            &tools,
        );
        assert_ne!(k4.workspace_digest, k5.workspace_digest);
        assert!(pool.checkout(&slot, &k5, Some(&tid4)).is_none());
        assert!(wait_pid_dead(pid4).await);

        // 4. Direct slot eviction (when falling back to cold launch) frees capacity immediately.
        let (_k5, pid5, _tid5) = seed_current().await;
        assert_eq!(pool.len(), 1);
        pool.evict_slot(&slot);
        assert_eq!(pool.len(), 0);
        assert!(wait_pid_dead(pid5).await);
    }
}
