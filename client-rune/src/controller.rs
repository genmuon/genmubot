//! One serialized worker owns blocking IO. UI frames only exchange messages with it.
use crate::view::quick_action;
use crate::{
    model::{
        Action, AttachmentScope, CatalogueRead, ChatReadPoint, JsonExt, ModelChangeStatus,
        ModelTarget, SearchLocation, SendOrigin, State, USAGE_BUDGET, USAGE_RANGES, USAGE_STORAGE,
        USAGE_TODAY, WAITING,
    },
    presentation,
};
use genmubot_client_core::PreferenceScope;
use rune::{TextEdit, Tx};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    hash::{Hash, Hasher},
    path::PathBuf,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

mod lifecycle;
mod provider_actions;
pub(crate) use provider_actions::save_vendor;
mod search;
pub(crate) use search::jump_to_match;
mod uploads;
pub(crate) use uploads::WorkerPool;
mod worker;

use crate::desktop::configuration::{Arguments, Configuration, Environment};

pub(crate) struct CapturedApi(genmubot_client_core::Api);
impl std::fmt::Debug for CapturedApi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CapturedApi(<redacted>)")
    }
}
pub(crate) struct CapturedBotAction(crate::bot_operations::BotAction);
impl std::fmt::Debug for CapturedBotAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CapturedBotAction")
            .field("bot", &self.0.target_bot())
            .field("mutation", &self.0.is_mutation())
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
enum PendingOperation {
    Blocking,
    Model(ModelTarget),
    Tuning(ModelTarget),
}

#[derive(PartialEq, Eq)]
struct WorkbenchConnection {
    scope: PreferenceScope,
    connection: String,
}

const DRAFT_SAVE_DEBOUNCE_SECS: f64 = 0.4;
const SNAPSHOT_SAVE_DEBOUNCE: Duration = Duration::from_secs(15);

pub struct Bridge {
    commands: Arc<mpsc::Sender<Command>>,
    events: mpsc::Receiver<Event>,
    events_pending: Arc<AtomicBool>,
    profile: Option<PathBuf>,
    last_snapshot_saved: Cell<Option<(Instant, u64)>>,
    last_preferences: Value,
    last_preferences_fingerprint: Option<(u64, u64)>,
    last_prefs_check_commit: u64,
    next_prefs_check_time: f64,
    pending_draft_flush: Option<(u64, f64)>,
    /// `view::space::unsent_mark` of what this device keeps; `None` when it may be anything.
    unsent_kept: Cell<Option<u64>>,
    chat_read_sent: Option<(u32, u64, ChatReadPoint)>,
    mail_draft_revision: Option<u64>,
    cached_mail_drafts: RefCell<Option<(u64, Value)>>,
    cached_mail_cache: RefCell<Option<(u64, Value)>>,
    attempts: HashMap<String, (String, String)>,
    // Model choices keep their operation/session receipts without reserving the
    // ordinary UI mutation slot.
    pending_operations: HashMap<u64, PendingOperation>,
    next_operation: u64,
    preferences_loaded: bool,
    carry_setup_preferences: bool,
    workbench: Option<WorkbenchConnection>,
    session: Option<u32>,
    control: lifecycle::Control,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Bridge {
    fn empty(
        commands: Arc<mpsc::Sender<Command>>,
        events: mpsc::Receiver<Event>,
        events_pending: Arc<AtomicBool>,
        profile: Option<PathBuf>,
        session: Option<u32>,
        control: lifecycle::Control,
        worker: Option<std::thread::JoinHandle<()>>,
    ) -> Self {
        Self {
            commands,
            events,
            events_pending,
            profile,
            last_snapshot_saved: Cell::new(None),
            last_preferences: Value::Null,
            last_preferences_fingerprint: None,
            last_prefs_check_commit: 0,
            next_prefs_check_time: 0.0,
            pending_draft_flush: None,
            unsent_kept: Cell::new(None),
            chat_read_sent: None,
            mail_draft_revision: None,
            cached_mail_drafts: RefCell::new(None),
            cached_mail_cache: RefCell::new(None),
            attempts: HashMap::new(),
            pending_operations: HashMap::new(),
            next_operation: 0,
            preferences_loaded: false,
            carry_setup_preferences: false,
            workbench: None,
            session,
            control,
            worker,
        }
    }

    fn reset_mail_caches(&mut self) {
        self.mail_draft_revision = None;
        *self.cached_mail_drafts.borrow_mut() = None;
        *self.cached_mail_cache.borrow_mut() = None;
    }

    fn reset_prefs_tracking(&mut self) {
        self.session = None;
        self.preferences_loaded = false;
        self.last_preferences = Value::Null;
        self.last_preferences_fingerprint = None;
        self.last_prefs_check_commit = 0;
        self.next_prefs_check_time = 0.0;
        self.pending_draft_flush = None;
        self.unsent_kept.set(None);
        self.chat_read_sent = None;
        self.reset_mail_caches();
    }

    fn attach_mail_exports(&self, mail: &crate::mail_operations::MailState, prefs: &mut Value) {
        let drafts_rev = mail.drafts_only_revision();
        let drafts = {
            let mut slot = self.cached_mail_drafts.borrow_mut();
            match slot.as_ref() {
                Some((rev, value)) if *rev == drafts_rev => value.clone(),
                _ => {
                    let value = mail.export_drafts();
                    *slot = Some((drafts_rev, value.clone()));
                    value
                }
            }
        };
        let cache_rev = mail.cache_revision();
        let cache = {
            let mut slot = self.cached_mail_cache.borrow_mut();
            match slot.as_ref() {
                Some((rev, value)) if *rev == cache_rev => value.clone(),
                _ => {
                    let value = mail.export_cache();
                    *slot = Some((cache_rev, value.clone()));
                    value
                }
            }
        };
        prefs["mailDrafts"] = drafts;
        prefs["mailCache"] = cache;
    }

    /// Whether the worker has emitted an event that `controller::poll` has not drained yet.
    pub(crate) fn has_pending_events(&self) -> bool {
        self.events_pending.load(Ordering::Acquire)
    }

    /// Whether a composer draft save debounce timer is currently armed.
    pub(crate) fn has_pending_draft_flush(&self) -> bool {
        self.pending_draft_flush.is_some()
    }

    #[cfg(test)]
    pub(crate) fn set_preferences_loaded_for_test(&mut self) {
        self.preferences_loaded = true;
    }

    /// A verified hot-updated backend: the worker switches to it once no task is running.
    pub fn offer_backend(&self, file: PathBuf) {
        self.control.offer_backend(file);
        let _ = self.commands.send(Command::Wake);
    }

    /// Whether the worker has yet to switch to the backend it was offered.
    #[cfg(updates)]
    pub fn backend_offered(&self) -> bool {
        self.control.offered_backend().is_some()
    }

    /// The offer is off: a backend the worker has not switched to yet stays unused.
    pub fn withdraw_backend(&self) {
        self.control.withdraw_backend();
    }

    /// While a payment is under way the worker starts no backend swap and no install: either
    /// restarts the backend, which closes the pay page.
    pub fn hold_for_payment(&self, paying: bool) {
        self.control.hold_for_payment(paying);
    }

    /// A full update is ready to install as soon as the backend has nothing to run.
    pub fn want_install(&self, wanted: bool) {
        self.control.want_install(wanted);
        let _ = self.commands.send(Command::Wake);
    }

    /// The retired session and whether the worker still wanted the install.
    pub fn take_install_retired(&self) -> Option<(u32, bool)> {
        self.control.take_install_retired()
    }

    pub fn install_retirement_current(&self, session: u32) -> bool {
        self.control.session_current(session)
    }

    /// The window moves to another account: the worker ends by itself after what it is doing,
    /// saving what it was handed, and this account's backend runs on. The account's next worker
    /// waits for the handle, so it reads what this one saved.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    pub fn release(mut self) -> Option<std::thread::JoinHandle<()>> {
        if let Some(profile) = self.profile.as_deref() {
            crate::snapshot::flush_profile(profile);
        }
        self.control.release();
        let _ = self.commands.send(Command::Quit);
        self.worker.take()
    }

    /// Reopens a backend closed for an install that did not go ahead.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    pub fn restart_backend(&self, session: u32) {
        let _ = self.commands.send(Command::RestartAfterInstall(session));
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        if let Some(profile) = self.profile.as_deref() {
            crate::snapshot::flush_profile(profile);
        }
        self.control.request_quit();
        let _ = self.commands.send(Command::Quit);
        if self.preferences_loaded && self.worker.as_ref().is_some_and(|w| !w.is_finished()) {
            self.control.wait_for_flush();
        }
        self.control.stop();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub(crate) struct UiApply(Option<crate::hooks::UiApplyFn>);

impl UiApply {
    pub(crate) fn connector_added(session: u32, kind: String) -> Self {
        Self::for_session(session, move |s| {
            s.connector_widgets.adding = Some(kind);
            // The list may have arrived before this acknowledgment.
            crate::view::island_dock::sync(s);
            true
        })
    }

    pub(crate) fn noop() -> Self {
        Self(None)
    }

    pub(crate) fn is_noop(&self) -> bool {
        self.0.is_none()
    }

    pub(crate) fn new(f: impl FnOnce(&mut State, &mut Tx) -> bool + Send + 'static) -> Self {
        Self(Some(Box::new(f)))
    }

    pub(crate) fn state(f: impl FnOnce(&mut State) -> bool + Send + 'static) -> Self {
        Self(Some(Box::new(move |state, _| f(state))))
    }

    pub(crate) fn for_session(
        session: u32,
        f: impl FnOnce(&mut State) -> bool + Send + 'static,
    ) -> Self {
        Self::state(move |s| s.backend_session == Some(session) && f(s))
    }

    pub(crate) fn for_session_tx(
        session: u32,
        f: impl FnOnce(&mut State, &mut Tx) -> bool + Send + 'static,
    ) -> Self {
        Self::new(move |s, tx| s.backend_session == Some(session) && f(s, tx))
    }

    pub(crate) fn run(self, state: &mut State, tx: &mut Tx) -> bool {
        match self.0 {
            Some(f) => f(state, tx),
            None => false,
        }
    }
}

impl std::fmt::Debug for UiApply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("UiApply(..)")
    }
}

type AsyncRunFn = Box<dyn FnOnce(Result<genmubot_client_core::Api, String>) -> UiApply + Send>;
type AsyncFailFn = Box<dyn FnOnce(&mut State, &str) -> bool + Send>;

pub(crate) struct AsyncJob {
    pub(super) session: u32,
    #[cfg(test)]
    pub(super) background: Option<crate::view::bot_details::background::Read>,
    #[cfg(test)]
    pub(crate) chat_models: Option<(String, u64)>,
    pub(super) run: AsyncRunFn,
    /// What is sent even when the app quits, which skips the rest.
    pub(super) at_quit: Option<crate::view::space::Op>,
    on_fail: Option<AsyncFailFn>,
}

impl AsyncJob {
    fn new(
        session: u32,
        run: impl FnOnce(Result<genmubot_client_core::Api, String>) -> UiApply + Send + 'static,
    ) -> Self {
        Self {
            session,
            at_quit: None,
            #[cfg(test)]
            background: None,
            #[cfg(test)]
            chat_models: None,
            run: Box::new(run),
            on_fail: None,
        }
    }

    fn with_fail(mut self, f: impl FnOnce(&mut State, &str) -> bool + Send + 'static) -> Self {
        self.on_fail = Some(Box::new(f));
        self
    }

    fn fail(&mut self, state: &mut State, message: &str) -> bool {
        self.on_fail
            .take()
            .is_some_and(|on_fail| on_fail(state, message))
    }

    fn background(read: crate::view::bot_details::background::Read) -> Self {
        let session = read.session;
        #[cfg(test)]
        let background = Some(read.clone());
        Self {
            session,
            #[cfg(test)]
            background,
            #[cfg(test)]
            chat_models: None,
            run: Box::new(move |api| {
                let result = api
                    .and_then(|client| crate::view::bot_details::background::fetch(&client, &read));
                UiApply::state(move |state| {
                    crate::view::bot_details::background::receive(state, read, result)
                })
            }),
            at_quit: None,
            on_fail: None,
        }
    }

    fn space(request: crate::view::space::Request) -> Self {
        let save = matches!(request.op, crate::view::space::Op::SheetSave { .. });
        Self {
            at_quit: save.then(|| request.op.clone()),
            ..Self::new(request.session, move |api| {
                let reply = api.and_then(|client| crate::view::space::run(&client, &request.op));
                UiApply::state(move |s| crate::view::space::receive(s, request, reply))
            })
        }
    }

