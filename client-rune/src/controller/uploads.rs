//! Independent attachment IO; slow uploads never hold the main worker's mutation slot.
//! No job is replayed automatically.
use super::{Action, Command, Event, UiApply};
use crate::attachments::{self, UploadFile};
use genmubot_client_core::{Api, api::Refusal};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    sync::{
        Arc, Condvar, Mutex, Weak,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

const POOL_WORKERS: usize = 4;

type Job = Box<dyn FnOnce() + Send + 'static>;

/// Bounded lazy worker pool for off-worker HTTP reads and non-serialized IO jobs.
/// Spawns up to `max_workers` reusable OS threads on demand and shuts them down
/// automatically when dropped.
pub(crate) struct WorkerPool {
    prefix: &'static str,
    max_workers: usize,
    tx: mpsc::Sender<Job>,
    rx: Arc<Mutex<mpsc::Receiver<Job>>>,
    spawned: AtomicUsize,
    idle: Arc<AtomicUsize>,
    pending: Arc<AtomicUsize>,
    cancelled: Arc<AtomicBool>,
    inflight: Arc<(Mutex<usize>, Condvar)>,
}

impl WorkerPool {
    pub(crate) fn with_limit(prefix: &'static str, max_workers: usize) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            prefix,
            max_workers: max_workers.max(1),
            tx,
            rx: Arc::new(Mutex::new(rx)),
            spawned: AtomicUsize::new(0),
            idle: Arc::new(AtomicUsize::new(0)),
            pending: Arc::new(AtomicUsize::new(0)),
            cancelled: Arc::new(AtomicBool::new(false)),
            inflight: Arc::new((Mutex::new(0), Condvar::new())),
        }
    }

    pub(super) fn new() -> Self {
        Self::with_limit("rune-io-", POOL_WORKERS)
    }

    pub(super) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub(super) fn wait_idle(&self, timeout: Duration) {
        let (lock, cvar) = &*self.inflight;
        let deadline = Instant::now() + timeout;
        let mut count = lock.lock().unwrap_or_else(|poison| poison.into_inner());
        while *count > 0 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let (next, waited) = cvar
                .wait_timeout(count, remaining)
                .unwrap_or_else(|poison| poison.into_inner());
            count = next;
            if waited.timed_out() {
                break;
            }
        }
    }

    pub(crate) fn spawn(&self, job: impl FnOnce() + Send + 'static) {
        if self.cancelled.load(Ordering::Acquire) {
            return;
        }
        let queued = self.pending.fetch_add(1, Ordering::AcqRel) + 1;
        if self.tx.send(Box::new(job)).is_err() {
            self.pending.fetch_sub(1, Ordering::AcqRel);
            return;
        }
        if self.idle.load(Ordering::Acquire) < queued {
            let mut current = self.spawned.load(Ordering::Acquire);
            while current < self.max_workers {
                match self.spawned.compare_exchange_weak(
                    current,
                    current + 1,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => {
                        let rx = Arc::clone(&self.rx);
                        let idle = Arc::clone(&self.idle);
                        let pending = Arc::clone(&self.pending);
                        let cancelled = Arc::clone(&self.cancelled);
                        let inflight = Arc::clone(&self.inflight);
                        let _ = std::thread::Builder::new()
                            .name(format!("{}{}", self.prefix, current + 1))
                            .spawn(move || {
                                struct InflightGuard(Arc<(Mutex<usize>, Condvar)>);
                                impl Drop for InflightGuard {
                                    fn drop(&mut self) {
                                        let (lock, cvar) = &*self.0;
                                        let mut count = lock
                                            .lock()
                                            .unwrap_or_else(|poison| poison.into_inner());
                                        *count = count.saturating_sub(1);
                                        if *count == 0 {
                                            cvar.notify_all();
                                        }
                                    }
                                }
                                loop {
                                    idle.fetch_add(1, Ordering::AcqRel);
                                    let next = {
                                        let guard =
                                            rx.lock().unwrap_or_else(|poison| poison.into_inner());
                                        guard.recv()
                                    };
                                    idle.fetch_sub(1, Ordering::AcqRel);
                                    let Ok(job) = next else {
                                        break;
                                    };
                                    pending.fetch_sub(1, Ordering::AcqRel);
                                    if cancelled.load(Ordering::Acquire) {
                                        continue;
                                    }
                                    {
                                        let (lock, _) = &*inflight;
                                        let mut count = lock
                                            .lock()
                                            .unwrap_or_else(|poison| poison.into_inner());
                                        *count += 1;
                                    }
                                    let _guard = InflightGuard(Arc::clone(&inflight));
                                    job();
                                }
                            });
                        break;
                    }
                    Err(actual) => current = actual,
                }
            }
        }
    }

    pub(super) fn spawn_result<T: Send + 'static>(
        &self,
        job: impl FnOnce() -> T + Send + 'static,
    ) -> mpsc::Receiver<T> {
        let (tx, rx) = mpsc::channel();
        self.spawn(move || {
            let _ = tx.send(job());
        });
        rx
    }
}

