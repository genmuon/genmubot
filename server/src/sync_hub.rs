//! In-memory monotonic revision counters and long-poll wakeup hub for real-time client sync.
//!
//! Clients call `GET /api/sync/wait` with the revisions they last observed. If any subscribed
//! revision has already moved (or the server is shutting down), the handler replies immediately
//! without touching SQLite; otherwise it parks asynchronously on `tokio::sync::Notify` until a
//! state mutation bumps a relevant counter or the bounded timeout elapses.

use axum::{
    extract::{Query, State},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        RwLock,
    },
    time::{Duration, Instant},
};
use tokio::sync::{Notify, Semaphore, SemaphorePermit};

const MIN_TIMEOUT_MS: u64 = 1_000;
const MAX_TIMEOUT_MS: u64 = 25_000;
const DEFAULT_TIMEOUT_MS: u64 = 25_000;
pub const MAX_WAITERS: usize = 256;
pub(crate) const MAX_ETAG_CACHE_ENTRIES: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EtagRouteKey {
    pub path: String,
    pub query: String,
    pub scope_hash: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EtagStamp {
    pub db_gen: u64,
    pub db_changes: u64,
    pub rev_a: u64,
    pub rev_b: u64,
    pub rev_c: u64,
    pub rev_d: u64,
    pub rev_e: u64,
}

#[derive(Debug)]
struct EtagCacheEntry {
    stamp: EtagStamp,
    etag: String,
    cached_at: Instant,
    last_used: AtomicU64,
}

/// Monotonic revision counters and notification primitive for a single workbench (`App`).
pub struct SyncHub {
    boot: AtomicU64,
    bots: AtomicU64,
    groups: AtomicU64,
    islands: AtomicU64,
    prefs: AtomicU64,
    waiting: AtomicU64,
    etag_seq: AtomicU64,
    /// Each chat's revision, and how many of its bumps were more than a running reply's stream.
    chat_rev: RwLock<HashMap<String, (u64, u64)>>,
    etag_cache: RwLock<HashMap<EtagRouteKey, EtagCacheEntry>>,
    notify: Notify,
    // Subscribers are idle while a model streams. Wake them only on a new input.
    pub(crate) follow_ups: tokio::sync::broadcast::Sender<String>,
    wait_permits: Semaphore,
    closed: AtomicBool,
    shutdown: Notify,
}

impl Default for SyncHub {
    fn default() -> Self {
        Self::new()
    }
}

impl SyncHub {
    pub fn new() -> Self {
        Self {
            boot: AtomicU64::new(1),
            bots: AtomicU64::new(1),
            groups: AtomicU64::new(1),
            islands: AtomicU64::new(1),
            prefs: AtomicU64::new(1),
            waiting: AtomicU64::new(1),
            etag_seq: AtomicU64::new(1),
            chat_rev: RwLock::new(HashMap::new()),
            etag_cache: RwLock::new(HashMap::new()),
            notify: Notify::new(),
            follow_ups: tokio::sync::broadcast::channel(16).0,
            wait_permits: Semaphore::new(MAX_WAITERS),
            closed: AtomicBool::new(false),
            shutdown: Notify::new(),
        }
    }

    pub fn bump_boot(&self) {
        self.boot.fetch_add(1, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    pub fn bump_bots(&self) {
        self.bots.fetch_add(1, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    pub fn bump_groups(&self) {
        self.groups.fetch_add(1, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    pub fn bump_islands(&self) {
        self.islands.fetch_add(1, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    pub fn bump_prefs(&self) {
        self.prefs.fetch_add(1, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    pub fn bump_waiting(&self) {
        self.waiting.fetch_add(1, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    pub fn user_chat_key(bot_id: &str, user: &str) -> String {
        format!("{bot_id}\0u:{user}")
    }

    pub fn admin_chat_key(bot_id: &str) -> String {
        format!("{bot_id}\0admin")
    }

    pub fn bump_chat(&self, bot_id: &str) {
        self.bump_shared(bot_id, false);
    }

    /// `stream`: only output of a running reply was added, which a short poll carries whole.
    pub(crate) fn bump_shared(&self, bot_id: &str, stream: bool) {
        if !bot_id.is_empty() {
            self.bump_keys(&[bot_id], 1, stream);
        }
    }

    fn bump_keys(&self, keys: &[&str], first: u64, stream: bool) {
        {
            let mut map = self.chat_rev.write().unwrap_or_else(|e| e.into_inner());
            for key in keys {
                let (rev, details) = map.entry((*key).to_owned()).or_insert((first, 0));
                *rev = rev.saturating_add(1);
                *details = details.saturating_add(u64::from(!stream));
            }
        }
        self.notify.notify_waiters();
    }

    /// Bump a member-scoped private thread revision on a shared team bot (and the admin aggregate
    /// key for that bot) without bumping the shared `bot_id` key read by other members.
    pub fn bump_private_chat(&self, bot_id: &str, owner: &str) {
        self.bump_private(bot_id, owner, false);
    }

    fn bump_private(&self, bot_id: &str, owner: &str, stream: bool) {
        if bot_id.is_empty() || owner.is_empty() {
            return;
        }
        let user_key = Self::user_chat_key(bot_id, owner);
        let admin_key = Self::admin_chat_key(bot_id);
        self.bump_keys(&[&user_key, &admin_key], 0, stream);
    }

    /// Prune all chat revision entries (shared and private-scoped) for a deleted/purged bot.
    pub fn remove_chat(&self, bot_id: &str) {
        if bot_id.is_empty() {
            return;
        }
        let prefix = format!("{bot_id}\0");
        let mut map = self.chat_rev.write().unwrap_or_else(|e| e.into_inner());
        map.retain(|k, _| k != bot_id && !k.starts_with(&prefix));
    }

    pub fn notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.notify.notified()
    }

    pub fn try_acquire_waiter(&self) -> Result<SemaphorePermit<'_>, tokio::sync::TryAcquireError> {
        self.wait_permits.try_acquire()
    }

    /// Whether anyone is watching this workbench right now.
    pub fn has_waiters(&self) -> bool {
        self.wait_permits.available_permits() < MAX_WAITERS
    }

    pub fn bump_all(&self) {
        self.boot.fetch_add(1, Ordering::SeqCst);
        self.bots.fetch_add(1, Ordering::SeqCst);
        self.groups.fetch_add(1, Ordering::SeqCst);
        self.islands.fetch_add(1, Ordering::SeqCst);
        self.prefs.fetch_add(1, Ordering::SeqCst);
        self.waiting.fetch_add(1, Ordering::SeqCst);
        {
            let mut map = self.chat_rev.write().unwrap_or_else(|e| e.into_inner());
            for (rev, details) in map.values_mut() {
                *rev = rev.saturating_add(1);
                *details = details.saturating_add(1);
            }
        }
        self.etag_cache
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.notify.notify_waiters();
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.shutdown.notify_waiters();
        self.notify.notify_waiters();
    }

    /// Long polls that don't subscribe to workbench changes only need to wake on shutdown.
    pub async fn wait_closed(&self) {
        let closing = self.shutdown.notified();
        if !self.is_closed() {
            closing.await;
        }
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    pub fn boot_revision(&self) -> u64 {
        self.boot.load(Ordering::SeqCst)
    }

    pub fn bots_revision(&self) -> u64 {
        self.bots.load(Ordering::SeqCst)
    }

    pub fn groups_revision(&self) -> u64 {
        self.groups.load(Ordering::SeqCst)
    }

    pub fn islands_revision(&self) -> u64 {
        self.islands.load(Ordering::SeqCst)
    }

    pub fn waiting_revision(&self) -> u64 {
        self.waiting.load(Ordering::SeqCst)
    }

    pub fn lookup_etag(
        &self,
        key: &EtagRouteKey,
        stamp: &EtagStamp,
        max_age: Option<Duration>,
    ) -> Option<String> {
        let map = self.etag_cache.read().unwrap_or_else(|e| e.into_inner());
        let entry = map.get(key)?;
        if entry.stamp != *stamp {
            return None;
        }
        if max_age.is_some_and(|ttl| entry.cached_at.elapsed() >= ttl) {
            return None;
        }
        entry.last_used.store(
            self.etag_seq.fetch_add(1, Ordering::Relaxed),
            Ordering::Relaxed,
        );
        Some(entry.etag.clone())
    }

    pub fn store_etag(&self, key: EtagRouteKey, stamp: EtagStamp, etag: String) {
        let mut map = self.etag_cache.write().unwrap_or_else(|e| e.into_inner());
        while map.len() >= MAX_ETAG_CACHE_ENTRIES && !map.contains_key(&key) {
            let Some(oldest) = map
                .iter()
                .min_by_key(|(_, entry)| entry.last_used.load(Ordering::Relaxed))
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            map.remove(&oldest);
        }
        let seq = self.etag_seq.fetch_add(1, Ordering::Relaxed);
        map.insert(
            key,
            EtagCacheEntry {
                stamp,
                etag,
                cached_at: Instant::now(),
                last_used: AtomicU64::new(seq),
            },
        );
    }

    pub fn chat_revision(&self, bot_id: &str) -> u64 {
        let map = self.chat_rev.read().unwrap_or_else(|e| e.into_inner());
        map.get(bot_id).map_or(1, |(rev, _)| *rev)
    }

    pub fn scoped_chat_revision(&self, key: &str) -> u64 {
        let map = self.chat_rev.read().unwrap_or_else(|e| e.into_inner());
        map.get(key).map_or(0, |(rev, _)| *rev)
    }

    /// Moves when a chat changed in more than its running reply. `user` is whose private
    /// conversation or read marks count too. A short poll that returns an old value is answered
    /// in full, so every plain bump reaches the client and only the stream writer opts out.
    pub(crate) fn chat_details(&self, bot_id: &str, user: Option<&str>) -> u64 {
        let map = self.chat_rev.read().unwrap_or_else(|e| e.into_inner());
        let details = |key: &str| map.get(key).map_or(0, |(_, details)| *details);
        details(bot_id) + user.map_or(0, |user| details(&Self::user_chat_key(bot_id, user)))
    }

    pub fn snapshot(&self, bot: Option<&str>) -> SyncSnapshot {
        SyncSnapshot {
            boot: self.boot.load(Ordering::SeqCst),
            bots: self.bots.load(Ordering::SeqCst),
            groups: self.groups.load(Ordering::SeqCst),
            islands: self.islands.load(Ordering::SeqCst),
            prefs: self.prefs.load(Ordering::SeqCst),
            waiting: self.waiting.load(Ordering::SeqCst),
            chat: bot.map_or(0, |id| self.chat_revision(id)),
        }
    }
}

/// Bump chat revision for `bot`, scoping `u-*` private conversations on shared team bots to
/// the thread's owner (plus admins) so other members viewing the same team bot do not see activity.
pub fn bump_chat_for_thread(a: &crate::App, bot: &str, thread: &str) {
    bump_thread(a, bot, thread, false);
}

/// [`bump_chat_for_thread`], or only for the stream of a running reply ([`SyncHub::bump_shared`]).
pub(crate) fn bump_thread(a: &crate::App, bot: &str, thread: &str, stream: bool) {
    if a.hooks.policy().shared(a) {
        if let Some(owner) = a.hooks.policy().central_private_thread_owner(bot, thread) {
            a.sync.bump_private(bot, owner, stream);
            return;
        }
    }
    a.sync.bump_shared(bot, stream);
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ChatTargets<'a> {
    pub primary: Option<&'a str>,
    pub secondary_shared: Option<&'a str>,
    pub secondary_scoped: Option<&'a str>,
    /// When true and `primary` is `None`, returns constant baseline `1` for `chat` without reading
    /// `secondary` (avoids an existence oracle for unauthorized team bots).
    pub baseline_only: bool,
}

impl<'a> ChatTargets<'a> {
    pub fn primary_only(bot: Option<&'a str>) -> Self {
        Self {
            primary: bot,
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncSnapshot {
    pub boot: u64,
    pub bots: u64,
    pub groups: u64,
    pub islands: u64,
    pub prefs: u64,
    pub waiting: u64,
    pub chat: u64,
}

impl SyncSnapshot {
    pub fn differs_from(&self, q: &SyncWaitQuery) -> bool {
        self.boot != q.boot
            || self.bots != q.bots
            || self.groups != q.groups
            || self.islands != q.islands
            || self.prefs != q.prefs
            || self.waiting != q.waiting
            || (q.bot_id().is_some() && self.chat != q.chat)
    }

    pub fn into_json(self, changed: bool) -> Value {
        json!({
            "changed": changed,
            "boot": self.boot,
            "bots": self.bots,
            "groups": self.groups,
            "islands": self.islands,
            "prefs": self.prefs,
            "waiting": self.waiting,
            "chat": self.chat,
        })
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct SyncWaitQuery {
    #[serde(default)]
    pub boot: u64,
    #[serde(default)]
    pub bots: u64,
    #[serde(default)]
    pub groups: u64,
    #[serde(default)]
    pub islands: u64,
    #[serde(default)]
    pub prefs: u64,
    #[serde(default)]
    pub waiting: u64,
    #[serde(default)]
    pub bot: Option<String>,
    #[serde(default)]
    pub chat: u64,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

impl SyncWaitQuery {
    pub fn bot_id(&self) -> Option<&str> {
        self.bot.as_deref().filter(|id| !id.is_empty())
    }

    pub fn clamped_timeout(&self) -> Duration {
        Duration::from_millis(
            self.timeout_ms
                .unwrap_or(DEFAULT_TIMEOUT_MS)
                .clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS),
        )
    }
}

pub fn combined_snapshot(
    primary: &SyncHub,
    secondary: Option<&SyncHub>,
    targets: ChatTargets<'_>,
) -> SyncSnapshot {
    let mut snap = primary.snapshot(targets.primary);
    if targets.primary.is_none() && targets.baseline_only {
        snap.chat = 1;
    }
    if let Some(other) = secondary {
        // Member views merge only bots list and waiting approvals from central — never central's
        // boot, groups, islands, or prefs.
        snap.bots = snap.bots.saturating_add(other.bots.load(Ordering::SeqCst));
        snap.waiting = snap
            .waiting
            .saturating_add(other.waiting.load(Ordering::SeqCst));
        if let Some(shared) = targets.secondary_shared {
            let mut extra_chat = other.chat_revision(shared);
            if let Some(scoped) = targets.secondary_scoped {
                extra_chat = extra_chat.saturating_add(other.scoped_chat_revision(scoped));
            }
            snap.chat = snap.chat.saturating_add(extra_chat);
        }
    }
    snap
}

/// Waits on one or two `SyncHub`s (e.g., a member workbench plus the shared team-bots workbench)
/// until any subscribed revision differs, either hub closes, or `timeout` elapses.
pub async fn wait_combined(
    primary: &SyncHub,
    secondary: Option<&SyncHub>,
    targets: ChatTargets<'_>,
    q: &SyncWaitQuery,
    timeout: Duration,
) -> Value {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        // Arm notifications BEFORE inspecting revisions to prevent lost wakeups.
        let p_notified = primary.notify.notified();
        tokio::pin!(p_notified);
        p_notified.as_mut().enable();

        let s_notified = secondary.map(|hub| hub.notify.notified());
        tokio::pin!(s_notified);
        if let Some(notified) = s_notified.as_mut().as_pin_mut() {
            notified.enable();
        }

        let snap = combined_snapshot(primary, secondary, targets);
        let changed = snap.differs_from(q);
        let closed = primary.is_closed() || secondary.is_some_and(SyncHub::is_closed);
        if changed || closed {
            return snap.into_json(changed);
        }

        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return snap.into_json(false);
        }

        tokio::select! {
            _ = p_notified => continue,
            _ = async {
                match s_notified.as_pin_mut() {
                    Some(notified) => notified.await,
                    None => std::future::pending::<()>().await,
                }
            } => continue,
            _ = tokio::time::sleep(remaining) => {
                let final_snap = combined_snapshot(primary, secondary, targets);
                let changed = final_snap.differs_from(q);
                return final_snap.into_json(changed);
            }
        }
    }
}

/// `GET /api/sync/wait`
pub async fn wait_route(
    State(a): State<crate::App>,
    Query(q): Query<SyncWaitQuery>,
) -> crate::ApiResult {
    let Ok(_permit) = a.sync.try_acquire_waiter() else {
        return Err(crate::ApiError(
            axum::http::StatusCode::TOO_MANY_REQUESTS,
            "同步等待请求过多，请稍后再试".into(),
        ));
    };
    let timeout = q.clamped_timeout();
    let targets = ChatTargets::primary_only(q.bot_id());
    Ok(Json(
        wait_combined(&a.sync, None, targets, &q, timeout).await,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::time::Instant;

    #[tokio::test]
    async fn immediate_return_when_revision_differs() {
        let hub = Arc::new(SyncHub::new());
        let q = SyncWaitQuery {
            bot: Some("bot-1".into()),
            ..Default::default()
        };
        let started = Instant::now();
        let reply = wait_combined(
            &hub,
            None,
            ChatTargets::primary_only(q.bot_id()),
            &q,
            Duration::from_secs(5),
        )
        .await;
        assert!(
            started.elapsed() < Duration::from_millis(50),
            "expected immediate return, took {:?}",
            started.elapsed()
        );
        assert_eq!(reply["changed"], json!(true));
        assert_eq!(reply["boot"], json!(1));
        assert_eq!(reply["bots"], json!(1));
        assert_eq!(reply["groups"], json!(1));
        assert_eq!(reply["islands"], json!(1));
        assert_eq!(reply["prefs"], json!(1));
        assert_eq!(reply["waiting"], json!(1));
        assert_eq!(reply["chat"], json!(1));
    }

    #[tokio::test]
    async fn wakes_immediately_on_bump_chat_and_bump_bots() {
        let hub = Arc::new(SyncHub::new());
        let q = SyncWaitQuery {
            boot: 1,
            bots: 1,
            groups: 1,
            islands: 1,
            prefs: 1,
            waiting: 1,
            bot: Some("bot-a".into()),
            chat: 1,
            timeout_ms: Some(5_000),
        };

        let waiter_hub = hub.clone();
        let waiter = tokio::spawn(async move {
            wait_combined(
                &waiter_hub,
                None,
                ChatTargets::primary_only(q.bot_id()),
                &q,
                Duration::from_secs(5),
            )
            .await
        });

        // Give the waiter a brief moment to park, then bump an unrelated bot first
        // (should NOT cause a false changed return) followed by the subscribed bot.
        tokio::time::sleep(Duration::from_millis(15)).await;
        hub.bump_chat("other-bot");
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(
            !waiter.is_finished(),
            "unrelated bot bump should not wake waiter"
        );

        let bump_at = Instant::now();
        hub.bump_chat("bot-a");
        let reply = waiter.await.unwrap();
        assert!(
            bump_at.elapsed() < Duration::from_millis(50),
            "expected wakeup < 50ms, took {:?}",
            bump_at.elapsed()
        );
        assert_eq!(reply["changed"], json!(true));
        assert_eq!(reply["chat"], json!(2));

        // Now verify bump_bots wakes a waiter tracking bots without a selected bot.
        let q_bots = SyncWaitQuery {
            boot: 1,
            bots: 1,
            groups: 1,
            islands: 1,
            prefs: 1,
            waiting: 1,
            bot: None,
            chat: 0,
            timeout_ms: Some(5_000),
        };
        let waiter_hub = hub.clone();
        let waiter = tokio::spawn(async move {
            wait_combined(
                &waiter_hub,
                None,
                ChatTargets::primary_only(q_bots.bot_id()),
                &q_bots,
                Duration::from_secs(5),
            )
            .await
        });
        tokio::time::sleep(Duration::from_millis(15)).await;
        let bump_at = Instant::now();
        hub.bump_bots();
        let reply = waiter.await.unwrap();
        assert!(
            bump_at.elapsed() < Duration::from_millis(50),
            "expected bump_bots wakeup < 50ms, took {:?}",
            bump_at.elapsed()
        );
        assert_eq!(reply["changed"], json!(true));
        assert_eq!(reply["bots"], json!(2));
        assert_eq!(reply["chat"], json!(0));
    }

    #[tokio::test]
    async fn shutdown_waiters_ignore_updates_and_observe_close_before_or_after_waiting() {
        let hub = SyncHub::new();
        let waiting = hub.wait_closed();
        tokio::pin!(waiting);
        tokio::select! {
            biased;
            _ = &mut waiting => panic!("open hub"),
            _ = tokio::task::yield_now() => hub.bump_all(),
        }
        tokio::select! {
            biased;
            _ = &mut waiting => panic!("ordinary update"),
            _ = tokio::task::yield_now() => hub.close(),
        }
        tokio::time::timeout(Duration::from_secs(1), async {
            waiting.await;
            hub.wait_closed().await;
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn wakes_cleanly_on_close() {
        let hub = Arc::new(SyncHub::new());
        let q = SyncWaitQuery {
            boot: 1,
            bots: 1,
            groups: 1,
            islands: 1,
            prefs: 1,
            waiting: 1,
            bot: Some("bot-1".into()),
            chat: 1,
            timeout_ms: Some(10_000),
        };
        let waiter_hub = hub.clone();
        let waiter = tokio::spawn(async move {
            wait_combined(
                &waiter_hub,
                None,
                ChatTargets::primary_only(q.bot_id()),
                &q,
                Duration::from_secs(10),
            )
            .await
        });
        tokio::time::sleep(Duration::from_millis(15)).await;
        let close_at = Instant::now();
        hub.close();
        let reply = waiter.await.unwrap();
        assert!(
            close_at.elapsed() < Duration::from_millis(50),
            "expected close wakeup < 50ms, took {:?}",
            close_at.elapsed()
        );
        assert_eq!(reply["changed"], json!(false));
        assert_eq!(reply["boot"], json!(1));
    }

    #[tokio::test]
    async fn returns_changed_false_on_timeout() {
        let hub = Arc::new(SyncHub::new());
        let q = SyncWaitQuery {
            boot: 1,
            bots: 1,
            groups: 1,
            islands: 1,
            prefs: 1,
            waiting: 1,
            bot: Some("bot-1".into()),
            chat: 1,
            timeout_ms: Some(50),
        };
        assert_eq!(q.clamped_timeout(), Duration::from_millis(MIN_TIMEOUT_MS));
        let started = Instant::now();
        let reply = wait_combined(
            &hub,
            None,
            ChatTargets::primary_only(q.bot_id()),
            &q,
            Duration::from_millis(60),
        )
        .await;
        assert!(started.elapsed() >= Duration::from_millis(50));
        assert!(started.elapsed() < Duration::from_millis(500));
        assert_eq!(reply["changed"], json!(false));
        assert_eq!(reply["chat"], json!(1));
    }

    #[tokio::test]
    async fn combined_wait_wakes_on_secondary_hub() {
        let personal = Arc::new(SyncHub::new());
        let central = Arc::new(SyncHub::new());
        let targets = ChatTargets {
            primary: None,
            secondary_shared: Some("team-bot-1"),
            secondary_scoped: None,
            baseline_only: false,
        };
        let initial = wait_combined(
            &personal,
            Some(&central),
            targets,
            &SyncWaitQuery {
                bot: Some("team-bot-1".into()),
                ..Default::default()
            },
            Duration::from_secs(5),
        )
        .await;
        assert_eq!(initial["changed"], json!(true));
        // Secondary boot/groups/islands are NOT merged into member snapshots.
        assert_eq!(initial["boot"], json!(1));
        assert_eq!(initial["groups"], json!(1));
        assert_eq!(initial["islands"], json!(1));
        assert_eq!(initial["bots"], json!(2));
        assert_eq!(initial["waiting"], json!(2));

        let q = SyncWaitQuery {
            boot: initial["boot"].as_u64().unwrap(),
            bots: initial["bots"].as_u64().unwrap(),
            groups: initial["groups"].as_u64().unwrap(),
            islands: initial["islands"].as_u64().unwrap(),
            prefs: initial["prefs"].as_u64().unwrap(),
            waiting: initial["waiting"].as_u64().unwrap(),
            bot: Some("team-bot-1".into()),
            chat: initial["chat"].as_u64().unwrap(),
            timeout_ms: Some(5_000),
        };
        let expected_chat = q.chat + 1;
        let p = personal.clone();
        let c = central.clone();
        let waiter = tokio::spawn(async move {
            let targets = ChatTargets {
                primary: None,
                secondary_shared: Some("team-bot-1"),
                secondary_scoped: None,
                baseline_only: false,
            };
            wait_combined(&p, Some(&c), targets, &q, Duration::from_secs(5)).await
        });
        tokio::time::sleep(Duration::from_millis(15)).await;
        // Central boot/groups/islands bumps must NOT wake member waiter.
        central.bump_boot();
        central.bump_groups();
        central.bump_islands();
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(!waiter.is_finished());

        let bump_at = Instant::now();
        central.bump_chat("team-bot-1");
        let reply = waiter.await.unwrap();
        assert!(bump_at.elapsed() < Duration::from_millis(50));
        assert_eq!(reply["changed"], json!(true));
        assert_eq!(reply["chat"], json!(expected_chat));
    }

    #[test]
    fn remove_chat_prunes_shared_and_scoped_keys() {
        let hub = SyncHub::new();
        hub.bump_chat("bot-x");
        hub.bump_private_chat("bot-x", "alice");
        hub.bump_chat("bot-y");
        assert_eq!(hub.chat_revision("bot-x"), 2);
        assert_eq!(
            hub.scoped_chat_revision(&SyncHub::user_chat_key("bot-x", "alice")),
            1
        );
        assert_eq!(
            hub.scoped_chat_revision(&SyncHub::admin_chat_key("bot-x")),
            1
        );

        hub.remove_chat("bot-x");
        assert_eq!(hub.chat_revision("bot-x"), 1);
        assert_eq!(
            hub.scoped_chat_revision(&SyncHub::user_chat_key("bot-x", "alice")),
            0
        );
        assert_eq!(
            hub.scoped_chat_revision(&SyncHub::admin_chat_key("bot-x")),
            0
        );
        // Other bot stays intact.
        assert_eq!(hub.chat_revision("bot-y"), 2);
    }

    #[test]
    fn private_chat_bump_is_isolated_per_member_and_visible_to_admin() {
        let primary = SyncHub::new();
        let central = SyncHub::new();
        let alice_key = SyncHub::user_chat_key("tb1", "alice");
        let bob_key = SyncHub::user_chat_key("tb1", "bob");
        let admin_key = SyncHub::admin_chat_key("tb1");

        let snap_for = |scoped: &str| {
            combined_snapshot(
                &primary,
                Some(&central),
                ChatTargets {
                    primary: None,
                    secondary_shared: Some("tb1"),
                    secondary_scoped: Some(scoped),
                    baseline_only: false,
                },
            )
            .chat
        };
        assert_eq!(snap_for(&alice_key), 1);
        assert_eq!(snap_for(&bob_key), 1);
        assert_eq!(snap_for(&admin_key), 1);

        central.bump_private_chat("tb1", "alice");
        assert_eq!(snap_for(&alice_key), 2);
        assert_eq!(snap_for(&bob_key), 1);
        assert_eq!(snap_for(&admin_key), 2);
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn http_sync_wait_route_responds_without_touching_db() {
        use axum::{body::Body, http::Request, http::StatusCode};
        use http_body_util::BodyExt;
        use tower::ServiceExt;

        let a = crate::solo_app();
        let router = crate::router(a.clone());
        let host = a.origins()[0].strip_prefix("http://").unwrap().to_owned();

        // Hold the DB writer lock to prove /api/sync/wait never touches SQLite.
        let _writer_guard = a.db();

        let res = router
            .clone()
            .oneshot(
                Request::get("/api/sync/wait?bot=b1&timeout_ms=2000")
                    .header("host", &host)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = res.into_body().collect().await.unwrap().to_bytes();
        let snap: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(snap["changed"], json!(true));
        assert_eq!(snap["chat"], json!(1));

        let wait_uri = format!(
            "/api/sync/wait?boot={}&bots={}&groups={}&islands={}&prefs={}&waiting={}&bot=b1&chat={}&timeout_ms=5000",
            snap["boot"], snap["bots"], snap["groups"], snap["islands"], snap["prefs"], snap["waiting"], snap["chat"]
        );
        let host_clone = host.clone();
        let waiter = tokio::spawn(async move {
            router
                .oneshot(
                    Request::get(wait_uri)
                        .header("host", host_clone)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap()
        });
        tokio::time::sleep(Duration::from_millis(15)).await;
        let bump_at = Instant::now();
        a.sync.bump_chat("b1");
        let res = waiter.await.unwrap();
        assert!(bump_at.elapsed() < Duration::from_millis(50));
        assert_eq!(res.status(), StatusCode::OK);
        let body = res.into_body().collect().await.unwrap().to_bytes();
        let updated: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(updated["changed"], json!(true));
        assert_eq!(updated["chat"], json!(2));
    }
}
