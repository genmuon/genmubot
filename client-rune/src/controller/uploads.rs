//! Independent attachment IO; slow uploads never hold the main worker's mutation slot.
//! No job is replayed automatically.
use super::{Action, Command, Event, UiApply};
use crate::{
    attachments::{self, UploadFile},
    model::AttachmentScope,
};
use genmubot_client_core::Api;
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
pub(super) struct WorkerPool {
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
    pub(super) fn with_limit(prefix: &'static str, max_workers: usize) -> Self {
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

    pub(super) fn spawn(&self, job: impl FnOnce() + Send + 'static) {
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

pub(super) struct Uploads {
    upload_pool: WorkerPool,
    attempts: Arc<Mutex<HashMap<(String, String), String>>>,
    pool: WorkerPool,
    // Jobs hold a clone from submission until their last write and receipt finish.
    writes: Arc<()>,
    replies: mpsc::Receiver<Event>,
    catalogues: HashSet<(u32, String)>,
    results: mpsc::Sender<Event>,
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
    pub(super) fn new() -> Self {
        let (results, replies) = mpsc::channel();
        Self {
            upload_pool: WorkerPool::with_limit("rune-upload-", 1),
            attempts: Arc::new(Mutex::new(HashMap::new())),
            pool: WorkerPool::new(),
            writes: Arc::new(()),
            replies,
            catalogues: HashSet::new(),
            results,
        }
    }
    pub(super) fn has_pending_writes(&self) -> bool {
        Arc::strong_count(&self.writes) > 1
    }

    pub(super) fn submit(&self, action: Action, api: Result<Api, String>) {
        match action {
            Action::LoadMentionFiles { scope, path, read } => {
                let output = self.results.clone();
                self.pool.spawn(move || {
                    let reply = api.and_then(|api| {
                        if api.session() != Some(scope.session) || !api.is_current() {
                            return Err("后台已经重启，请重新读取文件。".into());
                        }
                        let request = crate::composition::listing_request(&scope, &path)?;
                        api.get(&request.path)
                    });
                    let _ = output.send(Event::MentionFiles {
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
                self.pool.spawn(move || {
                    let _write = write;
                    let reply = api.and_then(|api| {
                        current(&api, &scope)?;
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
                        let drafts =
                            attachments::load_drafts(&api, &scope.bot, scope.thread.as_deref())?;
                        drafts
                            .into_iter()
                            .find(|file| file["id"] == uploaded["id"])
                            .ok_or_else(|| "文件可能已附上，请重新读取附件草稿确认。".into())
                    });
                    let _ = output.send(Event::Uploaded { scope, key, reply });
                });
            }
            Action::LoadDrafts {
                scope,
                revision,
                read,
            } => {
                let output = self.results.clone();
                self.pool.spawn(move || {
                    let reply = api.and_then(|api| {
                        current(&api, &scope).and_then(|_| {
                            attachments::load_drafts(&api, &scope.bot, scope.thread.as_deref())
                        })
                    });
                    let _ = output.send(Event::Drafts {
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
                self.pool.spawn(move || {
                    let _write = write;
                    let reply = api.and_then(|api| {
                        current(&api, &scope)
                            .and_then(|_| attachments::remove(&api, &scope.bot, &id))
                    });
                    let _ = output.send(Event::AttachmentRemoved { scope, id, reply });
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

    pub(super) fn run_ui(
        &self,
        wake: Weak<mpsc::Sender<Command>>,
        work: impl FnOnce(&dyn Fn(UiApply)) -> UiApply + Send + 'static,
    ) {
        let output = self.results.clone();
        self.pool.spawn(move || {
            let emit = |apply: UiApply| {
                let _ = output.send(Event::Ui(apply));
                super::worker::wake_worker(&wake);
            };
            let final_apply = work(&emit);
            let _ = output.send(Event::Ui(final_apply));
            super::worker::wake_worker(&wake);
        });
    }

    fn spawn_write(&self, work: impl FnOnce() -> Event + Send + 'static) {
        let output = self.results.clone();
        let write = self.writes.clone();
        self.pool.spawn(move || {
            let _write = write;
            let _ = output.send(work());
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
            let _ = output.send(Event::PanelFor {
                session,
                path,
                value,
            });
        });
    }
}

fn current(api: &Api, scope: &AttachmentScope) -> Result<(), String> {
    if api.session() == Some(scope.session) && api.is_current() {
        Ok(())
    } else {
        Err("后台已经重启，请重新读取附件草稿后手动重试。".into())
    }
}

fn upload(
    action: Action,
    api: Result<Api, String>,
    output: &mpsc::Sender<Event>,
    attempts: &mut HashMap<(String, String), String>,
) {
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
                    let request_id = attempts
                        .entry(signature.clone())
                        .or_insert_with(Api::request_id)
                        .clone();
                    let reply = current(api, &scope).and_then(|_| {
                        attachments::upload(
                            api,
                            &scope.bot,
                            scope.thread.as_deref(),
                            &UploadFile { path, request_id },
                        )
                    });
                    if reply.is_ok() {
                        attempts.remove(&signature);
                    }
                    reply
                };
                if let Err(message) = &reply {
                    error = Some(message.clone());
                }
                let _ = output.send(Event::Uploaded {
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
            let request_id = attempts
                .entry(signature.clone())
                .or_insert_with(Api::request_id)
                .clone();
            let reply = api.and_then(|api| {
                current(&api, &scope).and_then(|_| {
                    attachments::upload_bytes(
                        &api,
                        &scope.bot,
                        scope.thread.as_deref(),
                        &name,
                        &request_id,
                        bytes,
                    )
                })
            });
            if reply.is_ok() {
                attempts.remove(&signature);
            }
            let _ = output.send(Event::Uploaded { scope, key, reply });
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::State;

    #[test]
    fn provider_loading_shares_device_reads_only_within_one_session() {
        let mut uploads = Uploads {
            pool: WorkerPool::with_limit("provider-read-test-", 1),
            ..Uploads::new()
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
    fn run_ui_wakes_worker_and_preserves_session_gating() {
        let uploads = Uploads::new();
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let cmd_tx = Arc::new(cmd_tx);
        uploads.run_ui(Arc::downgrade(&cmd_tx), |_| {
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
