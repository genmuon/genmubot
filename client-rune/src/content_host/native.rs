use std::{
    cell::Cell,
    collections::VecDeque,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use genmubot_client_core::Api;
use rune::raw_window_handle::{HasWindowHandle, WindowHandle};

use super::policy::PROTOCOL;
use super::{ContentEvent, ContentPolicy, ContentSpec, Document, Rect};

struct BorrowedWindow<'a>(WindowHandle<'a>);
impl HasWindowHandle for BorrowedWindow<'_> {
    fn window_handle(&self) -> Result<WindowHandle<'_>, rune::raw_window_handle::HandleError> {
        Ok(self.0)
    }
}

/// Configuration for a native child `wry::WebView` attached to a Rune window.
#[derive(Clone, Copy, Debug)]
pub struct ChildWebViewOptions {
    pub transparent_on_macos: bool,
    pub background: (u8, u8, u8, u8),
    pub default_context_menus: bool,
    pub hotkeys_zoom: bool,
    pub corner_radius: Option<f64>,
}

impl Default for ChildWebViewOptions {
    fn default() -> Self {
        Self {
            transparent_on_macos: false,
            background: (255, 255, 255, 255),
            default_context_menus: false,
            hotkeys_zoom: false,
            corner_radius: None,
        }
    }
}

fn build_child_webview(
    window: &rune::WindowHandle,
    options: ChildWebViewOptions,
    #[cfg(windows)] context: &mut wry::WebContext,
    configure: impl for<'c> FnOnce(wry::WebViewBuilder<'c>) -> wry::WebViewBuilder<'c>,
) -> Result<wry::WebView, String> {
    let clear = options.transparent_on_macos;
    #[cfg(windows)]
    let builder = wry::WebViewBuilder::new_with_web_context(context);
    #[cfg(not(windows))]
    let builder = wry::WebViewBuilder::new();
    let builder = builder
        .with_transparent(clear && cfg!(target_os = "macos"))
        .with_background_color(options.background)
        .with_visible(false)
        .with_devtools(false)
        .with_hotkeys_zoom(options.hotkeys_zoom)
        .with_accept_first_mouse(true)
        .with_permission_handler(|_| wry::PermissionResponse::Deny)
        .with_download_started_handler(|_, _| false);
    let builder = configure(builder);
    #[cfg(target_os = "macos")]
    let builder = {
        use wry::WebViewBuilderExtDarwin as _;
        builder.with_incognito(true).with_allow_link_preview(false)
    };
    #[cfg(target_os = "windows")]
    let builder = {
        use wry::WebViewBuilderExtWindows as _;
        builder
            .with_default_context_menus(options.default_context_menus)
            .with_browser_accelerator_keys(false)
    };
    // The raw handle is borrowed only for construction on Rune's event thread. Wry
    // owns its child view; no raw pointer is retained by application code.
    let view = window
        .with_raw_handle(|raw| builder.build_as_child(&BorrowedWindow(raw)))?
        .map_err(|error| error.to_string())?;
    #[cfg(target_os = "windows")]
    super::native::windows::paint_behind(&view, options.background);
    #[cfg(target_os = "macos")]
    macos::configure_layer(&view, options.corner_radius);
    Ok(view)
}

/// Reusable native child `wry::WebView` attached to a Rune window without `ContentHost`'s
/// custom-protocol sandbox (e.g. for isolated HTTPS payment views in downstream shells).
pub struct ChildWebView {
    view: wry::WebView,
    #[cfg(windows)]
    _context: wry::WebContext,
    bounds: Option<[f32; 4]>,
    visible: bool,
}

