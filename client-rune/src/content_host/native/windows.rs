use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use genmubot_client_core::Api;
use webview2_com::{
    LaunchingExternalUriSchemeEventHandler,
    Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL, COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
        ICoreWebView2_18, ICoreWebView2_22,
    },
    NavigationStartingEventHandler, WebResourceRequestedEventHandler, take_pwstr,
};
use windows_core::{Interface as _, PWSTR, w};
use wry::WebViewExtWindows as _;

use super::ContentPolicy;

pub(super) fn dpi(view: &wry::WebView) -> u32 {
    // SAFETY: this is the same child HWND Wry uses to convert logical bounds; `view` borrows
    // the live WebView, so the window has not been destroyed.
    unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForWindow(view.hwnd().0) }
}

/// WebView2 draws nothing in its child window until its first frame, and over Genmubot's
/// see-through window that gap shows the desktop for a moment each time a letter opens. So the
/// child window paints the page's own background first, as an ordinary window would.
pub fn paint_behind(view: &wry::WebView, (r, g, b, _): (u8, u8, u8, u8)) {
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{CreateSolidBrush, DeleteObject, FillRect, HDC},
        UI::{
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::{GetClientRect, WM_ERASEBKGND, WM_NCDESTROY},
        },
    };
    unsafe extern "system" fn paint(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        id: usize,
        color: usize,
    ) -> LRESULT {
        // SAFETY: the system calls this on the window's own thread with its own message;
        // WM_ERASEBKGND's wparam is the device context to paint, valid for this call.
        unsafe {
            match message {
                WM_ERASEBKGND => {
                    let mut rect = RECT::default();
                    GetClientRect(hwnd, &mut rect);
                    let brush = CreateSolidBrush(color as u32);
                    FillRect(wparam as HDC, &rect, brush);
                    DeleteObject(brush);
                    1
                }
                WM_NCDESTROY => {
                    RemoveWindowSubclass(hwnd, Some(paint), id);
                    DefSubclassProc(hwnd, message, wparam, lparam)
                }
                _ => DefSubclassProc(hwnd, message, wparam, lparam),
            }
        }
    }
    let color = u32::from(r) | u32::from(g) << 8 | u32::from(b) << 16;
    // SAFETY: Wry's child window lives on this thread; the subclass removes itself on
    // WM_NCDESTROY, and its only data is the colour, copied by value.
    unsafe {
        SetWindowSubclass(view.hwnd().0, Some(paint), 1, color as usize);
    }
}

/// CSP independently controls frames. These handlers also close the WebView2-specific
/// gaps where Wry's navigation callback only observes the top-level document, allowing
/// `about:srcdoc` subframes exclusively for isolated `CodePreview` views.
pub(super) fn protect(
    view: &wry::WebView,
    api: Api,
    live: Arc<AtomicBool>,
    policy: ContentPolicy,
) -> windows_core::Result<()> {
    let webview = view.webview();
    let environment = view.environment();
    let frame_api = api.clone();
    let frame_live = live.clone();
    // SAFETY: the WebView2 interfaces come from the live `view`, which is !Send, so this runs
    // on its UI (COM STA) thread; the handlers own their captures and the out-params are locals.
    unsafe {
        webview.add_FrameNavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    let mut raw = PWSTR::null();
                    let allowed = frame_live.load(Ordering::Acquire)
                        && frame_api.is_current()
                        && args.Uri(&mut raw).is_ok()
                        && policy.allows_subframe_navigation(&take_pwstr(raw));
                    if !allowed {
                        args.SetCancel(true)?;
                    }
                }
                Ok(())
            })),
            &mut 0,
        )?;
        webview
            .cast::<ICoreWebView2_18>()?
            .add_LaunchingExternalUriScheme(
                &LaunchingExternalUriSchemeEventHandler::create(Box::new(|_, args| {
                    if let Some(args) = args {
                        args.SetCancel(true)?;
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
        let refused = environment.CreateWebResourceResponse(None, 403, w!("Forbidden"), w!(""))?;
        webview.add_WebResourceRequested(
            &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    let mut raw = PWSTR::null();
                    let allowed = live.load(Ordering::Acquire)
                        && api.is_current()
                        && args
                            .Request()
                            .and_then(|request| request.Uri(&mut raw))
                            .is_ok()
                        && url::Url::parse(&take_pwstr(raw)).is_ok_and(|url| {
                            matches!(url.scheme(), "http" | "https" | "data" | "blob")
                        });
                    if !allowed {
                        args.SetResponse(&refused)?;
                    }
                }
                Ok(())
            })),
            &mut 0,
        )?;
        webview
            .cast::<ICoreWebView2_22>()?
            .AddWebResourceRequestedFilterWithRequestSourceKinds(
                w!("*"),
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
            )
    }
}

/// Keep only native Copy for the real selection in a preview. WebView2 raises this
/// event only with its context menu preference on, so the event blocks first.
pub(super) fn watch_copy(
    view: &wry::WebView,
    api: Api,
    live: Arc<AtomicBool>,
) -> windows_core::Result<()> {
    use webview2_com::{
        ContextMenuRequestedEventHandler, Microsoft::Web::WebView2::Win32::ICoreWebView2_11,
    };

    // SAFETY: registration and the callback use WebView2's UI-thread COM interfaces.
    unsafe {
        view.webview()
            .cast::<ICoreWebView2_11>()?
            .add_ContextMenuRequested(
                &ContextMenuRequestedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    args.SetHandled(true)?;
                    if !live.load(Ordering::Acquire) || !api.is_current() {
                        return Ok(());
                    }
                    let mut selected = Default::default();
                    args.ContextMenuTarget()?.HasSelection(&mut selected)?;
                    if !selected.as_bool() {
                        return Ok(());
                    }
                    let menu = args.MenuItems()?;
                    let mut count = 0;
                    menu.Count(&mut count)?;
                    for index in (0..count).rev() {
                        let mut name = PWSTR::null();
                        menu.GetValueAtIndex(index)?.Name(&mut name)?;
                        if take_pwstr(name) != "copy" {
                            menu.RemoveValueAtIndex(index)?;
                        }
                    }
                    menu.Count(&mut count)?;
                    if count == 1 {
                        args.SetHandled(false)?;
                    }
                    Ok(())
                })),
                &mut 0,
            )
    }
}