    fn try_from_action(session: u32, action: Action) -> Result<Self, Box<Action>> {
        use crate::composition::encode;
        match action {
            Action::Space(request) => Ok(Self::space(request)),
            Action::ExportUsageCsv { days } => Ok(Self::new(session, move |api| {
                let reply = api.and_then(|c| c.get(&format!("/usage/export?days={days}")));
                UiApply::for_session_tx(session, move |s, tx| {
                    s.usage.export_busy = false;
                    match reply {
                        Ok(value) => {
                            let filename = value.str_nonempty("filename").unwrap_or("usage.csv");
                            let csv = value["csv"].as_str().unwrap_or_default();
                            let notice = genmubot_client_core::i18n::t("已导出 {0}", &[filename]);
                            if !crate::desktop::downloads::save_bytes(
                                s,
                                filename,
                                csv.as_bytes().to_vec(),
                                (notice, State::say_usage),
                                tx,
                            ) {
                                tx.copy(csv.to_owned());
                                s.say_usage(crate::theme::tr("已复制 CSV 到剪贴板"));
                            }
                        }
                        Err(error) => s.error = Some(error),
                    }
                    true
                })
            })
            .with_fail(|s, msg| {
                s.usage.export_busy = false;
                s.error = Some(msg.to_owned());
                true
            })),
            Action::ConnectorWrite(path, body) => Ok(Self::new(session, move |api| {
                let reply = api.and_then(|c| c.post_slow(&path, body, 60));
                UiApply::state(move |s| apply_connector_widget_read(s, session, path, reply))
            })),
            Action::ReadVaultItem { path, ticket } => {
                let fail_path = path.clone();
                let fail_ticket = ticket.clone();
                Ok(Self::new(session, move |api| {
                    let reply = api.and_then(|c| c.get_slow(&path, 30));
                    UiApply::for_session(session, move |s| {
                        crate::view::vault::detail_answered(s, &path, &ticket, reply)
                    })
                })
                .with_fail(move |s, message| {
                    crate::view::vault::detail_answered(
                        s,
                        &fail_path,
                        &fail_ticket,
                        Err(message.into()),
                    )
                }))
            }
            Action::ReadGithubPreview(read) if crate::view::github_ci_read(&read.path) => {
                Ok(Self::new(session, move |api| {
                    let reply = api.and_then(|c| c.get_slow(&read.path, 30));
                    UiApply::for_session_tx(session, move |s, tx| {
                        if let Some(url) = crate::view::github_preview_answered(s, read, reply)
                            && let Err(error) = open_url(tx, &url)
                        {
                            s.error = Some(error);
                        }
                        true
                    })
                }))
            }
            Action::ReadChatModels { path, read } => {
                #[cfg(test)]
                let meta = Some((path.clone(), read));
                let job = Self::new(session, move |api| {
                    let reply = api.and_then(|c| c.get_slow(&path, 55));
                    UiApply::state(move |s| apply_chat_models(s, session, path, read, reply))
                });
                #[cfg(test)]
                let job = {
                    let mut job = job;
                    job.chat_models = meta;
                    job
                };
                Ok(job)
            }
            Action::ReadRepositories(read) => Ok(Self::new(session, move |api| {
                let reply = api.and_then(|c| crate::view::repositories::fetch(&c, &read));
                UiApply::state(move |s| crate::view::repositories::apply(s, read, reply))
            })),
            Action::ReadConnectorRepositories(read) => Ok(Self::new(read.session, move |api| {
                let reply = api.and_then(|c| c.get_slow(read.path, 30));
                UiApply::state(move |s| {
                    crate::view::panels::connections::repositories_read(s, read, reply)
                })
            })),
            Action::ReadDesktopReply(read) => {
                let failed = read.clone();
                Ok(Self::new(read.scope.session, move |api| {
                    let result = api
                        .and_then(|c| c.get(&read.path()))
                        .map(|page| read.text(page))
                        .map_err(|_| ());
                    UiApply::state(move |s| read.apply(s, result))
                })
                .with_fail(move |s, _| failed.apply(s, Err(()))))
            }
            Action::ReadBotIntro(read) => {
                let failed = read.clone();
                Ok(Self::new(read.session, move |api| {
                    let result =
                        api.and_then(|client| crate::view::bot_intro::fetch(&client, &read));
                    UiApply::state(move |s| {
                        // Ask again in the same step, so an open card never blinks away.
                        crate::view::bot_intro::apply(s, read, result)
                            | crate::view::bot_intro::poll(s)
                    })
                })
                .with_fail(move |s, _| {
                    crate::view::bot_intro::apply(s, failed, Err(String::new()))
                }))
            }
            Action::Screen(request) => Ok(Self::new(session, move |api| {
                let reply = api.and_then(|c| crate::view::panels::screen::fetch(&c, &request));
                UiApply::state(move |s| crate::view::panels::screen::apply(s, request, reply))
            })),
            Action::ConnectorWait(request) => {
                let fail_scope = request.scope.clone();
                Ok(Self::new(request.scope.session, move |api| {
                    let reply = api.and_then(|c| request.execute(&c));
                    UiApply::state(move |s| {
                        crate::view::panels::connections::finish(
                            s,
                            &request.scope,
                            reply,
                            Instant::now(),
                        )
                    })
                })
                .with_fail(move |s, msg| {
                    crate::view::panels::connections::fail_scope(s, &fail_scope, msg)
                }))
            }
            Action::SearchChats(read) => Ok(Self::new(read.session, move |api| {
                let reply = api
                    .map_err(|_| "搜索会话已经改变。".to_owned())
                    .and_then(|c| c.get(&format!("/search?q={}&scope=all", encode(&read.words))))
                    .and_then(worker::parse_search_results);
                UiApply::state(move |s| search::receive(s, read, reply))
            })),
            Action::FindInChat(read) => Ok(Self::new(read.scope.session, move |api| {
                let reply = api.and_then(|c| search::find(&c, &read));
                UiApply::for_session_tx(read.scope.session, move |s, tx| {
                    search::found(s, read, reply, tx)
                })
            })),
            Action::ReadLocalChats(read) => {
                let fail_read = read.clone();
                Ok(Self::new(read.session, move |api| {
                    let reply = api.and_then(|c| crate::view::local_chats::fetch(&c, &read));
                    UiApply::state(move |s| crate::view::local_chats::read_finished(s, read, reply))
                })
                .with_fail(move |s, msg| {
                    crate::view::local_chats::read_finished(s, fail_read, Err(msg.into()))
                }))
            }
            Action::ExportThreadCopy { bot, thread } => {
                let mut path = format!("/bots/{}/export", encode(&bot));
                if let Some(thread) = thread.as_deref().filter(|t| !t.is_empty()) {
                    path.push_str(&format!("?thread={}", encode(thread)));
                }
                Ok(Self::new(session, move |api| {
                    let reply = api.and_then(|c| {
                        c.get_slow(&path, 30).and_then(|v| {
                            v.str_nonempty("markdown")
                                .map(str::to_owned)
                                .ok_or_else(|| genmubot_client_core::i18n::t("导出内容为空。", &[]))
                        })
                    });
                    UiApply::for_session_tx(session, move |s, tx| {
                        match reply {
                            Ok(markdown) => {
                                tx.copy(markdown);
                                s.notice = Some(crate::theme::tr("已复制整段对话"));
                            }
                            Err(error) => s.error = Some(error),
                        }
                        true
                    })
                }))
            }
            other => Err(Box::new(other)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum MutationSlot {
    Blocking,
    Model(ModelTarget),
    Tuning(ModelTarget),
    ComputerMove(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct WorkerRefresh {
    pub(super) lists: bool,
    pub(super) chat: bool,
    pub(super) waiting: bool,
}

impl WorkerRefresh {
    const NONE: Self = Self {
        lists: false,
        chat: false,
        waiting: false,
    };
    const CHAT_ONLY: Self = Self {
        lists: false,
        chat: true,
        waiting: false,
    };
    const LISTS_ONLY: Self = Self {
        lists: true,
        chat: false,
        waiting: false,
    };
    const LISTS_AND_CHAT: Self = Self {
        lists: true,
        chat: true,
        waiting: false,
    };
    const WAITING: Self = Self {
        lists: true,
        chat: true,
        waiting: true,
    };
}

type MutationExecFn =
    Box<dyn FnOnce(&mut worker::MutationContext<'_>) -> Result<UiApply, String> + Send>;
type MutationFailFn = Box<dyn FnOnce(&mut State, &str) -> bool + Send>;

pub(crate) struct MutationJob {
    pub(super) slot: MutationSlot,
    pub(super) refresh: WorkerRefresh,
    pub(super) invalidate_in_flight_lists: bool,
    pub(super) poll_after: bool,
    pub(super) orders_after_send: bool,
    pub(super) after_finished: bool,
    pub(super) flush_preferences_first: bool,
    pub(super) sign_out: bool,
    surfaces_dispatch_error: bool,
    pub(super) execute: MutationExecFn,
    on_fail: MutationFailFn,
}

impl MutationJob {
    fn base(
        slot: MutationSlot,
        refresh: WorkerRefresh,
        execute: impl FnOnce(&mut worker::MutationContext<'_>) -> Result<UiApply, String>
        + Send
        + 'static,
    ) -> Self {
        Self {
            slot,
            refresh,
            invalidate_in_flight_lists: true,
            poll_after: true,
            orders_after_send: false,
            after_finished: false,
            flush_preferences_first: false,
            sign_out: false,
            surfaces_dispatch_error: false,
            execute: Box::new(execute),
            on_fail: Box::new(|_, _| false),
        }
    }

    fn with_fail(mut self, f: impl FnOnce(&mut State, &str) -> bool + Send + 'static) -> Self {
        self.on_fail = Box::new(f);
        self
    }

    fn direct(mut self) -> Self {
        self.poll_after = false;
        self
    }

    fn surfaces_error(mut self) -> Self {
        self.surfaces_dispatch_error = true;
        self
    }

    fn mutate_apply(action: Action, apply: impl FnOnce(Value) -> UiApply + Send + 'static) -> Self {
        Self::base(
            MutationSlot::Blocking,
            WorkerRefresh::LISTS_AND_CHAT,
            move |ctx| Ok(apply(ctx.run_mutate(action)?)),
        )
    }

    fn panel_mutation(
        action: Action,
        path: &'static str,
        after: impl FnOnce(Value) -> UiApply + Send + 'static,
    ) -> Self {
        Self::base(
            MutationSlot::Blocking,
            WorkerRefresh::LISTS_AND_CHAT,
            move |ctx| {
                let result = ctx.run_mutate(action);
                if ctx.finish_panel_mutation(path, &result) {
                    return Ok(UiApply::noop());
                }
                result.map(after)
            },
        )
        .surfaces_error()
    }

    fn thread_handoff(
        action: Action,
        scope: crate::composition::Scope,
        apply: fn(&mut State, crate::composition::Scope, Result<Value, String>) -> bool,
    ) -> Self {
        let fail_scope = scope.clone();
        Self::base(
            MutationSlot::Blocking,
            WorkerRefresh::LISTS_AND_CHAT,
            move |ctx| {
                let result = ctx.run_mutate(action);
                let err = result.as_ref().err().cloned();
                ctx.emit(Event::Ui(UiApply::state(move |s| apply(s, scope, result))));
                err.map_or_else(|| Ok(UiApply::noop()), Err)
            },
        )
        .surfaces_error()
        .with_fail(move |s, _| {
            let hit = s.handoff_in_flight.as_ref() == Some(&fail_scope);
            if hit {
                s.handoff_in_flight = None;
                s.handoff_is_fork = false;
            }
            hit
        })
    }

    fn model_choice(
        slot: MutationSlot,
        rollback: impl FnOnce(&mut State, &str) -> bool + Send + 'static,
        action: Action,
        apply: impl FnOnce(Value) -> UiApply + Send + 'static,
    ) -> Self {
        let mut job = Self::base(slot, WorkerRefresh::LISTS_AND_CHAT, move |ctx| {
            Ok(apply(ctx.run_mutate(action)?))
        })
        .with_fail(rollback);
        job.orders_after_send = true;
        job
    }

    fn provider_job(
        action: Action,
        id: String,
        op: String,
        computer: Option<String>,
        code_job: Option<String>,
        shared_choices: bool,
    ) -> Self {
        let read_back = crate::model::providers_on(computer.as_deref());
        Self::base(
            MutationSlot::Blocking,
            WorkerRefresh::LISTS_AND_CHAT,
            move |ctx| {
                let result = ctx.run_mutate(action);
                ctx.finish_provider(
                    id,
                    op,
                    computer,
                    code_job,
                    read_back,
                    shared_choices,
                    result,
                )
            },
        )
        .surfaces_error()
    }

    pub(crate) fn rollback(self, state: &mut State, message: &str) -> bool {
        (self.on_fail)(state, message)
    }

    pub(crate) fn fail(self, state: &mut State, message: &str, surface_all: bool) -> bool {
        let mut changed = (self.on_fail)(state, message);
        if surface_all || self.surfaces_dispatch_error {
            state.error = Some(message.to_owned());
            changed = true;
        }
        changed
    }

    pub(crate) fn from_action(state: Option<&State>, session: u32, action: Action) -> Self {
        let model_op = state.and_then(|s| s.model_operation(&action));
        let model_slot = match &model_op {
            Some((target, true)) => MutationSlot::Model(target.clone()),
            Some((target, false)) => MutationSlot::Tuning(target.clone()),
            None => MutationSlot::Blocking,
        };
        let model_rollback = move |s: &mut State, _: &str| {
            let mut changed = false;
            if let Some((target, switches)) = model_op {
                changed |= s.pending_composer_speeds.remove(&target).is_some();
                if switches {
                    s.model_changes.insert(target, ModelChangeStatus::Failed);
                    changed = true;
                }
            }
            changed
        };
        let bot_fail = |op: crate::bot_operations::BotAction| {
            move |s: &mut State, msg: &str| {
                crate::view::bot_details::apply_error(
                    s,
                    &op,
                    &crate::bot_operations::BotError {
                        message: msg.to_owned(),
                        mutation_attempted: false,
                        readback: None,
                    },
                );
                true
            }
        };
        match action {
            Action::BotOperation(op)
                if matches!(op, crate::bot_operations::BotAction::SetComputer { .. }) =>
            {
                let bot = op.target_bot().unwrap().to_owned();
                let fail_op = op.clone();
                Self::base(
                    MutationSlot::ComputerMove(bot),
                    WorkerRefresh::NONE,
                    move |ctx| ctx.defer(worker::MutationLifecycle::MoveComputer(op)),
                )
                .direct()
                .surfaces_error()
                .with_fail(bot_fail(fail_op))
            }
            Action::BotOperation(op) => {
                let fail_op = op.clone();
                Self::base(
                    MutationSlot::Blocking,
                    WorkerRefresh::LISTS_AND_CHAT,
                    move |ctx| {
                        let result = match ctx.api() {
                            Ok(api) => crate::bot_operations::execute(api, &op),
                            Err(message) => Err(crate::bot_operations::BotError {
                                message,
                                mutation_attempted: false,
                                readback: None,
                            }),
                        };
                        let reply = result
                            .as_ref()
                            .map(|_| UiApply::noop())
                            .map_err(|e| e.message.clone());
                        ctx.emit(Event::BotOperation {
                            action: CapturedBotAction(op),
                            result,
                            move_receipt: None,
                        });
                        reply
                    },
                )
                .direct()
                .surfaces_error()
                .with_fail(bot_fail(fail_op))
            }
            Action::Ext(ext) => {
                let refused = ext.clone();
                Self::base(MutationSlot::Blocking, WorkerRefresh::NONE, move |ctx| {
                    ctx.defer(worker::MutationLifecycle::RunExt(ext))
                })
                .direct()
                .with_fail(move |s, msg| refused.failed(s, msg))
            }
            Action::RetrySnapshot(snapshot) => {
                let mut job = Self::base(MutationSlot::Blocking, WorkerRefresh::NONE, move |ctx| {
                    ctx.defer(worker::MutationLifecycle::RetrySnapshot(Box::new(snapshot)))
                });
                job.invalidate_in_flight_lists = false;
                job.orders_after_send = true;
                job
            }
            Action::PromoteQueued {
                scope,
                task,
                expected,
                target,
            } => {
                let mut job = Self::base(
                    MutationSlot::Blocking,
                    WorkerRefresh::CHAT_ONLY,
                    move |ctx| {
                        let api = ctx.api()?;
                        if scope.session != session {
                            return Err("后台已经重启，请检查当前状态后手动重试。".into());
                        }
                        api.patch(
                            &worker::queued_path(&scope.conversation, &task),
                            json!({
                                "expected": expected,
                                "content": expected,
                                "supplement": target,
                            }),
                        )?;
                        Ok(UiApply::new(move |s, _| apply_queued_promoted(s, scope)))
                    },
                );
                job.invalidate_in_flight_lists = false;
                job.orders_after_send = true;
                job
            }
            Action::TakeMailApproval {
                id,
                payload_hash,
                island,
                draft,
            } => Self::base(
                MutationSlot::Blocking,
                WorkerRefresh::LISTS_AND_CHAT,
                move |ctx| {
                    worker::reject_mail_for_edit(ctx.api()?, &id, &payload_hash)?;
                    Ok(UiApply::state(move |s| {
                        apply_mail_approval_rejected(s, session, island, draft)
                    }))
                },
            )
            .direct()
            .surfaces_error(),
            Action::UpgradeLocalChats(request) => {
                use crate::view::local_chats::{execute, upgrade_finished};
                let (session, sequence) = (request.session, request.sequence);
                Self::base(
                    MutationSlot::Blocking,
                    WorkerRefresh::LISTS_ONLY,
                    move |ctx| {
                        let reply = ctx.api().and_then(|api| execute(api, &request));
                        Ok(UiApply::state(move |s| {
                            upgrade_finished(s, session, sequence, reply)
                        }))
                    },
                )
                .direct()
                .with_fail(move |s, msg| {
                    upgrade_finished(s, session, sequence, Err(msg.to_owned()))
                })
            }
            Action::Connector(request) => {
                let fail_scope = request.scope.clone();
                Self::base(
                    MutationSlot::Blocking,
                    WorkerRefresh::LISTS_ONLY,
                    move |ctx| {
                        let scope = request.scope.clone();
                        let reply = ctx.api().and_then(|api| request.execute(api));
                        Ok(UiApply::state(move |s| {
                            crate::view::panels::connections::finish(
                                s,
                                &scope,
                                reply,
                                Instant::now(),
                            )
                        }))
                    },
                )
                .direct()
                .with_fail(move |s, msg| {
                    crate::view::panels::connections::fail_scope(s, &fail_scope, msg)
                })
            }
            Action::CloseThread { target, confirmed } => Self::base(
                MutationSlot::Blocking,
                WorkerRefresh::LISTS_AND_CHAT,
                move |ctx| {
                    ctx.close_thread(&target, confirmed)?;
                    Ok(UiApply::state(move |s| {
                        apply_thread_closed(s, session, target)
                    }))
                },
            )
            .direct(),
            Action::AccountSignOut => {
                let mut job = Self::base(
                    MutationSlot::Blocking,
                    WorkerRefresh::LISTS_AND_CHAT,
                    move |ctx| match ctx.run_mutate(Action::AccountSignOut) {
                        Ok(_) => ctx.defer(worker::MutationLifecycle::CompleteSignOut),
                        Err(error) => {
                            ctx.emit(Event::SignOutFinished(false));
                            Err(error)
                        }
                    },
                )
                .surfaces_error()
                .with_fail(|s, _| {
                    s.leave_after_sign_out = None;
                    false
                });
                job.flush_preferences_first = true;
                job.sign_out = true;
                job
            }
            Action::SaveSettings(body) => {
                let avatar = body["owner_avatar"].as_str().map(str::to_owned);
                let requested_currency = body
                    .get("currency")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let requested_stay_online = body.get("stay_online").and_then(Value::as_bool);
                let requested_keep_awake = body.get("keep_awake").and_then(Value::as_bool);
                Self::panel_mutation(Action::SaveSettings(body), "/settings", move |value| {
                    apply_settings_saved(
                        session,
                        avatar,
                        requested_currency,
                        requested_stay_online,
                        requested_keep_awake,
                        &value,
                    )
                })
            }
            Action::MoveSpace(folder) => Self::panel_mutation(
                Action::MoveSpace(folder),
                crate::view::panels::storage::PATH,
                |_| UiApply::noop(),
            ),
            Action::ForgetTurn(forget) => {
                let (scope, task) = (forget.scope.clone(), forget.task.clone());
                Self::base(
                    MutationSlot::Blocking,
                    WorkerRefresh::LISTS_AND_CHAT,
                    move |ctx| {
                        let _ = ctx.run_mutate(Action::ForgetTurn(forget))?;
                        ctx.emit(Event::TurnForgot { scope, task });
                        Ok(UiApply::noop())
                    },
                )
            }
            Action::ShowAnswer(show) => {
                let scope = show.scope.clone();
                Self::base(
                    MutationSlot::Blocking,
                    WorkerRefresh::LISTS_AND_CHAT,
                    move |ctx| {
                        let _ = ctx.run_mutate(Action::ShowAnswer(show))?;
                        Ok(UiApply::for_session(scope.session, move |s| {
                            s.invalidate_chat_shortcuts(&scope.conversation.bot);
                            s.invalidate_dev_context(&scope.conversation.bot);
                            true
                        }))
                    },
                )
            }
            Action::RevertTurn(rev) => {
                let (dry_run, scope, task) = (rev.dry_run, rev.scope.clone(), rev.task.clone());
                let (fail_bot, fail_task) = (scope.conversation.bot.clone(), task.clone());
                Self::base(
                    MutationSlot::Blocking,
                    WorkerRefresh::LISTS_AND_CHAT,
                    move |ctx| {
                        let result = ctx.run_mutate(Action::RevertTurn(rev));
                        if dry_run {
                            Ok(UiApply::for_session(scope.session, move |s| {
                                crate::view::changes::apply_preview(
                                    s,
                                    &scope.conversation.bot,
                                    &task,
                                    result,
                                );
                                true
                            }))
                        } else {
                            let _ = result?;
                            Ok(UiApply::for_session(scope.session, move |s| {
                                crate::view::changes::clear_selection(
                                    s,
                                    &scope.conversation.bot,
                                    &task,
                                );
                                true
                            }))
                        }
                    },
                )
                .with_fail(move |s, msg| {
                    let key = crate::view::changes::scope_key(&fail_bot, &fail_task);
                    let hit = dry_run && s.changes.preview.as_ref().is_some_and(|p| p.key == key);
                    if hit {
                        crate::view::changes::apply_preview(
                            s,
                            &fail_bot,
                            &fail_task,
                            Err(msg.to_owned()),
                        );
                    }
                    hit
                })
            }
            action @ Action::HandoffThread { .. } => {
                let Action::HandoffThread { ref scope, .. } = action else {
                    unreachable!()
                };
                let scope = scope.clone();
                Self::thread_handoff(action, scope, apply_thread_compact)
            }
            action @ Action::ForkThread { .. } => {
                let Action::ForkThread { ref scope, .. } = action else {
                    unreachable!()
                };
                let scope = scope.clone();
                Self::thread_handoff(action, scope, apply_thread_fork)
            }
            action if state.is_some_and(|s| crate::view::sidebar::review::deciding(s, &action)) => {
                let (id, hash) = crate::view::sidebar::review::decision(&action).unwrap();
                let (id, hash) = (id.to_owned(), hash.to_owned());
                Self::mutate_apply(action, move |receipt| {
                    UiApply::new(move |s, tx| {
                        crate::view::sidebar::review::ack(s, tx, session, &id, &hash, &receipt)
                    })
                })
            }
            action @ Action::BatchActions { .. } => {
                Self::base(MutationSlot::Blocking, WorkerRefresh::WAITING, move |ctx| {
                    ctx.run_mutate(action).map(|_| UiApply::noop())
                })
            }
            action @ Action::CreateBot { .. } => Self::mutate_apply(action, |bot| {
                UiApply::state(move |s| {
                    if let Some(id) = bot["id"].as_str() {
                        s.panel = None;
                        s.local_chats.close();
                        s.new_bot_look = Default::default();
                        s.edits.retain(|key, _| !key.starts_with("new-bot-"));
                        s.select_bot(id.into());
                    }
                    true
                })
            })
            .surfaces_error(),
            action @ Action::ClaimCat { .. } => {
                let Action::ClaimCat { ref question, .. } = action else {
                    unreachable!()
                };
                let question = question.clone();
                let mut job = Self::mutate_apply(action, move |bot| {
                    UiApply::state(move |s| apply_cat_claimed(s, session, bot, question))
                });
                job.after_finished = true;
                job
            }
            action @ Action::SaveRoom { .. } => Self::mutate_apply(action, move |room| {
                UiApply::state(move |s| apply_room_saved(s, session, room))
            })
            .surfaces_error(),
            action @ Action::Coordinate { .. } => {
                // The ordinary bot snapshot carries the latest plan. Do not race a newer
                // task update by copying a possibly stale action response over it.
                Self::mutate_apply(action, |_| UiApply::noop()).surfaces_error()
            }
            Action::CreateConnectorIsland(kind) => {
                Self::mutate_apply(Action::CreateConnectorIsland(kind.clone()), move |_| {
                    UiApply::connector_added(session, kind)
                })
                .surfaces_error()
            }
            Action::ClearIsland(id) => {
                let cleared_id = id.clone();
                Self::mutate_apply(Action::ClearIsland(id), move |_| {
                    UiApply::state(move |s| {
                        crate::view::island_dock::clear_confirmed(s, session, &cleared_id)
                    })
                })
            }
            Action::SaveBot { id, body } => {
                let bot = id.clone();
                let avatar_saved = body
                    .as_object()
                    .is_some_and(|fields| fields.keys().any(|k| k.starts_with("avatar_")));
                Self::mutate_apply(Action::SaveBot { id, body }, move |value| {
                    UiApply::state(move |s| apply_bot_saved(s, session, bot, value, avatar_saved))
                })
                .surfaces_error()
            }
            Action::ChooseModel { id, body } => {
                let bot = id.clone();
                let avatar_saved = body
                    .as_object()
                    .is_some_and(|fields| fields.keys().any(|k| k.starts_with("avatar_")));
                Self::model_choice(
                    model_slot,
                    model_rollback,
                    Action::ChooseModel { id, body },
                    move |value| {
                        UiApply::state(move |s| {
                            apply_bot_saved(s, session, bot, value, avatar_saved)
                        })
                    },
                )
            }
            Action::ChooseTabModel { id, thread, body } => {
                let (bot, tab) = (id.clone(), thread.clone());
                Self::model_choice(
                    model_slot,
                    model_rollback,
                    Action::ChooseTabModel { id, thread, body },
                    move |value| {
                        if value["id"] == tab {
                            UiApply::state(move |s| {
                                apply_tab_model_saved(s, session, bot, tab, value)
                            })
                        } else {
                            UiApply::noop()
                        }
                    },
                )
            }
            Action::ChooseCompanyModel { id, body } => Self::model_choice(
                model_slot,
                model_rollback,
                Action::ChooseCompanyModel { id, body },
                move |model| UiApply::state(move |s| apply_company_model_saved(s, session, model)),
            ),
            Action::UpdateThreadMeta {
                bot,
                thread,
                title,
                pinned,
            } => {
                let (bot_id, tab) = (bot.clone(), thread.clone());
                Self::mutate_apply(
                    Action::UpdateThreadMeta {
                        bot,
                        thread,
                        title,
                        pinned,
                    },
                    move |value| {
                        UiApply::state(move |s| {
                            apply_thread_meta_saved(s, session, bot_id, tab, value)
                        })
                    },
                )
            }
            Action::ToggleBookmark {
                bot,
                entry_id,
                bookmarked,
            } => {
                let bot_id = bot.clone();
                Self::base(
                    MutationSlot::Blocking,
                    WorkerRefresh::LISTS_AND_CHAT,
                    move |ctx| {
                        let _ = ctx.run_mutate(Action::ToggleBookmark {
                            bot,
                            entry_id,
                            bookmarked,
                        })?;
                        let path = crate::model::bookmarks_path(&bot_id);
                        ctx.refresh_panel(path.clone(), &path);
                        Ok(UiApply::noop())
                    },
                )
            }
            action @ Action::ExportThreadToSpace { .. } => {
                Self::mutate_apply(action, move |value| {
                    UiApply::for_session(session, move |s| {
                        if let Some(path) = value.str_nonempty("path") {
                            crate::view::space::go_to(s, path);
                            s.notice = Some(genmubot_client_core::i18n::t(
                                "已导出到资料空间：{0}",
                                &[path],
                            ));
                        } else {
                            s.notice = Some(crate::theme::tr("已导出到资料空间"));
                        }
                        true
                    })
                })
            }
            Action::ProviderOperation {
                id,
                operation,
                body,
                computer,
            } => {
                let (p_id, p_op, p_comp) = (id.clone(), operation.clone(), computer.clone());
                let code_job = (operation == "code")
                    .then(|| body["job"].as_str().map(str::to_owned))
                    .flatten();
                let shared = operation == "choices" && body.get("team_revision").is_some();
                Self::provider_job(
                    Action::ProviderOperation {
                        id,
                        operation,
                        body,
                        computer,
                    },
                    p_id,
                    p_op,
                    p_comp,
                    code_job,
                    shared,
                )
            }
            Action::SaveVendor { id, body, computer } => {
                let (p_id, p_comp) = (id.clone().unwrap_or_else(|| "new".into()), computer.clone());
                Self::provider_job(
                    Action::SaveVendor { id, body, computer },
                    p_id,
                    "vendor-save".into(),
                    p_comp,
                    None,
                    false,
                )
            }
            Action::DeleteVendor { id, computer } => {
                let (p_id, p_comp) = (id.clone(), computer.clone());
                Self::provider_job(
                    Action::DeleteVendor { id, computer },
                    p_id,
                    "vendor-delete".into(),
                    p_comp,
                    None,
                    false,
                )
            }
            Action::Team {
                path,
                change,
                reply,
            } => {
                let inline_path = match &reply {
                    crate::model::TeamReply::Inline(p) => Some(p.clone()),
                    _ => None,
                };
                let is_inline = inline_path.is_some();
                let team_reply = reply.clone();
                Self::base(
                    MutationSlot::Blocking,
                    WorkerRefresh::LISTS_AND_CHAT,
                    move |ctx| {
                        let result = ctx.run_mutate(Action::Team {
                            path,
                            change,
                            reply,
                        });
                        ctx.emit_team_reply(team_reply, &result);
                        if is_inline {
                            Ok(UiApply::noop())
                        } else {
                            result.map(|_| UiApply::noop())
                        }
                    },
                )
                .with_fail(move |s, msg| {
                    let said = inline_path.is_some_and(|path| {
                        crate::view::space::page::memory_restore_answered(
                            s,
                            &path,
                            &Err(msg.to_owned()),
                        )
                    });
                    if !said {
                        s.error = Some(msg.to_owned());
                    }
                    true
                })
            }
            Action::Routine { bot_id, change } => {
                let r_bot = bot_id.clone();
                let team_bot = !r_bot.is_empty() && state.is_none_or(|s| s.is_team_bot(&r_bot));
                let (saved, deleted, ran) = match &change {
                    crate::model::RoutineChange::Create(_) => (true, None, None),
                    crate::model::RoutineChange::Update { body, .. } => {
                        let saved = body.get("name").is_some()
                            || body.get("prompt").is_some()
                            || body.get("schedule").is_some()
                            || body.get("at").is_some()
                            || body.get("watch").is_some();
                        (saved, None, None)
                    }
                    crate::model::RoutineChange::Run(id)
                    | crate::model::RoutineChange::Retry(id) => (false, None, Some(id.clone())),
                    crate::model::RoutineChange::Delete(id) => (false, Some(id.clone()), None),
                };
                Self::base(
                    MutationSlot::Blocking,
                    WorkerRefresh::LISTS_AND_CHAT,
                    move |ctx| {
                        let _ = ctx.run_mutate(Action::Routine { bot_id, change })?;
                        let global_path = crate::view::panels::routines::PATH;
                        ctx.refresh_panel(global_path, global_path);
                        if !r_bot.is_empty() {
                            let bot_path =
                                format!("/bots/{}/routines", crate::composition::encode(&r_bot));
                            ctx.refresh_panel(bot_path.clone(), &bot_path);
                        }
                        if let Some(rid) = ran {
                            let fetch_path = crate::view::panels::routines::runs_request_path(
                                &rid, &r_bot, team_bot,
                            );
                            ctx.refresh_panel(
                                crate::view::panels::routines::runs_path(&rid),
                                &fetch_path,
                            );
                        }
                        Ok(UiApply::for_session(session, move |s| {
                            if saved {
                                crate::view::panels::routines::close_bot_picker(s);
                                s.routines.form = None;
                            }
                            if let Some(rid) = deleted {
                                let runs_key = crate::view::panels::routines::runs_path(&rid);
                                s.routines.runs.remove(&rid);
                                s.routines.runs_errors.remove(&runs_key);
                                s.routines.confirm_delete = None;
                                if matches!(
                                    s.bot_details.confirm,
                                    Some(crate::view::bot_details::Confirmation::DeleteRoutine(ref id, _))
                                        if id == &rid
                                ) {
                                    s.bot_details.confirm = None;
                                }
                                s.panel_cache.remove(&runs_key);
                            }
                            true
                        }))
                    },
                )
                .surfaces_error()
            }
            action @ Action::SaveUsageBudget { .. } => Self::base(
                MutationSlot::Blocking,
                WorkerRefresh::LISTS_AND_CHAT,
                move |ctx| {
                    let reply = ctx.run_mutate(action);
                    Ok(UiApply::for_session(session, move |s| {
                        s.usage.budget_busy = false;
                        match reply {
                            Ok(value) => {
                                s.panel_cache.insert(USAGE_BUDGET.into(), value.clone());
                                if s.usage.report.is_object() {
                                    s.usage.report["budget"] = value;
                                }
                                s.usage.budget_editing = false;
                                s.usage.budget_error = None;
                                s.say_usage(crate::theme::tr("预算设置已保存"));
                            }
                            Err(error) => s.usage.budget_error = Some(error),
                        }
                        true
                    }))
                },
            )
            .with_fail(|s, msg| {
                s.usage.budget_busy = false;
                s.usage.budget_error = Some(msg.to_owned());
                true
            }),
            action @ (Action::CreateBackup { .. }
            | Action::DeleteBackup { .. }
            | Action::ImportBackup { .. }) => {
                let imported = matches!(action, Action::ImportBackup { .. });
                let created = matches!(action, Action::CreateBackup { .. });
                let refresh = if imported {
                    WorkerRefresh::WAITING
                } else {
                    WorkerRefresh::LISTS_AND_CHAT
                };
                Self::base(MutationSlot::Blocking, refresh, move |ctx| {
                    let result = ctx.run_mutate(action);
                    if result.is_ok() {
                        let backups = crate::view::panels::storage::BACKUPS;
                        if imported {
                            ctx.after_backup_imported();
                        } else {
                            ctx.refresh_panel(backups, backups);
                        }
                    }
                    let reply = result.map(|_| ());
                    Ok(apply_backup_mutation(session, imported, created, reply))
                })
                .with_fail(|s, msg| {
                    s.backup_busy = false;
                    s.backup_error = Some(msg.to_owned());
                    true
                })
            }
            other => Self::base(
                MutationSlot::Blocking,
                WorkerRefresh::LISTS_AND_CHAT,
                move |ctx| ctx.run_mutate(other).map(|_| UiApply::noop()),
            ),
        }
    }
}

fn apply_settings_saved(
    session: u32,
    avatar: Option<String>,
    requested_currency: Option<String>,
    requested_stay_online: Option<bool>,
    requested_keep_awake: Option<bool>,
    value: &Value,
) -> UiApply {
    let currency = value
        .get("currency")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or(requested_currency);
    let stay_online = value
        .get("stay_online")
        .and_then(Value::as_bool)
        .or(requested_stay_online);
    let keep_awake = value
        .get("keep_awake")
        .and_then(Value::as_bool)
        .or(requested_keep_awake);
    if avatar.is_none() && currency.is_none() && stay_online.is_none() && keep_awake.is_none() {
        return UiApply::noop();
    }
    UiApply::for_session(session, move |s| {
        if let Some(avatar) = avatar {
            s.owner_avatar_saved(avatar);
            pictured(s);
        }
        if s.boot.is_object() || s.boot.is_null() {
            if let Some(currency) = currency {
                s.boot["currency"] = json!(currency);
            }
            if let Some(stay_online) = stay_online {
                s.boot["stay_online"] = json!(stay_online);
            }
            if let Some(keep_awake) = keep_awake {
                s.boot["keep_awake"] = json!(keep_awake);
            }
        }
        true
    })
}

fn apply_backup_mutation(
    session: u32,
    imported: bool,
    created: bool,
    reply: Result<(), String>,
) -> UiApply {
    UiApply::for_session(session, move |s| {
        s.backup_busy = false;
        s.backup_delete_confirm = None;
        match reply {
            Ok(()) => {
                crate::view::panels::storage::clear_transfer(s);
                s.backup_error = None;
                if imported {
                    let had_usage_storage = s.panel_cache.contains_key(USAGE_STORAGE);
                    let keep_backups = s.panel_cache.remove(crate::view::panels::storage::BACKUPS);
                    let keep_settings = s.panel_cache.remove("/settings");
                    s.panel_cache.clear();
                    s.replies.read_again();
                    if let Some(v) = keep_backups {
                        s.panel_cache
                            .insert(crate::view::panels::storage::BACKUPS.into(), v);
                    }
                    if let Some(v) = keep_settings {
                        s.panel_cache.insert("/settings".into(), v);
                    }
                    if had_usage_storage && !s.usage.storage_pending {
                        s.usage.storage_pending = true;
                        s.usage.storage_error = None;
                        s.dispatch(Action::ReadPanel(USAGE_STORAGE.into()));
                    }
                    if s.panel.as_deref() == Some(crate::view::panels::storage::PAGE) {
                        crate::view::panels::storage::read_folder(s);
                    }
                } else if s.panel_cache.contains_key(USAGE_STORAGE) && !s.usage.storage_pending {
                    s.usage.storage_pending = true;
                    s.usage.storage_error = None;
                    s.dispatch(Action::ReadPanel(USAGE_STORAGE.into()));
                }
                let page = if crate::view::quota::PHONE {
                    "usage"
                } else {
                    crate::view::panels::storage::PAGE
                };
                let notice = if s.panel.as_deref() == Some(page) {
                    &mut s.backup_notice
                } else {
                    &mut s.notice
                };
                *notice = Some(crate::theme::tr(if imported {
                    "备份已导入"
                } else if created {
                    "备份已创建"
                } else {
                    "备份已删除"
                }));
            }
            Err(error) => s.backup_error = Some(error),
        }
        true
    })
}

pub(super) enum Command {
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    RestartAfterInstall(u32),
    Async(AsyncJob),
    Onboarding(crate::onboarding::Request),
    Action(Action),
    ChatShown {
        session: u32,
        bot: String,
        point: ChatReadPoint,
    },
    Attachment(Action),
    OpenDocument {
        session: u32,
        path: String,
        name: String,
        before: Option<std::sync::Arc<crate::view::space::Link>>,
    },
    Mutation {
        operation: u64,
        session: u32,
        #[cfg(any(test, feature = "fixtures"))]
        action: Action,
        job: MutationJob,
    },
    Send {
        origin: SendOrigin,
        operation: u64,
        session: u32,
        bot: String,
        thread: Option<String>,
        key: String,
        sent: String,
        attachment_ids: Vec<String>,
        snapshot: crate::composition::SendSnapshot,
        body: Value,
    },
    Preferences {
        session: u32,
        value: Value,
    },
    /// What was typed while the server is away, kept on this device alone.
    Typed {
        scope: PreferenceScope,
        value: Value,
    },
    /// Wake the worker loop immediately: an async read or push sync completed, or the phone app
    /// is on screen again.
    Wake,
    Quit,
}

impl Command {
    pub(super) fn mutation(
        state: Option<&State>,
        operation: u64,
        session: u32,
        action: Action,
    ) -> Self {
        #[cfg(any(test, feature = "fixtures"))]
        let captured = action.clone();
        let job = MutationJob::from_action(state, session, action);
        Self::Mutation {
            operation,
            session,
            #[cfg(any(test, feature = "fixtures"))]
            action: captured,
            job,
        }
    }
}

#[cfg_attr(test, derive(Debug))]
pub(super) struct PreparedUserRetry {
    pub(super) id: i64,
    pub(super) task_id: Option<String>,
    pub(super) widgets_removed: bool,
    pub(super) snapshot: crate::composition::SendSnapshot,
}

#[cfg_attr(test, derive(Debug))]
pub(crate) struct PreparedChat {
    pub(super) bot_id: Option<String>,
    pub(super) has_threads_array: bool,
    #[cfg(test)]
    #[cfg_attr(not(unix), allow(dead_code))]
    pub(super) next_cursor: i64,
    #[cfg(test)]
    pub(super) entries: Vec<Value>,
    pub(super) entry_ids: HashSet<i64>,
    pub(super) entry_tasks: HashMap<i64, String>,
    pub(super) user_retries: Vec<PreparedUserRetry>,
    pub(super) actions: Vec<Value>,
    pub(super) messages: Vec<Value>,
    pub(super) reactions: Vec<Value>,
    pub(super) threads: Vec<Value>,
    pub(super) main_pending_approvals: u64,
    pub(super) running: bool,
    pub(super) thinking: Vec<(String, String, String)>,
    pub(super) plans: HashMap<String, Vec<crate::presentation::Step>>,
    pub(super) heard: HashMap<String, i64>,
    pub(super) queued: Option<Vec<crate::model::QueuedMessage>>,
    pub(super) supplement: Option<String>,
    pub(super) follow_up: Option<bool>,
    pub(super) background: Vec<crate::model::BackgroundRun>,
    pub(super) older: Option<i64>,
    pub(super) chat_read_point: Option<ChatReadPoint>,
    pub(super) company_model: Value,
    pub(super) private_thread: Option<String>,
    pub(super) virtual_browser: Option<Value>,
    pub(super) ui_fingerprint: u64,
}

#[cfg_attr(test, derive(Debug))]
pub(crate) enum Event {
    Ui(UiApply),
    Onboarding(crate::onboarding::Response),
    BotOperation {
        action: CapturedBotAction,
        result: Result<crate::bot_operations::BotResult, crate::bot_operations::BotError>,
        move_receipt: Option<(u32, u64)>,
    },
    ContentSession(CapturedApi),
    SignOutFinished(bool),
    /// Another workbench opens in place of this one.
    WorkbenchLeft,
    /// Something done that needs saying, though it worked.
    Warning(String),
    SessionReset,
    Connected(u32),
    Status {
        ready: bool,
        message: String,
    },
    #[cfg_attr(not(any(target_os = "ios", target_os = "android")), allow(dead_code))]
    Fatal(String),
    Snapshot {
        boot: Value,
        bots: Vec<Value>,
        groups: Vec<Value>,
        islands: Vec<Value>,
    },
    ChatPrepared {
        view: u64,
        bot: String,
        thread: Option<String>,
        prepared: Box<PreparedChat>,
    },
    ChatReloading {
        view: u64,
    },
    ChatReadFailed {
        view: u64,
        error: String,
    },
    MainAfterClosedTab {
        view: u64,
        bot: String,
        tab: String,
        result: Result<Box<PreparedChat>, String>,
    },
    DocumentOpened {
        session: u32,
        path: String,
        link: std::sync::Arc<crate::view::space::Link>,
    },
    DocumentChanged,
    SearchPage {
        location: SearchLocation,
        serial: u64,
        reply: Result<Option<Box<PreparedChat>>, String>,
    },
    Panel {
        path: String,
        value: Result<Value, String>,
    },
    PanelFor {
        session: u32,
        path: String,
        value: Result<Value, String>,
    },
    Sent {
        task_id: Option<String>,
        key: String,
        sent: String,
        attachment_ids: Vec<String>,
        snapshot: Box<crate::composition::SendSnapshot>,
    },
    WidgetSent {
        scope: crate::composition::Scope,
        key: String,
        task_id: Option<String>,
    },
    /// A send from outside the composer didn't go; `Finished` tells the main window too.
    WidgetFailed {
        scope: crate::composition::Scope,
        key: String,
        error: String,
    },
    MentionFiles {
        scope: crate::composition::Scope,
        path: String,
        read: u64,
        reply: Result<Value, String>,
    },
    TurnForgot {
        scope: crate::composition::Scope,
        task: String,
    },
    /// A message sent again in place of its deleted turn didn't go: its words, for the composer.
    Unsent {
        scope: crate::composition::Scope,
        text: String,
        /// Its quoted reply, widgets, model and plugins.
        references: crate::composition::References,
    },
    Drafts {
        scope: AttachmentScope,
        revision: u64,
        read: u64,
        reply: Result<Vec<Value>, String>,
    },
    Uploaded {
        scope: AttachmentScope,
        key: String,
        reply: Result<Value, String>,
    },
    AttachmentRemoved {
        scope: AttachmentScope,
        id: String,
        reply: Result<Value, String>,
    },
    Finished {
        operation: u64,
        reply: Result<(), String>,
    },
    ReadError(String),
    Preferences {
        session: u32,
        scope: PreferenceScope,
        connection: String,
        value: Value,
    },
    SharedPreferences {
        session: u32,
        expected: Value,
        value: Value,
    },
}

impl From<crate::hooks::HookEvent> for Event {
    fn from(event: crate::hooks::HookEvent) -> Self {
        match event {
            crate::hooks::HookEvent::Ui(apply) => Self::Ui(UiApply(Some(apply))),
            crate::hooks::HookEvent::Finished { operation, reply } => {
                Self::Finished { operation, reply }
            }
            crate::hooks::HookEvent::PanelFor {
                session,
                path,
                value,
            } => Self::PanelFor {
                session,
                path,
                value,
            },
        }
    }
}

/// Test helpers for downstream UI crates driving controller events without exposing internal
/// worker commands.
#[cfg(any(test, feature = "fixtures"))]
#[doc(hidden)]
pub mod test_support {
    use super::*;
    use crate::hooks::{ExtAction, HookEvent, WorkerMutationContext, WorkerSpawner};
    use genmubot_client_core::{
        Api, Server,
        transport::{Failure, Raw, RawStream, TransportBackend},
    };
    use std::sync::{Arc, Mutex, mpsc};

    pub struct MockBridge {
        commands: mpsc::Receiver<Command>,
        events: mpsc::Sender<Event>,
    }

    impl MockBridge {
        pub fn next_mutation(&self) -> Option<(u64, u32, Action)> {
            self.commands.try_iter().find_map(|cmd| match cmd {
                Command::Mutation {
                    operation,
                    session,
                    action,
                    ..
                } => Some((operation, session, action)),
                _ => None,
            })
        }

        pub fn send_hook(&self, event: HookEvent) {
            self.events.send(event.into()).unwrap();
        }

        pub fn send_lists(&self, boot: Value) {
            let lists = Event::Snapshot {
                boot,
                bots: vec![],
                groups: vec![],
                islands: vec![],
            };
            self.events.send(lists).unwrap();
        }

        /// The workbench that `boot` describes is open, in a session of its own.
        pub fn open_workbench(&self, session: u32, boot: Value) {
            for event in [
                Event::SessionReset,
                Event::Connected(session),
                Event::Status {
                    ready: true,
                    message: String::new(),
                },
            ] {
                self.events.send(event).unwrap();
            }
            self.send_lists(boot);
        }
    }

    pub fn connected() -> (State, MockBridge) {
        let (commands, receive) = mpsc::channel();
        let (events, incoming) = mpsc::channel();
        let mut state = State {
            ready: true,
            selected: Some("alpha".into()),
            backend_session: Some(0),
            ..State::default()
        };
        state.attachment_ready.insert("alpha".into());
        state.bridge = Some(Bridge::empty(
            Arc::new(commands),
            incoming,
            Arc::new(AtomicBool::new(false)),
            None,
            Some(0),
            lifecycle::Control::default(),
            None,
        ));
        (
            state,
            MockBridge {
                commands: receive,
                events,
            },
        )
    }

    /// A client in session 0 of a server that says the same to every request.
    pub fn api_saying(status: u16, body: Value) -> Api {
        struct Says(u16, Vec<u8>);
        impl TransportBackend for Says {
            fn exchange(
                &self,
                _: &str,
                _: &str,
                _: &[(&str, &str)],
                _: Option<(&str, Vec<u8>)>,
                _: Duration,
                _: Option<usize>,
                _: bool,
            ) -> Result<Raw, Failure> {
                Ok(Raw {
                    status: self.0,
                    headers: vec![],
                    body: self.1.clone(),
                })
            }
            fn stream_exchange(
                &self,
                _: &str,
                _: &[(&str, &str)],
                _: (&str, Vec<u8>),
                _: Duration,
            ) -> Result<RawStream, Failure> {
                Err(Failure::Other)
            }
        }
        let says = Says(status, body.to_string().into_bytes());
        let server = Server::with_transport(Arc::new(says));
        let mut api = Api::new(0, Arc::new(server), Some(0));
        // Without a token a client refuses every change by itself.
        api.csrf = "fixture".into();
        api
    }

    /// What an edition's action tells the window, done as the worker does it but at once.
    pub fn answers(
        action: &dyn ExtAction,
        session: u32,
        api: Result<Api, String>,
    ) -> Vec<HookEvent> {
        let told = Arc::new(Mutex::new(Vec::new()));
        let tell = {
            let told = told.clone();
            move |event| told.lock().unwrap().push(event)
        };
        if action.is_mutation() {
            action.mutate(&mut WorkerMutationContext::new(
                api.as_ref().map_err(Clone::clone),
                1,
                session,
                &mut { tell },
                &mut || Ok(()),
            ));
        } else {
            action.run(
                session,
                api,
                WorkerSpawner::new(&|job| job()),
                Arc::new(tell),
            );
        }
        std::mem::take(&mut *told.lock().unwrap())
    }

    pub fn answer_panel(state: &mut State, tx: &mut Tx, path: &str, value: Value) {
        assert!(
            apply(
                state,
                Event::Panel {
                    path: path.into(),
                    value: Ok(value),
                },
                tx,
            ),
            "panel reply for {path} was rejected",
        );
    }
}

pub fn configuration(arguments: &Arguments) -> Result<Configuration, String> {
    Configuration::resolve(arguments, Environment::capture(), isolated_profile)
}

/// An account's backend, for `start` and to keep running behind another account's window.
/// `hot` is a verified hot-updated backend to run in place of the bundled one.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn backend(
    profile: &std::path::Path,
    local_chat_home: Option<PathBuf>,
    port: u16,
    hot: Option<PathBuf>,
) -> std::sync::Arc<genmubot_client_core::Server> {
    worker::backend(profile, local_chat_home, port, hot)
}

/// Puts the window on the account whose `backend` this is.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn start(
    profile: PathBuf,
    port: u16,
    backend: std::sync::Arc<genmubot_client_core::Server>,
    hooks: Arc<dyn crate::hooks::ClientHooks>,
    wake: impl Fn() + Send + 'static,
) -> Result<Bridge, String> {
    let bridge_profile = Some(profile.clone());
    spawn(
        bridge_profile,
        move |receive, wake_worker, control, emit| {
            worker::run(
                profile,
                port,
                backend,
                hooks,
                receive,
                wake_worker,
                control,
                emit,
            )
        },
        wake,
    )
}

/// A phone keeps its preferences and GenmuID session in the app's own data directory. It runs no
/// backend: `backend` makes its way to the account's primary, on the worker's thread.
#[cfg(any(target_os = "ios", target_os = "android"))]
pub fn start_phone(
    directory: PathBuf,
    backend: impl FnOnce(&std::path::Path) -> Arc<genmubot_client_core::Server> + Send + 'static,
    hooks: Arc<dyn crate::hooks::ClientHooks>,
    wake: impl Fn() + Send + 'static,
) -> Result<Bridge, String> {
    spawn(
        None,
        move |receive, wake_worker, control, emit| {
            let backend = backend(&directory);
            worker::run(
                directory,
                0,
                backend,
                hooks,
                receive,
                wake_worker,
                control,
                emit,
            )
        },
        wake,
    )
}

fn spawn(
    profile: Option<PathBuf>,
    run: impl FnOnce(
        mpsc::Receiver<Command>,
        Weak<mpsc::Sender<Command>>,
        lifecycle::Control,
        Arc<dyn Fn(Event) + Send + Sync>,
    ) + Send
    + 'static,
    wake: impl Fn() + Send + 'static,
) -> Result<Bridge, String> {
    // The first frame, sign-in included, reads the dictionary before the worker gets going.
    genmubot_client_core::i18n::init(None);
    let (commands, receive) = mpsc::channel();
    let commands = Arc::new(commands);
    let wake_worker = Arc::downgrade(&commands);
    let (events, incoming) = mpsc::channel();
    let events_pending = Arc::new(AtomicBool::new(false));
    let emit_pending = Arc::clone(&events_pending);
    let control = lifecycle::Control::default();
    let worker_control = control.clone();
    let emit_state = Mutex::new((events, wake));
    let emit: Arc<dyn Fn(Event) + Send + Sync> = Arc::new(move |event| {
        let guard = emit_state.lock().unwrap();
        let _ = guard.0.send(event);
        emit_pending.store(true, Ordering::Release);
        (guard.1)();
    });
    let worker = std::thread::Builder::new()
        .name("rune-backend".into())
        .spawn(move || {
            run(receive, wake_worker, worker_control, emit);
        })
        .map_err(|_| "无法创建后台工作线程。".to_owned())?;
    Ok(Bridge::empty(
        commands,
        incoming,
        events_pending,
        profile,
        None,
        control,
        Some(worker),
    ))
}

pub(crate) fn isolated_profile(profile: PathBuf, real: Option<PathBuf>) -> Result<PathBuf, String> {
    let unsafe_profile =
        || "Genmubot 的资料目录必须是独立目录，不能是现有数据目录，也不能链接到它。".to_owned();
    if !profile.is_absolute() {
        return Err(unsafe_profile());
    }
    std::fs::create_dir_all(&profile).map_err(|e| e.to_string())?;
    let profile = profile.canonicalize().map_err(|e| e.to_string())?;
    if let Some(real) = real.and_then(|p| p.canonicalize().ok())
        && (profile == real || profile.starts_with(real.join(".genmubot")))
    {
        return Err(unsafe_profile());
    }
    for path in [".genmubot", ".genmubot/app", ".genmubot/data"] {
        let candidate = profile.join(path);
        if std::fs::symlink_metadata(&candidate).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(unsafe_profile());
        }
        if candidate.exists()
            && !candidate
                .canonicalize()
                .map_err(|e| e.to_string())?
                .starts_with(&profile)
        {
            return Err(unsafe_profile());
        }
    }
    // Bot workspaces are the user's own projects: npm, pnpm and venvs fill them with links and
    // tens of thousands of files, and none of them is Genmubot's data.
    let workspaces = profile.join(".genmubot/data/bot-workspaces");
    let mut directories = vec![profile.join(".genmubot")];
    while let Some(directory) = directories.pop() {
        if !directory.exists() || directory == workspaces {
            continue;
        }
        for entry in std::fs::read_dir(&directory).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let metadata = std::fs::symlink_metadata(entry.path()).map_err(|e| e.to_string())?;
            if metadata.file_type().is_symlink() {
                return Err(unsafe_profile());
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if metadata.is_file() && metadata.nlink() > 1 {
                    return Err(unsafe_profile());
                }
            }
            if metadata.is_dir() {
                directories.push(entry.path());
            }
        }
    }
    Ok(profile)
}

/// Rune opens no browser on a phone; its shell does.
fn open_url(tx: &mut Tx, url: &str) -> Result<(), String> {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        let _ = tx;
        crate::hooks::default_hooks()
            .mobile()
            .open_url(url)
            .then_some(())
            .ok_or_else(|| "无法打开链接。".into())
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    tx.open_url(url).map_err(|error| error.to_string())
}

fn open_validated_url(state: &mut State, tx: &mut Tx, url: &str) -> bool {
    match url::Url::parse(url) {
        Ok(parsed)
            if matches!(parsed.scheme(), "http" | "https")
                && parsed.username().is_empty()
                && parsed.password().is_none() =>
        {
            if let Err(error) = open_url(tx, url) {
                state.error = Some(error);
                return true;
            }
            false
        }
        _ => {
            state.error = Some("这个链接无法安全打开。".into());
            true
        }
    }
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn resolve_terminal_dir(cwd: Option<&str>) -> std::path::PathBuf {
    if let Some(raw) = cwd.map(str::trim).filter(|p| {
        !p.is_empty()
            && !p.chars().any(char::is_control)
            // A Windows Terminal `-d` value with `;` would start another wt subcommand.
            && !(cfg!(windows) && p.contains(';'))
            && std::path::Path::new(p).is_absolute()
            && std::path::Path::new(p).is_dir()
    }) {
        return std::path::PathBuf::from(raw);
    }
    if let Some(home) = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_dir())
    {
        return home;
    }
    std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))
}

/// Launches the user's native terminal app at `cwd` (or home) without executing any command.
fn open_terminal(cwd: Option<&str>) -> Result<(), String> {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        let _ = cwd;
        Err("当前设备不支持直接打开终端，请复制命令后在电脑端执行。".into())
    }
    #[cfg(target_os = "macos")]
    {
        let dir = resolve_terminal_dir(cwd);
        std::process::Command::new("open")
            .args(["-a", "Terminal"])
            .arg(&dir)
            .spawn()
            .map(|_| ())
            .map_err(|_| "没能打开终端，请手动打开终端并粘贴命令。".into())
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
        let dir = resolve_terminal_dir(cwd);
        if std::process::Command::new("wt.exe")
            .arg("-d")
            .arg(&dir)
            .spawn()
            .is_ok()
        {
            return Ok(());
        }
        std::process::Command::new("powershell.exe")
            .arg("-NoExit")
            .current_dir(&dir)
            .creation_flags(CREATE_NEW_CONSOLE)
            .spawn()
            .map(|_| ())
            .map_err(|_| "没能打开终端，请手动打开终端并粘贴命令。".into())
    }
    #[cfg(all(
        unix,
        not(target_os = "macos"),
        not(target_os = "ios"),
        not(target_os = "android")
    ))]
    {
        let dir = resolve_terminal_dir(cwd);
        let env_term = std::env::var("TERMINAL")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty() && !s.chars().any(|c| c.is_control() || c.is_whitespace()));
        let fallbacks = [
            "x-terminal-emulator",
            "gnome-terminal",
            "konsole",
            "xfce4-terminal",
            "kitty",
            "alacritty",
            "xterm",
        ];
        for program in env_term.as_deref().into_iter().chain(fallbacks) {
            if std::process::Command::new(program)
                .current_dir(&dir)
                .spawn()
                .is_ok()
            {
                return Ok(());
            }
        }
        Err("没能打开终端，请手动打开终端并粘贴命令。".into())
    }
}

