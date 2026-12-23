//! UI-thread ownership of isolated content (files and mail letters). Blocking reads use one
//! bounded worker; window callbacks and layout callbacks never wait for it.
use std::{
    cell::RefCell,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender, TrySendError},
    },
    time::{Duration, Instant},
};

/// Reclaim OS WebView processes (100–300 MB each) quickly once the main window is hidden
/// or minimized to tray/Dock.
const IDLE_DESTROY_HIDDEN: Duration = Duration::from_secs(15);
/// Keep active PDF/mail WebViews alive when another app merely occludes an open window,
/// reclaiming only after an extended background idle so scroll/page position is preserved.
const IDLE_DESTROY_OCCLUDED: Duration = Duration::from_secs(5 * 60);

use crate::{
    content_host::{ContentEvent, ContentHost, Document, Rect},
    documents::{self, Options},
    model::State,
    view::island_dock::Feedback,
};
use genmubot_client_core::Api;
use rune::{Tx, WindowHandle};

pub use crate::content_host::Request;
mod html_assets;

pub(crate) fn receipt_route(id: i64) -> Result<String, String> {
    crate::hooks::default_hooks()
        .decorators()
        .receipt_route(id)
        .ok_or_else(|| "暂不支持预览此附件。".into())
}

struct Active {
    request: Request,
    dark: bool,
    font_size: f32,
    line: Option<(u32, u32)>,
    generation: u64,
    loading: bool,
    host: Option<ContentHost>,
    retired: bool,
}

struct Job {
    generation: u64,
    api: Api,
    path: String,
    name: String,
    asset_base: html_assets::AssetBase,
    options: Options,
}

struct Completed {
    generation: u64,
    document: Result<Document, String>,
    code_preview: bool,
}

struct Worker {
    send: SyncSender<Job>,
    receive: Receiver<Completed>,
    generation: Arc<AtomicU64>,
    running: Arc<AtomicBool>,
}

impl Worker {
    fn start() -> Result<Self, String> {
        let (send, jobs) = mpsc::sync_channel::<Job>(2);
        let (finished, receive) = mpsc::sync_channel(2);
        let generation = Arc::new(AtomicU64::new(0));
        let current = generation.clone();
        let running = Arc::new(AtomicBool::new(false));
        let worker_running = running.clone();
        std::thread::Builder::new()
            .name("genmubot-content-io".into())
            .spawn(move || {
                while let Ok(job) = jobs.recv() {
                    let Job {
                        generation,
                        api,
                        path,
                        name,
                        asset_base,
                        options,
                    } = job;
                    worker_running.store(true, Ordering::SeqCst);
                    if current.load(Ordering::SeqCst) != generation {
                        worker_running.store(false, Ordering::SeqCst);
                        continue;
                    }
                    let mut code_preview = false;
                    let document = api
                        .bytes_limited(&path, 25 * 1024 * 1024)
                        .and_then(|bytes| {
                            if options.line.is_none()
                                && html_assets::is_html_filename(&name)
                                && bytes.len() <= html_assets::MAX_HTML_SOURCE_BYTES
                                && let Ok(source) = std::str::from_utf8(&bytes)
                            {
                                let rendered = match &asset_base {
                                    html_assets::AssetBase::Space { file_path } => {
                                        let min_depth = html_assets::space_min_depth(file_path);
                                        html_assets::inline_html_assets(
                                            source,
                                            file_path,
                                            min_depth,
                                            &mut |resolved| {
                                                let route =
                                                    crate::view::space::file_route(resolved);
                                                api.bytes_limited(&route, 1024 * 1024).ok()
                                            },
                                        )
                                    }
                                    html_assets::AssetBase::Workspace { bot, file_path } => {
                                        html_assets::inline_html_assets(
                                            source,
                                            file_path,
                                            0,
                                            &mut |resolved| {
                                                if !crate::composition::workspace_path(
                                                    resolved, false,
                                                ) {
                                                    return None;
                                                }
                                                let route = super::downloads::workspace_route(
                                                    bot, resolved,
                                                )
                                                .ok()?;
                                                api.bytes_limited(&route, 1024 * 1024).ok()
                                            },
                                        )
                                    }
                                    html_assets::AssetBase::None => source.to_owned(),
                                };
                                if let Ok(page) =
                                    documents::html_file_preview(source, &rendered, &name, options)
                                    && let Ok(doc) = Document::from_code_preview(page)
                                {
                                    code_preview = true;
                                    return Ok(doc);
                                }
                            }
                            documents::page(&name, &bytes, options).and_then(Document::from_local)
                        });
                    let result = Completed {
                        generation,
                        document,
                        code_preview,
                    };
                    worker_running.store(false, Ordering::SeqCst);
                    if current.load(Ordering::Acquire) == generation
                        && finished.send(result).is_err()
                    {
                        break;
                    }
                }
            })
            .map_err(|_| "无法启动内容读取线程。".to_string())?;
        Ok(Self {
            send,
            receive,
            generation,
            running,
        })
    }
}