impl ChildWebView {
    pub fn open(
        window: &rune::WindowHandle,
        options: ChildWebViewOptions,
        configure: impl for<'c> FnOnce(wry::WebViewBuilder<'c>) -> wry::WebViewBuilder<'c>,
    ) -> Result<Self, String> {
        #[cfg(windows)]
        let mut context = crate::desktop::webview_context()?;
        let view = build_child_webview(
            window,
            options,
            #[cfg(windows)]
            &mut context,
            configure,
        )?;
        Ok(Self {
            view,
            #[cfg(windows)]
            _context: context,
            bounds: None,
            visible: false,
        })
    }

    pub fn view(&self) -> &wry::WebView {
        &self.view
    }

    /// Position and show the child view over `Some([x, y, width, height])` in logical window
    /// points, or hide it when `None`.
    pub fn show(&mut self, rect: Option<[f32; 4]>) {
        if let Some([x, y, width, height]) = rect
            && self.bounds != rect
            && self
                .view
                .set_bounds(wry::Rect {
                    position: wry::dpi::LogicalPosition::new(x, y).into(),
                    size: wry::dpi::LogicalSize::new(width, height).into(),
                })
                .is_ok()
        {
            self.bounds = rect;
        }
        let visible = rect.is_some() && self.bounds == rect;
        if self.visible != visible && self.view.set_visible(visible).is_ok() {
            #[cfg(target_os = "macos")]
            if visible {
                macos::raise_above_content(&self.view);
            }
            self.visible = visible;
        }
    }

    pub fn hide(&mut self) {
        self.show(None);
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }
}

type Inbox = Arc<Mutex<VecDeque<ContentEvent>>>;

fn enqueue(inbox: &Inbox, overflow: &AtomicBool, event: ContentEvent) {
    if let Ok(mut inbox) = inbox.lock() {
        if inbox.len() < 64 {
            inbox.push_back(event);
        } else {
            overflow.store(true, Ordering::Release);
        }
    }
}

fn response(document: Document) -> wry::http::Response<Vec<u8>> {
    let mut response = wry::http::Response::builder().status(200);
    for (key, value) in document.headers {
        response = response.header(key, value);
    }
    response.body(document.body).unwrap_or_else(|_| refused())
}

fn refused() -> wry::http::Response<Vec<u8>> {
    wry::http::Response::builder()
        .status(403)
        .header("Content-Type", "text/plain; charset=utf-8")
        .header("Content-Security-Policy", "sandbox; default-src 'none'")
        .header("Cache-Control", "no-store")
        // One blank byte, not nothing: a Chromium view (WebView2 on Windows) swaps an error
        // answer that has no body for a page of its own, "access denied" with a reload button.
        .body(b" ".to_vec())
        .expect("constant response")
}

#[derive(Default)]
struct MailInput {
    visible: bool,
    reading: bool,
    last_read: Option<Instant>,
    text: Option<String>,
    context: Option<(u64, [f32; 2])>,
    #[cfg(any(target_os = "macos", test))]
    next_context: u64,
}

fn selection_text(text: &str) -> Option<String> {
    let text = &text[..text.floor_char_boundary(32_000)];
    (!text.trim().is_empty()).then(|| text.to_owned())
}

impl MailInput {
    #[cfg(any(target_os = "macos", test))]
    fn request_context(&mut self, at: [f32; 2]) {
        self.next_context = self.next_context.wrapping_add(1);
        self.context = Some((self.next_context, at));
    }

    fn completed(
        &mut self,
        text: Option<String>,
        requested: Option<(u64, [f32; 2])>,
        current: bool,
    ) -> Vec<ContentEvent> {
        self.reading = false;
        if !self.visible || !current || (requested.is_some() && self.context != requested) {
            return Vec::new();
        }
        let at = requested.map(|(_, at)| at);
        if at.is_some() {
            self.context = None;
        }
        self.observed(text, at)
    }

    fn observed(&mut self, text: Option<String>, at: Option<[f32; 2]>) -> Vec<ContentEvent> {
        let mut events = Vec::new();
        if self.text != text {
            self.text = text.clone();
            events.push(ContentEvent::MailSelection(text.clone()));
        }
        if let Some(at) = at {
            events.push(ContentEvent::MailContext { at, text });
        }
        events
    }
}