fn array(value: &Value, key: &str) -> Vec<Value> {
    value[key].as_array().cloned().unwrap_or_default()
}

/// Every unsent message as it stands, the one in the composer too. While a sent message is being
/// edited there, it is the draft that would be left once the edit ends.
fn live_drafts(state: &State) -> HashMap<String, String> {
    let mut drafts = state.drafts.clone();
    if !state.draft_key().is_empty() {
        let draft = state.draft_behind_edit();
        drafts.insert(
            state.draft_key(),
            draft.unwrap_or_else(|| state.composer.text.clone()),
        );
    }
    drafts
}

fn savable(draft: &str) -> bool {
    !draft.is_empty()
        && draft.chars().count() <= 24_000
        && !crate::composition::protected_chat_text(draft)
}

fn saved(state: &State) -> Value {
    let mut drafts = live_drafts(state);
    // What an edit adds must not keep the draft behind it from being saved.
    if let Some(edit) = state.current_edit()
        && let Some(draft) = drafts.get_mut(&state.draft_key())
        && !savable(draft)
    {
        draft.clone_from(&edit.saved_text);
    }
    drafts.retain(|k, v| k.len() <= 200 && savable(v));
    let mut saved = json!({"selected":state.help_return.as_ref().or(state.selected.as_ref()),"selectionCleared":state.selection_explicitly_cleared,"threadOf":state.thread_of,"modelHistory":state.model_history,"drafts":drafts,"composerHeight":state.composer_height,"pending":state.pending,"islandOrder":state.island_dock.order,"foldedGroups":state.folded_groups,"dockColumns":state.island_dock.layout.columns,"dockLayouts":state.island_dock.layouts,"shelfPreferences":state.island_dock.glance.saved,"desktopWidgets":state.island_dock.windows,"replyCards":state.replies.saved(),"dockPanel":state.island_dock.panel,"dockSecondWidth":state.island_dock.layout.second,"dockHeights":state.island_dock.layout.heights,"projectUpdateRepos":state.repositories.chosen,"projectUpdateCount":state.repositories.pr_count,"theme":if state.dark {"dark"}else{"light"},"language":state.language,"developerMode":if state.developer {"on"}else{"off"},"glassMode":state.glass_mode,"colourTheme":state.colour_theme,"glassTint":state.glass_tint,"fontSize":state.font_size,"uiSize":state.ui_size,"avatarsOwner":state.avatars_owner,"ownerBar":state.owner_bar,"usageEdgeHidden":state.usage_edge_hidden,"selectionBar":state.selection_bar,"usageNarrow":!state.usage.wide,"avatarsBot":state.avatars_bot,"notify":if state.notify {"on"}else{"off"},"notificationPreview":state.notification_preview,"send":state.send_key,"themeMode":state.theme_mode,"downloadFolder":state.download_folder});
    // One more key above is more than the macro takes.
    saved["chatSide"] = json!(state.chat_side_saved);
    saved["routineFilter"] = json!(state.routines.filter);
    saved["desktopBots"] = json!(state.island_dock.companions.settings);
    if let Some(unsent) = crate::view::space::unsent(state) {
        saved["unsent"] = unsent;
    }
    saved
}

/// The settings that belong to the workbench, as they stand.
pub(crate) fn shared_preferences(state: &State) -> Value {
    genmubot_client_core::workbench_preferences(&saved(state))
}

/// The look this device last drew, for screens shown before the primary answers (the startup
/// update gate). The primary's preferences replace it once they load.
pub fn restore_look(state: &mut State, profile: &std::path::Path) {
    if let Ok(prefs) = genmubot_client_core::Preferences::load(Some(profile)) {
        let look = prefs.look();
        apply_shared_preferences(state, &look);
        if let Some(owner_bar) = look.get("ownerBar") {
            restore_owner_bar(state, owner_bar);
        }
        if let Some(hidden) = look.get("usageEdgeHidden") {
            restore_usage_edge_hidden(state, hidden);
        }
    }
}

/// Hydrate a cold-start workspace preview from `<profile>/.genmubot/app/snapshot.json`
/// and drop the deserialized snapshot immediately so no resident cache stays in memory.
#[cfg_attr(any(target_os = "ios", target_os = "android"), allow(dead_code))]
pub fn restore_snapshot(state: &mut State, profile: &std::path::Path) {
    let Some(snap) = crate::snapshot::load(profile, state.hooks.as_ref()) else {
        return;
    };
    // Everything that decides where things stand, so connecting moves nothing. Unsent words and
    // mail wait for the server to confirm whose they are.
    let mut view = shared_preferences(state);
    let navigation = genmubot_client_core::Preferences::load(Some(profile))
        .map(|prefs| prefs.navigation(&snap.scope))
        .unwrap_or_default();
    for part in [snap.preferences, navigation] {
        if let (Some(view), Value::Object(part)) = (view.as_object_mut(), part) {
            view.extend(part);
        }
    }
    state.boot = snap.boot;
    state.bots = snap.bots;
    state.groups = snap.groups;
    state.islands = snap.islands;
    state.selected = snap.selected;
    state.thread = snap.thread;
    state.threads = snap.threads;
    state.replace_messages(snap.messages);
    state.snapshot_preview = true;
    state.snapshot_scope = Some(snap.scope);
    state.ready = false;
    state.bots_loaded = false;
    state.settled = false;
    state.chat_loading = false;
    apply_layout(state, &view);
    if let Ok(saved) = serde_json::from_value(view["chatSide"].clone()) {
        state.chat_side_saved = saved;
        state.chat_side_restore = true;
    }
    restore_look(state, profile);
}

fn wipe_snapshot_preview(state: &mut State) {
    state.clear_snapshot_preview();
    state.boot = Value::Null;
    state.bots.clear();
    state.groups.clear();
    state.islands.clear();
    state.selected = None;
    state.help_return = None;
    state.thread = None;
    state.threads.clear();
    state.clear_messages();
}

fn clear_bridge_snapshot(bridge: &Bridge) {
    bridge.last_snapshot_saved.set(None);
    if let Some(profile) = bridge.profile.as_deref() {
        crate::snapshot::clear(profile);
    }
}

fn save_snapshot_with_bridge(state: &State, bridge: &Bridge, debounced: bool) {
    if state.fixture
        || !state.ready
        || !state.bots_loaded
        || state.snapshot_preview
        || state.onboarding.active()
    {
        return;
    }
    let (Some(profile), Some(workbench)) = (bridge.profile.as_deref(), bridge.workbench.as_ref())
    else {
        return;
    };
    if debounced
        && bridge
            .last_snapshot_saved
            .get()
            .is_some_and(|(at, _)| at.elapsed() < SNAPSHOT_SAVE_DEBOUNCE)
    {
        return;
    }
    let fp = crate::snapshot::fingerprint(state, &workbench.scope);
    if bridge
        .last_snapshot_saved
        .get()
        .is_some_and(|(_, last_fp)| last_fp == fp)
    {
        if !debounced {
            crate::snapshot::flush_profile(profile);
        }
        return;
    }
    let saved = if debounced {
        crate::snapshot::save_async(profile, state, &workbench.scope)
    } else {
        crate::snapshot::save(profile, state, &workbench.scope)
    };
    if saved {
        bridge.last_snapshot_saved.set(Some((Instant::now(), fp)));
    }
}

/// Persist a compact, sanitized cold-start snapshot for the active desktop profile when
/// live workspace state is ready. Deduplicated by fingerprint so repeated flush/close calls
/// never write twice.
#[cfg_attr(any(target_os = "ios", target_os = "android"), allow(dead_code))]
pub fn save_snapshot_if_ready(state: &State) {
    if let Some(bridge) = state.bridge.as_ref() {
        save_snapshot_with_bridge(state, bridge, false);
    }
}

#[cfg(any(target_os = "ios", target_os = "android"))]
pub fn resume(state: &State) {
    if let Some(bridge) = &state.bridge {
        bridge.control.resume();
        let _ = bridge.commands.send(Command::Wake);
    }
}

/// The list of accounts shows each with the avatar its owner has now.
#[cfg_attr(any(target_os = "ios", target_os = "android"), allow(unused_variables))]
fn pictured(state: &State) {
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    if !state.fixture {
        crate::desktop::account_pictured(state.boot["owner_avatar"].as_str());
    }
}

/// The name available at sign-in. The team account label arrives with the caller's company profile.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn signed_in_name(data: &Value) -> Option<String> {
    data["account"]["email"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| {
            data["team"]
                .is_object()
                .then(|| crate::desktop::accounts::TEAM_ACCOUNT_NAME.into())
        })
}

