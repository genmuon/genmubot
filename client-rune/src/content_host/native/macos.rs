//! Trusted evaluation and native input in the script-disabled WebKit mail view.
use std::{
    ptr::NonNull,
    sync::{Arc, Mutex},
};

use block2::RcBlock;
use genmubot_client_core::i18n::t;
use objc2::{MainThreadMarker, msg_send, rc::Retained, runtime::AnyObject};
use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags, NSEventType};
use objc2_foundation::{NSError, NSString};
use objc2_web_kit::WKContentWorld;
use wry::WebViewExtMacOS;

pub(super) fn evaluate(
    view: &wry::WebView,
    script: &'static str,
    finished: impl Fn(Result<Option<String>, String>) + 'static,
) -> Result<(), String> {
    let main = MainThreadMarker::new().ok_or_else(|| t("邮件视图必须在主线程调整。", &[]))?;
    let completion = RcBlock::new(move |value: *mut AnyObject, error: *mut NSError| {
        // SAFETY: WebKit owns both nullable callback objects through the end of this
        // invocation, so each pointer is either null or a live object for the borrow below.
        let result = if let Some(error) = unsafe { error.as_ref() } {
            Err(t(
                "无法调整邮件正文（WebKit 错误 {0}）。",
                &[&error.code().to_string()],
            ))
        } else {
            // SAFETY: as above, `value` is null or an object WebKit keeps alive for this call.
            Ok(unsafe { value.as_ref() }
                .and_then(AnyObject::downcast_ref::<NSString>)
                .map(ToString::to_string))
        };
        finished(result);
    });
    // SAFETY: ContentHost retains the view on the AppKit main thread. A nil frame selects
    // only the main frame. The isolated client world shares the DOM without enabling page scripts.
    unsafe {
        let world = WKContentWorld::defaultClientWorld(main);
        view.webview()
            .evaluateJavaScript_inFrame_inContentWorld_completionHandler(
                &NSString::from_str(script),
                None,
                &world,
                Some(&completion),
            );
    }
    Ok(())
}

pub(super) struct MailMonitor(Retained<AnyObject>);

impl Drop for MailMonitor {
    fn drop(&mut self) {
        // SAFETY: this is the token returned for our live AppKit event monitor.
        unsafe { NSEvent::removeMonitor(&self.0) };
    }
}

pub(super) fn watch_mail(
    view: &wry::WebView,
    input: Arc<Mutex<super::MailInput>>,
) -> Option<MailMonitor> {
    // Capture this particular child. The token is removed before the host drops the child.
    let view = view.webview();
    let handler = RcBlock::new(move |event: NonNull<NSEvent>| {
        let Some(main) = MainThreadMarker::new() else {
            return event.as_ptr();
        };
        // SAFETY: AppKit passes a live event and expects the same pointer, or null to suppress it.
        let native = unsafe { event.as_ref() };
        let (Some(window), Some(owner)) = (native.window(main), view.window()) else {
            return event.as_ptr();
        };
        if !std::ptr::eq(&*window, &*owner) || view.isHiddenOrHasHiddenAncestor() {
            return event.as_ptr();
        }
        if native.r#type() == NSEventType::LeftMouseDown
            && !native
                .modifierFlags()
                .contains(NSEventModifierFlags::Control)
        {
            input.lock().unwrap().context = None;
            return event.as_ptr();
        }
        let point = view.convertPoint_fromView(native.locationInWindow(), None);
        let bounds = view.bounds();
        let x = point.x - bounds.origin.x;
        let y = point.y - bounds.origin.y;
        if x < 0.0 || x >= bounds.size.width || y < 0.0 || y >= bounds.size.height {
            return event.as_ptr();
        }
        let y = if view.isFlipped() {
            y
        } else {
            bounds.size.height - y
        };
        let mut input = input.lock().unwrap();
        if !input.visible {
            return event.as_ptr();
        }
        input.request_context([x as f32, y as f32]);
        std::ptr::null_mut()
    });
    // SAFETY: the retained callback returns the original event pointer or null, as AppKit requires.
    unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(
            NSEventMask::RightMouseDown | NSEventMask::LeftMouseDown,
            &handler,
        )
    }
    .map(MailMonitor)
}

pub(super) fn round_corners(view: &wry::WebView, radius: f64) {
    let web = view.webview();
    // SAFETY: plain AppKit setters on the view Wry just built, on the main thread.
    unsafe {
        let _: () = msg_send![&*web, setWantsLayer: true];
        let layer: *mut AnyObject = msg_send![&*web, layer];
        if !layer.is_null() {
            let _: () = msg_send![layer, setCornerRadius: radius];
            let _: () = msg_send![layer, setMasksToBounds: true];
        }
    }
}