/// A real Wry child view attached to a Rune native window. It has no lifetime beyond
/// its owning backend session and exposes none of the native desktop/account commands.
/// No method in this type opens an external URL or performs a state mutation.
pub struct ContentHost {
    view: Option<wry::WebView>,
    #[cfg(windows)]
    _context: wry::WebContext,
    window: rune::WindowHandle,
    api: Api,
    policy: ContentPolicy,
    live: Arc<AtomicBool>,
    loaded: Rc<Cell<bool>>,
    mail_fit: Rc<Cell<Option<Instant>>>,
    mail_input: Option<Arc<Mutex<MailInput>>>,
    #[cfg(target_os = "macos")]
    mail_monitor: Option<macos::MailMonitor>,
    inbox: Inbox,
    overflow: Arc<AtomicBool>,
    local_document: Option<Arc<Mutex<Option<Document>>>>,
    bounds: Option<(Rect, u32)>,
    visible: Option<bool>,
}

impl ContentHost {
    pub fn open(
        window: &rune::WindowHandle,
        api: Api,
        spec: ContentSpec,
        #[cfg(windows)] context: wry::WebContext,
    ) -> Result<Self, String> {
        if matches!(
            spec,
            ContentSpec::LocalDocument { .. } | ContentSpec::CodePreview { .. }
        ) {
            return Err("请提供已隔离的本地文档。".into());
        }
        Self::build(
            window,
            api,
            spec,
            None,
            false,
            #[cfg(windows)]
            context,
        )
    }

    pub fn open_local(
        window: &rune::WindowHandle,
        api: Api,
        key: String,
        document: Document,
        dark: bool,
        #[cfg(windows)] context: wry::WebContext,
    ) -> Result<Self, String> {
        // Revalidate here too, so mutating the public response fields after construction
        // cannot accidentally remove the local renderer's required sandbox.
        let document = Document::from_local(genmubot_client_core::SandboxedPage {
            headers: document.headers,
            body: document.body,
        })?;
        Self::build(
            window,
            api,
            ContentSpec::LocalDocument { key },
            Some(document),
            dark,
            #[cfg(windows)]
            context,
        )
    }

    pub fn open_code_preview(
        window: &rune::WindowHandle,
        api: Api,
        key: String,
        document: Document,
        dark: bool,
        #[cfg(windows)] context: wry::WebContext,
    ) -> Result<Self, String> {
        let document = Document::from_code_preview(genmubot_client_core::SandboxedPage {
            headers: document.headers,
            body: document.body,
        })?;
        Self::build(
            window,
            api,
            ContentSpec::CodePreview { key },
            Some(document),
            dark,
            #[cfg(windows)]
            context,
        )
    }

    fn build(
        window: &rune::WindowHandle,
        api: Api,
        spec: ContentSpec,
        local: Option<Document>,
        dark: bool,
        #[cfg(windows)] mut context: wry::WebContext,
    ) -> Result<Self, String> {
        if !api.is_current() {
            return Err("后台已断开，内容视图未打开。".into());
        }
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|_| "无法创建内容视图凭据。")?;
        let scope = random
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let policy = ContentPolicy::new(spec, scope)?;
        let path = policy.spec().backend_path()?;
        let live = Arc::new(AtomicBool::new(true));
        let loaded = Rc::new(Cell::new(false));
        let mail_fit = Rc::new(Cell::new(None));
        let inbox = Arc::new(Mutex::new(VecDeque::new()));
        let overflow = Arc::new(AtomicBool::new(false));
        let fetching = Arc::new(AtomicBool::new(false));