#[cfg(test)]
thread_local! {
    static PREFS_FINGERPRINT_CALLS: Cell<usize> = const { Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn reset_prefs_fingerprint_calls_for_test() {
    PREFS_FINGERPRINT_CALLS.with(|n| n.set(0));
}

#[cfg(test)]
pub(crate) fn prefs_fingerprint_calls() -> usize {
    PREFS_FINGERPRINT_CALLS.with(Cell::get)
}

/// Zero-allocation fingerprint of every field serialized by `saved(state)`, split into
/// `(non_draft_fields, open_draft)` so idle animation ticks skip serialization completely
/// and composer keystrokes can debounce draft-only saves without delaying other preferences.
fn preferences_fingerprint(state: &State) -> (u64, u64) {
    #[cfg(test)]
    PREFS_FINGERPRINT_CALLS.with(|n| n.set(n.get() + 1));
    let mut h = std::collections::hash_map::DefaultHasher::new();
    state.selected.hash(&mut h);
    state.selection_explicitly_cleared.hash(&mut h);
    state.replies.revision.hash(&mut h);
    state.thread.hash(&mut h);
    state.model_history.hash(&mut h);
    let mut composer_h = std::collections::hash_map::DefaultHasher::new();
    state.composer.text.hash(&mut composer_h);
    let edit = state.current_edit();
    edit.map(|edit| &edit.saved_text).hash(&mut composer_h);
    let mut map_hash = 0u64;
    for (k, v) in &state.thread_of {
        let mut eh = std::collections::hash_map::DefaultHasher::new();
        k.hash(&mut eh);
        v.hash(&mut eh);
        map_hash ^= eh.finish().rotate_left(7);
    }
    state.thread_of.len().hash(&mut h);
    map_hash.hash(&mut h);
    let mut drafts_hash = 0u64;
    for (k, v) in &state.drafts {
        let mut eh = std::collections::hash_map::DefaultHasher::new();
        k.hash(&mut eh);
        v.hash(&mut eh);
        drafts_hash ^= eh.finish().rotate_left(11);
    }
    state.drafts.len().hash(&mut h);
    drafts_hash.hash(&mut h);
    state.composer_height.map(f32::to_bits).hash(&mut h);
    let mut pending_hash = 0u64;
    for (k, v) in &state.pending {
        let mut eh = std::collections::hash_map::DefaultHasher::new();
        k.hash(&mut eh);
        v.hash(&mut eh);
        pending_hash ^= eh.finish().rotate_left(17);
    }
    state.pending.len().hash(&mut h);
    pending_hash.hash(&mut h);
    state.island_dock.order.hash(&mut h);
    state.folded_groups.hash(&mut h);
    state.island_dock.layout.columns.hash(&mut h);
    struct HashWriter<'a, H>(&'a mut H);
    impl<H: Hasher> std::io::Write for HashWriter<'_, H> {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.write(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let _ = serde_json::to_writer(HashWriter(&mut h), &state.island_dock.layouts);
    0u8.hash(&mut h);
    let _ = serde_json::to_writer(HashWriter(&mut h), &state.island_dock.glance.saved);
    0u8.hash(&mut h);
    let _ = serde_json::to_writer(HashWriter(&mut h), &state.island_dock.windows);
    let side = &state.chat_side_saved;
    (side.open, side.tab, side.size.map(f32::to_bits)).hash(&mut h);
    state.island_dock.panel.left.to_bits().hash(&mut h);
    state.island_dock.panel.right.to_bits().hash(&mut h);
    state.island_dock.panel.top.to_bits().hash(&mut h);
    state.island_dock.panel.bottom.to_bits().hash(&mut h);
    state
        .island_dock
        .layout
        .second
        .map(f32::to_bits)
        .hash(&mut h);
    let mut heights_hash = 0u64;
    for (k, v) in &state.island_dock.layout.heights {
        let mut eh = std::collections::hash_map::DefaultHasher::new();
        k.hash(&mut eh);
        v.to_bits().hash(&mut eh);
        heights_hash ^= eh.finish().rotate_left(19);
    }
    state.island_dock.layout.heights.len().hash(&mut h);
    heights_hash.hash(&mut h);
    state.repositories.chosen.hash(&mut h);
    state.repositories.pr_count.hash(&mut h);
    state.dark.hash(&mut h);
    state.language.hash(&mut h);
    state.developer.hash(&mut h);
    state.glass_mode.hash(&mut h);
    state.colour_theme.hash(&mut h);
    state.glass_tint.to_bits().hash(&mut h);
    state.font_size.to_bits().hash(&mut h);
    state.ui_size.to_bits().hash(&mut h);
    state.avatars_owner.hash(&mut h);
    state.owner_bar.hash(&mut h);
    let _ = serde_json::to_writer(HashWriter(&mut h), &state.island_dock.companions.settings);
    state.usage_edge_hidden.hash(&mut h);
    state.selection_bar.hash(&mut h);
    state.usage.wide.hash(&mut h);
    state.routines.filter.hash(&mut h);
    state.avatars_bot.hash(&mut h);
    state.notify.hash(&mut h);
    state.notification_preview.hash(&mut h);
    state.send_key.hash(&mut h);
    state.theme_mode.hash(&mut h);
    state.download_folder.hash(&mut h);
    (h.finish(), composer_h.finish())
}

/// Capture the current editor before an explicit native Quit destroys its state.
pub fn flush_preferences(state: &State) {
    let cells = crate::view::space::flush(state);
    if let Some(bridge) = &state.bridge {
        let mut value = saved(state);
        if bridge.preferences_loaded {
            for request in cells {
                let _ = bridge
                    .commands
                    .send(Command::Async(AsyncJob::space(request)));
            }
            bridge.attach_mail_exports(&state.mail, &mut value);
        }
        // A save while typing leaves out a word still being composed. This may be the last one: it
        // goes along as it stands, in a letter and in the draft.
        value["mailDrafts"] = state.mail.export_drafts();
        let (chat, draft) = (
            state.draft_key(),
            crate::composition::whole(&state.composer),
        );
        if state.composer.preedit().is_some()
            && state.draft_behind_edit().is_none()
            && !chat.is_empty()
            && savable(&draft)
        {
            value["drafts"][chat] = draft.into();
        }
        let session = bridge.session.filter(|_| bridge.preferences_loaded);
        let save = match (session, &bridge.workbench) {
            (Some(session), _) => Some(Command::Preferences { session, value }),
            // The server is away: only what was typed since is news.
            (None, Some(WorkbenchConnection { scope, .. })) => Some(Command::Typed {
                scope: scope.clone(),
                value,
            }),
            (None, None) => None,
        };
        if let Some(save) = save {
            let _ = bridge.commands.send(save);
        }
        bridge.unsent_kept.set(None);
    }
    save_snapshot_if_ready(state);
}

/// Restore the saved layout behind the startup Bots. Only the live session can open it.
pub(crate) fn workbench_visible(state: &State) -> bool {
    !state.startup_update
        && state.fatal.is_none()
        && !state.onboarding.active()
        && !state.snapshot_preview
        && (state.settled
            || state.error.is_some()
            || state.bridge.as_ref().is_none_or(|bridge| {
                bridge.preferences_loaded
                    && state.bots_loaded
                    && (!state.chat_side_restore
                        || !state.chat_side_saved.open
                        || crate::view::island_dock::narrow(state))
                    && !crate::view::bot_details::background::pending(state)
            }))
}

fn model_source_changed(current: &Value, saved: &Value) -> bool {
    ["provider", "vendor"].iter().any(|field| {
        saved
            .get(field)
            .is_some_and(|value| value != &current[*field])
    })
}

fn interrupt_model_changes(state: &mut State) {
    for status in state.model_changes.values_mut() {
        *status = ModelChangeStatus::Failed;
    }
    state.model_menu.model_saved();
    state.pending_composer_speeds.clear();
    state.chat_model_reads.clear();
}

#[cfg(any(test, target_os = "ios", target_os = "android"))]
fn apply_dictation(s: &mut State, ticket: u64, answer: &Value, session: Option<u32>) -> bool {
    let Some((_, scope)) = s
        .pending_dictation
        .take_if(|(pending, _)| *pending == ticket)
    else {
        return false;
    };
    if !s.ready || session != Some(scope.session) || answer["cancelled"] == true {
        return true;
    }
    let active = s.composition_scope().as_ref() == Some(&scope);
    if let Some(words) = answer["text"]
        .as_str()
        .map(str::trim)
        .filter(|word| !word.is_empty())
    {
        let separator = |text: &str| {
            if text.ends_with(|ch: char| !ch.is_whitespace()) {
                " "
            } else {
                ""
            }
        };
        if active {
            // Append after committed text, preserving a keyboard composition at its original caret.
            let (anchor, focus) = (s.composer.anchor, s.composer.focus);
            let preedit = s
                .composer
                .preedit()
                .map(|(text, sel)| (text.to_owned(), sel, s.composer.preedit_clauses()));
            if preedit.is_some() {
                s.composer.cancel_composition();
            }
            let end = s.composer.text.len();
            s.composer.anchor = end;
            s.composer.focus = end;
            s.composer
                .insert(&format!("{}{words}", separator(&s.composer.text)));
            s.composer_edited();
            if let Some((text, sel, clauses)) = preedit {
                s.composer.anchor = anchor;
                s.composer.focus = focus;
                s.composer.ime(&rune::Ime::Preedit(text, sel, clauses));
            }
            s.mention_picker = Default::default();
            s.mention_listing = None;
        } else if let Some(draft) = s.drafts.get_mut(&scope.conversation.key()) {
            // Switching away parks the draft here. A closed conversation removes it.
            draft.push_str(separator(draft));
            draft.push_str(words);
        }
    }
    // The system keyboard is the fallback when the current chat's recognizer is unavailable.
    if active {
        s.composer.focused = true;
    }
    true
}

#[cfg(any(test, target_os = "ios", target_os = "android"))]
fn retire_dictation(state: &mut State) {
    let _pending = state.pending_dictation.take();
    #[cfg(any(target_os = "ios", target_os = "android"))]
    if _pending.is_some() {
        crate::desktop::speech::finish_dictation();
    }
}

pub fn poll(state: &mut State, now: f64, tx: &mut Tx) -> bool {
    let changed = poll_updates(state, now, tx);
    // Preferences and language actions can both change the face needed by this frame.
    crate::app_spec::follow_language(&state.language, tx);
    changed
}

fn poll_updates(state: &mut State, now: f64, tx: &mut Tx) -> bool {
    crate::view::panels::routines::poll(state, tx);
    crate::view::panels::screen::left(state);
    crate::view::panels::screen::sync_docked(state);
    crate::view::panels::screen::sync_virtual_browser_docked(state);
    let picker_changed = crate::view::remember_chat_side(state)
        | crate::view::poll_file_picker(state, tx)
        | crate::view::poll_copied(state)
        | crate::view::panels::screen::poll(state, tx)
        | crate::view::bot_details::poll(state, tx)
        | crate::view::bot_avatar::poll(state, now, tx)
        | crate::view::bot_intro::poll(state)
        | crate::art::poll(state, now, tx)
        | state.onboarding.tick(now, tx);
    if !crate::usage::can_track_ui(state) {
        state.onboarding.clear_telemetry();
    }
    if state.fixture {
        // Native fixture interactions never create effects outside their in-memory scene.
        if state.actions.is_empty() {
            return picker_changed;
        }
        for action in std::mem::take(&mut state.actions) {
            #[cfg(any(test, target_os = "ios", target_os = "android"))]
            if let Action::Dictated { ticket, answer } = &action {
                let session = Some(state.backend_session.unwrap_or(0));
                apply_dictation(state, *ticket, answer, session);
                continue;
            }
            if matches!(action, Action::OpenUrl(_)) {
                state.error = Some("合成场景不会打开外部链接。".into());
            }
            if matches!(action, Action::OpenTerminal { .. }) {
                state.error = Some("合成场景不会打开系统终端。".into());
            }
            rollback_unconnected_action(state, action, "后台尚未连接，请检查当前状态后再操作。");
        }
        return true;
    }
    let Some(mut bridge) = state.bridge.take() else {
        return picker_changed;
    };
    let mut changed = picker_changed;
    bridge.events_pending.store(false, Ordering::Release);
    let mut events = bridge
        .events
        .try_iter()
        .collect::<Vec<_>>()
        .into_iter()
        .peekable();
    while let Some(mut event) = events.next() {
        // Collapse consecutive snapshots of the same view, except across approval transitions:
        // mail binds a pending action to the open mailbox before applying its completed result.
        fn chat_key(ev: &Event) -> Option<(u64, &str, Option<&str>, &[Value])> {
            match ev {
                Event::ChatPrepared {
                    view,
                    bot,
                    thread,
                    prepared,
                } => Some((
                    *view,
                    bot.as_str(),
                    thread.as_deref(),
                    prepared.actions.as_slice(),
                )),
                _ => None,
            }
        }
        if let (Some(curr), Some(next)) = (chat_key(&event), events.peek().and_then(chat_key))
            && curr == next
        {
            continue;
        }
        let scope = match &event {
            Event::Drafts { scope, .. }
            | Event::Uploaded { scope, .. }
            | Event::AttachmentRemoved { scope, .. } => Some(scope),
            _ => None,
        };
        if scope.is_some_and(|scope| bridge.session != Some(scope.session)) {
            continue;
        }
        let sent_session = match &event {
            Event::Sent { snapshot, .. } => Some(snapshot.scope.session),
            Event::WidgetSent { scope, .. } | Event::WidgetFailed { scope, .. } => {
                Some(scope.session)
            }
            _ => None,
        };
        if sent_session.is_some_and(|session| bridge.session != Some(session)) {
            continue;
        }
        if let Event::BotOperation {
            action,
            move_receipt: Some((session, operation)),
            ..
        } = &event
        {
            let Some(bot) = action.0.target_bot() else {
                continue;
            };
            if bridge.session != Some(*session)
                || state.pending_computer_moves.get(bot) != Some(operation)
            {
                continue;
            }
            state.pending_computer_moves.remove(bot);
        }
        if let Event::SharedPreferences {
            session,
            expected,
            value,
        } = &event
        {
            if bridge.session != Some(*session) || !bridge.preferences_loaded {
                continue;
            }
            let current = saved(state);
            let changes = shared_preference_changes(&current, expected, value);
            if changes
                .as_object()
                .is_some_and(|changes| !changes.is_empty())
            {
                let prev_language = state.language.clone();
                apply_shared_preferences(state, &changes);
                let mut snapshot = saved(state);
                bridge.last_preferences = snapshot.clone();
                bridge.last_preferences_fingerprint = Some(preferences_fingerprint(state));
                bridge.last_prefs_check_commit = rune::commit_generation();
                bridge.next_prefs_check_time = now + 0.5;
                bridge.pending_draft_flush = None;
                bridge.mail_draft_revision = Some(state.mail.draft_revision());
                bridge.attach_mail_exports(&state.mail, &mut snapshot);
                let _ = bridge.commands.send(Command::Preferences {
                    session: *session,
                    value: snapshot,
                });
                if state.language != prev_language {
                    clear_bridge_snapshot(&bridge);
                    let _ = bridge.commands.send(Command::Action(Action::Scoped {
                        session: *session,
                        action: Box::new(Action::SetLanguage(state.language.clone())),
                    }));
                    reread_open_panel(state);
                    if state.usage_shown() {
                        state.read_usage_panel();
                    }
                }
                changed = true;
            }
            continue;
        }
        if let Event::Preferences {
            session,
            scope,
            connection,
            value,
        } = &mut event
        {
            if bridge.session != Some(*session) {
                continue;
            }
            let workbench = WorkbenchConnection {
                scope: scope.clone(),
                connection: connection.clone(),
            };
            if bridge.workbench.as_ref() != Some(&workbench) {
                bridge.last_preferences = Value::Null;
                let adopt_preview = bridge.workbench.is_none()
                    && state.snapshot_preview
                    && state.snapshot_scope.as_ref() == Some(&workbench.scope);
                if !adopt_preview {
                    if state.snapshot_preview {
                        state.clear_snapshot_preview();
                        state.clear_messages();
                        state.threads.clear();
                    }
                    reset_business_state(state);
                }
                crate::view::space::restore(state, &value["unsent"]);
                bridge.attempts.clear();
                bridge.reset_mail_caches();
                if let Ok(saved) = serde_json::from_value(value["chatSide"].clone()) {
                    state.chat_side_saved = saved;
                    state.chat_side_restore = true;
                }
            } else {
                // A reconnect may read an older on-disk snapshot than the current
                // editor. Keep the live drafts, including the selected composer and
                // those that are never written to disk.
                let current = saved(state);
                value["drafts"] = json!(live_drafts(state));
                // A card changed while the connection was down is as live as a draft. Cards
                // nothing has touched since they were emptied take what was saved.
                if state.replies.revision != 0 {
                    value["replyCards"] = current["replyCards"].clone();
                }
                // Only a same-workbench reconnect may reuse the local layout and filter.
                let local = if bridge.preferences_loaded {
                    &current
                } else {
                    &bridge.last_preferences
                };
                for key in [
                    "desktopWidgets",
                    "desktopBots",
                    "shelfPreferences",
                    "routineFilter",
                ] {
                    if let Some(saved) = local.get(key) {
                        value[key] = saved.clone();
                    }
                }
            }
            bridge.workbench = Some(workbench);
            bridge.preferences_loaded = true;
            let mut edited = std::mem::take(&mut state.onboarding.look_edits);
            if std::mem::take(&mut bridge.carry_setup_preferences) {
                edited.extend(["developerMode", "language"]);
            }
            if !edited.is_empty() {
                let current = saved(state);
                for key in edited {
                    value[key] = current[key].clone();
                }
            }
        }
        if let Event::Sent { key, .. } | Event::WidgetSent { key, .. } = &event {
            bridge.attempts.remove(key);
        }
        if let Event::Finished { operation, reply } = &event {
            let Some(pending) = bridge.pending_operations.remove(operation) else {
                continue;
            };
            let target = match pending {
                PendingOperation::Blocking => None,
                PendingOperation::Model(target) => {
                    if state.model_changes.get(&target)
                        != Some(&ModelChangeStatus::Saving(*operation))
                    {
                        continue;
                    }
                    if reply.is_ok() {
                        state.model_changes.remove(&target);
                    } else {
                        state
                            .model_changes
                            .insert(target.clone(), ModelChangeStatus::Failed);
                    }
                    Some(target)
                }
                PendingOperation::Tuning(target) => {
                    if matches!(state.model_changes.get(&target), Some(ModelChangeStatus::Saving(newer)) if newer > operation)
                    {
                        continue;
                    }
                    Some(target)
                }
            };
            if let Some(target) = target {
                let visible = |bot: &str| {
                    state.model_target_for_feedback(&target, bot, state.model_context_thread(bot))
                };
                let picker = state.model_menu.target.as_deref().is_some_and(visible);
                let selected = state.selected.as_deref().is_some_and(|id| {
                    visible(id)
                        || state
                            .bots
                            .iter()
                            .find(|bot| bot["id"] == id)
                            .and_then(|bot| bot["members"].as_array())
                            .is_some_and(|members| {
                                members.iter().filter_map(Value::as_str).any(visible)
                            })
                });
                if !bridge.pending_operations.values().any(|pending| matches!(pending, PendingOperation::Model(next) | PendingOperation::Tuning(next) if next == &target)) {
                    let queued = state.actions.iter().any(|action| {
                        let action = match action {
                            Action::Scoped { action, .. } => action.as_ref(),
                            action => action,
                        };
                        state.model_operation(action).is_some_and(|(next, _)| next == target)
                    });
                    if !queued {
                        if picker {
                            state.model_menu.model_saved();
                        }
                        changed |= state.pending_composer_speeds.remove(&target).is_some();
                    }
                }
                if reply.is_err() && !picker && !selected {
                    changed = true;
                    continue;
                }
            }
        }
        if matches!(&event, Event::SessionReset) {
            let preserved_local = if bridge.preferences_loaded {
                let current = saved(state);
                json!({
                    "desktopWidgets": current["desktopWidgets"],
                    "desktopBots": current["desktopBots"],
                    "shelfPreferences": current["shelfPreferences"],
                    "routineFilter": current["routineFilter"],
                })
            } else {
                bridge.last_preferences.clone()
            };
            if bridge.preferences_loaded
                && bridge
                    .workbench
                    .as_ref()
                    .is_some_and(|workbench| workbench.scope.primary == workbench.connection)
                && state.team().is_none()
                && state.providers_computer.is_none()
            {
                // A changed account or primary will clear even these edits when it authenticates.
                crate::view::panels::providers::clear_session_edits(state);
            } else {
                crate::view::panels::providers::clear_node_edits(state);
            }
            bridge.pending_operations.clear();
            interrupt_model_changes(state);
            bridge.reset_prefs_tracking();
            bridge.last_preferences = preserved_local;
            crate::view::selection_bar::fail_pending(
                state,
                "后台已经重启，请检查当前状态后手动重试。",
            );
        }
        if let Event::Connected(session) = &event {
            bridge.session = Some(*session);
        }
        if matches!(&event, Event::ChatReloading { view } if *view == state.chat_view) {
            bridge.chat_read_sent = None;
        }
        // Nothing more is saved for it. What was kept is read when it opens again.
        if matches!(&event, Event::SignOutFinished(true) | Event::WorkbenchLeft) {
            bridge.workbench = None;
            bridge.last_preferences = Value::Null;
            clear_bridge_snapshot(&bridge);
        }
        let had_preview = state.snapshot_preview;
        let snapshot_trigger =
            matches!(&event, Event::Snapshot { .. } | Event::ChatPrepared { .. });
        changed |= apply(state, event, tx);
        for bot in state.cleared_attempt_bots.drain(..) {
            let prefix = format!("{bot}#");
            bridge
                .attempts
                .retain(|key, _| key != &bot && !key.starts_with(&prefix));
        }
        if (had_preview || state.snapshot_preview)
            && (state.error.is_some()
                || (state.onboarding.active() && !state.onboarding.is_quiet_startup()))
        {
            let clear_disk = state.onboarding.requires_auth_or_signed_out();
            if state.snapshot_preview {
                wipe_snapshot_preview(state);
                changed = true;
            }
            if clear_disk {
                clear_bridge_snapshot(&bridge);
            }
        }
        if snapshot_trigger {
            save_snapshot_with_bridge(state, &bridge, true);
        }
    }
    if state.chat_read_point.is_none() {
        bridge.chat_read_sent = None;
    }
    if let Some(session) = bridge.session
        && let Some((bot, point)) = shown_chat(state, crate::desktop::chat_focused())
    {
        let seen = (session, state.chat_view, point.clone());
        if bridge.chat_read_sent.as_ref() != Some(&seen)
            && bridge
                .commands
                .send(Command::ChatShown {
                    session,
                    bot: bot.to_owned(),
                    point: point.clone(),
                })
                .is_ok()
        {
            bridge.chat_read_sent = Some(seen);
        }
    }
    if state.onboarding.active() {
        if let Some(url) = state.onboarding.take_browser_url()
            && open_url(tx, &url).is_err()
        {
            state.onboarding.browser_launch_failed();
        }
        if state.onboarding.take_browser_return() {
            crate::desktop::return_to_window();
        }
        if let Some(request) = state.onboarding.take_request() {
            if matches!(request, crate::onboarding::Request::Session { .. }) {
                bridge.carry_setup_preferences = false;
                crate::desktop::downloads::invalidate();
            }
            if matches!(
                request,
                crate::onboarding::Request::Complete {
                    preserve_navigation: false,
                    ..
                }
            ) {
                bridge.carry_setup_preferences = true;
            }
            let _ = bridge.commands.send(Command::Onboarding(request));
        }
        if let Some(delay) = state.onboarding.wake_after() {
            tx.wake_after(delay);
        }
        if let Some(delay) = state.copied_wake() {
            tx.wake_after(delay);
        }
        for action in std::mem::take(&mut state.actions) {
            match action {
                // Preferences can arrive a frame before setup finishes. Keep the restored
                // view for normal dispatch, or the worker replies with its previous view ID.
                Action::Scoped {
                    session,
                    action: ref read,
                } if bridge.session == Some(session)
                    && bridge.preferences_loaded
                    && matches!(read.as_ref(), Action::SelectBot(_, _, view) if *view == state.chat_view) =>
                {
                    state.actions.push(action);
                }
                // The first run's language card: before signing in there is no session to
                // save it to, but the page switches now and later saves carry it.
                Action::SetLanguage(language) => {
                    state.language = genmubot_client_core::i18n::language(&language).into();
                    genmubot_client_core::i18n::set_language(&state.language);
                    clear_bridge_snapshot(&bridge);
                    changed = true;
                }
                Action::OpenUrl(url) => {
                    if let Err(error) = open_url(tx, &url) {
                        state.error = Some(error.to_string());
                    }
                }
                Action::OpenTerminal { cwd } => {
                    if let Err(error) = open_terminal(cwd.as_deref()) {
                        state.error = Some(error);
                    }
                }
                Action::Send {
                    origin: crate::model::SendOrigin::Widget,
                    key,
                    ..
                } => {
                    crate::view::selection_bar::outcome(
                        state,
                        &key,
                        Err("现在发不出去，稍后再试".into()),
                    );
                }
                other => {
                    changed |= rollback_unconnected_action(
                        state,
                        other,
                        "后台尚未连接，请检查当前状态后再操作。",
                    );
                }
            }
        }
        state.bridge = Some(bridge);
        return changed;
    }
    changed |= crate::view::bot_details::sync_side_bot(state);
    if let Some(read) = crate::view::bot_details::background::next_read(state) {
        let _ = bridge
            .commands
            .send(Command::Async(AsyncJob::background(read)));
    }
    changed |= poll_mail(state, tx);
    changed |= search::poll(state, now, tx);
    changed |= crate::view::local_chats::poll(state, now, tx);
    changed |= crate::view::space::poll(state, tx);
    changed |= crate::view::space::page::poll(state);
    quick_action::poll(state, tx);
    changed |= crate::view::panels::connections::poll(state, Instant::now(), tx);
    poll_usage(state, tx);
    poll_budget(state, Instant::now(), tx);
    poll_providers(state, Instant::now(), tx);
    // An icon key's name leaves by itself ([`crate::view::icon_key::say_name`]).
    if let Some(due) = state.key_name.as_ref().map(|name| name.2) {
        let now = Instant::now();
        if due <= now {
            state.key_name = None;
            changed = true;
        } else {
            tx.wake_after(due - now);
        }
    }
    if state
        .review_done_until
        .is_some_and(|until| until <= Instant::now())
    {
        state.review_done_until = None;
        changed = true;
    }
    if let Some((at, failed)) = state.waiting_retry
        && state.ready
    {
        let now = Instant::now();
        if now >= at {
            state.waiting_retry = Some((now + waiting_wait(failed), failed));
            read_once(state, WAITING);
        } else {
            tx.wake_after(at - now);
        }
    }
    crate::view::changes::poll(state, Instant::now(), tx);
    crate::view::connector_widget::pull::poll_preview(state, Instant::now(), tx);
    if state.bots_loaded && state.ready && state.backend_session.is_some() {
        for path in crate::view::panels::composer_catalogue_paths(state) {
            state.read_chat_models(path, false);
        }
    }
    state.busy = bridge
        .pending_operations
        .values()
        .any(|pending| matches!(pending, PendingOperation::Blocking));
    // The message being edited was deleted, here or elsewhere: nothing is left to replace. A send
    // in its place deletes it as well, and the words are not the draft's before that is done.
    if !state.busy
        && !state.chat_loading
        && state.chat_read_error.is_none()
        && state.composer.preedit().is_none()
        && let Some(edit) = &state.editing_turn
        && !state.retry_sources.contains_key(&edit.task)
    {
        state.leave_edit_turn();
        changed = true;
    }
    changed |= state.with_runtime(|rt, s| rt.poll(s, Instant::now(), tx));
    // After the page and the changes have settled, as nothing may wake another poll.
    crate::view::panels::connections::add_widget(state);
    for action in std::mem::take(&mut state.actions) {
        let (expected, action) = match action {
            Action::Scoped { session, action } => (Some(session), *action),
            action => (None, action),
        };
        #[cfg(any(test, target_os = "ios", target_os = "android"))]
        if let Action::Dictated { ticket, answer } = &action {
            let session = bridge
                .session
                .filter(|session| bridge.control.session_current(*session));
            changed |= apply_dictation(state, *ticket, answer, session);
            continue;
        }
        if matches!(&action, Action::Ext(ext) if !ext.is_current(state)) {
            continue;
        }
        let model_operation = state.model_operation(&action);
        if (action.is_mutation() || expected.is_some()) && expected != bridge.session {
            if matches!(&action, Action::ReadPanel(path) if path == USAGE_STORAGE) {
                continue;
            }
            changed |= fail_stale_or_unconnected_action(
                state,
                action,
                "后台已经重启，请检查当前状态后手动重试。",
                true,
            );
            continue;
        }
        if let Action::EditQueued { scope, .. }
        | Action::CancelQueued { scope, .. }
        | Action::PromoteQueued { scope, .. } = &action
            && state.composition_scope().as_ref() != Some(scope)
        {
            continue;
        }
        let waits_for_computer = match &action {
            Action::Send { bot, .. } => state.send_waits_for_computer(bot),
            Action::PromoteQueued { scope, .. } => {
                state.send_waits_for_computer(&scope.conversation.bot)
            }
            Action::RetrySnapshot(snapshot) => {
                state.send_waits_for_computer(&snapshot.scope.conversation.bot)
            }
            Action::BotOperation(action) if action.is_mutation() => action
                .target_bot()
                .is_some_and(|bot| state.computer_move_pending(bot)),
            Action::SaveBot { id, .. }
            | Action::SaveRoom { id: Some(id), .. }
            | Action::Coordinate { room: id, .. } => state.computer_move_pending(id),
            Action::AccountSignOut | Action::MoveSpace(_) | Action::ImportBackup { .. } => {
                !state.pending_computer_moves.is_empty()
            }
            Action::Ext(ext) if ext.waits_for_computers() => {
                !state.pending_computer_moves.is_empty()
            }
            _ => model_operation
                .as_ref()
                .is_some_and(|(target, _)| state.computer_move_pending(&target.bot)),
        };
        if waits_for_computer {
            let message = "有其他操作正在进行，请稍后重试。";
            if let Action::Send { origin, key, .. } = &action {
                if *origin == SendOrigin::Widget {
                    crate::view::selection_bar::outcome(state, key, Err(message.into()));
                } else {
                    state.rollback_pending_send(false);
                    state.error = Some(message.into());
                }
            } else {
                MutationJob::from_action(Some(state), 0, action).fail(state, message, true);
            }
            changed = true;
            continue;
        }
        let model_status = match &action {
            Action::Send { bot, thread, .. } => {
                state.send_model_status(bot, thread.as_deref().unwrap_or_default())
            }
            Action::PromoteQueued { scope, .. } => {
                let target = &scope.conversation;
                state.send_model_status(&target.bot, &target.thread)
            }
            Action::RetrySnapshot(snapshot) => {
                let target = &snapshot.scope.conversation;
                state.send_model_status(&target.bot, &target.thread)
            }
            _ => None,
        };
        if let Some(status) = model_status {
            if let Action::Send { origin, key, .. } = &action {
                if *origin == SendOrigin::Widget {
                    crate::view::selection_bar::outcome(
                        state,
                        key,
                        Err(genmubot_client_core::i18n::t(status.message(), &[])),
                    );
                } else {
                    state.rollback_pending_send(false);
                }
            }
            changed = true;
            continue;
        }
        // Every action reaches the backend through here, sends queued straight from the composer,
        // a widget or the selection bar included.
        match action {
            Action::SetAutostart(enabled) => {
                match crate::desktop::set_autostart(enabled) {
                    Ok(actual) => state.autostart = actual,
                    Err(error) => {
                        eprintln!("Open at login not changed: {error}");
                        state.error =
                            Some(genmubot_client_core::i18n::t("没能更改开机启动。", &[]));
                    }
                }
                changed = true;
            }
            Action::NewThread => {
                // Whoever types in the message box goes on in the new conversation. So does a
                // pointer that chose one: it marks the box even in an archived chat, which has none.
                let typing = !crate::view::quota::PHONE && state.composer.focused;
                if let Err(error) = state.new_thread() {
                    state.error = Some(error.into());
                }
                state.composer.focused |= typing;
                changed = true;
            }
            Action::Send {
                origin,
                session,
                bot,
                thread,
                key,
                sent,
                attachment_ids,
                snapshot,
            } => {
                if bridge.session != Some(session) {
                    if origin != SendOrigin::Widget {
                        state.rollback_pending_send(false);
                    }
                    let message = if origin == SendOrigin::Widget {
                        "后台已经重启，请检查当前状态后手动重试。"
                    } else {
                        "后台已经重启，消息仍保留在草稿中；请检查后手动重试。"
                    }
                    .to_owned();
                    state.error = Some(message.clone());
                    if matches!(origin, crate::model::SendOrigin::Widget) {
                        crate::view::selection_bar::outcome(state, &key, Err(message));
                    }
                    changed = true;
                    continue;
                }
                if state.busy || !state.ready {
                    if origin != SendOrigin::Widget {
                        state.rollback_pending_send(false);
                    }
                    if matches!(origin, crate::model::SendOrigin::Widget) {
                        let message = if state.ready {
                            "有其他操作正在进行，请稍后重试。"
                        } else {
                            "后台尚未连接，请检查当前状态后再操作。"
                        };
                        crate::view::selection_bar::outcome(state, &key, Err(message.into()));
                        changed = true;
                    }
                    continue;
                }
                if snapshot.original_text.trim().is_empty() && attachment_ids.is_empty() {
                    if origin != SendOrigin::Widget {
                        state.rollback_pending_send(false);
                    }
                    if matches!(origin, crate::model::SendOrigin::Widget) {
                        crate::view::selection_bar::outcome(
                            state,
                            &key,
                            Err("现在发不出去，稍后再试".into()),
                        );
                        changed = true;
                    }
                    continue;
                }
                let mut body = snapshot.payload();
                crate::capabilities::adapt_widget_reply(&mut body, &state.boot);
                let signature = match &origin {
                    SendOrigin::QueuedComposer => {
                        body["queue"] = true.into();
                        body.to_string()
                    }
                    SendOrigin::FollowUpComposer(task) => {
                        body["expected_task"] = task.clone().into();
                        body.to_string()
                    }
                    SendOrigin::SupplementComposer(task) => {
                        body["supplement"] = task.clone().into();
                        body.to_string()
                    }
                    _ => body.to_string(),
                };
                if origin == SendOrigin::Widget && quick_action::sending(state, &key) {
                    // An independent action must never steer, stop or answer a running turn. Words
                    // for one question say which, and the server takes them for no other.
                    if let Some(question) = quick_action::question(state, &key) {
                        body["expected_question"] = question.into();
                    } else if !state
                        .bots
                        .iter()
                        .any(|b| b["id"] == bot && b["members"].is_array())
                    {
                        body["queue"] = true.into();
                    }
                    body["request_id"] = key.clone().into();
                } else {
                    let attempt = bridge.attempts.entry(key.clone()).or_default();
                    if attempt.0 != signature {
                        *attempt = (signature, genmubot_client_core::Api::request_id());
                    }
                    body["request_id"] = attempt.1.clone().into();
                }
                crate::capabilities::name_time_zone(&mut body, &state.boot);
                state.busy = true;
                state.error = None;
                let follow = !matches!(origin, SendOrigin::Widget | SendOrigin::QueuedComposer)
                    && state.selected.as_deref() == Some(bot.as_str())
                    && state.thread == thread;
                changed = true;
                bridge.next_operation += 1;
                let operation = bridge.next_operation;
                if let Some(pending) = state
                    .pending_send
                    .as_mut()
                    .filter(|p| p.operation.is_none() && p.key == key)
                {
                    pending.operation = Some(operation);
                }
                bridge
                    .pending_operations
                    .insert(operation, PendingOperation::Blocking);
                if let Err(mpsc::SendError(Command::Send { origin, key, .. })) =
                    bridge.commands.send(Command::Send {
                        origin,
                        operation,
                        session,
                        bot,
                        thread,
                        key,
                        sent,
                        attachment_ids,
                        snapshot,
                        body,
                    })
                {
                    bridge.pending_operations.remove(&operation);
                    if origin != SendOrigin::Widget {
                        state.rollback_pending_send(false);
                    }
                    state.ready = false;
                    state.busy = false;
                    let message = if origin == SendOrigin::Widget {
                        "后台连接已结束。"
                    } else {
                        "后台连接已结束，消息仍保留在草稿中。"
                    }
                    .to_owned();
                    state.error = Some(message.clone());
                    if matches!(origin, crate::model::SendOrigin::Widget) {
                        crate::view::selection_bar::outcome(state, &key, Err(message));
                    }
                } else if follow {
                    // Follow the explicit send, never a late receipt after the reader scrolled up.
                    state.unread_divider_after = None;
                    state.pending_unread_divider = false;
                    tx.scroll_to_bottom("chat-scroll");
                }
            }
            Action::BotOperation(action @ crate::bot_operations::BotAction::SetComputer { .. }) => {
                let bot = action.target_bot().unwrap().to_owned();
                if !state.ready
                    || state.busy
                    || state.model_changes.iter().any(|(target, status)| {
                        target.bot == bot && matches!(status, ModelChangeStatus::Saving(_))
                    })
                {
                    state.error = Some("有其他操作正在进行，请稍后重试。".into());
                    changed = true;
                    continue;
                }
                let Some(session) = bridge.session else {
                    continue;
                };
                bridge.next_operation += 1;
                let operation = bridge.next_operation;
                if bridge
                    .commands
                    .send(Command::mutation(
                        Some(state),
                        operation,
                        session,
                        Action::BotOperation(action),
                    ))
                    .is_ok()
                {
                    state.pending_computer_moves.insert(bot, operation);
                    state.error = None;
                } else {
                    state.ready = false;
                    state.error = Some("后台连接已结束。".into());
                }
                changed = true;
            }
            action @ (Action::LoadDrafts { .. }
            | Action::UploadFiles { .. }
            | Action::UploadBytes { .. }
            | Action::RemoveAttachment { .. }
            | Action::LoadMentionFiles { .. }
            | Action::AttachWorkspaceFile { .. }) => {
                // These jobs never reserve the global mutation slot: Stop and chat polling
                // remain available while a bounded file upload is in flight.
                if let Err(mpsc::SendError(Command::Attachment(failed))) =
                    bridge.commands.send(Command::Attachment(action))
                {
                    clear_failed_upload(state, &failed);
                    state.ready = false;
                    state.error = Some("后台连接已结束，附件草稿仍保留在服务器中。".into());
                }
                changed = true;
            }
            Action::OpenDocument(path) => {
                let Some(session) = state.backend_session else {
                    state.opening.remove(&path);
                    continue;
                };
                let name = crate::view::space::caret_name();
                let open = Command::OpenDocument {
                    session,
                    before: state.documents.get(&path).cloned(),
                    path,
                    name,
                };
                if bridge.commands.send(open).is_err() {
                    state.ready = false;
                    state.status = "后台连接已结束。".into();
                    changed = true;
                }
            }
            Action::Download(target) => {
                match target {
                    crate::model::DownloadTarget::File { bot, id, name } => {
                        crate::desktop::downloads::request(state, &bot, &id, &name, tx);
                    }
                    crate::model::DownloadTarget::Workspace { bot, path, name } => {
                        crate::desktop::downloads::request_workspace(state, &bot, &path, &name, tx);
                    }
                    crate::model::DownloadTarget::Space { path, name } => {
                        crate::desktop::downloads::request_space(state, &path, &name, tx);
                    }
                    crate::model::DownloadTarget::Bytes {
                        route,
                        name,
                        limit,
                        open,
                    } => {
                        crate::desktop::downloads::request_bytes_save(
                            state, route, &name, limit, open, tx,
                        );
                    }
                    crate::model::DownloadTarget::View { route, name } => {
                        crate::desktop::downloads::request_view(state, route, &name, tx);
                    }
                }
                changed = true;
            }
            Action::ExportBackup {
                id,
                passphrase,
                include_secrets,
            } => {
                crate::desktop::downloads::request_backup_archive(
                    state,
                    &id,
                    passphrase,
                    include_secrets,
                    tx,
                );
                changed = true;
            }
            Action::PickImportBackup => {
                crate::view::panels::storage::pick_import_backup(state, tx);
                changed = true;
            }
            Action::OpenUrl(url) => {
                changed |= open_validated_url(state, tx, &url);
            }
            Action::OpenTerminal { cwd } => {
                if let Err(error) = open_terminal(cwd.as_deref()) {
                    state.error = Some(error);
                    changed = true;
                }
            }
            Action::SetLanguage(language) => {
                state.language = genmubot_client_core::i18n::language(&language).into();
                genmubot_client_core::i18n::set_language(&state.language);
                clear_bridge_snapshot(&bridge);
                if let Some(session) = bridge.session {
                    let _ = bridge.commands.send(Command::Action(Action::Scoped {
                        session,
                        action: Box::new(Action::SetLanguage(state.language.clone())),
                    }));
                }
                crate::view::connector_widget::reread(state);
                changed = true;
            }
            action => {
                let mutation = action.is_mutation();
                let model_choice = model_operation.is_some();
                let tab_waits_for_source = matches!(&action, Action::ChooseTabModel { id, .. } if state.bot_model_save_pending(id));
                if mutation
                    && (!state.ready
                        || tab_waits_for_source
                        || (state.busy && !model_choice && !matches!(&action, Action::Stop(_))))
                {
                    let reject_msg = if state.ready {
                        "有其他操作正在进行，请稍后重试。"
                    } else {
                        "后台尚未连接，请检查当前状态后再操作。"
                    };
                    changed |= MutationJob::from_action(Some(state), 0, action)
                        .fail(state, reject_msg, false);
                    continue;
                }
                if mutation {
                    state.busy |= !model_choice;
                    state.error = None;
                    changed = true;
                }
                let command = if mutation {
                    let Some(session) = bridge.session else {
                        changed |= MutationJob::from_action(Some(state), 0, action).fail(
                            state,
                            "后台尚未连接，请检查当前状态后再操作。",
                            false,
                        );
                        state.busy = false;
                        continue;
                    };
                    #[cfg(any(test, target_os = "ios", target_os = "android"))]
                    if matches!(action, Action::AccountSignOut)
                        || matches!(&action, Action::Ext(ext) if ext.retires_dictation())
                    {
                        retire_dictation(state);
                    }
                    if matches!(action, Action::AccountSignOut) {
                        if bridge.preferences_loaded {
                            let mut value = saved(state);
                            bridge.attach_mail_exports(&state.mail, &mut value);
                            if bridge
                                .commands
                                .send(Command::Preferences { session, value })
                                .is_err()
                            {
                                state.error = Some("后台连接已结束。".into());
                                state.ready = false;
                                state.busy = false;
                                continue;
                            }
                        }
                        state.leave_after_sign_out = state
                            .accounts
                            .as_ref()
                            .and_then(|others| others.first())
                            .map(|(number, ..)| *number);
                        crate::desktop::downloads::cancel_pending();
                        // A backup being saved went with it.
                        state.backup_busy = false;
                    }
                    bridge.next_operation += 1;
                    let operation = bridge.next_operation;
                    let cmd = Command::mutation(Some(state), operation, session, action);
                    if let Command::Mutation { job, .. } = &cmd {
                        let pending = match &job.slot {
                            MutationSlot::Model(target) => {
                                state
                                    .model_changes
                                    .insert(target.clone(), ModelChangeStatus::Saving(operation));
                                PendingOperation::Model(target.clone())
                            }
                            MutationSlot::Tuning(target) => {
                                PendingOperation::Tuning(target.clone())
                            }
                            MutationSlot::Blocking | MutationSlot::ComputerMove(_) => {
                                PendingOperation::Blocking
                            }
                        };
                        bridge.pending_operations.insert(operation, pending);
                    }
                    cmd
                } else {
                    let Some(session) = bridge.session else {
                        changed |= rollback_unconnected_action(
                            state,
                            action,
                            "后台尚未连接，请检查当前状态后再操作。",
                        );
                        continue;
                    };
                    match AsyncJob::try_from_action(session, action) {
                        Ok(job) => Command::Async(job),
                        Err(action) => Command::Action(Action::Scoped { session, action }),
                    }
                };
                if let Err(mpsc::SendError(command)) = bridge.commands.send(command) {
                    let closed = "后台连接已结束。";
                    match command {
                        Command::Mutation { job, .. } => {
                            job.fail(state, closed, false);
                        }
                        Command::Async(mut job) => {
                            job.fail(state, closed);
                        }
                        Command::Action(action) => {
                            fail_stale_or_unconnected_action(state, action, closed, false);
                        }
                        _ => {}
                    }
                    bridge.pending_operations.clear();
                    state.pending_computer_moves.clear();
                    interrupt_model_changes(state);
                    state.handoff_in_flight = None;
                    state.handoff_is_fork = false;
                    state.pending_compact_task = None;
                    state.last_seen_compact.clear();
                    if let Some(preview) = state.changes.preview.as_mut()
                        && std::mem::take(&mut preview.loading)
                    {
                        preview.result = Some(Err(closed.into()));
                    }
                    for (busy, err) in [
                        (&mut state.usage.pending, &mut state.usage.error),
                        (
                            &mut state.usage.storage_pending,
                            &mut state.usage.storage_error,
                        ),
                        (&mut state.usage.budget_busy, &mut state.usage.budget_error),
                        (&mut state.backup_busy, &mut state.backup_error),
                    ] {
                        if std::mem::take(busy) {
                            *err = Some(closed.into());
                        }
                    }
                    state.usage.export_busy = false;
                    state.ready = false;
                    state.busy = false;
                    changed = true;
                }
            }
        }
    }
    if crate::usage::can_track_ui(state) {
        let events = state
            .onboarding
            .take_telemetry(state.developer, &state.glass_mode);
        for (event, properties) in events {
            crate::usage::track_ui(state, event, properties);
        }
    } else {
        state.onboarding.clear_telemetry();
    }
    if bridge.preferences_loaded {
        changed |= crate::view::island_dock::poll_windows(state, tx);
        let commit_gen = rune::commit_generation();
        let revision = state.mail.draft_revision();
        let draft_flush_due = bridge.pending_draft_flush.is_some_and(|(_, at)| now >= at);
        let skip_fingerprint = commit_gen != 0
            && commit_gen == bridge.last_prefs_check_commit
            && !changed
            && bridge.last_preferences_fingerprint.is_some()
            && bridge.mail_draft_revision == Some(revision)
            && !draft_flush_due
            && now.is_finite()
            && now < bridge.next_prefs_check_time;
        if skip_fingerprint {
            if let Some((_, flush_at)) = bridge.pending_draft_flush {
                tx.wake_after(Duration::from_secs_f64((flush_at - now).max(0.01)));
            }
        } else {
            let (non_draft_fp, composer_fp) = preferences_fingerprint(state);
            bridge.last_prefs_check_commit = commit_gen;
            bridge.next_prefs_check_time = if now.is_finite() { now + 0.5 } else { 0.0 };
            let non_draft_changed = bridge
                .last_preferences_fingerprint
                .is_none_or(|(last_non_draft, _)| last_non_draft != non_draft_fp)
                || bridge.mail_draft_revision != Some(revision);
            let composer_changed = bridge
                .last_preferences_fingerprint
                .is_some_and(|(_, last_composer)| last_composer != composer_fp);
            let unsent = crate::view::space::unsent_mark(state);
            let should_flush =
                if non_draft_changed || composer_changed && state.composer.text.is_empty() {
                    bridge.pending_draft_flush = None;
                    true
                } else if composer_changed || bridge.unsent_kept.get() != Some(unsent) {
                    let typed_fp = composer_fp ^ unsent;
                    let flush_at = match bridge.pending_draft_flush {
                        Some((pending_fp, at)) if pending_fp == typed_fp => at,
                        _ => {
                            let at = now + DRAFT_SAVE_DEBOUNCE_SECS;
                            bridge.pending_draft_flush = Some((typed_fp, at));
                            at
                        }
                    };
                    if now >= flush_at {
                        bridge.pending_draft_flush = None;
                        true
                    } else {
                        tx.wake_after(Duration::from_secs_f64((flush_at - now).max(0.01)));
                        false
                    }
                } else {
                    bridge.pending_draft_flush = None;
                    false
                };
            if should_flush {
                let mut prefs = saved(state);
                bridge.last_preferences_fingerprint = Some((non_draft_fp, composer_fp));
                bridge.unsent_kept.set(Some(unsent));
                if prefs != bridge.last_preferences || bridge.mail_draft_revision != Some(revision)
                {
                    bridge.last_preferences = prefs.clone();
                    bridge.mail_draft_revision = Some(revision);
                    bridge.attach_mail_exports(&state.mail, &mut prefs);
                    if let Some(session) = bridge.session {
                        let _ = bridge.commands.send(Command::Preferences {
                            session,
                            value: prefs,
                        });
                    }
                }
            }
        }
    }
    state.bridge = Some(bridge);
    // Decide after the entire batch. Later reloads must not bring the startup Bots back.
    if !state.settled && state.error.is_none() && workbench_visible(state) {
        state.settled = true;
    }
    changed
}

pub(crate) fn fail_unconnected_mutation(state: &mut State, action: Action) -> bool {
    MutationJob::from_action(Some(state), 0, action).fail(
        state,
        "后台尚未连接，请检查当前状态后再操作。",
        true,
    )
}

fn clear_failed_upload(state: &mut State, action: &Action) -> bool {
    let mut changed = false;
    match action {
        Action::UploadBytes { scope, key, .. } => {
            if let Some(pending) = state.uploads.get_mut(&scope.key) {
                let before = pending.len();
                pending.retain(|file| file.key != *key);
                changed |= pending.len() != before;
            }
            if state
                .long_send
                .get(&scope.key)
                .is_some_and(|(long, _)| long == key)
            {
                state.long_send.remove(&scope.key);
                changed = true;
            }
        }
        Action::UploadFiles { scope, files } => {
            if let Some(pending) = state.uploads.get_mut(&scope.key) {
                let before = pending.len();
                pending.retain(|file| !files.iter().any(|(key, _)| key == &file.key));
                changed |= pending.len() != before;
            }
        }
        Action::AttachWorkspaceFile { scope, key, .. } => {
            if let Some(pending) = state.uploads.get_mut(&scope.key) {
                let before = pending.len();
                pending.retain(|file| file.key != *key);
                changed |= pending.len() != before;
            }
        }
        Action::RemoveAttachment { scope, id } => {
            if let Some(removing) = state.removing_attachments.get_mut(&scope.key) {
                changed |= removing.remove(id);
            }
        }
        Action::LoadMentionFiles { read, .. }
            if state.mention_read == *read && state.mention_loading =>
        {
            state.mention_loading = false;
            changed = true;
        }
        _ => {}
    }
    changed
}

fn rollback_unconnected_action(state: &mut State, action: Action, message: &str) -> bool {
    let inner = match action {
        Action::Scoped { action, .. } => *action,
        other => other,
    };
    if inner.is_mutation() {
        MutationJob::from_action(Some(state), 0, inner).rollback(state, message)
    } else {
        match AsyncJob::try_from_action(0, inner) {
            Ok(mut job) => job.fail(state, message),
            Err(other) => clear_failed_upload(state, &other) | state.rollback_pending_send(false),
        }
    }
}

fn fail_stale_or_unconnected_action(
    state: &mut State,
    action: Action,
    message: &str,
    surface_all: bool,
) -> bool {
    let inner = match action {
        Action::Scoped { action, .. } => *action,
        other => other,
    };
    if inner.is_mutation() {
        return MutationJob::from_action(Some(state), 0, inner).fail(state, message, surface_all);
    }
    let mut changed = match AsyncJob::try_from_action(0, inner) {
        Ok(mut job) => job.fail(state, message),
        Err(other) => {
            let mut handled = clear_failed_upload(state, &other);
            if let Action::Ext(ext) = other.as_ref() {
                handled |= ext.failed(state, message);
            }
            if let Action::Send { origin, key, .. } = other.as_ref() {
                if matches!(origin, SendOrigin::Widget) {
                    crate::view::selection_bar::outcome(state, key, Err(message.to_owned()));
                    handled = true;
                } else {
                    handled |= state.rollback_pending_send(false);
                }
            }
            handled
        }
    };
    if surface_all {
        state.error = Some(message.to_owned());
        changed = true;
    }
    changed
}

pub(crate) fn apply_thread_compact(
    state: &mut State,
    scope: crate::composition::Scope,
    reply: Result<Value, String>,
) -> bool {
    if state.backend_session != Some(scope.session) {
        return false;
    }
    state.handoff_in_flight = None;
    state.handoff_is_fork = false;
    match reply {
        Ok(value) if value["in_place"] == true => {
            let bot = scope.conversation.bot;
            let source_thread = scope.conversation.thread;
            state.pending_compact_task = value.str_nonempty("task_id").map(str::to_owned);
            state.notice = Some(crate::theme::tr("正在压缩上下文…"));
            if state.selected.as_deref() == Some(bot.as_str())
                && state.thread.as_deref().unwrap_or("") == source_thread.as_str()
            {
                state.dispatch(crate::model::Action::Refresh);
            }
            true
        }
        other => apply_thread_handoff_or_fork(state, scope, other, "已压缩上下文"),
    }
}

pub(crate) fn apply_thread_fork(
    state: &mut State,
    scope: crate::composition::Scope,
    reply: Result<Value, String>,
) -> bool {
    apply_thread_handoff_or_fork(state, scope, reply, "已从这里新开对话")
}

fn apply_thread_handoff_or_fork(
    state: &mut State,
    scope: crate::composition::Scope,
    reply: Result<Value, String>,
    notice_key: &str,
) -> bool {
    if state.backend_session != Some(scope.session) {
        return false;
    }
    state.handoff_in_flight = None;
    state.handoff_is_fork = false;
    match reply {
        Ok(value) => {
            if let Some(thread_id) = value
                .str_nonempty("thread_id")
                .or_else(|| value.str_nonempty("thread"))
            {
                let bot = scope.conversation.bot;
                let source_thread = scope.conversation.thread;
                let same_bot = state.selected.as_deref() == Some(bot.as_str());
                if same_bot {
                    if let Some(threads) = value["threads"].as_array().filter(|t| !t.is_empty()) {
                        state.threads = threads.clone();
                    }
                    if !state.threads.iter().any(|t| t["id"] == thread_id) {
                        let title = value["title"].as_str().unwrap_or("");
                        state.threads.push(json!({
                            "id": thread_id,
                            "title": title,
                        }));
                    }
                }
                let new_ctx = crate::view::dev_context_path(&bot, Some(thread_id));
                state.panel_cache.remove(&new_ctx);
                if same_bot && state.thread.as_deref().unwrap_or("") == source_thread.as_str() {
                    state.select_bot_and_thread(&bot, Some(thread_id));
                }
                state.notice = Some(crate::theme::tr(notice_key));
            }
        }
        Err(error) => {
            state.error = Some(error);
        }
    }
    true
}

fn poll_mail(state: &mut State, tx: &mut Tx) -> bool {
    use crate::mail_operations::MailEffect;

    // A pending mail read cannot navigate over a panel opened through another entry point.
    if state
        .panel
        .as_deref()
        .is_some_and(|panel| !matches!(panel, "mail" | "mail-card"))
    {
        state.mail.cancel_assistant();
    }
    let mut changed = crate::mail_operations::poll(&mut state.mail, tx);
    if changed {
        crate::view::island_dock::glance::mail_changed(state);
    }
    let (cleared, next) = state.mail.expire_notice();
    if let Some(delay) = next {
        tx.wake_after(delay);
    }
    changed |= cleared;
    for effect in std::mem::take(&mut state.mail.effects) {
        match effect {
            MailEffect::Islands(islands) => {
                crate::view::connector_widget::replace_islands(state, islands);
                crate::view::island_dock::sync(state);
            }
            MailEffect::OpenMailbox(id) => crate::view::island_dock::open_mail(state, &id),
            MailEffect::Opened(island) => {
                state.with_runtime(|rt, s| rt.on_mail_opened(s, &island));
            }
            MailEffect::SelectBot(id) => {
                state.select_bot(id);
                crate::view::panels::close(state);
            }
            MailEffect::Bot(bot) => {
                if let Some(id) = bot["id"].as_str() {
                    if let Some(existing) = state.bots.iter_mut().find(|item| item["id"] == id) {
                        *existing = bot;
                    } else {
                        state.bots.push(bot);
                    }
                }
            }
            MailEffect::ChatAttachments {
                island,
                target,
                files,
                warning,
            } => {
                if state.backend_session == Some(target.session) && !files.is_empty() {
                    // Do not replace a newer attachment list with this earlier network result.
                    state.attachment_ready.remove(&target.key);
                    if state.attachment_scope().is_some_and(|scope| {
                        scope.bot == target.bot && scope.thread == target.thread
                    }) {
                        state.queue_reload_attachments();
                    }
                }
                if let Some(warning) = warning {
                    state.mail.ui_mut(&island).notice = Some(warning);
                }
            }
        }
        changed = true;
    }
    if state.panel.as_deref() == Some(crate::view::mail::CARD)
        && crate::view::mail::card_done(state)
    {
        state.panel = None;
        changed = true;
    }
    changed
}

fn poll_usage(state: &mut State, tx: &mut Tx) {
    if !state.ready || !state.usage_shown() {
        return;
    }
    // Restoring the saved dock or making room for a hidden column bypasses the bookmark.
    // A failed read still waits for the user's retry.
    let report_stale = state.usage.report.is_null()
        || state.usage.report_stale
        || state.usage.report["days"].as_u64() != Some(u64::from(state.usage.days));
    if report_stale
        && !state.usage.pending
        && state.usage.error.is_none()
        && state.backend_session.is_some()
        && !state.snapshot_preview
    {
        if crate::view::island_dock::usage_widget_shown(state) {
            crate::view::panels::usage::open_widget(state);
        } else if state.usage.report_stale {
            state.read_usage_report(state.usage.days);
        }
    }
    let now = Instant::now();
    if let Some(due) = state.usage.next_scan {
        if due <= now {
            state.read_usage_report(state.usage.days);
        } else {
            tx.wake_after(due - now);
        }
    }
    if state.usage.today_stopped && state.backend_session.is_some() && !state.snapshot_preview {
        state.usage.today_stopped = false;
        state.usage.next_today = None;
        state.dispatch(Action::ReadPanel(USAGE_TODAY.into()));
    } else if let Some(due) = state.usage.next_today {
        if due <= now {
            state.usage.next_today = None;
            state.dispatch(Action::ReadPanel(USAGE_TODAY.into()));
        } else {
            tx.wake_after(due - now);
        }
    }
}

/// After a run the spend budget is read twice, so its alert reaches the owner outside the usage
/// page. The first read starts a usage scan and answers with the earlier count; the second, once
/// the scan is done, includes the run. The server rescans at most once a minute, so reads that can
/// start a scan stay further apart. A team seat has no budget card, and an unset budget needs no
/// reminder.
/// Known limit: only a run in the open conversation starts a check, and a scan slower than
/// `SCANNED` is counted by the next check.
fn poll_budget(state: &mut State, now: Instant, tx: &mut Tx) {
    use crate::view::panels::usage::{budget_data, has_budget_limits};
    const RESCAN: Duration = Duration::from_secs(65);
    const SCANNED: Duration = Duration::from_secs(5);
    let (owed, scan) = state.budget_reads;
    if owed == 0 || !state.ready || state.backend_session.is_none() {
        return;
    }
    if state.team().is_some() || (budget_data(state).is_some() && !has_budget_limits(state)) {
        state.budget_reads.0 = 0;
        return;
    }
    let due = scan.map_or(now, |at| at + if owed > 1 { RESCAN } else { SCANNED });
    if due > now {
        tx.wake_after(due - now);
        return;
    }
    read_once(state, USAGE_BUDGET);
    state.budget_reads = (owed - 1, if owed > 1 { Some(now) } else { scan });
}

/// While the providers page shows this computer's CLIs, their list is read again every few
/// seconds, so a sign-in made elsewhere (a terminal) shows without reopening it. The backend
/// answers from its cache. Another desktop's list takes a round trip and is not repeated.
fn poll_providers(state: &mut State, now: Instant, tx: &mut Tx) {
    const EVERY: Duration = Duration::from_secs(3);
    if crate::view::panels::active_page(state) != Some("providers")
        || state.providers_computer.is_some()
        || !state.ready
    {
        state.providers_due = None;
        return;
    }
    match state.providers_due {
        Some(due) if due > now => tx.wake_after(due - now),
        due => {
            state.providers_due = Some(now + EVERY);
            tx.wake_after(EVERY);
            // Opening the page has just read it.
            if due.is_some() {
                read_once(state, "/providers");
            }
        }
    }
}

fn chat_tab_missing(body: &Value, bot: &str, tab: &str) -> bool {
    tab != crate::composition::SHARED_CHAT_THREAD
        && body["bot"]["id"] == bot
        && body["threads"]
            .as_array()
            .is_some_and(|threads| !threads.iter().any(|thread| thread["id"] == tab))
}

fn shown_chat(state: &State, focused: bool) -> Option<(&str, &ChatReadPoint)> {
    if !focused
        || crate::view::coordination::workspace_visible(state)
        || !state.ready
        || state.chat_loading
        || state.chat_read_error.is_some()
        || state.chat_away
        || state.stage.open.is_some()
        || state.panel.is_some()
        || state.onboarding.active()
    {
        return None;
    }
    Some((state.selected.as_deref()?, state.chat_read_point.as_ref()?))
}

/// How long after the `failed`th failed read of the waiting approvals the next one may go.
fn waiting_wait(failed: u32) -> Duration {
    Duration::from_secs((1 << failed.min(6)).min(60))
}

/// Queues a read of `path` unless one already waits its turn or there is no backend to ask.
pub fn read_once(state: &mut State, path: &str) {
    if !state.ready || state.backend_session.is_none() {
        return;
    }
    let already_queued = state.actions.iter().any(|action| {
        let action = if let Action::Scoped { action, .. } = action {
            action.as_ref()
        } else {
            action
        };
        matches!(action,Action::ReadPanel(queued) if queued == path)
    });
    if !already_queued {
        state.dispatch(Action::ReadPanel(path.into()));
    }
}

/// A code belongs to exactly one prompt on the selected device. The primary's
/// bootstrap says nothing about a sign-in running on a work computer.
fn retain_login_input(edits: &mut HashMap<String, TextEdit>, before: &Value, after: &Value) {
    fn waiting<'a>(data: &'a Value, provider: &str) -> Option<&'a str> {
        data["cli_jobs"]
            .as_array()?
            .iter()
            .find(|job| job["provider"] == provider && crate::model::waiting_for_cli_login(job))?
            .str_nonempty("id")
    }
    edits.retain(|key, _| {
        let Some(provider) = key.strip_prefix("provider-code-") else {
            return true;
        };
        waiting(before, provider).is_some_and(|id| waiting(after, provider) == Some(id))
    });
}