#[derive(Default)]
struct Manager {
    window: Option<WindowHandle>,
    pending_window: Option<String>,
    api: Option<Api>,
    active: Option<Active>,
    worker: Option<Worker>,
    waiting: Option<Job>,
    next_generation: u64,
    rect: Option<Rect>,
    covered: bool,
    window_hidden: bool,
    window_occluded: bool,
    hidden_since: Option<Instant>,
    look: Option<(bool, f32)>,
    look_dirty: bool,
}

impl Drop for Manager {
    fn drop(&mut self) {
        self.dispose();
    }
}

thread_local! { static MANAGER: RefCell<Manager> = RefCell::new(Manager::default()); }

pub(crate) fn has_active() -> bool {
    MANAGER.with(|slot| {
        let m = slot.borrow();
        m.active.is_some() || m.worker.is_some() || m.waiting.is_some() || m.look_dirty
    })
}

pub(crate) fn file_path(bot: &str, id: &str) -> Result<String, String> {
    fn encoded(value: &str) -> Result<String, String> {
        if value.is_empty()
            || value.len() > 256
            || matches!(value, "." | "..")
            || value
                .chars()
                .any(|c| c.is_control() || matches!(c, '/' | '\\'))
        {
            return Err("文件编号无效。".into());
        }
        let mut result = String::new();
        use std::fmt::Write;
        for byte in value.bytes() {
            if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
                result.push(byte as char);
            } else {
                let _ = write!(result, "%{byte:02X}");
            }
        }
        Ok(result)
    }
    Ok(format!(
        "/bots/{}/attachments/{}/download",
        encoded(bot)?,
        encoded(id)?
    ))
}

impl Manager {
    /// Closing a surface revokes it; true while its worker is still busy.
    fn close_page(&mut self) -> bool {
        if let Some(active) = self.active.as_mut() {
            if let Some(mut host) = active.host.take() {
                host.invalidate();
            }
            active.retired = true;
        }
        if self.active.is_some() || self.waiting.is_some() {
            self.dispose();
        }
        self.worker
            .as_ref()
            .is_some_and(|worker| worker.running.load(Ordering::SeqCst))
    }

    fn dispose(&mut self) {
        if let Some(host) = self.active.take().and_then(|active| active.host).as_mut() {
            host.invalidate();
        }
        self.waiting = None;
        self.hidden_since = None;
        self.next_generation = self.next_generation.wrapping_add(1).max(1);
        if let Some(worker) = &self.worker {
            worker
                .generation
                .store(self.next_generation, Ordering::SeqCst);
            while worker.receive.try_recv().is_ok() {}
        }
    }

    fn worker(&mut self) -> Result<&mut Worker, String> {
        if self.worker.is_none() {
            self.worker = Some(Worker::start()?);
        }
        Ok(self.worker.as_mut().expect("initialized worker"))
    }