        let fetch_api = api.clone();
        let fetch_policy = policy.clone();
        let fetch_live = live.clone();
        let local_slot = local.map(|document| Arc::new(Mutex::new(Some(document))));
        let local = local_slot.clone();
        let mail = matches!(policy.spec(), ContentSpec::Mail { .. });
        let fail_inbox = inbox.clone();
        let fail_overflow = overflow.clone();
        // A transparent view shows whatever window sits behind Genmubot on Windows, where
        // WebView2 doesn't blend into Rune's surface, and anywhere while a letter loads or is
        // refused. So only a file on macOS sits clear on the glass; elsewhere the view is the
        // document's own card colour (documents.rs --gm-raised-fill), and a letter is on white.
        let background = if dark && !mail {
            (0x25, 0x25, 0x2b, 255)
        } else {
            (255, 255, 255, 255)
        };
        let nav_live = live.clone();
        let nav_api = api.clone();
        let nav_policy = policy.clone();
        let nav_inbox = inbox.clone();
        let nav_overflow = overflow.clone();
        let popup_live = live.clone();
        let popup_api = api.clone();
        let popup_policy = policy.clone();
        let popup_inbox = inbox.clone();
        let popup_overflow = overflow.clone();
        let ready = loaded.clone();
        let last_fit = mail_fit.clone();
        let load_api = api.clone();
        let load_live = live.clone();
        let load_policy = policy.clone();
        let options = ChildWebViewOptions {
            transparent_on_macos: !mail,
            background,
            default_context_menus: true,
            hotkeys_zoom: false,
            corner_radius: None,
        };
        let view = build_child_webview(
            window,
            options,
            #[cfg(windows)]
            &mut context,
            move |builder| {
                // A mail document can be shown while its remote images are still loading.
                builder
                    .with_asynchronous_custom_protocol(
                        PROTOCOL.into(),
                        move |_, request, responder| {
                            if !fetch_live.load(Ordering::Acquire)
                                || !fetch_api.is_current()
                                || !fetch_policy.accepts_request(
                                    request.method().as_str(),
                                    &request.uri().to_string(),
                                )
                                || fetching
                                    .compare_exchange(
                                        false,
                                        true,
                                        Ordering::AcqRel,
                                        Ordering::Acquire,
                                    )
                                    .is_err()
                            {
                                responder.respond(refused());
                                return;
                            }
                            let api = fetch_api.clone();
                            let policy = fetch_policy.clone();
                            let live = fetch_live.clone();
                            let busy = fetching.clone();
                            let path = path.clone();
                            let local = local.clone();
                            let inbox = fail_inbox.clone();
                            let overflow = fail_overflow.clone();
                            std::thread::spawn(move || {
                                let t = genmubot_client_core::i18n::t;
                                let account = || {
                                    mail_account(&api, policy.spec()).then_some(()).ok_or_else(
                                        || t("这个邮箱已退出登录或换了账号，请重新打开邮件。", &[]),
                                    )
                                };
                                let document = if let Some(slot) = local {
                                    slot.lock()
                                        .ok()
                                        .and_then(|guard| guard.clone())
                                        .ok_or_else(String::new)
                                } else if let Some(path) = path.as_deref() {
                                    account()
                                        .and_then(|()| api.page(path))
                                        .and_then(|page| {
                                            Document::from_backend(policy.spec(), page)
                                        })
                                        .and_then(|document| account().map(|()| document))
                                } else {
                                    Err(String::new())
                                };
                                let live_now = live.load(Ordering::Acquire) && api.is_current();
                                let document = match document {
                                    Ok(document) if live_now => Some(document),
                                    Ok(_) => None,
                                    Err(reason) => {
                                        if mail && live_now {
                                            // Say why, so a letter that won't open can be told
                                            // apart from a dropped connection or signed-out box.
                                            let message = t("邮件正文没有读出来：{0}", &[&reason]);
                                            enqueue(
                                                &inbox,
                                                &overflow,
                                                ContentEvent::Error(message),
                                            );
                                        }
                                        None
                                    }
                                };
                                let response = document.map_or_else(refused, response);
                                busy.store(false, Ordering::Release);
                                responder.respond(response);
                            });
                        },
                    )
                    .with_navigation_handler(move |url| {
                        if !nav_live.load(Ordering::Acquire) || !nav_api.is_current() {
                            return false;
                        }
                        if nav_policy.allows_navigation(&url) {
                            return true;
                        }
                        if let Some(url) = nav_policy.proposed_link(&url) {
                            enqueue(&nav_inbox, &nav_overflow, ContentEvent::ProposedLink(url));
                        }
                        false
                    })
                    .with_new_window_req_handler(move |url, _| {
                        if popup_live.load(Ordering::Acquire)
                            && popup_api.is_current()
                            && let Some(url) = popup_policy.proposed_link(&url)
                        {
                            enqueue(
                                &popup_inbox,
                                &popup_overflow,
                                ContentEvent::ProposedLink(url),
                            );
                        }
                        wry::NewWindowResponse::Deny
                    })
                    .with_on_page_load_handler(move |event, url| {
                        last_fit.set(None);
                        ready.set(
                            (mail || matches!(event, wry::PageLoadEvent::Finished))
                                && load_live.load(Ordering::Acquire)
                                && load_api.is_current()
                                && load_policy.matches_document(&url),
                        );
                    })
            },
        )?;
        #[cfg(target_os = "windows")]
        super::native::windows::protect(&view, api.clone(), live.clone(), policy.clone())
            .map_err(|error| error.to_string())?;
        let mail_input = mail.then(|| Arc::new(Mutex::new(MailInput::default())));
        #[cfg(target_os = "macos")]
        let mail_monitor = mail_input
            .as_ref()
            .and_then(|input| macos::watch_mail(&view, input.clone()));
        #[cfg(target_os = "windows")]
        windows::watch_copy(&view, api.clone(), live.clone()).map_err(|error| error.to_string())?;
        if !api.is_current() {
            return Err("后台已断开，内容视图未打开。".into());
        }
        view.load_url(policy.document_url())
            .map_err(|error| error.to_string())?;
        Ok(Self {
            view: Some(view),
            #[cfg(windows)]
            _context: context,
            window: window.clone(),
            api,
            policy,
            live,
            loaded,
            mail_fit,
            mail_input,
            #[cfg(target_os = "macos")]
            mail_monitor,
            inbox,
            overflow,
            local_document: local_slot,
            bounds: None,
            visible: Some(false),
        })
    }

    /// Feed the content slot's Rune `El::on_layout` rect in logical window pixels.
    /// Native children sit above GPU content, so cover them before showing any menu,
    /// modal, drag preview or other Rune element that overlaps the content slot.
    pub fn place(&mut self, rect: Rect, covered: bool) -> Result<(), String> {
        if !self.current() {
            self.invalidate();
            return Ok(());
        }
        if covered || !rect.visible() || !self.loaded.get() {
            return self.set_visible(false);
        }
        let Some(view) = &self.view else {
            return Ok(());
        };
        #[cfg(target_os = "windows")]
        let dpi = windows::dpi(view);
        #[cfg(not(target_os = "windows"))]
        let dpi = 0;
        let bounds = (rect, dpi);
        let resized = self.bounds != Some(bounds);
        if resized {
            // The poll and drawn-layout callback can both place the same slot. Avoid
            // repeating SetWindowPos/SetBounds on WebView2 until geometry or DPI changes.
            view.set_bounds(wry::Rect {
                position: wry::dpi::LogicalPosition::new(rect.x, rect.y).into(),
                size: wry::dpi::LogicalSize::new(rect.width, rect.height).into(),
            })
            .map_err(|error| error.to_string())?;
            self.bounds = Some(bounds);
        }
        // Mail's strict sandbox disallows page callbacks, including rAF/observers.
        // Use trusted synchronous evaluation after load. Existing visible-slot polls
        // also catch late intrinsic-width changes without another scheduling loop.
        if matches!(self.policy.spec(), ContentSpec::Mail { .. })
            && (resized
                || self
                    .mail_fit
                    .get()
                    .is_none_or(|last| last.elapsed() >= Duration::from_millis(500)))
        {
            #[cfg(target_os = "macos")]
            {
                let live = self.live.clone();
                let api = self.api.clone();
                let inbox = self.inbox.clone();
                let overflow = self.overflow.clone();
                macos::evaluate(view, MAIL_FIT, move |result| {
                    if let Err(error) = result
                        && live.load(Ordering::Acquire)
                        && api.is_current()
                    {
                        enqueue(&inbox, &overflow, ContentEvent::Error(error));
                    }
                })?;
            }
            #[cfg(not(target_os = "macos"))]
            view.evaluate_script(MAIL_FIT)
                .map_err(|error| error.to_string())?;
            self.mail_fit.set(Some(Instant::now()));
        }
        self.set_visible(true)
    }

    fn set_visible(&mut self, visible: bool) -> Result<(), String> {
        if self.visible != Some(visible)
            && let Some(view) = &self.view
        {
            if let Err(error) = view.set_visible(visible) {
                // Wry can show the HWND before the WebView2 controller reports failure.
                if visible {
                    let _ = view.set_visible(false);
                }
                self.visible = None;
                return Err(error.to_string());
            }
            #[cfg(target_os = "macos")]
            if visible {
                macos::raise_above_content(view);
            }
            self.visible = Some(visible);
            if let Some(input) = &self.mail_input {
                let mut input = input.lock().unwrap();
                input.visible = visible;
                if !visible {
                    input.context = None;
                    input.last_read = None;
                    for event in input.observed(None, None) {
                        enqueue(&self.inbox, &self.overflow, event);
                    }
                }
            }
        }
        Ok(())
    }

    fn read_mail_selection(&self, pointer_down: bool) {
        let (Some(view), Some(input), Some((rect, _))) =
            (&self.view, &self.mail_input, self.bounds)
        else {
            return;
        };
        if !self.is_visible() || !self.loaded.get() || pointer_down {
            return;
        }
        let context = {
            let mut input = input.lock().unwrap();
            if input.reading
                || (input.context.is_none()
                    && input
                        .last_read
                        .is_some_and(|at| at.elapsed() < Duration::from_millis(100)))
            {
                return;
            }
            input.reading = true;
            input.last_read = Some(Instant::now());
            input.context
        };
        let shared = input.clone();
        let (live, api, inbox, overflow) = (
            self.live.clone(),
            self.api.clone(),
            self.inbox.clone(),
            self.overflow.clone(),
        );
        let done = move |text: Option<String>| {
            let current = live.load(Ordering::Acquire) && api.is_current();
            let events = shared.lock().unwrap().completed(
                text.as_deref().and_then(selection_text),
                context,
                current,
            );
            for mut event in events {
                if let ContentEvent::MailContext { at, .. } = &mut event {
                    *at = [rect.x as f32 + at[0], rect.y as f32 + at[1]];
                }
                enqueue(&inbox, &overflow, event);
            }
        };
        #[cfg(target_os = "macos")]
        let reading = macos::evaluate(view, MAIL_SELECTION, move |result| {
            done(result.ok().flatten());
        });
        #[cfg(target_os = "windows")]
        let reading = view.evaluate_script_with_callback(MAIL_SELECTION, move |result| {
            done(serde_json::from_str::<String>(&result).ok());
        });
        if reading.is_err() {
            input.lock().unwrap().reading = false;
        }
    }

    pub fn hide(&mut self) {
        let _ = self.set_visible(false);
    }

    pub fn is_visible(&self) -> bool {
        self.visible == Some(true)
    }

    fn current(&self) -> bool {
        self.live.load(Ordering::Acquire)
            && self.api.is_current()
            && self.window.with_raw_handle(|_| ()).is_ok()
    }

    /// Poll together with the backend watchdog (at most 100ms), including when the
    /// content has no new messages. Dropping the Rune window also invalidates its host.
    pub fn drain(&mut self, pointer_down: bool) -> Vec<ContentEvent> {
        if !self.current() {
            self.invalidate();
            return Vec::new();
        }
        self.read_mail_selection(pointer_down);
        let mut events = self
            .inbox
            .lock()
            .map(|mut inbox| inbox.drain(..).collect::<Vec<_>>())
            .unwrap_or_default();
        if !self.is_visible() {
            events.retain(|event| {
                !matches!(
                    event,
                    ContentEvent::MailSelection(Some(_)) | ContentEvent::MailContext { .. }
                )
            });
        }
        if self.overflow.swap(false, Ordering::AcqRel) {
            events.push(ContentEvent::Error(
                "页面请求过于频繁，部分请求已忽略。".into(),
            ));
        }
        events
    }

    pub fn invalidate(&mut self) {
        self.live.store(false, Ordering::Release);
        self.hide();
        #[cfg(target_os = "macos")]
        {
            self.mail_monitor = None;
        }
        self.view = None;
        if let Some(slot) = self.local_document.take()
            && let Ok(mut guard) = slot.lock()
        {
            guard.take();
        }
        self.loaded.set(false);
        self.mail_fit.set(None);
        if let Ok(mut inbox) = self.inbox.lock() {
            inbox.clear();
        }
    }
}