fn refresh_provider_catalogues(state: &mut State, computer: Option<&str>, settings: &str) {
    state.chat_model_reads.remove(settings);
    let paths: Vec<_> = state
        .bots
        .iter()
        .filter(|bot| bot["computer"].as_str() == computer)
        .filter_map(|bot| bot["id"].as_str().map(|id| state.providers_path(Some(id))))
        .collect();
    for path in paths {
        state.chat_model_reads.remove(&path);
        if path != settings {
            state.panel_cache.remove(&path);
        }
    }
}

fn apply(state: &mut State, event: Event, tx: &mut Tx) -> bool {
    match event {
        Event::Ui(apply) => apply.run(state, tx),
        Event::Onboarding(response) => apply_onboarding(state, response, tx),
        Event::BotOperation {
            action,
            result,
            move_receipt,
        } => apply_bot_operation(state, action, result, move_receipt),
        Event::ContentSession(api) => {
            crate::desktop::downloads::connected(api.0.clone());
            crate::mail_operations::connected(api.0.clone());
            crate::view::widget::connected(api.0.clone());
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            crate::desktop::content::connected(api.0);
            false
        }
        Event::Connected(session) => apply_connected(state, session),
        Event::SignOutFinished(success) => apply_sign_out_finished(state, success),
        Event::WorkbenchLeft => {
            reset_for_workbench_switch(state);
            true
        }
        Event::Warning(warning) => {
            state.error = Some(warning);
            true
        }
        Event::SessionReset => apply_session_reset(state),
        Event::Fatal(message) => {
            state.fatal = Some(message);
            true
        }
        Event::Status { ready, message } => {
            let was_ready = state.ready;
            let changed = state.ready != ready || state.status != message;
            if !was_ready && ready {
                state.chat_model_reads.clear();
                state.with_runtime(|rt, s| rt.on_reconnected(s));
                if state.usage_shown() {
                    state.read_usage_panel();
                }
            }
            state.ready = ready;
            state.status = message;
            if !was_ready
                && ready
                && state.panel.as_deref() == Some("bot-settings")
                && let Some(tab) = state.bot_details.tab
            {
                crate::view::bot_details::read_tab(state, tab);
            }
            if ready
                && state.selected.is_some()
                && !state.attachment_reads.contains_key(&state.draft_key())
            {
                state.queue_reload_attachments();
            }
            changed
        }
        Event::Snapshot {
            boot,
            bots,
            groups,
            islands,
        } => apply_snapshot(state, boot, bots, groups, islands),
        Event::ChatPrepared {
            view,
            bot,
            thread,
            prepared,
        } => apply_prepared_chat(state, view, bot, thread, *prepared, tx),
        Event::MainAfterClosedTab {
            view,
            bot,
            tab,
            result,
        } => {
            if state.chat_view != view
                || state.selected.as_deref() != Some(&bot)
                || state.thread.as_deref() != Some(&tab)
                || !std::mem::take(&mut state.recovering_main_chat)
            {
                return false;
            }
            match result {
                Ok(prepared) => {
                    state.select_thread(None);
                    apply_prepared_chat(state, state.chat_view, bot, None, *prepared, tx)
                }
                Err(error) => {
                    state.chat_loading = false;
                    state.chat_read_error = Some(error);
                    true
                }
            }
        }
        Event::ChatReloading { view } => {
            if state.chat_view != view || state.selected.is_none() {
                return false;
            }
            state.reset_chat_read();
            state.clear_messages();
            state.reactions.clear();
            state.retry_sources.clear();
            state.threads.clear();
            state.main_pending_approvals = 0;
            state.thread_tools = None;
            state.private_thread = None;
            true
        }
        Event::ChatReadFailed { view, error } => {
            if state.chat_view != view || state.selected.is_none() {
                return false;
            }
            let changed = std::mem::take(&mut state.chat_loading)
                || state.chat_read_error.as_deref() != Some(error.as_str());
            state.chat_read_error = Some(error);
            changed
        }
        Event::DocumentOpened {
            session,
            path,
            link,
        } => {
            if state.backend_session != Some(session) {
                return false;
            }
            // Closed again before it opened: dropping it leaves.
            if state.opening.remove(&path) {
                state.documents.insert(path, link);
            }
            true
        }
        Event::DocumentChanged => true,
        Event::SearchPage {
            location,
            serial,
            reply,
        } => {
            // The page belongs to the conversation, whichever match is wanted by now.
            if state.composition_scope().as_ref() != Some(&location.scope) {
                return false;
            }
            let current_request = state.search.page_serial == serial;
            if current_request {
                state.search.reading_history = false;
            }
            let same_target = current_request && state.search.location.as_ref() == Some(&location);
            match reply {
                Ok(Some(prepared)) => {
                    let conv = location.scope.conversation;
                    let tab = (!conv.thread.is_empty()).then_some(conv.thread);
                    apply_prepared_chat(state, state.chat_view, conv.bot, tab, *prepared, tx)
                }
                _ if !same_target => {
                    if current_request
                        && let Some(next) = state.search.location.clone()
                        && state.older.is_some_and(|first| next.entry_id < first)
                    {
                        state.search.reading_history = true;
                        state.search.page_serial = state.search.page_serial.wrapping_add(1);
                        state.dispatch(Action::FindOlder {
                            location: next,
                            serial: state.search.page_serial,
                        });
                        true
                    } else {
                        false
                    }
                }
                Ok(None) => search::missing(state),
                Err(error) => {
                    state.search.location = None;
                    state.error = Some(error);
                    true
                }
            }
        }
        Event::PanelFor {
            session,
            path,
            value,
        } => {
            state.backend_session == Some(session) && apply_displayed_panel(state, path, value, tx)
        }
        Event::Panel { path, value } => apply_displayed_panel(state, path, value, tx),
        Event::Sent {
            key,
            sent,
            attachment_ids,
            snapshot,
            ..
        } => apply_sent(state, key, sent, attachment_ids, *snapshot),
        Event::WidgetSent {
            scope,
            key,
            task_id,
        } => {
            if state.backend_session != Some(scope.session) {
                return false;
            }
            if key.starts_with(crate::view::island_dock::companions::REQUEST_PREFIX) {
                if !state.chat_away && state.composition_scope().as_ref() == Some(&scope) {
                    tx.scroll_to_bottom("chat-scroll");
                }
                return crate::view::island_dock::companions::accepted(state, &key, task_id);
            }
            if key.starts_with(quick_action::REQUEST_PREFIX) {
                if !state.chat_away
                    && quick_action::sending(state, &key)
                    && state.composition_scope().as_ref() == Some(&scope)
                {
                    tx.scroll_to_bottom("chat-scroll");
                }
                return quick_action::accepted(state, &key, task_id);
            }
            let bot = scope.conversation.bot;
            crate::view::island_dock::prompt_sent(state, &key);
            crate::view::selection_bar::outcome_with_task(state, &key, Ok(()), task_id);
            if state.bots.iter().any(|item| item["id"] == bot.as_str()) {
                state.select_main(bot);
                if !state.chat_away {
                    tx.scroll_to_bottom("chat-scroll");
                }
            }
            true
        }
        Event::WidgetFailed { scope, key, error } => {
            if state.backend_session != Some(scope.session) {
                return false;
            }
            crate::view::island_dock::prompt_failed(state, &key, &error);
            crate::view::selection_bar::outcome(state, &key, Err(error));
            true
        }
        Event::MentionFiles {
            scope,
            path,
            read,
            reply,
        } => {
            if state.composition_scope().as_ref() != Some(&scope) || state.mention_read != read {
                return false;
            }
            state.mention_loading = false;
            let (entries, error) = match reply {
                Ok(v) => (array(&v, "entries"), None),
                Err(e) => (vec![], Some(e)),
            };
            state.mention_listing = Some(crate::composition::WorkspaceListing {
                scope,
                path,
                entries,
                error,
            });
            crate::view::sync_composer_mentions(state);
            true
        }
        Event::Unsent {
            scope,
            text,
            references,
        } => apply_unsent(state, scope, text, references),
        Event::TurnForgot { scope, task } => apply_turn_forgot(state, scope, task),
        Event::Drafts {
            scope,
            revision,
            read,
            reply,
        } => apply_drafts(state, scope, revision, read, reply),
        Event::Uploaded { scope, key, reply } => apply_uploaded(state, scope, key, reply),
        Event::AttachmentRemoved { scope, id, reply } => {
            apply_attachment_removed(state, scope, id, reply)
        }
        Event::Finished { operation, reply } => {
            if let Err(error) = reply {
                if state
                    .pending_send
                    .as_ref()
                    .is_some_and(|p| p.operation == Some(operation))
                {
                    state.rollback_pending_send(false);
                }
                state.error = Some(error);
            } else if state
                .pending_send
                .as_ref()
                .is_some_and(|p| p.operation == Some(operation))
            {
                state.pending_send = None;
            }
            // A decision made in the Bot list or conversation takes its card away, whichever way it went.
            if !state.waiting.is_empty() {
                read_once(state, WAITING);
            }
            true
        }
        Event::ReadError(error) => {
            state.error = Some(error);
            true
        }
        Event::SharedPreferences { .. } => false,
        Event::Preferences { session, value, .. } => apply_preferences(state, session, value),
    }
}

fn apply_onboarding(state: &mut State, response: crate::onboarding::Response, tx: &mut Tx) -> bool {
    use crate::onboarding::Response;
    let previous = state.onboarding.setup_index();
    match response {
        Response::Opening => {
            if state.snapshot_preview {
                wipe_snapshot_preview(state);
            }
            state.onboarding.reopen();
        }
        Response::Session(session, result, restore) => {
            // The list of accounts knows each by who is signed in to it, or nobody.
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            if let Ok(data) = &result
                && !state.fixture
            {
                crate::desktop::account_named(signed_in_name(data).as_deref());
            }
            state.onboarding.session_with(
                session,
                result,
                restore,
                !state.hooks.policy().genmu_account,
            )
        }
        Response::Call(kind, result) => {
            // A team sign-in starts with error reports and usage counts off; settings turns them back on,
            // and a launch's reconnect keeps that choice.
            if matches!(kind, crate::onboarding::Kind::Team)
                && state.onboarding.on_team_page()
                && result.as_ref().is_ok_and(|value| value["team"].is_object())
            {
                if let Some(dir) = &state.crash_dir
                    && crate::crashes::set_enabled(dir, false).is_ok()
                {
                    state.crash_reports = false;
                }
                if let Some(dir) = &state.usage_dir
                    && crate::usage::set_enabled(dir, false).is_ok()
                {
                    state.usage_stats = false;
                }
            }
            // A sign-in that just went through names the account at once.
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            if let Ok(value) = &result
                && !state.fixture
                && let Some(name) = signed_in_name(value)
            {
                crate::desktop::account_named(Some(&name));
            }
            state.onboarding.reply(kind, result)
        }
        Response::Finished(result) => state.onboarding.finished(result, tx),
    }
    if state.onboarding.setup_index() > previous {
        tx.animated();
    }
    if state.snapshot_preview && state.onboarding.active() && !state.onboarding.is_quiet_startup() {
        let clear_disk = state.onboarding.requires_auth_or_signed_out();
        wipe_snapshot_preview(state);
        if clear_disk && let Some(bridge) = state.bridge.as_ref() {
            clear_bridge_snapshot(bridge);
        }
    }
    true
}

fn apply_bot_operation(
    state: &mut State,
    action: CapturedBotAction,
    result: Result<crate::bot_operations::BotResult, crate::bot_operations::BotError>,
    move_receipt: Option<(u32, u64)>,
) -> bool {
    match result {
        Ok(result) => {
            let key = result.resource.path();
            match &result.readback {
                Some(Ok(value)) => {
                    state.panel_cache.insert(key, value.clone());
                }
                Some(Err(error)) => {
                    state.error = Some(genmubot_client_core::i18n::t(
                        "操作已完成，但重新读取失败：{0}",
                        &[error],
                    ))
                }
                None => {
                    state.panel_cache.insert(key, result.value.clone());
                }
            }
            if let crate::bot_operations::Effect::DeletedBot(id) = &result.effect {
                state.bots.retain(|bot| bot["id"].as_str() != Some(id));
                if state.selected.as_ref() == Some(id) {
                    if let Some(next) = state
                        .bots
                        .iter()
                        .find(|bot| bot["main"] == true)
                        .and_then(|bot| bot["id"].as_str())
                        .map(str::to_owned)
                    {
                        state.select_bot(next);
                    } else {
                        state.deselect_bot();
                    }
                }
                state
                    .drafts
                    .retain(|key, _| key != id && !key.starts_with(&format!("{id}#")));
                state.pending.remove(id);
                state.thread_of.remove(id);
            }
            crate::view::bot_details::apply_result(state, &result);
            if let crate::bot_operations::BotAction::SetHidden { bot, hidden: true } = &action.0
                && state.selected.as_ref() == Some(bot)
            {
                state.deselect_bot();
                state.panel = None;
            }
        }
        Err(error) => {
            crate::view::bot_details::apply_error(state, &action.0, &error);
            let bot = action.0.target_bot();
            if move_receipt.is_none() || state.selected.as_deref() == bot {
                state.error = Some(error.message);
            }
        }
    }
    true
}