    fn dispatch_waiting(&mut self) -> Result<(), String> {
        let Some(job) = self.waiting.take() else {
            return Ok(());
        };
        match self.worker()?.send.try_send(job) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(job)) => {
                self.waiting = Some(job);
                Ok(())
            }
            Err(TrySendError::Disconnected(_)) => {
                self.worker = None;
                Err("内容读取线程已停止，请关闭后重新打开。".into())
            }
        }
    }

    fn place_active(&mut self) -> Result<(), String> {
        if let Some(host) = self.active.as_mut().and_then(|active| active.host.as_mut()) {
            if self.look_dirty {
                host.hide();
            } else if let Some(rect) = self.rect {
                host.place(rect, self.covered)?;
            } else {
                host.hide();
            }
        }
        Ok(())
    }

    fn open(
        &mut self,
        request: Request,
        dark: bool,
        font_size: f32,
        line: Option<(u32, u32)>,
    ) -> Result<(), String> {
        self.dispose();
        self.look_dirty = false;
        let api = self
            .api
            .as_ref()
            .filter(|api| api.is_current())
            .ok_or("后台已断开，暂时无法打开内容。")?
            .clone();
        let window = self.window.as_ref().ok_or("窗口尚未准备好。")?.clone();
        let generation = self.next_generation;
        let mut active = Active {
            request: request.clone(),
            dark,
            font_size,
            line,
            generation,
            loading: false,
            host: None,
            retired: false,
        };
        match request {
            Request::Page(spec) => {
                active.host = Some(ContentHost::open(
                    &window,
                    api.clone(),
                    spec,
                    #[cfg(windows)]
                    super::webview_context()?,
                )?);
            }
            Request::CodePreview {
                kind,
                source,
                title,
            } => {
                let page = documents::code_preview(
                    kind,
                    &source,
                    &title,
                    Options {
                        dark,
                        font_size,
                        line: None,
                    },
                )?;
                let document = Document::from_code_preview(page)?;
                active.host = Some(ContentHost::open_code_preview(
                    &window,
                    api.clone(),
                    format!("code-preview-{generation}"),
                    document,
                    dark,
                    #[cfg(windows)]
                    super::webview_context()?,
                )?);
            }
            file => {
                let (path, name, asset_base) = match file {
                    Request::File { bot, id, name } => {
                        (file_path(&bot, &id)?, name, html_assets::AssetBase::None)
                    }
                    Request::WorkspaceFile { bot, path, name } => {
                        let route = super::downloads::workspace_route(&bot, &path)?;
                        (
                            route,
                            name,
                            html_assets::AssetBase::Workspace {
                                bot,
                                file_path: path,
                            },
                        )
                    }
                    Request::SpaceFile { path, name } => {
                        let route = crate::view::space::file_route(&path);
                        (
                            route,
                            name,
                            html_assets::AssetBase::Space { file_path: path },
                        )
                    }
                    Request::Receipt { id, name } => {
                        (receipt_route(id)?, name, html_assets::AssetBase::None)
                    }
                    Request::CompanyFile { route, name } => {
                        (route, name, html_assets::AssetBase::None)
                    }
                    Request::Page(_) | Request::CodePreview { .. } => unreachable!(),
                };
                self.worker()?
                    .generation
                    .store(generation, Ordering::Release);
                self.waiting = Some(Job {
                    generation,
                    api,
                    path,
                    name,
                    asset_base,
                    options: Options {
                        dark,
                        font_size,
                        line,
                    },
                });
                active.loading = true;
            }
        }
        self.active = Some(active);
        self.place_active()?;
        self.dispatch_waiting()
    }

    fn completions(&mut self, feedback: &mut Feedback) -> bool {
        let results: Vec<_> = self
            .worker
            .as_ref()
            .map(|worker| worker.receive.try_iter().collect())
            .unwrap_or_default();
        let mut changed = false;
        for result in results {
            let Some(active) = self.active.as_mut() else {
                continue;
            };
            let Completed {
                generation,
                document,
                code_preview,
            } = result;
            if generation != active.generation {
                continue;
            }
            active.loading = false;
            let host = document.and_then(|document| {
                let api = self
                    .api
                    .as_ref()
                    .filter(|api| api.is_current())
                    .ok_or("后台已断开。")?
                    .clone();
                let window = self.window.as_ref().ok_or("窗口已关闭。")?;
                if code_preview {
                    ContentHost::open_code_preview(
                        window,
                        api,
                        format!("html-file-{generation}"),
                        document,
                        active.dark,
                        #[cfg(windows)]
                        super::webview_context()?,
                    )
                } else {
                    ContentHost::open_local(
                        window,
                        api,
                        format!("attachment-{generation}"),
                        document,
                        active.dark,
                        #[cfg(windows)]
                        super::webview_context()?,
                    )
                }
            });
            match host {
                Ok(host) => {
                    active.host = Some(host);
                    feedback.status = Some("正在打开文件…".into());
                }
                Err(error) => feedback.status = Some(error),
            }
            changed = true;
        }
        changed
    }

    fn events(&mut self, feedback: &mut Feedback) -> bool {
        let Some(host) = self.active.as_mut().and_then(|active| active.host.as_mut()) else {
            return false;
        };
        let mut changed = false;
        for event in host.drain(crate::desktop::primary_pointer_down()) {
            match event {
                ContentEvent::ProposedLink(url) => feedback.link = Some(url),
                ContentEvent::MailSelection(text) => feedback.mail_selection = text,
                ContentEvent::MailContext { at, text } => feedback.mail_context = Some((at, text)),
                ContentEvent::Error(error) => feedback.status = Some(error),
            }
            changed = true;
        }
        changed
    }
}