fn mail_account(api: &Api, spec: &ContentSpec) -> bool {
    let ContentSpec::Mail {
        island, address, ..
    } = spec
    else {
        return true;
    };
    let Ok(island) = super::policy::segment(island) else {
        return false;
    };
    api.get(&format!("/mail/{island}/status"))
        .is_ok_and(|status| status["address"] == address.as_str())
}

// The email document remains its own isolated origin. This DOM-only sizing code has
// no native capabilities and never loads a resource or sends a message.
const MAIL_FIT: &str = r#"(() => {
    if (window !== window.top) return;
    const root = document.documentElement;
    if (!root) return;
    const left = scrollX;
    const top = scrollY;
    root.style.zoom = '';
    // Shrink a fixed-width letter, but never below 3/4: past that the text is too small to
    // read, and the rest scrolls sideways instead.
    const scale = Math.max(0.75, Math.min(1, innerWidth / Math.max(1, root.scrollWidth)));
    root.style.zoom = scale < 1 ? String(scale) : '';
    scrollTo(left, top);
})();"#;

// Fixed evaluation of the current main-frame selection. No page callback or command bridge.
const MAIL_SELECTION: &str = r#"
    window === window.top
        ? String(document.getSelection() || '').slice(0, 32000).replace(/[\uD800-\uDBFF]$/, '')
        : ''