/// Where a job sends its results. Each one wakes the worker that shows it.
#[derive(Clone)]
struct Output {
    events: mpsc::Sender<Event>,
    wake: Weak<mpsc::Sender<Command>>,
}

impl Output {
    fn send(&self, event: Event) {
        let _ = self.events.send(event);
        super::worker::wake_worker(&self.wake);
    }
}

pub(super) struct Uploads {
    upload_pool: WorkerPool,
    attempts: Arc<Mutex<Attempts>>,
    pool: WorkerPool,
    /// What Send waits for. A file transfer may hold a thread of `pool` for minutes.
    drafts_pool: WorkerPool,
    // Jobs hold a clone from submission until their last write and receipt finish.
    writes: Arc<()>,
    replies: mpsc::Receiver<Event>,
    catalogues: HashSet<(u32, String)>,
    results: Output,
}

/// Settings, polling and the conversation can ask for the same directory at once.
pub(super) fn catalogue_read(path: &str) -> bool {
    crate::model::team_connectors_read(path)
        || matches!(
            path,
            "/computers" | crate::view::panels::providers::TEAM_SYNC_NODES
        )
}

impl Uploads {
    pub(super) fn new(wake: Weak<mpsc::Sender<Command>>) -> Self {
        let (events, replies) = mpsc::channel();
        Self {
            upload_pool: WorkerPool::with_limit("rune-upload-", 1),
            attempts: Arc::new(Mutex::new(HashMap::new())),
            pool: WorkerPool::new(),
            drafts_pool: WorkerPool::with_limit("rune-drafts-", POOL_WORKERS),
            writes: Arc::new(()),
            replies,
            catalogues: HashSet::new(),
            results: Output { events, wake },
        }
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    pub(super) fn has_pending_writes(&self) -> bool {
        Arc::strong_count(&self.writes) > 1
    }

    pub(super) fn submit(&self, action: Action, api: Result<Api, String>) {
        match action {
            Action::LoadMentionFiles { scope, path, read } => {
                let output = self.results.clone();
                self.pool.spawn(move || {
                    let reply = api.and_then(|api| {
                        let request = crate::composition::listing_request(&scope, &path)?;
                        api.get(&request.path)
                    });
                    output.send(Event::MentionFiles {
                        scope,
                        path,
                        read,
                        reply,
                    });
                });
            }
            Action::AttachWorkspaceFile {
                scope,
                key,
                path,
                size,
            } => {
                let output = self.results.clone();
                let write = self.writes.clone();
                self.drafts_pool.spawn(move || {
                    let _write = write;
                    let reply = api.and_then(|api| {
                        let context = crate::composition::Scope::new(
                            scope.session,
                            scope.bot.clone(),
                            scope.thread.as_deref(),
                        );
                        let request = crate::composition::attach_workspace(&context, &path, size)?;
                        let uploaded = api.post(
                            &request.path,
                            request.body.unwrap_or_else(|| serde_json::json!({})),
                        )?;
                        // Reuse the attachment module's exact metadata allowlist. Never expose
                        // the raw workspace response (which includes server storage paths).
                        attachments::draft_metadata(&uploaded, &scope.bot, scope.thread.as_deref())?
                            .ok_or_else(|| "文件可能已附上，请重新读取附件草稿确认。".into())
                    });
                    output.send(Event::Uploaded { scope, key, reply });
                });
            }
            Action::LoadDrafts {
                scope,
                revision,
                read,
            } => {
                let output = self.results.clone();
                self.drafts_pool.spawn(move || {
                    let reply = api.and_then(|api| {
                        attachments::load_drafts(&api, &scope.bot, scope.thread.as_deref())
                    });
                    output.send(Event::Drafts {
                        scope,
                        revision,
                        read,
                        reply,
                    });
                });
            }
            Action::RemoveAttachment { scope, id } => {
                let output = self.results.clone();
                let write = self.writes.clone();
                self.drafts_pool.spawn(move || {
                    let _write = write;
                    let reply = api.and_then(|api| attachments::remove(&api, &scope.bot, &id));
                    output.send(Event::AttachmentRemoved { scope, id, reply });
                });
            }
            action => {
                let output = self.results.clone();
                let write = self.writes.clone();
                let attempts = Arc::clone(&self.attempts);
                self.upload_pool.spawn(move || {
                    let _write = write;
                    let mut attempts = attempts.lock().unwrap_or_else(|poison| poison.into_inner());
                    upload(action, api, &output, &mut attempts);
                });
            }
        }
    }

    pub(super) fn spawn_boxed(&self, job: Box<dyn FnOnce() + Send>) {
        self.pool.spawn(job);
    }

    pub(super) fn run_ui(&self, work: impl FnOnce() -> UiApply + Send + 'static) {
        let output = self.results.clone();
        self.pool.spawn(move || output.send(Event::Ui(work())));
    }

    fn spawn_write(&self, work: impl FnOnce() -> Event + Send + 'static) {
        let output = self.results.clone();
        let write = self.writes.clone();
        self.pool.spawn(move || {
            let _write = write;
            output.send(work());
        });
    }

    pub(super) fn drain(&mut self, mut emit: impl FnMut(Event)) {
        for reply in self.replies.try_iter() {
            if let Event::PanelFor { session, path, .. } = &reply
                && catalogue_read(path)
            {
                self.catalogues.remove(&(*session, path.clone()));
            }
            emit(reply);
        }
    }

    pub(super) fn move_computer(
        &self,
        api: Result<Api, String>,
        session: u32,
        operation: u64,
        action: crate::bot_operations::BotAction,
    ) {
        self.spawn_write(move || {
            let result = api
                .map_err(|message| crate::bot_operations::BotError {
                    message,
                    mutation_attempted: false,
                    readback: None,
                })
                .and_then(|api| crate::bot_operations::execute(&api, &action));
            Event::BotOperation {
                action: super::CapturedBotAction(action),
                result,
                move_receipt: Some((session, operation)),
            }
        });
    }

    pub(super) fn read_panel(&mut self, session: u32, path: String, api: Result<Api, String>) {
        let catalogue = catalogue_read(&path);
        if catalogue && !self.catalogues.insert((session, path.clone())) {
            return;
        }
        let output = self.results.clone();
        self.pool.spawn(move || {
            let value = api.and_then(|client| {
                if catalogue {
                    client.get(&path)
                } else {
                    client.get_slow(&path, 30)
                }
            });
            output.send(Event::PanelFor {
                session,
                path,
                value,
            });
        });
    }
}

/// Request IDs of the uploads that failed, by draft and content.
type Attempts = HashMap<(String, String), String>;

/// A failed upload keeps its request ID: the file may be stored all the same, and the ID finds
/// it again. A kept ID answered 409 is spent: what it stored was sent or removed since.
fn attempt(
    attempts: &mut Attempts,
    signature: (String, String),
    send: impl Fn(&str) -> Result<Value, Refusal>,
) -> Result<Value, String> {
    let kept = attempts.remove(&signature);
    let again = kept.is_some();
    let mut id = kept.unwrap_or_else(Api::request_id);
    let mut reply = send(&id);
    if again && matches!(&reply, Err(refusal) if refusal.status == 409) {
        id = Api::request_id();
        reply = send(&id);
    }
    reply.map_err(|refusal| {
        attempts.insert(signature, id);
        refusal.said
    })
}

fn upload(action: Action, api: Result<Api, String>, output: &Output, attempts: &mut Attempts) {
    match action {
        Action::UploadFiles { scope, files } => {
            // Validate the entire selected batch against the 25 MiB limit before sending its
            // first file. Disk reads and metadata probes stay off UI frames.
            let prepared = files
                .iter()
                .map(|(_, path)| attachments::signature(path))
                .collect::<Result<Vec<_>, _>>();
            let mut error = api
                .as_ref()
                .err()
                .cloned()
                .or_else(|| prepared.as_ref().err().cloned());
            for (index, (key, path)) in files.into_iter().enumerate() {
                let reply = if let Some(error) = &error {
                    Err(error.clone())
                } else {
                    let api = api.as_ref().expect("checked connection");
                    let signature = (
                        scope.key.clone(),
                        prepared.as_ref().expect("validated files")[index].clone(),
                    );
                    attempt(attempts, signature, |id| {
                        let file = UploadFile {
                            path: path.clone(),
                            request_id: id.to_owned(),
                        };
                        attachments::upload(api, &scope.bot, scope.thread.as_deref(), &file)
                    })
                };
                if let Err(message) = &reply {
                    error = Some(message.clone());
                }
                output.send(Event::Uploaded {
                    scope: scope.clone(),
                    key,
                    reply,
                });
            }
        }
        Action::UploadBytes {
            scope,
            key,
            name,
            bytes,
        } => {
            let mut hash = DefaultHasher::new();
            (&name, &bytes).hash(&mut hash);
            let signature = (scope.key.clone(), format!("bytes-{:016x}", hash.finish()));
            let reply = api.and_then(|api| {
                attempt(attempts, signature, |id| {
                    let thread = scope.thread.as_deref();
                    attachments::upload_bytes(&api, &scope.bot, thread, &name, id, bytes.clone())
                })
            });
            output.send(Event::Uploaded { scope, key, reply });
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AttachmentScope, State};

    #[test]
    fn provider_loading_shares_device_reads_only_within_one_session() {
        let mut uploads = Uploads {
            pool: WorkerPool::with_limit("provider-read-test-", 1),
            ..Uploads::new(Weak::new())
        };
        for session in [7, 7, 8] {
            for path in [
                "/computers",
                crate::view::panels::providers::TEAM_SYNC_NODES,
            ] {
                uploads.read_panel(session, path.into(), Err("offline".into()));
            }
        }
        assert_eq!(uploads.catalogues.len(), 4);
        // The pool counts running jobs separately from queued jobs. On this
        // single worker a final marker also waits for every queued read.
        let (done, receiver) = mpsc::channel();
        uploads.pool.spawn(move || done.send(()).unwrap());
        receiver.recv_timeout(Duration::from_secs(3)).unwrap();
        let mut replies = 0;
        uploads.drain(|_| replies += 1);
        assert_eq!(replies, 4);
        assert!(uploads.catalogues.is_empty());
    }

    #[test]
    fn what_send_waits_for_does_not_wait_for_other_transfers() {
        let uploads = Uploads::new(Weak::new());
        let (release, held) = mpsc::channel::<()>();
        let held = Arc::new(Mutex::new(held));
        for _ in 0..POOL_WORKERS {
            let held = held.clone();
            uploads.pool.spawn(move || {
                let _ = held.lock().unwrap().recv();
            });
        }
        let scope = AttachmentScope {
            session: 7,
            bot: "alpha".into(),
            thread: None,
            key: "alpha".into(),
        };
        for action in [
            Action::LoadDrafts {
                scope: scope.clone(),
                revision: 0,
                read: 1,
            },
            Action::RemoveAttachment {
                scope: scope.clone(),
                id: "file".into(),
            },
            Action::AttachWorkspaceFile {
                scope,
                key: "place".into(),
                path: "note.txt".into(),
                size: 1,
            },
        ] {
            uploads.submit(action, Err("offline".into()));
            let reply = uploads.replies.recv_timeout(Duration::from_secs(2));
            assert!(
                matches!(
                    reply,
                    Ok(Event::Drafts { .. }
                        | Event::AttachmentRemoved { .. }
                        | Event::Uploaded { .. })
                ),
                "stuck behind the transfers"
            );
        }
        drop(release);
    }

    #[test]
    fn run_ui_wakes_worker_and_preserves_session_gating() {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let cmd_tx = Arc::new(cmd_tx);
        let uploads = Uploads::new(Arc::downgrade(&cmd_tx));
        uploads.run_ui(|| {
            UiApply::state(|state| {
                super::super::apply_connector_widget_read(
                    state,
                    7,
                    "/connector-widgets/calendar".into(),
                    Err("previous session ended".into()),
                )
            })
        });
        assert!(matches!(
            cmd_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            Command::Wake
        ));
        let Event::Ui(apply) = uploads
            .replies
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
        else {
            panic!("expected Event::Ui");
        };
        let mut stale_state = State {
            backend_session: Some(8),
            ..State::default()
        };
        assert!(!apply.run(&mut stale_state, &mut rune::Tx::default()));
    }
}