/// Attach native child views to the window that actually lays out the card. The workbench
/// may close and reopen without disturbing that window. Wait for the native handle before
/// opening a web view (a newly requested Rune host does not have one until the next turn).
pub(crate) fn bind(state: &State, tx: &mut Tx) -> bool {
    if state.fixture {
        return true;
    }
    super::NATIVE_WINDOW.with_borrow(|primary| {
        let target = state.popouts.top().or(primary.as_ref());
        let target_key = target.map(WindowHandle::key);
        let (same_bound, needs_close) = MANAGER.with_borrow(|manager| {
            let bound_key = manager.window.as_ref().map(WindowHandle::key);
            let same_bound = bound_key == target_key;
            // Only clear slots/rects when leaving a previously bound window or switching
            // to a different pending window; keep geometry laid out while waiting for the
            // same incoming popout window's raw handle.
            let needs_close = !same_bound
                && (manager.window.is_some() || manager.pending_window.as_deref() != target_key);
            (same_bound, needs_close)
        });
        if same_bound {
            return true;
        }
        if needs_close {
            close_window();
        }
        let Some(window) = target else { return true };
        if window.with_raw_handle(|_| ()).is_err() {
            MANAGER.with_borrow_mut(|manager| {
                manager.pending_window = Some(window.key().to_owned());
            });
            if state.popouts.top().is_some() {
                tx.wake_after(Duration::from_millis(16));
            }
            return false;
        }
        MANAGER.with_borrow_mut(|manager| {
            manager.window = Some(window.clone());
            manager.pending_window = None;
        });
        true
    })
}

/// The window native child views attach to.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub fn window() -> Option<WindowHandle> {
    MANAGER.with(|manager| manager.borrow().window.clone())
}

/// Whether the host of the embedded document is visible, independent of the chat.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub fn visible() -> bool {
    MANAGER.with_borrow(|m| m.window.as_ref().is_some_and(super::window_on_screen))
}

/// Called by the controller when its managed transport is connected (after CSRF load).
/// Repeated calls for the same session refresh the cloned CSRF transport without a reload.
pub fn connected(api: Api) {
    MANAGER.with(|manager| {
        let mut manager = manager.borrow_mut();
        let changed = manager.api.as_ref().is_none_or(|previous| {
            previous.session() != api.session() || previous.port != api.port
        });
        if changed {
            manager.dispose();
        }
        manager.api = Some(api);
    });
}

/// Ordinary window closure releases native surfaces.
pub fn close_window() {
    MANAGER.with(|manager| {
        let mut manager = manager.borrow_mut();
        manager.close_page();
        manager.window = None;
        manager.pending_window = None;
        manager.rect = None;
    });
    crate::hooks::default_hooks().runtime().close_pay();
}

/// Session reset and process shutdown revoke both surfaces.
pub fn invalidate() {
    MANAGER.with(|manager| {
        let mut manager = manager.borrow_mut();
        manager.dispose();
        manager.rect = None;
    });
    crate::hooks::default_hooks().runtime().close_pay();
}

/// The transformed/drawn rect already includes UI scale; do not multiply it a second time.
/// Returns `true` when the slot has no active surface yet (or its look changed) and needs a poll.
pub fn place(rect: [f32; 4], dark: bool, font_size: f32, covered: bool) -> bool {
    MANAGER.with(|manager| {
        let mut manager = manager.borrow_mut();
        manager.covered = covered;
        manager.update_rect(rect, dark, font_size);
        manager.active.is_none() || manager.look_dirty
    })
}

impl Manager {
    fn update_rect(&mut self, rect: [f32; 4], dark: bool, font_size: f32) {
        self.rect = Some(Rect::from_layout(rect));
        let font_size = if font_size.is_finite() {
            font_size.clamp(10.0, 24.0)
        } else {
            14.0
        };
        self.look = Some((dark, font_size));
        // The renderer's effective dark mode includes system/solid/clay themes. Hide
        // the old document immediately; the next poll replaces it with a new scope.
        self.look_dirty = self
            .active
            .as_ref()
            .is_some_and(|active| active.dark != dark || active.font_size != font_size);
        let _ = self.place_active();
    }

    fn idle_timeout(&self) -> Duration {
        if self.window_hidden {
            IDLE_DESTROY_HIDDEN
        } else {
            IDLE_DESTROY_OCCLUDED
        }
    }