fn reread_open_panel(state: &mut State) {
    match state.panel.as_deref() {
        Some("settings" | "about") => {
            state.dispatch(Action::ReadPanel("/settings".into()));
        }
        Some(crate::view::vault::PERSONAL_PAGE) => {
            state.dispatch(Action::ReadPanel(crate::view::vault::PERSONAL_PATH.into()));
        }
        Some("providers") => {
            let path = state.providers_page();
            state.dispatch(Action::ReadPanel(path));
            if state.moves_bots() {
                state.providers_computers_checked = Some(Instant::now());
                state.dispatch(Action::ReadPanel("/computers".into()));
            }
        }
        Some(crate::view::panels::OWNED_TEAMS_PAGE) => {
            let path = crate::view::panels::OWNED_TEAMS.to_owned();
            state.dispatch(Action::ReadPanel(path));
            state.with_hooks(|h, s| {
                h.navigation()
                    .on_surface_opened(s, crate::view::panels::OWNED_TEAMS_PAGE);
            });
        }
        Some("bot-settings") => {
            if let Some(tab) = state.bot_details.tab {
                crate::view::bot_details::read_tab(state, tab);
            }
        }
        // Started again after a move, the space is somewhere else now.
        Some(crate::view::panels::storage::PAGE) => {
            state.panel_cache.remove(crate::view::panels::storage::PATH);
            state.dispatch(Action::ReadPanel("/settings".into()));
            if state.team().is_none() {
                state.dispatch(Action::ReadPanel(
                    crate::view::panels::storage::BACKUPS.into(),
                ));
            }
            crate::view::panels::storage::read_folder(state);
        }
        Some(crate::view::panels::routines::PAGE) => {
            state.dispatch(Action::ReadPanel(
                crate::view::panels::routines::PATH.into(),
            ));
        }
        _ => {}
    }
}

fn apply_connected(state: &mut State, session: u32) -> bool {
    state.backend_session = Some(session);
    // The reset emptied a page that may still be showing: it reads again.
    if state.panel.as_deref() == Some(crate::view::panels::screen::PAGE) {
        crate::view::panels::screen::open(state);
    } else if crate::view::panels::screen::terminal_active(state) {
        crate::view::panels::screen::reconnect_docked(state);
    } else if crate::view::panels::screen::browser_active(state) {
        crate::view::panels::screen::reconnect_virtual_browser_docked(state);
    }
    reread_open_panel(state);
    true
}

fn apply_sign_out_finished(state: &mut State, success: bool) -> bool {
    #[cfg(any(test, target_os = "ios", target_os = "android"))]
    if success {
        retire_dictation(state);
    }
    if success {
        if state.snapshot_preview {
            wipe_snapshot_preview(state);
        } else {
            state.clear_snapshot_preview();
        }
        if let Some(bridge) = state.bridge.as_ref() {
            clear_bridge_snapshot(bridge);
        }
        crate::view::panels::screen::clear(state);
        state.virtual_browser = None;
        state.chat_side_tab = crate::model::ChatSideTab::Overview;
        if state.panel.as_deref() == Some(crate::view::panels::screen::PAGE) {
            state.panel = None;
        }
    }
    let next = state.leave_after_sign_out.take();
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    if success {
        crate::desktop::account_named(None);
        state.recovering_account = true;
        if let Some(number) = next {
            state.account_request = Some(crate::model::AccountRequest::Switch(number));
        }
    }
    #[cfg(any(target_os = "ios", target_os = "android"))]
    let _ = (success, next);
    true
}

fn apply_session_reset(state: &mut State) -> bool {
    // Its upload is gone with the session; the words are still in the composer.
    state.long_send.clear();
    state.rollback_pending_send(true);
    // So are those of a message being edited, ahead of the draft it had put aside.
    state.leave_edit_turn();
    quick_action::reset(state);
    #[cfg(any(test, target_os = "ios", target_os = "android"))]
    retire_dictation(state);
    state.leave_after_sign_out = None;
    state.characters = Default::default();
    crate::view::context_menu::dismiss_standard(state);
    crate::view::panels::connections::reset_session(state);
    state.with_runtime(|rt, s| rt.on_session_reset(s));
    state.local_chats.disconnected();
    crate::view::emoji_picker::close(state);
    crate::view::repositories::reset(state);
    crate::view::bot_intro::reset(state);
    crate::view::panels::screen::reset(state);
    if let Some(vb) = state.virtual_browser.as_mut() {
        vb["held"] = Value::Bool(false);
    }
    if state.panel.as_deref() == Some("room") {
        state.room = Default::default();
        state.panel = None;
    }
    crate::view::bot_details::session_reset(state);
    crate::view::panels::routines::reset(state);
    crate::view::island_dock::reset(state);
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    crate::desktop::content::invalidate();
    // Preserve the live downloads Api handle that `Event::ContentSession` just installed before
    // `Event::Preferences` calls `reset_business_state`; `apply_session_reset` and
    // `reset_for_workbench_switch` call `downloads::invalidate()` when a session actually ends.
    crate::desktop::downloads::cancel_pending();
    crate::desktop::downloads::clear_thumbs();
    crate::mail_operations::invalidate();
    presentation::clear_gmail_preview_cache();
    crate::view::clear_render_caches();
    state.artwork.borrow_mut().clear();
    state.mail.clear_transient();
    state.ready = false;
    state.bots_loaded = false;
    state.busy = false;
    state.waiting_batch_confirm = None;
    state.review = None;
    state.review_done_until = None;
    state.repair = None;
    state.pending_computer_moves.clear();
    state.cleared_attempt_bots.clear();
    state.running = false;
    state.reset_chat_read();
    state.last_read_entries.clear();
    state.chat_positions.clear();
    state.collapsed_code.clear();
    if state.snapshot_preview {
        state.chat_loading = false;
    } else {
        state.clear_messages();
    }
    state.reactions.clear();
    state.retry_sources.clear();
    state.mention_listing = None;
    state.mention_loading = false;
    state.mention_picker = Default::default();
    state.search.clear_results();
    state.usage.report = Value::Null;
    state.usage.pending = false;
    state.usage.next_scan = None;
    state.usage.storage_pending = false;
    state.usage.storage_error = None;
    state.usage.budget_editing = false;
    state.usage.budget_busy = false;
    state.usage.budget_error = None;
    state.usage.export_busy = false;
    state.usage.notice = None;
    state.backup_busy = false;
    state.backup_delete_confirm = None;
    crate::view::panels::storage::clear_transfer(state);
    state.backup_error = None;
    if !state.snapshot_preview {
        state.threads.clear();
    }
    state.main_pending_approvals = 0;
    state.thread_tools = None;
    state.private_thread = None;
    if state.closing_thread.take().is_some()
        && state.panel.as_deref() == Some(crate::view::CLOSE_THREAD_PANEL)
    {
        state.panel = None;
    }
    state.panel_cache.clear();
    state.replies.recent_read = None;
    state.providers_computers_checked = None;
    state.settings_pending = false;
    state.connector_widgets.reading.clear();
    state.connector_widgets.discarded.clear();
    state.connector_widgets.no_card = [false; 2];
    if let Some(pull) = state.connector_widgets.pull.as_mut() {
        pull.reset_preview();
    }
    state.preview_polls = Default::default();
    state.dev_overview = Default::default();
    state.changes = Default::default();
    state.handoff_in_flight = None;
    state.handoff_is_fork = false;
    state.pending_compact_task = None;
    state.last_seen_compact.clear();
    state.notice = None;
    crate::view::vault::discard(state);
    state.backend_session = None;
    state.draft_attachments.clear();
    state.uploads.clear();
    state.attachment_ready.clear();
    state.attachment_errors.clear();
    state.removing_attachments.clear();
    state.attachment_revisions.clear();
    state.attachment_reads.clear();
    // Each open document talks to the server over the old session, which never comes back:
    // `space::open` opens it again on the new one, with what was typed meanwhile.
    state.opening.clear();
    for editor in state.pages.values_mut() {
        editor.restoring = None;
    }
    true
}

fn apply_snapshot(
    state: &mut State,
    boot: Value,
    bots: Vec<Value>,
    groups: Vec<Value>,
    islands: Vec<Value>,
) -> bool {
    let was_preview = state.snapshot_preview;
    state.clear_snapshot_preview();
    let saved = if state.bots_loaded {
        crate::view::island_dock::saved(&state.islands, &islands)
    } else {
        Vec::new()
    };
    let changed = !state.bots_loaded
        || state.boot != boot
        || state.bots != bots
        || state.groups != groups
        || state.islands != islands;
    let (has_waiting, counts_changed) = {
        let counts = [&state.bots, &bots].map(|bots| {
            bots.iter()
                .filter_map(|bot| {
                    let pending = bot["pending_actions"].as_i64().unwrap_or(0);
                    (pending > 0).then(|| (bot["id"].as_str().unwrap_or_default(), pending))
                })
                .collect::<HashMap<_, _>>()
        });
        (!counts[1].is_empty(), counts[0] != counts[1])
    };
    if state.providers_computer.is_none() {
        retain_login_input(&mut state.edits, &state.boot, &boot);
    }
    let team_identity_changed = ["company", "user", "me"]
        .iter()
        .any(|key| state.boot["team"][*key] != boot["team"][*key]);
    let team_access_changed =
        team_identity_changed || state.boot["team"]["admin"] != boot["team"]["admin"];
    if team_access_changed {
        state.with_runtime(|rt, s| rt.before_team_change(s, team_identity_changed));
    }
    crate::view::connector_widget::changed_accounts(state, &boot, team_access_changed);
    let team_changed = state.boot["team"] != boot["team"];
    state.boot = boot;
    pictured(state);
    // An account without a company has Market too, and new lists are no reason to close it.
    if state.team().is_none()
        && (team_changed || !crate::view::stage::shows(state, crate::view::stage::MARKET))
    {
        crate::view::stage::close(state);
    }
    state.with_runtime(|rt, s| rt.after_snapshot(s, team_access_changed, team_changed));
    state.bots_loaded = true;
    let previous_computers = state
        .bots
        .iter()
        .filter_map(|bot| Some((bot["id"].as_str()?, bot["computer"].as_str())))
        .collect::<HashMap<_, _>>();
    let moved: Vec<_> = if was_preview {
        Vec::new()
    } else {
        bots.iter()
            .filter_map(|bot| {
                let id = bot["id"].as_str()?;
                let computer = previous_computers.get(id)?;
                (*computer != bot["computer"].as_str()).then(|| id.to_owned())
            })
            .collect()
    };
    state.bots = bots;
    for bot in state
        .bots
        .iter()
        .filter(|b| b["team"]["private_only"] == true)
    {
        if let Some(id) = bot["id"].as_str()
            && state
                .thread_of
                .get(id)
                .is_some_and(|v| v == crate::composition::SHARED_CHAT_THREAD)
        {
            state.thread_of.remove(id);
        }
    }
    if state.private_only()
        && state.thread.as_deref() == Some(crate::composition::SHARED_CHAT_THREAD)
    {
        state.select_thread(None);
    }
    state.bound_last_read_entries();
    for bot in moved {
        crate::view::panels::chat_model_node_changed(state, &bot);
    }
    state.groups = groups;
    state.mail.changed_elsewhere(&islands);
    crate::view::connector_widget::replace_islands(state, islands);
    crate::view::island_dock::sync(state);
    if let [id] = saved.as_slice() {
        crate::view::island_dock::open_saved(state, id);
    }
    crate::view::island_dock::mark_saved(state, saved);
    let live_panel = match crate::view::panels::active_page(state) {
        Some("providers") => {
            if state.moves_bots()
                && state.ready
                && state.backend_session.is_some()
                && state
                    .providers_computers_checked
                    .is_none_or(|checked| checked.elapsed() >= Duration::from_secs(15))
            {
                read_once(state, "/computers");
                if state.team().is_some() {
                    read_once(state, crate::view::panels::providers::TEAM_SYNC_NODES);
                }
                state.providers_computers_checked = Some(Instant::now());
            }
            if state.providers_computer.is_none() {
                // The worker already refreshes this list on CLI stage and confirmation changes.
                if state.providers_due.is_none() {
                    state.providers_due = Some(Instant::now() + Duration::from_secs(3));
                    Some(state.providers_page())
                } else {
                    None
                }
            } else if changed {
                Some(state.providers_page())
            } else {
                None
            }
        }
        Some("composer-model") => {
            let path = state.providers_path(state.model_menu.target.as_deref());
            if state.backend_session.is_some() {
                state.read_chat_models(path, true);
            }
            None
        }
        _ => None,
    };
    if let Some(path) = live_panel {
        read_once(state, &path);
    }
    // The Bot list's approval cards follow the counts the rows show.
    if !has_waiting {
        state.waiting.clear();
        state.review = None;
        state.waiting_batch_confirm = None;
        state.waiting_retry = None;
    } else if counts_changed || (changed && state.waiting_retry.is_none()) {
        read_once(state, WAITING);
    } else if let Some((at, failed)) = state.waiting_retry
        && Instant::now() >= at
    {
        // One retry a wait: its answer sets the next, or clears this.
        state.waiting_retry = Some((Instant::now() + waiting_wait(failed), failed));
        read_once(state, WAITING);
    }
    if state
        .selected
        .as_deref()
        .is_some_and(|id| !state.bots.iter().any(|b| b["id"].as_str() == Some(id)))
    {
        state.deselect_bot();
        return true;
    }
    // The chat's page may have come first, and asks for nothing without the Bot list.
    if !state.chat_loading {
        crate::view::sync_side_reads(state);
    }
    changed
}

fn hash_json_value(value: &Value, hasher: &mut impl Hasher) {
    std::mem::discriminant(value).hash(hasher);
    match value {
        Value::Null => {}
        Value::Bool(b) => b.hash(hasher),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                0u8.hash(hasher);
                i.hash(hasher);
            } else if let Some(u) = n.as_u64() {
                1u8.hash(hasher);
                u.hash(hasher);
            } else if let Some(f) = n.as_f64() {
                2u8.hash(hasher);
                f.to_bits().hash(hasher);
            }
        }
        Value::String(s) => s.hash(hasher),
        Value::Array(arr) => {
            arr.len().hash(hasher);
            for item in arr {
                hash_json_value(item, hasher);
            }
        }
        Value::Object(map) => {
            map.len().hash(hasher);
            let mut acc = 0u64;
            for (k, v) in map {
                let mut eh = std::collections::hash_map::DefaultHasher::new();
                k.hash(&mut eh);
                hash_json_value(v, &mut eh);
                acc ^= eh.finish().rotate_left(13);
            }
            acc.hash(hasher);
        }
    }
}

pub(super) fn prepare_chat_from_parts(
    raw_entries: &[Value],
    actions: Vec<Value>,
    tasks: Option<&HashMap<String, Value>>,
    mut body: Value,
    live_override: Option<(bool, Vec<Value>)>,
    older_flag: bool,
    #[cfg_attr(not(test), allow(unused_variables))] next_cursor: i64,
) -> PreparedChat {
    let bot_id = body["bot"]["id"].as_str().map(str::to_owned);
    let has_threads_array = body["threads"].is_array();
    let chat_read_point = serde_json::from_value::<ChatReadPoint>(body["team_read"].clone())
        .ok()
        .filter(|point| point.cursor >= 0 && body["team_read"]["needed"] != false)
        .or_else(|| {
            (body["team_read"].is_null()
                && !body["bot"]["team"].is_object()
                && body["bot"]["unread"] == true)
                .then(|| ChatReadPoint {
                    tab: String::new(),
                    cursor: -1,
                })
        });
    let (mut messages, models) =
        presentation::dialogue_with_models_and_tasks(raw_entries, &actions, tasks);
    let reactions: Vec<Value> = array(&body, "reactions")
        .into_iter()
        .filter_map(|reaction| {
            Some(json!({
                "entry": reaction["entry"].as_i64()?,
                "who": reaction["who"].as_str()?,
                "emoji": reaction["emoji"].as_str()?,
            }))
        })
        .collect();
    let entry_by_id: HashMap<i64, &Value> = raw_entries
        .iter()
        .filter_map(|entry| Some((entry["id"].as_i64()?, entry)))
        .collect();
    let answered_tasks: HashSet<&str> = body
        .list("answers")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    for message in &mut messages {
        if !matches!(
            message["role"].as_str(),
            Some("user" | "assistant" | "file")
        ) {
            continue;
        }
        if let Some(id) = message["id"].as_i64().filter(|id| *id > 0)
            && let Some(entry) = entry_by_id.get(&id)
        {
            let user = entry["kind"] == "user_message";
            let origin = entry["origin"].as_str().unwrap_or("user");
            if !user || origin == "user" {
                message["entry"] = id.into();
            }
            message["origin"] = origin.into();
            message["task_status"] = if !entry["task"]["status"].is_null() {
                entry["task"]["status"].clone()
            } else {
                tasks
                    .and_then(|map| {
                        entry["task_id"]
                            .as_str()
                            .and_then(|id| map.get(id))
                            .map(|task| task["status"].clone())
                    })
                    .unwrap_or(Value::Null)
            };
            if let Ok(Some(reply)) = crate::composition::MessageReply::from_entry(entry) {
                message["reply"] = reply.value();
            }
            if let Some(mentions) = entry
                .get("mentions")
                .filter(|value| !value.is_null())
                .and_then(|value| crate::composition::Mentions::from_value(value).ok())
            {
                message["mentions"] = mentions.value();
            }
            message["widgets_removed"] = (entry["widgets_removed"] == true).into();
            if user
                && entry["task_id"]
                    .as_str()
                    .is_some_and(|id| answered_tasks.contains(id))
            {
                message["answers"] = body["answers"].clone();
            }
        }
    }
    let threads = array(&body, "threads");
    let main_pending_approvals = body["main_pending_approvals"].as_u64().unwrap_or(0);
    let (running_override, thinking_values) = match live_override {
        Some((running, thinking)) => (Some(running), Some(thinking)),
        None => (None, None),
    };
    let running = running_override
        .or_else(|| body["replying"].as_bool())
        .unwrap_or_else(|| {
            array(&body, "tasks")
                .iter()
                .any(|t| t["status"] == "running")
        });
    let thinking_raw = thinking_values.unwrap_or_else(|| array(&body, "thinking"));
    let thinking: Vec<(String, String, String)> = thinking_raw
        .iter()
        .map(|t| {
            let text = |key: &str| t[key].as_str().unwrap_or("").to_owned();
            (text("id"), text("bot_id"), text("step"))
        })
        .collect();
    let plans: HashMap<String, Vec<crate::presentation::Step>> = thinking_raw
        .iter()
        .filter_map(|t| {
            let plan: Vec<crate::presentation::Step> =
                serde_json::from_value(t["plan"].clone()).ok()?;
            (!plan.is_empty()).then(|| (t["id"].as_str().unwrap_or("").to_owned(), plan))
        })
        .collect();
    // A run's newest event; a long quiet may mean it is stuck.
    let heard = thinking
        .iter()
        .filter_map(|(task, ..)| {
            let at = raw_entries
                .iter()
                .rev()
                .find(|entry| entry["task_id"] == task.as_str())?["created_at"]
                .as_str()?;
            let at = chrono::DateTime::parse_from_rfc3339(at).ok()?;
            Some((task.clone(), at.timestamp_millis()))
        })
        .collect();
    let messages = presentation::reply_bubbles(messages, &thinking, &models);
    let queued =
        serde_json::from_value::<Vec<crate::model::QueuedMessage>>(body["queued"].take()).ok();
    let follow_up = body["follow_up"].as_bool();
    let supplement = body["supplement_task"].as_str().map(str::to_owned);
    let background =
        serde_json::from_value::<Vec<crate::model::BackgroundRun>>(body["background"].take())
            .unwrap_or_default();
    let older = raw_entries
        .first()
        .filter(|_| older_flag)
        .and_then(|entry| entry["id"].as_i64());
    let company_model = body["company_model"].take();
    let private_thread = body["private_thread"].as_str().map(str::to_owned);
    let virtual_browser = body
        .get_mut("virtual_browser")
        .map(Value::take)
        .filter(|vb| vb.is_object() && vb["active"] == true);
    let ui_fingerprint = {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        messages.len().hash(&mut h);
        for message in &messages {
            hash_json_value(message, &mut h);
        }
        queued.hash(&mut h);
        supplement.hash(&mut h);
        follow_up.hash(&mut h);
        background.len().hash(&mut h);
        for run in &background {
            run.task_id.hash(&mut h);
            run.title.hash(&mut h);
        }
        threads.len().hash(&mut h);
        for tab in &threads {
            hash_json_value(tab, &mut h);
        }
        main_pending_approvals.hash(&mut h);
        hash_json_value(&company_model, &mut h);
        private_thread.hash(&mut h);
        running.hash(&mut h);
        older.hash(&mut h);
        thinking.hash(&mut h);
        let mut plans_hash = 0u64;
        for (task, plan) in &plans {
            let mut ph = std::collections::hash_map::DefaultHasher::new();
            task.hash(&mut ph);
            plan.hash(&mut ph);
            plans_hash ^= ph.finish().rotate_left(9);
        }
        plans.len().hash(&mut h);
        plans_hash.hash(&mut h);
        reactions.len().hash(&mut h);
        for reaction in &reactions {
            hash_json_value(reaction, &mut h);
        }
        virtual_browser.is_some().hash(&mut h);
        if let Some(vb) = &virtual_browser {
            hash_json_value(vb, &mut h);
        }
        h.finish()
    };
    let mut entry_ids = HashSet::with_capacity(raw_entries.len());
    let mut entry_tasks = HashMap::new();
    let mut user_retries = Vec::new();
    let placeholder_scope = crate::composition::Scope::new(0, "p", None);
    for entry in raw_entries {
        if let Some(id) = entry["id"].as_i64() {
            entry_ids.insert(id);
            if let Some(task) = entry.str_nonempty("task_id") {
                entry_tasks.entry(id).or_insert_with(|| task.to_owned());
            }
            if entry["kind"] == "user_message"
                && entry["origin"]
                    .as_str()
                    .is_none_or(|origin| origin == "user")
                && entry["sensitive"] != true
                && entry
                    .get("secret")
                    .is_none_or(|secret| secret.is_null() || secret == false)
                && let Ok(snapshot) =
                    crate::composition::SendSnapshot::retry(placeholder_scope.clone(), entry)
            {
                user_retries.push(PreparedUserRetry {
                    id,
                    task_id: entry["task_id"].as_str().map(str::to_owned),
                    widgets_removed: entry["widgets_removed"] == true,
                    snapshot,
                });
            }
        }
    }
    PreparedChat {
        bot_id,
        has_threads_array,
        #[cfg(test)]
        next_cursor,
        #[cfg(test)]
        entries: raw_entries.to_vec(),
        entry_ids,
        entry_tasks,
        user_retries,
        actions,
        messages,
        reactions,
        threads,
        main_pending_approvals,
        running,
        thinking,
        plans,
        heard,
        queued,
        supplement,
        follow_up,
        background,
        older,
        chat_read_point,
        company_model,
        private_thread,
        virtual_browser,
        ui_fingerprint,
    }
}

fn chat_tab_missing_parts(
    body_bot_id: Option<&str>,
    has_threads_array: bool,
    threads: &[Value],
    bot: &str,
    tab: &str,
) -> bool {
    tab != crate::composition::SHARED_CHAT_THREAD
        && body_bot_id == Some(bot)
        && has_threads_array
        && !threads.iter().any(|thread| thread["id"] == tab)
}

pub(crate) fn apply_prepared_chat(
    state: &mut State,
    view: u64,
    bot: String,
    thread: Option<String>,
    prepared: PreparedChat,
    tx: &mut Tx,
) -> bool {
    if state.chat_view != view || state.selected.as_deref() != Some(&bot) || state.thread != thread
    {
        return false;
    }
    let mut thread = thread;
    let mut thread_normalized = false;
    if state.chat_only() && state.thread.is_some() && state.thread == prepared.private_thread {
        thread = None;
        state.drop_own_thread_name();
        if let Some(loc) = state.search.location.as_mut()
            && loc.scope.conversation.bot == bot
            && Some(loc.scope.conversation.thread.as_str()) == prepared.private_thread.as_deref()
        {
            loc.scope.conversation.thread.clear();
        }
        // Send waits for the draft's files, and they were read for its old name.
        state.queue_reload_attachments();
        thread_normalized = true;
    }
    if let Some(tab) = thread.as_deref()
        && chat_tab_missing_parts(
            prepared.bot_id.as_deref(),
            prepared.has_threads_array,
            &prepared.threads,
            &bot,
            tab,
        )
        && !state
            .pending
            .get(&bot)
            .is_some_and(|tabs| tabs.iter().any(|id| id == tab))
    {
        if state.recovering_main_chat {
            return false;
        }
        state.recovering_main_chat = true;
        state.chat_loading = true;
        state.chat_read_error = None;
        state.dispatch(Action::ReadMainAfterClosedTab {
            bot,
            tab: tab.into(),
            view,
        });
        return true;
    }
    let first_load = state.chat_ui_fingerprint.is_none_or(|(v, _)| v != view);
    let fingerprint_matched = state.chat_ui_fingerprint == Some((view, prepared.ui_fingerprint))
        && state.messages.len() == prepared.messages.len();
    let prev_divider = state.unread_divider_after;
    let draft_key = state.draft_key();
    let max_entry = (!fingerprint_matched)
        .then(|| crate::model::max_message_entry_id(&prepared.messages))
        .flatten();
    let mut reset_stale_seen = false;
    if first_load {
        if let Some(prev) = state.unread_divider_after
            && !max_entry.is_some_and(|max| prev < max)
        {
            state.unread_divider_after = None;
            reset_stale_seen = true;
        }
        let has_unread = state.pending_unread_divider
            || prepared.chat_read_point.is_some()
            || state.bots.iter().any(|b| {
                b["id"] == bot
                    && (b["unread"] == true || b["unread_cursor"].as_i64().unwrap_or(0) > 0)
            });
        state.pending_unread_divider = false;
        if !reset_stale_seen && has_unread && state.unread_divider_after.is_none() {
            state.unread_divider_after = state
                .last_read_entries
                .get(&draft_key)
                .copied()
                .filter(|&id| id > 0 && max_entry.is_some_and(|max| max > id))
                .or_else(|| unread_fallback_after(&prepared.messages));
        }
    }
    if !fingerprint_matched
        && let Some(max_id) = max_entry.or_else(|| {
            prepared
                .chat_read_point
                .as_ref()
                .map(|point| point.cursor)
                .filter(|&cursor| cursor > 0)
        })
    {
        let stale_seen = reset_stale_seen
            || (first_load
                && state
                    .last_read_entries
                    .get(&draft_key)
                    .is_some_and(|&seen| seen > max_id));
        // Restoring a saved row takes one layout. Keep its read cursor until the user catches up.
        if !crate::view::coordination::workspace_visible(state)
            && (stale_seen || !(state.chat_away || state.chat_positions.contains_key(&draft_key)))
        {
            state.record_last_read_for(draft_key, max_id, stale_seen);
        }
    }
    if !first_load && !state.chat_loading {
        crate::view::steps::advance(state, &prepared.plans, &prepared.messages, tx);
        crate::view::working::advance(state, &prepared.messages, tx);
    }
    let read_changed = state.chat_loading
        || state.chat_read_error.is_some()
        || state.unread_divider_after != prev_divider;
    state.chat_loading = false;
    state.chat_read_error = None;
    state.chat_read_point = prepared.chat_read_point;
    for action in &prepared.actions {
        state.mail.follow_bot(action);
    }
    state.retry_sources.retain(|_, snapshot| {
        snapshot
            .source_entry
            .is_some_and(|id| prepared.entry_ids.contains(&id))
    });
    if let Some(scope) = state.composition_scope()
        && crate::composition::valid_id(&scope.conversation.bot, 128)
        && (scope.conversation.thread.is_empty()
            || crate::composition::valid_chat_thread(&scope.conversation.thread))
    {
        for retry in prepared.user_retries {
            let id_key = retry.id.to_string();
            if !state.retry_sources.contains_key(&id_key) || retry.widgets_removed {
                let mut snapshot = retry.snapshot;
                snapshot.scope = scope.clone();
                if let Some(task) = retry.task_id {
                    state.retry_sources.insert(id_key, snapshot.clone());
                    state.retry_sources.insert(task, snapshot);
                } else {
                    state.retry_sources.insert(id_key, snapshot);
                }
            }
        }
    }
    if state.queue_editor.as_ref().is_some_and(|edit| {
        let item = prepared
            .queued
            .as_deref()
            .and_then(|messages| messages.iter().find(|m| m.task == edit.task));
        // A remote claim may race a local edit. Close on our saved text,
        // otherwise keep unsent changes separate from the composer's draft.
        match item {
            Some(message) => message.text == edit.text.text && message.text != edit.expected,
            None => {
                edit.text.preedit().is_none()
                    && (edit.text.text == edit.expected
                        || edit.text.text.trim().is_empty()
                        || prepared.messages.iter().any(|m| {
                            m["role"] == "user"
                                && m["task_id"] == edit.task
                                && m["text"] == edit.text.text
                        }))
            }
        }
    }) {
        crate::view::conversation::close_queue_editor(state);
    }
    // Compare messages from the tail so streaming updates detect the modified last message
    // in O(1) instead of deep-comparing hundreds of settled historical messages first.
    let messages_differ = |old: &[Value], new: &[Value]| {
        old.len() != new.len() || old.iter().rev().zip(new.iter().rev()).any(|(a, b)| a != b)
    };
    let changed = if fingerprint_matched {
        thread_normalized || read_changed
    } else {
        thread_normalized
            || read_changed
            || messages_differ(&state.messages, &prepared.messages)
            || state.queued_messages != prepared.queued
            || state.supplement_task != prepared.supplement
            || state.follow_up != prepared.follow_up
            || state.background != prepared.background
            || state.threads != prepared.threads
            || state.main_pending_approvals != prepared.main_pending_approvals
            || state.company_conversation_model != prepared.company_model
            || state.private_thread != prepared.private_thread
            || state.running != prepared.running
            || state.older != prepared.older
            || state.thinking != prepared.thinking
            || state.plans != prepared.plans
            || state.reactions != prepared.reactions
            || state.virtual_browser != prepared.virtual_browser
    };
    state.reactions = prepared.reactions;
    state.thinking = prepared.thinking;
    state.plans = prepared.plans;
    state.task_heard = prepared.heard;
    if !fingerprint_matched {
        state.replace_messages(prepared.messages);
        state.chat_ui_fingerprint = Some((view, prepared.ui_fingerprint));
    }
    // Queue edits land on the next server snapshot. Only a change of rows in
    // this conversation should move the list, never a first load or a text edit.
    if !first_load
        && !state.motion.reduced_motion()
        && let (Some(old), Some(new)) = (&state.queued_messages, &prepared.queued)
        && old
            .iter()
            .map(|row| &row.task)
            .ne(new.iter().map(|row| &row.task))
    {
        tx.animated();
        tx.motion_curve(rune::Curve::tween(0.20, rune::Easing::EASE_OUT));
    }
    state.queued_messages = prepared.queued;
    state.supplement_task = prepared.supplement;
    state.follow_up = prepared.follow_up;
    state.background = prepared.background;
    if !state.fixture
        && (state.private_thread != prepared.private_thread
            || state
                .threads
                .iter()
                .map(|t| &t["id"])
                .ne(prepared.threads.iter().map(|t| &t["id"])))
    {
        state.invalidate_chat_shortcuts(&bot);
    }
    state.threads = prepared.threads;
    state.main_pending_approvals = prepared.main_pending_approvals;
    if crate::view::popout::menu_open(state, "composer-model")
        && state.company_conversation_model["policy_revision"]
            != prepared.company_model["policy_revision"]
    {
        let path = state.providers_path(state.model_menu.target.as_deref());
        if state.backend_session.is_some() {
            state.read_chat_models(path, true);
        }
    }
    state.company_conversation_model = prepared.company_model;
    state.private_thread = prepared.private_thread;
    state.virtual_browser = prepared.virtual_browser;
    crate::view::panels::screen::sync_virtual_browser_metadata(state);
    let was_running = state.running;
    state.older = prepared.older;
    state.running = prepared.running;
    let ctx_path = crate::view::dev_context_path(&bot, thread.as_deref());
    let latest_compact = state
        .messages
        .iter()
        .rev()
        .find(|m| m["origin"] == "compact" && m["running"] != true)
        .map(|m| m["id"].to_string());
    let compact_changed = match (&latest_compact, state.last_seen_compact.get(&ctx_path)) {
        (Some(id), Some(prev)) => id != prev,
        (Some(_), None) => true,
        (None, Some(_)) => true,
        (None, None) => false,
    };
    if compact_changed {
        match latest_compact {
            Some(id) => {
                state.last_seen_compact.insert(ctx_path.clone(), id);
            }
            None => {
                state.last_seen_compact.remove(&ctx_path);
            }
        }
        state.replies.dev_context_read = None;
    } else if was_running && !state.running {
        state.replies.dev_context_read = None;
    }
    // A finished run may have spent past the budget (`poll_budget`).
    if was_running && !state.running {
        state.budget_reads.0 = 2;
    }
    let compact_notice = crate::theme::tr("正在压缩上下文…");
    let compact_settled = match state.pending_compact_task.as_deref() {
        Some(task_id) => state
            .messages
            .iter()
            .any(|m| m["task_id"] == task_id && m["running"] != true),
        None => compact_changed || (was_running && !state.running),
    };
    if !state.compact_running() && (compact_settled || (was_running && !state.running)) {
        state.pending_compact_task = None;
        if state.notice.as_deref() == Some(compact_notice.as_str()) {
            state.notice = None;
        }
    }
    if let Some(pending) = state.pending.get_mut(&bot) {
        pending.retain(|id| !state.threads.iter().any(|t| t["id"] == id.as_str()));
    }
    let search_entry = state.search.location.as_ref().and_then(|loc| {
        prepared
            .entry_tasks
            .get(&loc.entry_id)
            .map(|task| json!({ "id": loc.entry_id, "task_id": task }))
    });
    crate::view::sync_side_reads(state);
    crate::view::sidebar::review::land(state, tx);
    changed | search::after_chat(state, search_entry.as_slice(), tx)
}