"#;

impl Drop for ContentHost {
    fn drop(&mut self) {
        self.invalidate();
    }
}

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub use windows::paint_behind;

#[cfg(target_os = "macos")]
mod macos;

#[cfg(test)]
mod tests {
    #[test]
    fn mail_selection_notifies_changes_and_reports_every_explicit_context_click() {
        use super::{ContentEvent, MailInput, selection_text};

        let huge = "日本語".repeat(5000);
        let text = selection_text(&huge);
        assert!(text.as_ref().unwrap().len() <= 32_000);
        let mut input = MailInput::default();
        assert_eq!(
            input.observed(text.clone(), None),
            [ContentEvent::MailSelection(text.clone())]
        );
        assert!(input.observed(text.clone(), None).is_empty());
        let at = [12.0, 24.0];
        assert_eq!(
            input.observed(text.clone(), Some(at)),
            [ContentEvent::MailContext { at, text }]
        );
        assert_eq!(
            input.observed(selection_text(" \n"), None),
            [ContentEvent::MailSelection(None)]
        );
        assert_eq!(
            input.observed(None, Some(at)),
            [ContentEvent::MailContext { at, text: None }]
        );
    }

    #[test]
    fn a_new_context_click_at_the_same_point_rejects_an_older_callback() {
        use super::{ContentEvent, MailInput};

        let at = [10.0, 20.0];
        let words = Some("selection".to_string());
        let mut input = MailInput {
            visible: true,
            reading: true,
            ..Default::default()
        };
        input.request_context(at);
        let first = input.context;
        input.context = None;
        assert!(input.completed(words.clone(), first, true).is_empty());
        assert!(!input.reading);
        input.request_context(at);
        let current = input.context;
        assert!(input.completed(words.clone(), first, true).is_empty());
        assert_eq!(input.context, current);
        assert_eq!(
            input.completed(words.clone(), current, true),
            [
                ContentEvent::MailSelection(words.clone()),
                ContentEvent::MailContext {
                    at,
                    text: words.clone()
                }
            ]
        );
        input.visible = false;
        assert!(input.completed(words, current, true).is_empty());
    }

    #[test]
    fn a_refusal_has_a_body_so_the_view_shows_no_error_page_of_its_own() {
        let refusal = super::refused();
        assert_eq!(refusal.status(), 403);
        assert_eq!(refusal.body(), b" ");
    }
}