    /// Drops an active hidden/covered WebView once it has stayed hidden for its idle timeout.
    fn reap_idle(&mut self, now: Instant) -> bool {
        if !self.covered {
            self.hidden_since = None;
            return false;
        }
        let has_live = self
            .active
            .as_ref()
            .is_some_and(|active| active.host.is_some() || active.loading);
        if !has_live {
            self.hidden_since = None;
            return false;
        }
        let since = *self.hidden_since.get_or_insert(now);
        if now.saturating_duration_since(since) >= self.idle_timeout() {
            self.close_page();
            self.hidden_since = None;
            return true;
        }
        false
    }

    fn idle_wake(&self, now: Instant) -> Option<Duration> {
        if !self.covered {
            return Some(Duration::from_millis(100));
        }
        let has_live = self
            .active
            .as_ref()
            .is_some_and(|active| active.host.is_some() || active.loading);
        if !has_live {
            // A newly opened popout can report occluded briefly before AppKit marks it visible.
            return self.window_occluded.then_some(Duration::from_millis(200));
        }
        let timeout = self.idle_timeout();
        let remaining = self.hidden_since.map_or(timeout, |since| {
            timeout.saturating_sub(now.saturating_duration_since(since))
        });
        Some(
            remaining
                .min(Duration::from_secs(1))
                .max(Duration::from_millis(100)),
        )
    }

    fn poll_request(
        &mut self,
        state: &mut State,
        request: Request,
        feedback: &mut Feedback,
    ) -> bool {
        if self.api.as_ref().is_none_or(|api| !api.is_current()) {
            self.dispose();
            let error = Some("后台尚未连接，暂时无法打开内容。".into());
            let changed = feedback.status != error;
            feedback.status = error;
            feedback.link = None;
            feedback.mail_selection = None;
            feedback.mail_context = None;
            return changed;
        }
        let reaped = self.reap_idle(Instant::now());
        // Always drain completed worker jobs before returning early so finished large Documents
        // are never pinned in `worker.receive` while the slot is covered or idle.
        let mut changed = self.completions(feedback);
        if reaped || (self.covered && self.active.is_none()) {
            return changed;
        }
        if self
            .window
            .as_ref()
            .is_none_or(|window| window.with_raw_handle(|_| ()).is_err())
        {
            return changed;
        }
        let fallback_size = if state.font_size.is_finite() {
            state.font_size.clamp(10.0, 24.0)
        } else {
            14.0
        };
        let (dark, font_size) = self.look.unwrap_or((state.dark, fallback_size));
        let line = state.content_line;
        let replaced = self.active.as_ref().is_none_or(|active| {
            active.retired
                || active.request != request
                || active.dark != dark
                || active.font_size != font_size
                || active.line != line
        });
        if replaced {
            self.close_page();
            feedback.link = None;
            feedback.mail_selection = None;
            feedback.mail_context = None;
            feedback.status = Some("正在读取内容…".into());
            let failed_request = request.clone();
            if let Err(error) = self.open(request, dark, font_size, line) {
                feedback.status = Some(error);
                // Surface failure stays visible until its request changes or is reopened.
                self.active = Some(Active {
                    request: failed_request,
                    dark,
                    font_size,
                    line,
                    generation: self.next_generation,
                    loading: false,
                    host: None,
                    retired: false,
                });
            }
            changed = true;
        }
        changed |= self.events(feedback);
        if let Err(error) = self.dispatch_waiting().and_then(|_| self.place_active()) {
            feedback.status = Some(error);
            changed = true;
        }
        if self.active.as_ref().is_some_and(|active| {
            active.host.as_ref().is_some_and(ContentHost::is_visible) && !active.loading
        }) && feedback
            .status
            .as_deref()
            .is_some_and(|status| matches!(status, "正在读取内容…" | "正在打开文件…"))
        {
            feedback.status = None;
            changed = true;
        }
        changed
    }
}

enum Target {
    Content(Request),
    Mail { island: String, request: Request },
}

/// At most one embedded document surface is active at a time: the document preview panel
/// and the mail reading card share the popout panel slot and are mutually exclusive.
fn active_target(state: &State) -> Option<Target> {
    if let Some(request) = state
        .content
        .clone()
        .filter(|_| crate::view::context_menu::shows(state, "content"))
        // Native mail, images, Excel and CSV don't need a child web view.
        .filter(|_| state.image_region.is_none() && state.source_preview.is_none())
        .filter(|request| crate::view::space::sheet::attachment(request).is_none())
    {
        return Some(Target::Content(request));
    }
    crate::view::island_dock::requests(state)
        .into_iter()
        .next()
        .map(|(island, request)| Target::Mail { island, request })
}