/// Fallback unread boundary when opening an unread Bot for the first time in a session (no prior
/// client-side `last_read_entries` cursor): places the divider right before the unread assistant
/// reply following the latest user message, or before the final assistant reply when earlier
/// messages exist.
fn unread_fallback_after(messages: &[Value]) -> Option<i64> {
    let last_assistant = messages.iter().rposition(|m| m["role"] == "assistant")?;
    messages[..last_assistant]
        .iter()
        .rev()
        .find(|m| m["role"] == "user")
        .and_then(crate::model::message_entry_id)
        .or_else(|| {
            messages[..last_assistant]
                .iter()
                .rev()
                .filter(|m| m["role"] != "changes")
                .find_map(crate::model::message_entry_id)
        })
}

pub(crate) fn apply_chat_models(
    state: &mut State,
    session: u32,
    path: String,
    read: u64,
    value: Result<Value, String>,
) -> bool {
    if state.backend_session != Some(session)
        || !matches!(state.chat_model_reads.get(&path),
            Some(CatalogueRead::Pending { read: expected, .. }) if *expected == read)
    {
        return false;
    }
    match value {
        Ok(value) => {
            state.chat_model_reads.remove(&path);
            state.panel_cache.insert(path, value);
        }
        Err(error) => {
            if state.providers_path(state.model_menu.target.as_deref()) == path {
                state.model_menu.asked = None;
            }
            state
                .chat_model_reads
                .insert(path, CatalogueRead::Failed(error));
        }
    }
    true
}

pub(crate) fn apply_connector_widget_read(
    state: &mut State,
    session: u32,
    path: String,
    value: Result<Value, String>,
) -> bool {
    if state.backend_session != Some(session) {
        return false;
    }
    crate::view::connector_widget::answer(state, path, value);
    true
}

fn apply_displayed_panel(
    state: &mut State,
    path: String,
    value: Result<Value, String>,
    tx: &mut Tx,
) -> bool {
    use crate::model::USAGE_LIMITS;
    use crate::view::panels::{OWNED_TEAMS, OWNED_TEAMS_PAGE, active_page};

    // Background reads normally snap. Animate a visible meter refresh or a
    // node list arriving inside an open drawer, never a stale reply.
    let animate = !state.motion.reduced_motion()
        && value.as_ref().is_ok_and(|next| match path.as_str() {
            USAGE_TODAY if state.usage_shown() => state
                .panel_cache
                .get(&path)
                .and_then(|old| old["bots"].as_array())
                .zip(next["bots"].as_array())
                .is_some_and(|(old, new)| {
                    old.iter()
                        .map(|bot| (&bot["id"], &bot["tokens"]))
                        .ne(new.iter().map(|bot| (&bot["id"], &bot["tokens"])))
                }),
            USAGE_LIMITS if state.usage_shown() => state
                .panel_cache
                .get(&path)
                .is_some_and(|old| old["groups"] != next["groups"]),
            OWNED_TEAMS if matches!(active_page(state), Some(OWNED_TEAMS_PAGE | "team")) => state
                .panel_cache
                .get(&path)
                .is_some_and(|old| old["seats"] != next["seats"]),
            _ => {
                crate::view::panels::reads_owned_team_nodes(&path)
                    && next["nodes"].is_array()
                    && !state.panel_cache.contains_key(&path)
            }
        });
    let changed = apply_panel(state, path, value);
    if animate && changed {
        tx.animated();
        tx.motion_curve(rune::Curve::tween(0.22, rune::Easing::EASE_OUT));
    }
    changed
}

pub fn apply_panel(state: &mut State, path: String, value: Result<Value, String>) -> bool {
    if path == "/settings" {
        state.settings_pending = false;
    }
    if quick_action::reads(&path) {
        return quick_action::received(state, &path, value);
    }
    if crate::view::bot_details::preview::reads(&path) {
        crate::view::bot_details::preview::answered(state, path, value);
        return true;
    }
    if path == crate::view::connector_widget::TEAM_SETTINGS {
        crate::view::connector_widget::saved_team_settings(state, value);
        return true;
    }
    if crate::view::vault::replies(&path) {
        return crate::view::vault::answered(state, &path, value);
    }
    if let Some(handled) = state.with_runtime(|rt, s| rt.filter_panel_reply(s, &path, &value)) {
        return handled;
    }
    if path == WAITING {
        // A failed read keeps the cards (the server still refuses a decided action) and
        // is asked again later, each time after twice the wait, up to a minute.
        let Ok(value) = value else {
            let failed = state.waiting_retry.map_or(0, |(_, failed)| failed) + 1;
            state.waiting_retry = Some((Instant::now() + waiting_wait(failed), failed));
            return false;
        };
        let mut next = crate::presentation::waiting_questions(&value["questions"]);
        next.extend(crate::presentation::waiting(&value["actions"]));
        if state.waiting != next {
            state.waiting_batch_confirm = None;
        }
        state.waiting = next;
        crate::view::sidebar::review::reconcile(state);
        state.waiting_retry = None;
        return true;
    }
    if path == USAGE_TODAY {
        if state.usage_shown() {
            state.usage.today_stopped = false;
            state.usage.next_today = Some(Instant::now() + Duration::from_secs(5));
        } else {
            state.usage.today_stopped = true;
            state.usage.next_today = None;
        }
    }
    if let Some(handled) = apply_panel_usage(state, &path, &value) {
        return handled;
    }
    if crate::model::development_readiness_read(&path)
        || crate::view::panels::routines::reads_bot_routines(&path)
    {
        state.bot_details.reading.remove(&path);
    }
    let scope_read = path == crate::view::panels::TEAM_ORG
        && (state.bot_details.reading.remove(&path)
            || (value.is_ok() && state.bot_details.errors.contains_key(&path)));
    if scope_read
        || path.starts_with("/skills?bot=")
        || crate::model::team_connectors_read(&path)
        || crate::model::team_deployment_read(&path)
        || crate::model::development_readiness_read(&path)
        || crate::view::panels::routines::reads_bot_routines(&path)
    {
        match &value {
            Ok(_) => state.bot_details.errors.remove(&path),
            Err(error) => {
                state.panel_cache.remove(&path);
                state.bot_details.errors.insert(path, error.clone());
                return true;
            }
        };
    }
    let page = crate::view::panels::active_page(state);
    let active = panel_accepts(page, &path)
        && (page != Some("providers")
            || !path.starts_with("/providers")
            || path == state.providers_page());
    if crate::model::is_providers_read(&path) {
        // A partial settings reply cannot replace the model picker's last complete
        // catalogue, invalidate a login form, or follow the user to another node.
        let preview = crate::model::providers_preview_path(&path, 0);
        match value {
            Ok(partial) if crate::model::providers_checking(&partial) > 0 => {
                if !active || page != Some("providers") {
                    return false;
                }
                state.panel_cache.insert(preview, partial);
                return true;
            }
            _ => state.panel_cache.remove(&preview),
        };
    }
    state.with_runtime(|rt, s| rt.apply_panel_reply(s, &path, value, active))
}

fn apply_panel_usage(state: &mut State, path: &str, value: &Result<Value, String>) -> Option<bool> {
    if let Some((days, _, _)) = USAGE_RANGES.iter().find(|(_, _, route)| *route == path) {
        if state.usage.days != *days {
            return Some(false);
        }
        // Even unread, the request is over, so reopening the page asks again.
        state.usage.pending = false;
        if !state.usage_shown() {
            state.usage.report_stale = true;
            return Some(false);
        }
        match value {
            Ok(report) if report["days"] == *days && report["totals"].is_object() => {
                state.usage.report_stale = false;
                state.usage.next_scan = (report["scanning"] == true)
                    .then(|| Instant::now() + Duration::from_millis(1500));
                state.usage.report = report.clone();
                state.usage.error = None;
            }
            Ok(_) => state.usage.error = Some("无法读取用量报告。".into()),
            Err(error) => state.usage.error = Some(error.clone()),
        }
        return Some(true);
    }
    if path == USAGE_STORAGE {
        state.usage.storage_pending = false;
        match value {
            Ok(report) => {
                state.usage.storage_error = None;
                state.panel_cache.insert(path.to_owned(), report.clone());
            }
            Err(error) => state.usage.storage_error = Some(error.clone()),
        }
        return Some(true);
    }
    if path == USAGE_BUDGET {
        // Read in the background after a run (`poll_budget`): a failure stays quiet.
        let Ok(budget) = value else {
            return Some(false);
        };
        // Known limit: a read sent just before a save on the usage card can answer after the save
        // and put the old limits back until the next read, as a `/usage?days=N` reply can. When
        // there were none, run ends stop reading the budget until the usage page reads it again.
        state.panel_cache.insert(path.to_owned(), budget.clone());
        if state.usage.report.is_object() {
            state.usage.report["budget"] = budget.clone();
        }
        remind_budget(state, budget, chrono::Local::now().date_naive());
        return Some(true);
    }
    None
}

/// A budget alert above the one already shown today becomes the notice, in the usage page's words.
fn remind_budget(state: &mut State, budget: &Value, today: chrono::NaiveDate) {
    let (level, words) = match budget["alert"].as_str() {
        Some("exceeded") => (2, "已超出设定的花费预算"),
        Some("warning") => (1, "已接近设定的花费预算"),
        _ => return,
    };
    if state
        .budget_alert
        .is_some_and(|(day, shown)| day == today && shown >= level)
    {
        return;
    }
    state.budget_alert = Some((today, level));
    state.notice = Some(crate::theme::tr(words));
}

/// What every page's answer gets: its place in the cache, or a page's own way to say it failed.
pub fn apply_panel_default(
    state: &mut State,
    path: &str,
    reply: Result<Value, String>,
    active: bool,
) -> crate::hooks::PanelDefaultOutcome {
    use crate::hooks::PanelDefaultOutcome;

    match reply {
        Ok(value) => {
            if crate::model::is_providers_read(path) {
                let old = state.panel_cache.get(path).unwrap_or(&Value::Null);
                let node = path.strip_prefix("/providers?computer=");
                if node.is_some() && path == state.providers_page() {
                    retain_login_input(&mut state.edits, old, &value);
                }
                if old["providers"] != value["providers"]
                    || old["choices"] != value["choices"]
                    || old["machine_cli_subscriptions"] != value["machine_cli_subscriptions"]
                {
                    refresh_provider_catalogues(state, node, path);
                }
            }
            if crate::view::space::page::memory_restore_answered(state, path, &Ok(value.clone())) {
                return PanelDefaultOutcome::Handled(true);
            }
            crate::view::market::sheet::answered(state, path);
            let github_ci = crate::view::github_ci_read(path);
            if crate::view::panels::routines::reads_runs(path) {
                state.routines.runs_errors.remove(path);
            }
            if path == crate::view::panels::storage::BACKUPS {
                state.backup_error = None;
            }
            if path == crate::view::panels::connections::TEAM {
                crate::view::connector_widget::catalog_changed(state, true, &value);
            }
            state.panel_cache.insert(path.to_owned(), value);
            if path == "/computers"
                && state.usage_edge_computer.as_ref().is_some_and(|id| {
                    !state
                        .online_desktops()
                        .iter()
                        .any(|(online, _)| online == id)
                })
            {
                state.usage_edge_computer = None;
            }
            if github_ci {
                crate::view::changes::ci_answered(state, path, Instant::now());
            }
            PanelDefaultOutcome::CachedOk
        }
        Err(error) => {
            if crate::view::space::page::memory_restore_answered(state, path, &Err(error.clone())) {
                return PanelDefaultOutcome::Handled(true);
            }
            if path == crate::view::panels::storage::BACKUPS {
                state.backup_error = Some(error);
                return PanelDefaultOutcome::Handled(true);
            }
            if path.starts_with("/memory/history?") || path.starts_with("/usage/limits?computer=") {
                state
                    .panel_cache
                    .insert(path.to_owned(), json!({"error": error}));
                return PanelDefaultOutcome::Handled(true);
            }
            if crate::model::is_dev_context_read(path) {
                let removed = state
                    .panel_cache
                    .remove(path)
                    .is_some_and(|old| !old.is_null());
                return PanelDefaultOutcome::Handled(removed);
            }
            if crate::view::bot_exchange::keeps(state, path) {
                return PanelDefaultOutcome::Handled(true);
            }
            if crate::view::github_ci_read(path) || crate::model::dev_workbench_read(path) {
                let github_ci = crate::view::github_ci_read(path);
                state
                    .panel_cache
                    .insert(path.to_owned(), json!({"error": error}));
                if github_ci {
                    crate::view::changes::ci_answered(state, path, Instant::now());
                }
                return PanelDefaultOutcome::Handled(true);
            }
            if crate::view::panels::routines::reads_runs(path) {
                state.panel_cache.remove(path);
                state.routines.runs_errors.insert(path.to_owned(), error);
                return PanelDefaultOutcome::Handled(true);
            }
            if path == crate::view::panels::providers::TEAM_SYNC_NODES
                || crate::model::reads_chat_shortcuts(path)
            {
                let removed = state
                    .panel_cache
                    .remove(path)
                    .is_some_and(|old| !old.is_null());
                return PanelDefaultOutcome::Handled(removed);
            }
            if crate::model::is_providers_read(path) {
                let removed = state.panel_cache.remove(path).is_some();
                if !active {
                    return PanelDefaultOutcome::Handled(removed);
                }
            }
            PanelDefaultOutcome::UnhandledErr {
                error,
                surface_by_default: active
                    || crate::view::space::access::showing(state, path)
                    || crate::view::market::sheet::reads(state, path),
            }
        }
    }
}

fn apply_sent(
    state: &mut State,
    key: String,
    sent: String,
    attachment_ids: Vec<String>,
    snapshot: crate::composition::SendSnapshot,
) -> bool {
    let cleared_optimistically = state
        .pending_send
        .as_ref()
        .is_some_and(|p| p.key == key && p.sent == sent);
    if cleared_optimistically {
        state.pending_send = None;
    }
    state.composition.sent(&snapshot);
    if let Some(files) = state.draft_attachments.get_mut(&key) {
        files.retain(|file| {
            !file["id"]
                .as_str()
                .is_some_and(|id| attachment_ids.iter().any(|sent| sent == id))
        });
    }
    *state.attachment_revisions.entry(key.clone()).or_default() += 1;
    // Its repositories went at once as well: those on the composer now are the next message's.
    if cleared_optimistically {
        return true;
    }
    if let Some(repos) = state.draft_repositories.get_mut(&key) {
        repos.retain(|repo| {
            let link = format!("https://github.com/{repo}");
            !snapshot.original_text.lines().any(|line| line == link)
        });
    }
    let current = state.draft_key() == key;
    let now = if current {
        state.composer.text.as_str()
    } else {
        state.drafts.get(&key).map_or("", String::as_str)
    };
    let mut remaining = now.strip_prefix(&sent).unwrap_or(now).to_owned();
    let removed = now.len() - remaining.len();
    remaining = crate::model::words_ahead(&remaining, &state.close_sent_edit(&snapshot));
    if current && state.composer.text != remaining {
        // Repeated text makes a generic diff ambiguous. Only the sent prefix was removed.
        let editor = &mut state.composer;
        let (anchor, focus) = if editor.text.len() == removed {
            (remaining.len(), remaining.len())
        } else {
            (
                editor.anchor.saturating_sub(removed),
                editor.focus.saturating_sub(removed),
            )
        };
        editor.amend_text(remaining.clone());
        editor.set_selection(anchor, focus);
        editor.clear_history();
    }
    state.drafts.insert(key, remaining);
    // The worker never automatically retries a write; the same signature keeps its ID.
    true
}

fn apply_unsent(
    state: &mut State,
    scope: crate::composition::Scope,
    text: String,
    references: crate::composition::References,
) -> bool {
    if state
        .pending_send
        .as_ref()
        .is_some_and(|p| p.snapshot.scope == scope)
    {
        return state.rollback_pending_send(true);
    }
    let at = scope.conversation;
    if state
        .editing_turn
        .as_ref()
        .is_some_and(|edit| edit.conversation == at)
    {
        // The message being edited is gone. Its edited words are still in the composer, and may
        // be the ones that come back.
        let typed = state.typed_in_edit().map(str::to_owned);
        state.leave_edit_turn();
        if typed.as_deref() == Some(text.as_str()) {
            return true;
        }
    }
    state.lend_references(&at, references);
    state.append_draft(&at, &text)
}

fn apply_turn_forgot(state: &mut State, scope: crate::composition::Scope, task: String) -> bool {
    if state.backend_session.or(state.fixture.then_some(0)) != Some(scope.session) {
        return false;
    }
    state.invalidate_chat_shortcuts(&scope.conversation.bot);
    state.invalidate_dev_context(&scope.conversation.bot);
    if state.composition_scope().as_ref() != Some(&scope) {
        return state.chat_side && state.selected.as_deref() == Some(&scope.conversation.bot);
    }
    let removed = state
        .messages
        .iter()
        .filter(|message| message["task_id"] == task)
        .flat_map(presentation::entry_ids)
        .collect::<HashSet<_>>();
    let before = state.messages.len();
    state.messages.retain(|message| message["task_id"] != task);
    if before != state.messages.len() {
        state.message_keys_revision = state.message_keys_revision.wrapping_add(1);
        state.sync_message_keys();
        state.chat_ui_fingerprint = None;
    }
    let reactions_before = state.reactions.len();
    state.reactions.retain(|reaction| {
        !reaction["entry"]
            .as_i64()
            .is_some_and(|entry| removed.contains(&entry))
    });
    if reactions_before != state.reactions.len() {
        state.chat_ui_fingerprint = None;
    }
    state.retry_sources.retain(|key, snapshot| {
        key != &task
            && !snapshot
                .source_entry
                .is_some_and(|entry| removed.contains(&entry))
    });
    true
}

fn apply_drafts(
    state: &mut State,
    scope: AttachmentScope,
    revision: u64,
    read: u64,
    reply: Result<Vec<Value>, String>,
) -> bool {
    if state.backend_session != Some(scope.session)
        || state.attachment_reads.get(&scope.key) != Some(&read)
    {
        return false;
    }
    let dropped = state.pending_drop.take_if(|(target, _)| *target == scope);
    match reply {
        Ok(files) => {
            if state
                .attachment_revisions
                .get(&scope.key)
                .copied()
                .unwrap_or(0)
                == revision
            {
                // This is the complete server list for the conversation. A missing item
                // was removed or sent elsewhere. Local mutations bump the revision above.
                let visible = if let Some(edit) = state.editing_turn.as_ref().filter(|edit| {
                    crate::model::conversation_draft_key(&edit.conversation) == scope.key
                }) {
                    files
                        .into_iter()
                        .filter(|f| {
                            !f["id"].as_str().is_some_and(|id| {
                                edit.saved_attachments
                                    .iter()
                                    .any(|saved| saved["id"].as_str() == Some(id))
                            })
                        })
                        .collect()
                } else {
                    files
                };
                state.draft_attachments.insert(scope.key.clone(), visible);
            }
            state.attachment_ready.insert(scope.key.clone());
            state.attachment_errors.remove(&scope.key);
            if let Some((_, item)) = dropped
                && state.attachment_scope().as_ref() == Some(&scope)
            {
                item.add(state);
            }
        }
        Err(error) => {
            state.attachment_ready.remove(&scope.key);
            state.attachment_errors.insert(scope.key, error);
        }
    }
    true
}

fn apply_uploaded(
    state: &mut State,
    mut scope: AttachmentScope,
    key: String,
    reply: Result<Value, String>,
) -> bool {
    if state.backend_session != Some(scope.session) {
        return false;
    }
    if state.unwanted_uploads.remove(&key) {
        if let Ok(file) = &reply
            && let Some(id) = file["id"].as_str()
        {
            let id = id.to_owned();
            state.dispatch(Action::RemoveAttachment { scope, id });
        }
        return false;
    }
    if let Some(pending) = state.uploads.get_mut(&scope.key) {
        pending.retain(|file| file.key != key);
    }
    // The open conversation may have lost its name since (`drop_own_thread_name`).
    if scope.thread.is_some()
        && scope.thread == state.private_thread
        && state.draft_key() == scope.bot
    {
        scope.thread = None;
        scope.key.clone_from(&scope.bot);
    }
    let uploaded = reply.is_ok();
    match reply {
        Ok(file) => {
            let files = state
                .draft_attachments
                .entry(scope.key.clone())
                .or_default();
            if let Some(existing) = files.iter_mut().find(|draft| draft["id"] == file["id"]) {
                *existing = file;
            } else {
                files.push(file);
            }
            *state
                .attachment_revisions
                .entry(scope.key.clone())
                .or_default() += 1;
            state.attachment_errors.remove(&scope.key);
        }
        Err(error) => {
            state
                .attachment_errors
                .insert(scope.key.clone(), error.clone());
            if state.draft_key() == scope.key {
                state.error = Some(error);
            }
        }
    }
    // A message too long for words is in its file now: a line pointing there goes instead.
    if let Some((_, origin)) = state
        .long_send
        .get(&scope.key)
        .is_some_and(|(long, _)| *long == key)
        .then(|| state.long_send.remove(&scope.key))
        .flatten()
        && uploaded
    {
        let line = genmubot_client_core::i18n::t(
            "内容太长，全文放在附件 {0} 里，请看附件。",
            &[crate::model::LONG_MESSAGE_FILE],
        );
        if state.attachment_scope().as_ref() == Some(&scope) {
            state.composer = rune::TextEdit::new(line);
            state.composer_edited();
            state.send_with(origin);
        } else {
            // Its conversation was left meanwhile: the line waits there with the file,
            // for Send, rather than the words going up a second time.
            state.drafts.insert(scope.key.clone(), line);
        }
    }
    true
}

fn apply_attachment_removed(
    state: &mut State,
    scope: AttachmentScope,
    id: String,
    reply: Result<Value, String>,
) -> bool {
    if state.backend_session != Some(scope.session) {
        return false;
    }
    if let Some(removing) = state.removing_attachments.get_mut(&scope.key) {
        removing.remove(&id);
    }
    match reply {
        Ok(_) => {
            if let Some(files) = state.draft_attachments.get_mut(&scope.key) {
                files.retain(|file| file["id"] != id);
            }
            *state
                .attachment_revisions
                .entry(scope.key.clone())
                .or_default() += 1;
        }
        Err(error) => {
            state
                .attachment_errors
                .insert(scope.key.clone(), error.clone());
            if state.draft_key() == scope.key {
                state.error = Some(error);
            }
        }
    }
    true
}

pub(crate) fn apply_queued_promoted(state: &mut State, scope: crate::composition::Scope) -> bool {
    if state.backend_session != Some(scope.session) {
        return false;
    }
    if !state.chat_away && state.composition_scope().as_ref() == Some(&scope) {
        state.unread_divider_after = None;
        state.pending_unread_divider = false;
    }
    true
}

pub(crate) fn apply_mail_approval_rejected(
    state: &mut State,
    session: u32,
    island: String,
    draft: crate::mail_operations::DraftData,
) -> bool {
    if state.backend_session != Some(session) {
        return false;
    }
    if state.ready {
        crate::view::mail::take_rejected_letter(state, island, draft);
    } else {
        state.error = Some("后台连接已结束。".into());
    }
    true
}

pub(crate) fn apply_cat_claimed(
    state: &mut State,
    session: u32,
    bot: Value,
    question: Option<String>,
) -> bool {
    if state.backend_session != Some(session) || bot["special"] != "cat" || bot["hidden"] == true {
        return false;
    }
    let Some(id) = bot["id"].as_str().map(str::to_owned) else {
        return false;
    };
    state.characters.arrive(bot.clone());
    if let Some(existing) = state.bots.iter_mut().find(|item| item["id"] == id) {
        *existing = bot;
    } else {
        state.bots.push(bot);
    }
    state.select_bot(id.clone());
    if let Some(question) = question
        && state.selected.as_ref() == Some(&id)
    {
        quick_action::ask(state, &question, None);
    }
    true
}

pub(crate) fn apply_room_saved(state: &mut State, session: u32, room: Value) -> bool {
    if state.backend_session != Some(session) {
        return false;
    }
    let Some(id) = room["id"].as_str().map(str::to_owned) else {
        return false;
    };
    let mut present = false;
    if let Some(bot) = state.bots.iter_mut().find(|bot| bot["id"] == id) {
        if room["members"].is_array() {
            *bot = room;
        } else if let Some(fields) = room.as_object() {
            for (key, value) in fields {
                bot[key] = value.clone();
            }
        }
        present = true;
    } else if room["members"].is_array() {
        state.bots.push(room);
        present = true;
    }
    let mut changed = present;
    if state.panel.as_deref() == Some("room") {
        let is_new = state.room.is_new();
        if present && is_new {
            state.collaboration_filter = None;
            state.folded_groups.remove("room-recent");
        }
        state.room = Default::default();
        state.panel = None;
        if present {
            if is_new {
                crate::view::sidebar::open_row(state, &id);
            } else if state.selected.as_deref() != Some(&id) {
                state.select_bot(id);
            }
        }
        changed = true;
    }
    changed
}

pub(crate) fn apply_company_model_saved(state: &mut State, session: u32, model: Value) -> bool {
    if state.backend_session != Some(session) {
        return false;
    }
    let target_bot = model["bot"].as_str().map(str::to_owned);
    let bot = state.bots.iter_mut().find(|bot| bot["id"] == model["bot"]);
    let shared = bot.as_ref().is_some_and(|bot| bot["team"].is_object());
    if model["thread"].is_null() || shared {
        let Some(bot) = bot else {
            return false;
        };
        if model["available"] == true {
            for field in ["provider", "vendor", "model", "effort", "speed"] {
                bot[field] = model[field].clone();
            }
        }
        if state.company_conversation_model["bot"] == model["bot"]
            && (shared || state.company_conversation_model["overridden"] != true)
        {
            let thread = state.company_conversation_model["thread"].clone();
            let mut synced = model.clone();
            synced["thread"] = thread;
            state.company_conversation_model = synced;
            state.chat_ui_fingerprint = None;
        }
        bot["company_model"] = model;
    } else if model["bot"].as_str() == state.selected.as_deref()
        && model["thread"].as_str() == Some(state.thread.as_deref().unwrap_or_default())
    {
        state.company_conversation_model = model;
        state.chat_ui_fingerprint = None;
    } else {
        return false;
    }
    if let Some(bot_id) = target_bot {
        state.invalidate_dev_context(&bot_id);
    }
    true
}

// An acknowledgement can arrive after the Bot has moved. Older tab replies
// omit the computer, while a null computer explicitly names the primary.
fn same_model_computer(current: &Value, receipt: &Value) -> bool {
    receipt
        .get("computer")
        .is_none_or(|node| *node == current["computer"])
}

pub(crate) fn apply_bot_saved(
    state: &mut State,
    session: u32,
    bot: String,
    value: Value,
    avatar_saved: bool,
) -> bool {
    if state.backend_session != Some(session) || value["id"] != bot {
        return false;
    }
    let mut model_changed = false;
    if let Some(current) = state.bots.iter_mut().find(|current| current["id"] == bot) {
        if same_model_computer(current, &value) {
            let source_changed = model_source_changed(current, &value);
            for key in [
                "provider",
                "vendor",
                "model",
                "effort",
                "speed",
                "can_change_provider",
                "provider_change_blocked_reason",
            ] {
                if let Some(saved) = value.get(key) {
                    if matches!(key, "provider" | "vendor" | "model")
                        && current.get(key) != Some(saved)
                    {
                        model_changed = true;
                    }
                    current[key] = saved.clone();
                }
            }
            if source_changed {
                state.cleared_attempt_bots.push(bot.clone());
                if state.selected.as_deref() == Some(&bot) {
                    for thread in state.threads.iter_mut().filter_map(Value::as_object_mut) {
                        thread.remove("model");
                    }
                    state.chat_ui_fingerprint = None;
                }
            }
        }
        if avatar_saved {
            for key in [
                "avatar_emoji",
                "avatar_shape",
                "avatar_angle",
                "avatar_material",
                "avatar_body",
                "avatar_face",
            ] {
                if let Some(saved) = value.get(key) {
                    current[key] = saved.clone();
                }
            }
        }
    }
    if model_changed {
        state.invalidate_dev_context(&bot);
    }
    if avatar_saved && state.bot_details.bot.as_deref() == Some(&bot) {
        state.bot_details.avatar_editing = false;
    }
    true
}