fn mail_context_menu(
    tx: &mut Tx,
    session: Option<u32>,
    id: String,
    request: Request,
    at: [f32; 2],
    text: Option<String>,
) {
    let copy = rune::PopupItem::new("copy", crate::theme::tr("复制")).enabled(text.is_some());
    tx.popup_menu(
        rune::PopupMenu::new().item(copy),
        rune::PopupAnchor::Point(at[0], at[1]),
        move |state: &mut State, picked, tx: &mut Tx| {
            if picked == Some("copy")
                && state.backend_session == session
                && crate::view::island_dock::requests(state)
                    .iter()
                    .any(|(shown, current)| shown == &id && current == &request)
                && let Some(text) = text.clone()
            {
                tx.copy(text);
            }
        },
    );
}

pub fn poll(state: &mut State, tx: &mut Tx) -> bool {
    if state.fixture {
        return false;
    }
    MANAGER.with(|manager| {
        let mut manager = manager.borrow_mut();
        let target = active_target(state);
        let active_mail = match &target {
            Some(Target::Mail { island, .. }) => Some(island.as_str()),
            _ => None,
        };
        state
            .island_dock
            .feedback
            .retain(|id, _| active_mail == Some(id.as_str()));

        let Some(target) = target else {
            if manager.close_page() {
                tx.wake_after(Duration::from_millis(100));
            }
            return false;
        };

        if matches!(target, Target::Mail { .. }) {
            if !state.ready {
                manager.dispose();
                return false;
            }
            if manager
                .window
                .as_ref()
                .is_none_or(|win| win.with_raw_handle(|_| ()).is_err())
            {
                if manager.window.is_some() || manager.rect.is_some() {
                    tx.wake_after(Duration::from_millis(100));
                }
                return false;
            }
        }

        let window_on_screen = manager.window.as_ref().is_some_and(super::window_on_screen);
        manager.window_hidden = !manager
            .window
            .as_ref()
            .is_some_and(super::window_not_minimized);
        manager.window_occluded = !window_on_screen && !manager.window_hidden;
        manager.covered = !window_on_screen
            || match &target {
                Target::Content(_) => crate::view::island_dock::covers_content(state),
                Target::Mail { .. } => crate::view::content::mail_covered(state),
            };

        let (mail_island, request, mut feedback) = match target {
            Target::Content(request) => (
                None,
                request,
                Feedback {
                    status: state.content_status.take(),
                    link: state.content_link.take(),
                    ..Feedback::default()
                },
            ),
            Target::Mail { island, request } => {
                let feedback = state
                    .island_dock
                    .feedback
                    .remove(&island)
                    .unwrap_or_default();
                (Some(island), request, feedback)
            }
        };

        let mut changed = manager.poll_request(state, request.clone(), &mut feedback);
        if let Some(island) = mail_island {
            if manager.covered {
                changed |= feedback.mail_selection.take().is_some();
                feedback.mail_context = None;
            }
            if let Some((at, text)) = feedback.mail_context.take()
                && feedback.link.is_none()
            {
                mail_context_menu(tx, state.backend_session, island.clone(), request, at, text);
            }
            if feedback.link.is_some() {
                manager.covered = true;
                let _ = manager.place_active();
            }
            if let Some(wait) = manager.idle_wake(Instant::now()) {
                tx.wake_after(wait);
            }
            state.island_dock.feedback.insert(island, feedback);
        } else {
            if feedback.link.is_some() {
                // The sheet asking about it is drawn over this view.
                manager.covered = true;
                let _ = manager.place_active();
            }
            if let Some(wait) = manager.idle_wake(Instant::now()) {
                tx.wake_after(wait);
            }
            state.content_status = feedback.status;
            state.content_link = feedback.link;
        }
        changed
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_endpoint_is_fixed_and_identifiers_cannot_change_routes() {
        assert_eq!(
            file_path("bot?x=1", "文#件").unwrap(),
            "/bots/bot%3Fx%3D1/attachments/%E6%96%87%23%E4%BB%B6/download"
        );
        for value in ["", "..", "a/b", "a\\b", "a\0b"] {
            assert!(file_path(value, "id").is_err());
            assert!(file_path("bot", value).is_err());
        }
    }

    #[test]
    fn root_document_renderer_is_accepted() {
        let page = documents::page(
            "fixture.html",
            b"<script>not executed</script>",
            Options::default(),
        )
        .unwrap();
        assert!(Document::from_local(page).is_ok());
    }

    #[test]
    fn dispose_revokes_worker_generation_and_clears_pending_ui_work() {
        let mut manager = Manager::default();
        manager.worker().unwrap();
        let before = manager.next_generation;
        let worker = manager.worker.as_ref().unwrap();
        let api = Api::new(
            4317,
            Arc::new(genmubot_client_core::Server::failed("fixture".into())),
            None,
        );
        worker
            .send
            .try_send(Job {
                generation: before,
                api,
                path: "/forbidden".into(),
                name: "fixture.txt".into(),
                asset_base: html_assets::AssetBase::None,
                options: Options::default(),
            })
            .unwrap_or_else(|_| panic!("empty job channel"));
        manager.dispose();
        assert_ne!(manager.next_generation, before);
        assert_eq!(
            manager
                .worker
                .as_ref()
                .unwrap()
                .generation
                .load(Ordering::Acquire),
            manager.next_generation
        );
        assert!(manager.active.is_none());
        assert!(manager.waiting.is_none());
    }

    #[test]
    fn covered_slot_reaps_after_idle_timeout_and_resets_when_uncovered() {
        let mut manager = Manager::default();
        manager.covered = true;
        manager.window_hidden = false;
        manager.active = Some(Active {
            request: Request::CompanyFile {
                route: "/file".into(),
                name: "a.pdf".into(),
            },
            dark: false,
            font_size: 14.0,
            line: None,
            generation: 1,
            loading: true,
            host: None,
            retired: false,
        });
        let start = Instant::now();
        assert!(!manager.reap_idle(start));
        assert!(manager.active.is_some());
        // Mere occlusion while the window stays open must NOT destroy the WebView at 15s.
        assert!(!manager.reap_idle(start + IDLE_DESTROY_HIDDEN + Duration::from_secs(5)));
        assert!(manager.active.is_some());

        // Uncovering clears the hidden timer.
        manager.covered = false;
        assert!(!manager.reap_idle(start + Duration::from_secs(30)));
        assert!(manager.hidden_since.is_none());
        assert!(manager.active.is_some());

        // Covering while window remains open reaps only after IDLE_DESTROY_OCCLUDED (5 min).
        manager.covered = true;
        let again = start + Duration::from_secs(40);
        assert!(!manager.reap_idle(again));
        assert!(manager.reap_idle(again + IDLE_DESTROY_OCCLUDED));
        assert!(manager.active.is_none());
        assert!(manager.hidden_since.is_none());

        // When hidden/minimized to tray/Dock, reaping happens after IDLE_DESTROY_HIDDEN (15s).
        manager.window_hidden = true;
        manager.active = Some(Active {
            request: Request::CompanyFile {
                route: "/file".into(),
                name: "b.pdf".into(),
            },
            dark: false,
            font_size: 14.0,
            line: None,
            generation: 2,
            loading: true,
            host: None,
            retired: false,
        });
        let hidden_at = again + IDLE_DESTROY_OCCLUDED + Duration::from_secs(1);
        assert!(!manager.reap_idle(hidden_at));
        assert!(!manager.reap_idle(hidden_at + Duration::from_secs(10)));
        assert!(manager.reap_idle(hidden_at + IDLE_DESTROY_HIDDEN));
        assert!(manager.active.is_none());
    }

    #[test]
    fn idle_wake_rechecks_occluded_window_without_spinning_when_hidden_or_modal_covered() {
        let now = Instant::now();
        let mut manager = Manager::default();
        manager.covered = true;
        manager.window_hidden = false;
        manager.window_occluded = true;
        assert_eq!(manager.idle_wake(now), Some(Duration::from_millis(200)));

        // Minimized/hidden window with no live host must not spin.
        manager.window_hidden = true;
        manager.window_occluded = false;
        assert_eq!(manager.idle_wake(now), None);

        // On-screen window covered only by a Rune modal/menu wakes on state change, not timer.
        manager.window_hidden = false;
        manager.window_occluded = false;
        assert_eq!(manager.idle_wake(now), None);
    }

    #[test]
    fn pending_popout_bind_preserves_pre_laid_out_geometry() {
        close_window();
        let main = WindowHandle::new("main");
        let card1 = WindowHandle::new("card-1");
        let card2 = WindowHandle::new("card-2");

        // Start bound to main window, then transition toward incoming card-1 whose raw handle
        // is not ready yet.
        MANAGER.with_borrow_mut(|m| m.window = Some(main));
        let state = State::default();
        super::super::NATIVE_WINDOW.with_borrow_mut(|slot| *slot = Some(card1.clone()));
        assert!(!bind(&state, &mut Tx::default()));

        // While waiting for card-1's raw handle, card-1 lays out its content/mail slot.
        assert!(place([12.0, 48.0, 500.0, 400.0], false, 14.0, false));

        // Re-running bind for the same pending card-1 must NOT wipe its recorded geometry.
        assert!(!bind(&state, &mut Tx::default()));
        assert!(MANAGER.with_borrow(|m| m.rect.is_some()));

        // Switching to a different incoming window card-2 clears card-1's stale geometry.
        super::super::NATIVE_WINDOW.with_borrow_mut(|slot| *slot = Some(card2));
        assert!(!bind(&state, &mut Tx::default()));
        assert!(MANAGER.with_borrow(|m| m.rect.is_none()));

        super::super::NATIVE_WINDOW.with_borrow_mut(|slot| *slot = None);
        close_window();
        let _ = state.ready;
    }

    #[test]
    fn mail_confirmation_retires_active_mail_surface_and_clears_feedback() {
        use crate::mail_operations::{Confirmation, Letter, MailStatus, Mailbox};
        use serde_json::json;

        close_window();
        let mut state = State {
            ready: true,
            panel: Some(crate::view::mail::CARD.into()),
            islands: vec![json!({"id":"mail-1","kind":"mail","name":"Inbox"})],
            ..State::default()
        };
        state.mail.session = Some(7);
        state.backend_session = Some(7);
        state.mail.activate(Some("mail-1".into()));
        state.mail.card = Some("mail-1".into());
        state.mail.boxes.insert(
            "mail-1".into(),
            Mailbox {
                status: Some(MailStatus {
                    address: Some("owner@example.invalid".into()),
                    ..Default::default()
                }),
                letter: Some(Letter {
                    id: "1".into(),
                    html: true,
                    ..Default::default()
                }),
                ..Mailbox::default()
            },
        );
        state.island_dock.layout.columns = vec![vec!["mail-1".into()]];
        state.island_dock.feedback.insert(
            "mail-1".into(),
            Feedback {
                mail_selection: Some("selected".into()),
                ..Feedback::default()
            },
        );
        assert!(place([10.0, 60.0, 300.0, 180.0], false, 14.0, false));
        let generation = MANAGER.with(|manager| {
            let mut m = manager.borrow_mut();
            let counter = m.worker().unwrap().generation.clone();
            m.active = Some(Active {
                request: Request::Page(crate::content_host::ContentSpec::Mail {
                    island: "mail-1".into(),
                    letter: "1".into(),
                    folder: "INBOX".into(),
                    address: "owner@example.invalid".into(),
                }),
                dark: false,
                font_size: 14.0,
                line: None,
                generation: 0,
                loading: false,
                host: None,
                retired: false,
            });
            counter
        });
        let scope = state.mail.scope().unwrap();
        state.mail.confirmation = Some(Confirmation::Logout(scope));
        poll(&mut state, &mut Tx::default());
        assert_eq!(generation.load(Ordering::Acquire), 1);
        assert!(MANAGER.with_borrow(|m| m.active.is_none()));
        assert!(state.island_dock.feedback.is_empty());
        close_window();
    }

    #[test]
    fn pending_mail_request_wakes_while_waiting_for_window_handle() {
        use crate::mail_operations::{Letter, MailStatus, Mailbox};
        use serde_json::json;

        close_window();
        let mut state = State {
            ready: true,
            panel: Some(crate::view::mail::CARD.into()),
            islands: vec![json!({"id":"mail-1","kind":"mail","name":"Inbox"})],
            ..State::default()
        };
        state.mail.session = Some(7);
        state.backend_session = Some(7);
        state.mail.activate(Some("mail-1".into()));
        state.mail.card = Some("mail-1".into());
        state.mail.boxes.insert(
            "mail-1".into(),
            Mailbox {
                status: Some(MailStatus {
                    address: Some("owner@example.invalid".into()),
                    ..Default::default()
                }),
                letter: Some(Letter {
                    id: "1".into(),
                    html: true,
                    ..Default::default()
                }),
                ..Mailbox::default()
            },
        );
        state.island_dock.layout.columns = vec![vec!["mail-1".into()]];
        MANAGER.with_borrow_mut(|m| m.window = Some(WindowHandle::new("card-1")));
        let mut tx = Tx::default();
        poll(&mut state, &mut tx);
        if crate::view::mail::PAGES {
            assert_eq!(tx.wakes, [Duration::from_millis(100)]);
        } else {
            assert!(tx.wakes.is_empty());
        }
        close_window();
    }
}