fn apply_tab_model_saved(
    state: &mut State,
    session: u32,
    bot: String,
    thread: String,
    mut value: Value,
) -> bool {
    if state.backend_session != Some(session)
        || state.selected.as_deref() != Some(&bot)
        || !state
            .bots
            .iter()
            .any(|b| b["id"] == bot && same_model_computer(b, &value))
    {
        return false;
    }
    let model = value["model"].take();
    state.invalidate_dev_context(&bot);
    if let Some(current) = state
        .threads
        .iter_mut()
        .find(|current| current["id"] == thread)
    {
        current["model"] = model;
    } else {
        state
            .threads
            .push(serde_json::json!({"id": thread, "title": "", "model": model}));
    }
    state.chat_ui_fingerprint = None;
    true
}

fn sort_threads(threads: &mut [Value]) {
    threads.sort_by(|a, b| {
        (a["pinned"] != true)
            .cmp(&(b["pinned"] != true))
            .then_with(|| {
                a["created_at"]
                    .as_str()
                    .unwrap_or("")
                    .cmp(b["created_at"].as_str().unwrap_or(""))
            })
    });
}

pub(crate) fn apply_thread_meta_saved(
    state: &mut State,
    session: u32,
    bot: String,
    thread: String,
    value: Value,
) -> bool {
    if state.backend_session != Some(session) {
        return false;
    }
    let update = |entry: &mut Value| {
        for field in ["title", "custom_title", "pinned", "created_at"] {
            if let Some(v) = value.get(field) {
                entry[field] = v.clone();
            }
        }
    };
    if let Some(target_bot) = state.bots.iter_mut().find(|b| b["id"] == bot)
        && let Some(threads) = target_bot["threads"].as_array_mut()
    {
        if let Some(entry) = threads.iter_mut().find(|t| t["id"] == thread) {
            update(entry);
        }
        sort_threads(threads);
    }
    if state.selected.as_deref() == Some(&bot) {
        if let Some(entry) = state.threads.iter_mut().find(|t| t["id"] == thread) {
            update(entry);
        }
        sort_threads(&mut state.threads);
        if state
            .thread_tools
            .as_ref()
            .is_some_and(|tools| tools.id == thread)
        {
            state.thread_tools = None;
        }
        state.chat_ui_fingerprint = None;
    }
    true
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_provider_saved_with_notice(
    state: &mut State,
    session: u32,
    id: String,
    operation: String,
    another_installation: bool,
    new_vendor: bool,
    computer: Option<String>,
    code_job: Option<String>,
) -> bool {
    if state.backend_session != Some(session) {
        return false;
    }
    if another_installation && state.providers_computer == computer {
        state.notice = Some(crate::theme::tr(
            "已卸载当前版本。这台电脑上还有另一份 CLI。",
        ));
    }
    if matches!(
        operation.as_str(),
        "choices" | "vendor-save" | "vendor-delete" | "sync-key" | "logout" | "uninstall"
    ) {
        let settings = crate::model::providers_on(computer.as_deref());
        refresh_provider_catalogues(state, computer.as_deref(), &settings);
        // Only the visible computer has a follow-up read. A later visit to a
        // different target must not render its pre-save credentials or choices.
        if state.providers_computer != computer
            || crate::view::panels::active_page(state) != Some("providers")
        {
            state.panel_cache.remove(&settings);
            state
                .panel_cache
                .remove(&crate::model::providers_preview_path(&settings, 0));
        }
    }
    if operation == "sync-key" {
        state.edits.insert(
            format!("vendor-sync-done-{id}"),
            TextEdit::new(computer.as_deref().unwrap_or_default()),
        );
    } else if state.providers_computer == computer {
        if operation == "code" {
            if let Some(job) = code_job {
                provider_actions::code_saved(state, &id, &job);
            }
        } else {
            provider_actions::apply_saved(state, &id, &operation, new_vendor);
        }
    }
    true
}

pub(crate) fn apply_thread_closed(
    state: &mut State,
    session: u32,
    target: crate::composition::Conversation,
) -> bool {
    if state.backend_session != Some(session) {
        return false;
    }
    if state
        .closing_thread
        .as_ref()
        .is_some_and(|scope| scope.session == session && scope.conversation == target)
    {
        state.closing_thread = None;
        if state.panel.as_deref() == Some(crate::view::CLOSE_THREAD_PANEL) {
            state.panel = None;
        }
    }
    let key = target.key();
    state.composition.close(&target);
    let model_target = ModelTarget {
        bot: target.bot.clone(),
        thread: Some(target.thread.clone()),
    };
    state.model_changes.remove(&model_target);
    state.pending_composer_speeds.remove(&model_target);
    state.draft_attachments.remove(&key);
    state.uploads.remove(&key);
    state.long_send.remove(&key);
    state.attachment_ready.remove(&key);
    state.attachment_errors.remove(&key);
    state.removing_attachments.remove(&key);
    state.attachment_reads.remove(&key);
    *state.attachment_revisions.entry(key.clone()).or_default() += 1;
    if let Some(target_bot) = state.bots.iter_mut().find(|b| b["id"] == target.bot)
        && let Some(threads) = target_bot["threads"].as_array_mut()
    {
        threads.retain(|tab| tab["id"] != target.thread);
    }
    if state.thread_of.get(&target.bot) == Some(&target.thread) {
        state.thread_of.remove(&target.bot);
    }
    if state.selected.as_deref() == Some(target.bot.as_str()) {
        state.threads.retain(|tab| tab["id"] != target.thread);
        if state
            .thread_tools
            .as_ref()
            .is_some_and(|tools| tools.id == target.thread)
        {
            state.thread_tools = None;
        }
        if state.thread.as_deref() == Some(target.thread.as_str()) {
            state.select_thread(None);
        }
        state.chat_ui_fingerprint = None;
    }
    state.drafts.remove(&key);
    state.invalidate_chat_shortcuts(&target.bot);
    if let Some(pending) = state.pending.get_mut(&target.bot) {
        pending.retain(|id| id != &target.thread);
    }
    true
}

/// Where things stand and how they look: sizes, panes, bookmarks, cards and folds.
fn apply_layout(state: &mut State, value: &Value) {
    let mut shared = genmubot_client_core::workbench_preferences(&saved(&State::default()));
    if let (Some(shared), Some(values)) = (
        shared.as_object_mut(),
        genmubot_client_core::workbench_preferences(value).as_object(),
    ) {
        shared.extend(values.clone());
    }
    apply_shared_preferences(state, &shared);
    state.island_dock.restore_layouts(&value["dockLayouts"]);
    state.island_dock.glance.restore(&value["shelfPreferences"]);
    state.replies = crate::view::widget::Replies::restore(&value["replyCards"]);
    state.island_dock.restore_windows(&value["desktopWidgets"]);
    state.island_dock.companions.restore(&value["desktopBots"]);
    state.selection_bar = match value["selectionBar"].as_array() {
        Some(picks) => crate::view::selection_bar::one_ask(
            picks
                .iter()
                .filter_map(Value::as_str)
                .filter(|id| id.len() <= 200)
                .map(str::to_owned)
                .take(20)
                .collect(),
        ),
        None => crate::view::selection_bar::defaults(),
    };
    // A new name: every device kept `usageWide` false while narrow was the default.
    state.usage.wide = value["usageNarrow"] != true;
    state.routines.filter =
        serde_json::from_value(value["routineFilter"].clone()).unwrap_or_default();
    state.folded_groups = value
        .list("foldedGroups")
        .iter()
        .filter_map(Value::as_nonempty_str)
        .filter(|id| id.len() <= 200)
        .take(200)
        .map(str::to_owned)
        .collect();
}

fn apply_preferences(state: &mut State, session: u32, value: Value) -> bool {
    // poll already validated this session and handled any change of workbench or server.
    // Bind restored mail before the first poll can mistake it for an old session.
    let new_mail_session = state.mail.set_session(session);
    state.mail.restore_drafts(&value["mailDrafts"]);
    state.mail.restore_cache(&value["mailCache"]);
    if new_mail_session {
        state.mail.refresh();
    }
    state.model_history = value
        .list("modelHistory")
        .iter()
        .take(crate::composition::models::HISTORY_LIMIT)
        .filter_map(|entry| serde_json::from_value(entry.clone()).ok())
        .collect();
    state.selection_explicitly_cleared = value["selectionCleared"] == true;
    apply_layout(state, &value);
    state.drafts = value["drafts"]
        .as_object()
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.into())))
                .collect()
        })
        .unwrap_or_default();
    state.pending = value["pending"]
        .as_object()
        .map(|m| {
            m.iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        v.as_list()
                            .iter()
                            .filter_map(|id| id.as_str().map(str::to_owned))
                            .take(20)
                            .collect(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    restore_owner_bar(state, &value["ownerBar"]);
    if let Some(hidden) = value.get("usageEdgeHidden") {
        restore_usage_edge_hidden(state, hidden);
    }
    state.thread_of = value["threadOf"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(bot, value)| {
            let thread = value.as_str()?;
            (!thread.is_empty()
                && thread.len() <= 64
                && thread
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-'))
            .then(|| (bot.clone(), thread.to_owned()))
        })
        .collect();
    let previous_selection = state
        .snapshot_preview
        .then(|| (state.selected.clone(), state.thread.clone()));
    state.selected = None;
    state.help_return = None;
    state.thread = None;
    if !state.selection_explicitly_cleared
        && let Some(id) = value["selected"].as_str()
    {
        state.selected = Some(id.into());
        state.thread = state.thread_of.get(id).cloned();
        let view = state.begin_chat_view();
        state.dispatch(Action::SelectBot(id.into(), state.thread.clone(), view));
    }
    if let Some((prev_selected, prev_thread)) = previous_selection
        && (state.selected != prev_selected || state.thread != prev_thread)
    {
        state.clear_messages();
        state.threads.clear();
    }
    let draft = state.drafts.get(&state.draft_key());
    let draft = draft.map_or("", String::as_str);
    // After a reconnect the draft goes on as it stands, with its caret and the keyboard.
    if state.composer.text != draft {
        state.composer = TextEdit::new(draft);
    }
    true
}

/// Clears cross-workbench business state and invalidates cached download handles when switching
/// between owned teams or workbenches.
pub fn reset_for_workbench_switch(state: &mut State) {
    reset_business_state(state);
    crate::desktop::downloads::invalidate();
}

/// Session resets preserve unfinished work until the authenticated owner+primary
/// is known. A different scope must start with no previous account's business data.
fn reset_business_state(state: &mut State) {
    crate::view::panels::storage::clear_transfer(state);
    state.backup_delete_confirm = None;
    state.backup_busy = false;
    state.backup_error = None;
    #[cfg(any(test, target_os = "ios", target_os = "android"))]
    retire_dictation(state);
    state.edits.clear();
    state.mail = Default::default();
    state.composition = Default::default();
    crate::view::bot_details::clear(state);
    state.routines = Default::default();
    crate::view::panels::screen::clear(state);
    state.virtual_browser = None;
    state.chat_side = false;
    state.chat_side_tab = crate::model::ChatSideTab::Overview;
    state.chat_side_width = 0.0;
    state.chat_side_wide_width = 0.0;
    state.chat_side_height = 0.0;
    state.chat_side_drag = None;
    state.chat_side_saved = Default::default();
    state.new_bot_look = Default::default();
    state.bot_menu = Default::default();
    state.model_menu = Default::default();
    state.model_history.clear();
    state.model_changes.clear();
    state.pending_computer_moves.clear();
    state.cleared_attempt_bots.clear();
    state.pending_composer_speeds.clear();
    state.chat_model_reads.clear();
    state.company_conversation_model = Value::Null;
    state.room = Default::default();
    state.collaboration_ui = Default::default();
    state.collaboration_filter = None;
    state.hidden_rooms_open = false;
    state.repositories = Default::default();
    state.island_dock = Default::default();
    state.replies = Default::default();
    state.stage = Default::default();
    state.with_runtime(|rt, s| rt.on_business_reset(s));
    state.content = None;
    state.content_line = None;
    state.content_status = None;
    state.content_link = None;
    state.pending_send = None;
    state.boot = Value::Null;
    state.bots.clear();
    state.waiting.clear();
    state.review = None;
    state.review_done_until = None;
    state.repair = None;
    state.waiting_batch_confirm = None;
    state.waiting_retry = None;
    state.groups.clear();
    state.islands.clear();
    state.selected = None;
    state.help_return = None;
    state.thread = None;
    state.thread_of.clear();
    state.composer = TextEdit::new("");
    state.long_send.clear();
    state.editing_turn = None;
    state.drafts.clear();
    state.last_read_entries.clear();
    state.chat_positions.clear();
    state.collapsed_code.clear();
    state.draft_repositories.clear();
    state.pending.clear();
    state.search = Default::default();
    state.local_chats = Default::default();
    state.usage = Default::default();
    state.space = Default::default();
    state.documents.clear();
    state.opening.clear();
    state.pages.clear();
    state.grid = Default::default();
    crate::view::panels::connections::reset_session(state);
    state.plan_mode.clear();
    state.clear_messages();
    state.threads.clear();
    state.reactions.clear();
    state.retry_sources.clear();
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    crate::desktop::content::invalidate();
    // Preserve the live downloads Api handle that `Event::ContentSession` just installed before
    // `Event::Preferences` calls `reset_business_state`; `apply_session_reset` and
    // `reset_for_workbench_switch` call `downloads::invalidate()` when a session actually ends.
    crate::desktop::downloads::cancel_pending();
    crate::desktop::downloads::clear_thumbs();
    crate::mail_operations::invalidate();
    state.file_picker = None;
    presentation::clear_gmail_preview_cache();
    crate::view::clear_render_caches();
    state.artwork.borrow_mut().clear();
    crate::view::bot_intro::reset(state);
    state.message_menu = None;
    state.context_menu = None;
    state.text_menu = None;
    state.menu_at = None;
    state.menu_over = None;
    state.selection = None;
    state.panel = None;
    state.panel_cache.clear();
    state.replies.recent_read = None;
    state.providers_computer = None;
    state.providers_order.take();
    state.providers_computers_checked = None;
    state.settings_pending = false;
    state.usage_edge_computer = None;
    state.connector_widgets = Default::default();
    state.preview_polls = Default::default();
    state.dev_overview = Default::default();
    state.changes = Default::default();
    state.handoff_in_flight = None;
    state.handoff_is_fork = false;
    state.pending_compact_task = None;
    state.last_seen_compact.clear();
    state.notice = None;
    state.budget_alert = None;
    state.budget_reads = (0, None);
    state.actions.clear();
    state.error = None;
}

/// Apply only untouched fields from the primary; an in-flight local edit keeps its value.
fn shared_preference_changes(current: &Value, expected: &Value, remote: &Value) -> Value {
    let mut changes = serde_json::Map::new();
    for (key, value) in genmubot_client_core::workbench_preferences(remote)
        .as_object()
        .unwrap()
    {
        if current
            .get(key)
            .zip(expected.get(key))
            .is_some_and(|(current, expected)| {
                genmubot_client_core::workbench_preference_equal(current, expected)
            })
            && current.get(key).is_none_or(|current| {
                !genmubot_client_core::workbench_preference_equal(current, value)
            })
            && !(key == "theme" && current["themeMode"] == "system")
        {
            changes.insert(key.clone(), value.clone());
        }
    }
    Value::Object(changes)
}

/// Which of the avatar menu's pages are keys on the bar is this device's own choice: a phone
/// has no bar, and a key the primary hands every device would stop an older app connecting.
pub(crate) fn restore_owner_bar(state: &mut State, saved: &Value) {
    state.owner_bar = match saved.as_array() {
        Some(pages) => pages
            .iter()
            .filter_map(Value::as_str)
            .filter(|id| crate::view::OWNER_ENTRIES.iter().any(|e| e.0 == *id))
            .map(str::to_owned)
            .collect(),
        None => State::default().owner_bar,
    };
}

pub(crate) fn restore_usage_edge_hidden(state: &mut State, saved: &Value) {
    let mut hidden = Vec::new();
    if let Some(entries) = saved.as_array() {
        for entry in entries.iter().filter_map(Value::as_str) {
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            let entry = &crate::desktop::edge::saved_key(entry);
            if !entry.is_empty()
                && entry.len() <= 120
                && !entry.chars().any(char::is_control)
                && !hidden.iter().any(|existing| existing == entry)
            {
                hidden.push(entry.to_owned());
                if hidden.len() >= 64 {
                    break;
                }
            }
        }
    }
    state.usage_edge_hidden = hidden;
}

pub(crate) fn apply_shared_preferences(state: &mut State, value: &Value) {
    if let Some(value) = value.get("composerHeight") {
        state.composer_height = value
            .as_f64()
            .filter(|height| (34.0..=4000.0).contains(height))
            .map(|height| height as f32);
    }
    if value.get("projectUpdateRepos").is_some() {
        state.repositories.chosen =
            crate::view::repositories::restore(&value["projectUpdateRepos"]);
    }
    if let Some(count) = value.get("projectUpdateCount") {
        state.repositories.pr_count = count
            .as_u64()
            .filter(|count| (1..=100).contains(count))
            .map(|count| count as u8);
    }
    if value.get("dockColumns").is_some() {
        state.island_dock.layout.columns =
            crate::view::island_dock::Layout::restore(&value["dockColumns"]).columns;
    }
    if value.get("dockSecondWidth").is_some() || value.get("dockHeights").is_some() {
        let current = saved(state);
        state.island_dock.layout.restore_sizes(
            value
                .get("dockSecondWidth")
                .unwrap_or(&current["dockSecondWidth"]),
            value.get("dockHeights").unwrap_or(&current["dockHeights"]),
        );
    }
    if value.get("dockPanel").is_some() {
        state.island_dock.panel = crate::view::island_dock::PanelBox::restore(&value["dockPanel"]);
    }
    if let Some(order) = value.get("islandOrder") {
        state.island_dock.restore_order(order);
    }
    if let Some(value) = value.get("theme") {
        state.dark = value == "dark";
    }
    if let Some(folder) = value.get("downloadFolder").and_then(Value::as_str) {
        state.download_folder = folder.into();
    }
    if let Some(value) = value.get("developerMode") {
        state.developer = value == "on";
        if !state.developer {
            crate::view::bot_intro::dismiss(state);
        }
    }
    if let Some(value) = value.get("glassMode") {
        state.glass_mode = value.as_str().unwrap_or("flow").into();
    }
    if let Some(value) = value.get("colourTheme") {
        state.colour_theme = value.as_str().unwrap_or("teal").into();
    }
    if let Some(value) = value.get("glassTint") {
        state.glass_tint = value.as_f64().unwrap_or(30.0).clamp(0.0, 100.0) as f32;
    }
    if let Some(value) = value.get("fontSize") {
        state.font_size = value.as_f64().unwrap_or(14.0).clamp(12.0, 18.0) as f32;
    }
    if let Some(value) = value.get("uiSize") {
        state.ui_size = value
            .as_f64()
            .unwrap_or(crate::model::UI_SIZE as f64)
            .clamp(
                crate::model::UI_SIZE_MIN.into(),
                crate::model::UI_SIZE_MAX.into(),
            ) as f32;
    }
    if let Some(value) = value.get("avatarsOwner") {
        state.avatars_owner = value.as_bool().unwrap_or(true);
    }
    if let Some(value) = value.get("avatarsBot") {
        state.avatars_bot = value.as_bool().unwrap_or(true);
    }
    if let Some(value) = value.get("notify") {
        state.notify = value == "on";
    }
    if let Some(value) = value.get("notificationPreview") {
        state.notification_preview = value == true;
    }
    if let Some(value) = value.get("send") {
        state.send_key = value.as_str().unwrap_or("enter").into();
    }
    if let Some(value) = value.get("themeMode") {
        state.theme_mode = value.as_str().unwrap_or("system").into();
    }
    if let Some(language) = value.get("language").and_then(Value::as_str) {
        let next = genmubot_client_core::i18n::language(language);
        let language_changed = state.language != next;
        state.language = next.into();
        genmubot_client_core::i18n::set_language(&state.language);
        if language_changed {
            state.panel_cache.clear();
            crate::view::connector_widget::reread(state);
        }
    }
}

fn panel_accepts(panel: Option<&str>, path: &str) -> bool {
    match panel {
        Some("providers") => crate::model::is_providers_read(path),
        // A team Bot's models are read from the company (`?bot=`); a Bot on another desktop's,
        // from that one (`?computer=`).
        Some("composer-model") => {
            crate::model::is_providers_read(path) || path.starts_with("/providers?bot=")
        }
        Some("settings") => matches!(path, "/settings" | crate::view::panels::ACCOUNT),
        Some("appearance" | "mail") => path == crate::view::panels::ACCOUNT,
        Some("about") => matches!(path, "/settings" | crate::view::panels::ACCOUNT),
        Some(crate::view::panels::storage::PAGE) => {
            matches!(
                path,
                "/settings"
                    | crate::view::panels::storage::PATH
                    | crate::view::panels::storage::BACKUPS
            )
        }
        Some(crate::view::panels::routines::PAGE) => {
            path == crate::view::panels::routines::PATH
                || crate::view::panels::routines::reads_runs(path)
        }
        _ => false,
    }
}

#[cfg(test)]
mod attachment_state_tests;
#[cfg(test)]
mod chat_bug_tests;
#[cfg(test)]
mod composition_state_tests;
#[cfg(test)]
mod settings_bug_tests;
#[cfg(test)]
pub(crate) mod tests;

#[cfg(test)]
pub(crate) fn prepared_fixture(mut body: Value) -> Box<PreparedChat> {
    let mut take = |key: &str| match body.get_mut(key).map(Value::take) {
        Some(Value::Array(values)) => values,
        _ => Vec::new(),
    };
    let entries = take("entries");
    let actions = take("actions");
    let tasks: HashMap<String, Value> = body["tasks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|task| Some((task["id"].as_str()?.to_owned(), task.clone())))
        .collect();
    let older_flag = body["older"] == true;
    let next_cursor = body["next_cursor"].as_i64().unwrap_or(0);
    Box::new(prepare_chat_from_parts(
        &entries,
        actions,
        (!tasks.is_empty()).then_some(&tasks),
        body,
        None,
        older_flag,
        next_cursor,
    ))
}

#[cfg(test)]
mod unread_divider_tests {
    use super::*;

    #[test]
    fn opening_unread_bot_sets_divider_once_and_does_not_retrigger_on_later_polls() {
        let mut state = State {
            ready: true,
            backend_session: Some(1),
            bots: vec![
                json!({"id": "alpha", "name": "Alpha", "unread": true}),
                json!({"id": "beta", "name": "Beta", "unread": false}),
            ],
            ..State::default()
        };
        state.select_bot("alpha".into());
        assert!(state.pending_unread_divider);
        let view = state.chat_view;
        let mut tx = Tx::default();
        let body = json!({
            "bot": {"id": "alpha", "unread": true},
            "entries": [
                {"id": 10, "kind": "user_message", "task_id": "t1", "payload": {"content": "问题一"}},
                {"id": 11, "kind": "task_event", "task_id": "t1", "event": {"kind": "output", "data": {"item": {"type": "agent_message", "text": "回答一"}}}},
                {"id": 12, "kind": "task_event", "task_id": "t1", "event": {"kind": "completed", "data": {}}}
            ],
            "tasks": [{"id": "t1", "status": "completed"}],
            "actions": [],
            "reactions": [],
            "threads": [],
            "next_cursor": 12,
            "team_read": {"tab": "", "cursor": 12, "needed": true}
        });
        assert!(apply_prepared_chat(
            &mut state,
            view,
            "alpha".into(),
            None,
            *prepared_fixture(body.clone()),
            &mut tx
        ));
        assert_eq!(state.unread_divider_after, Some(10));
        assert!(!state.pending_unread_divider);
        assert_eq!(state.last_read_entries.get("alpha"), Some(&11));

        // Clearing the divider (e.g. after sending) must not be undone by a subsequent poll of the same view.
        state.unread_divider_after = None;
        apply_prepared_chat(
            &mut state,
            view,
            "alpha".into(),
            None,
            *prepared_fixture(body),
            &mut tx,
        );
        assert_eq!(state.unread_divider_after, None);

        // Switching to a read Bot clears the divider.
        state.unread_divider_after = Some(10);
        state.select_bot("beta".into());
        assert_eq!(state.unread_divider_after, None);
    }

    #[test]
    fn session_reset_clears_last_read_and_collapsed_code_and_stale_high_cursor_resets() {
        let mut state = State {
            ready: true,
            backend_session: Some(1),
            bots: vec![json!({"id": "alpha", "name": "Alpha", "unread": true})],
            ..State::default()
        };
        state.last_read_entries.insert("alpha".into(), 5000);
        state.collapsed_code.insert("fold:deadbeef".into());

        // Stale high cursor (>= max_entry) must clear unread_divider_after and reset seen to max_entry.
        state.select_bot("alpha".into());
        assert_eq!(state.unread_divider_after, Some(5000));
        let view = state.chat_view;
        let mut tx = Tx::default();
        let body = json!({
            "bot": {"id": "alpha", "unread": true},
            "entries": [
                {"id": 10, "kind": "user_message", "task_id": "t1", "payload": {"content": "新服务消息"}},
                {"id": 20, "kind": "task_event", "task_id": "t1", "event": {"kind": "output", "data": {"item": {"type": "agent_message", "text": "新服务回复"}}}},
                {"id": 21, "kind": "task_event", "task_id": "t1", "event": {"kind": "completed", "data": {}}}
            ],
            "tasks": [{"id": "t1", "status": "completed"}],
            "actions": [],
            "reactions": [],
            "threads": [],
            "next_cursor": 21
        });
        assert!(apply_prepared_chat(
            &mut state,
            view,
            "alpha".into(),
            None,
            *prepared_fixture(body),
            &mut tx
        ));
        assert_eq!(state.unread_divider_after, None);
        assert_eq!(state.last_read_entries.get("alpha"), Some(&20));

        // SessionReset clears both last_read_entries and collapsed_code.
        state.collapsed_code.insert("fold:0123456789abcdef".into());
        assert!(apply(&mut state, Event::SessionReset, &mut tx));
        assert!(state.last_read_entries.is_empty());
        assert!(state.collapsed_code.is_empty());
    }

    #[test]
    fn last_read_entries_prunes_inactive_bots_and_caps_size() {
        let mut state = State {
            ready: true,
            backend_session: Some(1),
            bots: vec![
                json!({"id": "alpha", "name": "Alpha"}),
                json!({"id": "deleted-bot", "name": "Gone", "deleted": true}),
            ],
            selected: Some("alpha".into()),
            ..State::default()
        };
        state.last_read_entries.insert("deleted-bot".into(), 99);
        state.last_read_entries.insert("missing-bot#t1".into(), 88);
        for i in 0..300 {
            state.record_last_read_for(format!("alpha#t{i}"), (i + 1) as i64, false);
        }
        assert!(!state.last_read_entries.contains_key("deleted-bot"));
        assert!(!state.last_read_entries.contains_key("missing-bot#t1"));
        assert!(state.last_read_entries.len() <= State::MAX_LAST_READ_ENTRIES);
        assert_eq!(state.last_read_entries.len(), State::MAX_LAST_READ_ENTRIES);
    }

    #[test]
    fn late_send_receipts_leave_a_reader_and_their_next_draft_in_place() {
        for promoted in [false, true] {
            let (mut state, receive, _events) = super::tests::connected();
            state.settled = true;
            state.bots_loaded = true;
            state
                .bridge
                .as_mut()
                .unwrap()
                .set_preferences_loaded_for_test();
            state.bots = vec![json!({"id":"alpha","name":"Alpha"})];
            state.messages = (1..=60)
                .map(|i| json!({"id": i, "role": "assistant", "text": format!("Reply {i}")}))
                .collect();
            state.composer = rune::TextEdit::new("Next draft");
            state.chat_ui_fingerprint = Some((state.chat_view, 1));
            let mut rt = rune::Runtime::new(
                state,
                crate::view::view,
                (1120., 780.),
                rune::Env::new(false, 1.),
            );
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            assert!(rt.find("chat-scroll").is_some());
            rt.update(|_, tx| tx.scroll_key_to("message-15", -8.));
            for _ in 0..5 {
                rt.frame(0.);
            }
            assert!(rt.state.chat_away);
            let y = rt.presented("message-15").unwrap().0[1];
            rt.update(|s, tx| {
                let scope = s.composition_scope().unwrap();
                if promoted {
                    apply_queued_promoted(s, scope);
                } else {
                    let event = Event::Sent {
                        task_id: None,
                        key: s.draft_key(),
                        sent: "Earlier".into(),
                        attachment_ids: vec![],
                        snapshot: Box::new(s.composition.capture(scope, "Earlier", &[]).unwrap()),
                    };
                    apply(s, event, tx);
                }
            });
            for _ in 0..60 {
                rt.frame(1. / 60.);
            }
            assert!(rt.state.chat_away, "promoted={promoted}");
            assert!((rt.presented("message-15").unwrap().0[1] - y).abs() < 1.);
            assert_eq!(rt.state.composer.text, "Next draft");
            assert!(rt.find("chat-new-below").is_none());
            rt.update(|s, tx| {
                let mut next = *prepared_fixture(json!({"bot":{"id":"alpha"}}));
                next.messages = s.messages.clone();
                next.messages
                    .push(json!({"id":61, "role":"assistant","text":"New answer"}));
                apply_prepared_chat(s, s.chat_view, "alpha".into(), None, next, tx);
            });
            for _ in 0..5 {
                rt.frame(0.);
            }
            assert!(rt.find("chat-new-below").is_some());
            assert_eq!(rt.state.last_read_entries.get("alpha"), Some(&60));
            assert!((rt.presented("message-15").unwrap().0[1] - y).abs() < 1.);
            if promoted {
                let (x, y) = rt.find("chat-new-below").unwrap();
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
            } else {
                rt.update(|s, tx| {
                    s.queue_send();
                    poll(s, 0., tx);
                });
                assert!(
                    receive
                        .try_iter()
                        .any(|command| matches!(command, Command::Send { .. }))
                );
            }
            for _ in 0..90 {
                rt.frame(1. / 60.);
            }
            assert!(!rt.state.chat_away);
            assert!(rt.find("chat-latest").is_none());
            assert_eq!(rt.state.last_read_entries.get("alpha"), Some(&61));
        }
    }

    #[test]
    fn queued_promoted_event_clears_unread_without_polluting_drafts_or_revisions() {
        let mut state = State {
            ready: true,
            backend_session: Some(7),
            bots: vec![json!({"id": "alpha", "name": "Alpha"})],
            selected: Some("alpha".into()),
            composer: rune::TextEdit::new("正在写的草稿"),
            unread_divider_after: Some(10),
            pending_unread_divider: true,
            ..State::default()
        };
        let scope = crate::composition::Scope::new(7, "alpha", None);
        let mut tx = Tx::default();
        assert!(apply(
            &mut state,
            Event::Ui(UiApply::new(move |s, _| apply_queued_promoted(s, scope))),
            &mut tx
        ));
        assert_eq!(state.composer.text, "正在写的草稿");
        assert!(state.drafts.is_empty());
        assert!(state.attachment_revisions.is_empty());
        assert_eq!(state.unread_divider_after, None);
        assert!(!state.pending_unread_divider);
    }
}
