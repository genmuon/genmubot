//! The Mac's half: Carbon `RegisterEventHotKey` hears `Option+Shift+Space` globally without
//! Accessibility permission and consumes the key combo cleanly; when selection-anywhere is
//! enabled, AppKit's global monitor hears presses in other apps and `AXSelectedText` reads the
//! selection (requiring Accessibility permission).
use super::Heard;
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSWorkspace};
use objc2_foundation::NSString;
use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// macOS virtual key code for Space (`kVK_Space = 0x31`).
const K_VK_SPACE: u32 = 49;
/// Carbon HIToolbox modifier masks (`optionKey = 1 << 11`, `shiftKey = 1 << 9`).
const OPTION_KEY: u32 = 0x0800;
const SHIFT_KEY: u32 = 0x0200;
const K_EVENT_CLASS_KEYBOARD: u32 = u32::from_be_bytes(*b"keyb");
const K_EVENT_HOTKEY_PRESSED: u32 = 5;
const K_EVENT_PARAM_DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");
const TYPE_EVENT_HOTKEY_ID: u32 = u32::from_be_bytes(*b"hkid");
const EVENT_NOT_HANDLED_ERR: i32 = -9874;
const HOTKEY_SIGNATURE: u32 = u32::from_be_bytes(*b"GMQA");
const HOTKEY_ID: u32 = 1;

type Ref = *const c_void;
type Hear = Arc<dyn Fn(Heard) + Send + Sync>;
type EventHandlerProc = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> i32;

static READING: AtomicBool = AtomicBool::new(false);
static BAR_VISIBLE: AtomicBool = AtomicBool::new(false);

struct Reading;

impl Drop for Reading {
    fn drop(&mut self) {
        READING.store(false, Ordering::Release);
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Point {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Rect {
    origin: Point,
    size: Point,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct EventHotKeyID {
    signature: u32,
    id: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct EventTypeSpec {
    event_class: u32,
    event_kind: u32,
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> *mut c_void;
    fn InstallEventHandler(
        target: *mut c_void,
        handler: EventHandlerProc,
        num_types: usize,
        list: *const EventTypeSpec,
        user_data: *mut c_void,
        out_ref: *mut *mut c_void,
    ) -> i32;
    fn RemoveEventHandler(handler_ref: *mut c_void) -> i32;
    fn RegisterEventHotKey(
        hotkey_code: u32,
        hotkey_modifiers: u32,
        hotkey_id: EventHotKeyID,
        target: *mut c_void,
        options: u32,
        out_ref: *mut *mut c_void,
    ) -> i32;
    fn UnregisterEventHotKey(hotkey_ref: *mut c_void) -> i32;
    fn GetEventParameter(
        event: *mut c_void,
        name: u32,
        desired_type: u32,
        actual_type: *mut u32,
        buffer_size: usize,
        actual_size: *mut usize,
        data: *mut c_void,
    ) -> i32;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: Ref) -> bool;
    fn AXUIElementCreateApplication(pid: i32) -> Ref;
    fn AXUIElementCopyAttributeValue(element: Ref, attribute: Ref, value: *mut Ref) -> i32;
    fn AXUIElementSetMessagingTimeout(element: Ref, seconds: f32) -> i32;
    static kAXTrustedCheckOptionPrompt: Ref;
}

// edge.rs declares some of these with its own types for the same C layout.
#[allow(clashing_extern_declarations)]
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(value: Ref);
    fn CFGetTypeID(value: Ref) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFDictionaryCreate(
        allocator: Ref,
        keys: *const Ref,
        values: *const Ref,
        count: isize,
        key_callbacks: Ref,
        value_callbacks: Ref,
    ) -> Ref;
    static kCFBooleanTrue: Ref;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
}

#[allow(clashing_extern_declarations)]
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGMainDisplayID() -> u32;
    fn CGDisplayBounds(display: u32) -> Rect;
    fn CGGetDisplaysWithPoint(point: Point, max: u32, displays: *mut u32, count: *mut u32) -> i32;
}

pub(super) fn trusted() -> bool {
    // SAFETY: takes no arguments and only queries this process's Accessibility trust.
    unsafe { AXIsProcessTrusted() }
}

pub(super) fn set_bar_visible(visible: bool) {
    BAR_VISIBLE.store(visible, Ordering::Release);
}

/// Asks for Accessibility permission: the system's prompt the first time, which also lists
/// Genmubot there, and the settings page itself.
pub(crate) fn ask() {
    // SAFETY: `keys`/`values` are one-element arrays matching `count` 1 and outlive the call; the
    // statics are CoreFoundation's own constants. The dictionary follows the Create rule, so it
    // is ours and released once, only when non-null.
    unsafe {
        let keys = [kAXTrustedCheckOptionPrompt];
        let values = [kCFBooleanTrue];
        let options = CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            1,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        );
        AXIsProcessTrustedWithOptions(options);
        if !options.is_null() {
            CFRelease(options);
        }
    }
    let _ = std::process::Command::new("open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
        .spawn();
}

struct CarbonHotKey {
    hotkey_ref: *mut c_void,
    handler_ref: *mut c_void,
    user_data: *mut Hear,
}

impl Drop for CarbonHotKey {
    fn drop(&mut self) {
        // SAFETY: both refs came non-null from a successful `register` and are released only
        // here. The handler is removed before `user_data` (from `Box::into_raw`) is freed, and
        // `Watch` is !Send, so this runs on the UI thread that dispatches the handler.
        unsafe {
            UnregisterEventHotKey(self.hotkey_ref);
            RemoveEventHandler(self.handler_ref);
            drop(Box::from_raw(self.user_data));
        }
    }
}

unsafe extern "C" fn hotkey_handler(
    _next_handler: *mut c_void,
    event: *mut c_void,
    user_data: *mut c_void,
) -> i32 {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if event.is_null() || user_data.is_null() {
            return EVENT_NOT_HANDLED_ERR;
        }
        let mut id = EventHotKeyID {
            signature: 0,
            id: 0,
        };
        // SAFETY: `event` is the non-null event Carbon passed in; the output buffer is a live
        // repr(C) `EventHotKeyID` whose size is passed, and the null out-params are optional.
        let status = unsafe {
            GetEventParameter(
                event,
                K_EVENT_PARAM_DIRECT_OBJECT,
                TYPE_EVENT_HOTKEY_ID,
                std::ptr::null_mut(),
                std::mem::size_of::<EventHotKeyID>(),
                std::ptr::null_mut(),
                (&raw mut id).cast(),
            )
        };
        if status != 0 || id.signature != HOTKEY_SIGNATURE || id.id != HOTKEY_ID {
            return EVENT_NOT_HANDLED_ERR;
        }
        if super::quick_ask_enabled() {
            // SAFETY: `user_data` is the non-null `Box<Hear>` handed to `InstallEventHandler`,
            // freed only after the handler is removed, so it is live for this callback.
            let heard = unsafe { &*(user_data as *const Hear) };
            let at = flipped(NSEvent::mouseLocation());
            heard(Heard::QuickAsk { area: area(at) });
        }
        0
    }))
    .unwrap_or(EVENT_NOT_HANDLED_ERR)
}

impl CarbonHotKey {
    fn register(heard: Hear) -> Option<Self> {
        // SAFETY: takes no arguments; the result is null-checked before use.
        let target = unsafe { GetApplicationEventTarget() };
        if target.is_null() {
            return None;
        }
        let user_data = Box::into_raw(Box::new(heard));
        let spec = EventTypeSpec {
            event_class: K_EVENT_CLASS_KEYBOARD,
            event_kind: K_EVENT_HOTKEY_PRESSED,
        };
        let mut handler_ref: *mut c_void = std::ptr::null_mut();
        // SAFETY: `target` is non-null, `hotkey_handler` has Carbon's handler signature, `spec`
        // is one live entry matching the count of 1, and `handler_ref` is a valid out-pointer.
        // `user_data` stays alive until the handler is removed.
        let status = unsafe {
            InstallEventHandler(
                target,
                hotkey_handler,
                1,
                &spec,
                user_data.cast(),
                &mut handler_ref,
            )
        };
        if status != 0 || handler_ref.is_null() {
            // SAFETY: `user_data` came from `Box::into_raw` above and no handler was installed
            // to hold it, so this is its only owner.
            unsafe { drop(Box::from_raw(user_data)) };
            return None;
        }
        let mut hotkey_ref: *mut c_void = std::ptr::null_mut();
        let hotkey_id = EventHotKeyID {
            signature: HOTKEY_SIGNATURE,
            id: HOTKEY_ID,
        };
        // SAFETY: `target` is the non-null application target and `hotkey_ref` a valid
        // out-pointer; the ID is passed by value.
        let reg_status = unsafe {
            RegisterEventHotKey(
                K_VK_SPACE,
                OPTION_KEY | SHIFT_KEY,
                hotkey_id,
                target,
                0,
                &mut hotkey_ref,
            )
        };
        if reg_status != 0 || hotkey_ref.is_null() {
            // SAFETY: `handler_ref` was installed successfully above; removing it first means no
            // callback can still reach `user_data`, which `Box::into_raw` gave us to free once.
            unsafe {
                RemoveEventHandler(handler_ref);
                drop(Box::from_raw(user_data));
            }
            return None;
        }
        Some(Self {
            hotkey_ref,
            handler_ref,
            user_data,
        })
    }
}

/// Listening; dropping it removes the global AppKit monitor and unregisters the Carbon hotkey.
pub(super) struct Watch {
    global: Option<Retained<AnyObject>>,
    hotkey: Option<CarbonHotKey>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.hotkey = None;
        if let Some(monitor) = self.global.take() {
            // SAFETY: `monitor` is the object `addGlobalMonitorForEventsMatchingMask_handler`
            // returned, taken out of the option so it is removed exactly once.
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
    }
}

/// Points from the main display's top left, where AppKit counts from its bottom left.
fn flipped(at: objc2_foundation::NSPoint) -> Point {
    // SAFETY: both take and return plain values; no pointers are involved.
    let main = unsafe { CGDisplayBounds(CGMainDisplayID()) };
    Point {
        x: at.x,
        y: main.size.y - at.y,
    }
}

impl Watch {
    pub(super) fn start(
        selection: bool,
        quick_ask: bool,
        heard: impl Fn(Heard) + Send + Sync + 'static,
    ) -> Option<Self> {
        if !selection && !quick_ask {
            return None;
        }
        let heard: Hear = Arc::new(heard);
        let hotkey = quick_ask
            .then(|| CarbonHotKey::register(heard.clone()))
            .flatten();
        let global = if selection {
            let down = Cell::new(Point { x: 0.0, y: 0.0 });
            // Each press or key turns it, so words read after one are dropped.
            let turn = Arc::new(AtomicU64::new(0));
            let global_heard = heard.clone();
            let global_block = RcBlock::new(move |event: NonNull<NSEvent>| {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    // SAFETY: AppKit hands the monitor a valid `NSEvent` that it keeps alive
                    // for the duration of this callback.
                    let event = unsafe { event.as_ref() };
                    let at = flipped(NSEvent::mouseLocation());
                    let kind = event.r#type();
                    if kind != NSEventType::LeftMouseUp {
                        turn.fetch_add(1, Ordering::SeqCst);
                    }
                    match kind {
                        NSEventType::LeftMouseUp => {
                            if !super::selection_enabled() {
                                return;
                            }
                            let from = down.get();
                            let dragged = (at.x - from.x).hypot(at.y - from.y) > 4.0;
                            if !dragged && event.clickCount() < 2 {
                                return;
                            }
                            // Our own windows have the in-app bar.
                            let Some(front) = NSWorkspace::sharedWorkspace()
                                .frontmostApplication()
                                .filter(|app| app.processIdentifier() != std::process::id() as i32)
                            else {
                                return;
                            };
                            let app = front.processIdentifier();
                            let named = (
                                front
                                    .bundleIdentifier()
                                    .map(|id| id.to_string())
                                    .unwrap_or_default(),
                                front
                                    .localizedName()
                                    .map(|name| name.to_string())
                                    .unwrap_or_default(),
                            );
                            let held = event.modifierFlags().contains(NSEventModifierFlags::Option);
                            if READING
                                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                                .is_err()
                            {
                                return;
                            }
                            let (heard, turn, now) = (
                                global_heard.clone(),
                                turn.clone(),
                                turn.load(Ordering::SeqCst),
                            );
                            // The words are read off the main thread: a slow app can take its time.
                            std::thread::spawn(move || {
                                let _reading = Reading;
                                std::thread::sleep(super::SETTLE);
                                if let Some(words) = selected(app)
                                    && turn.load(Ordering::SeqCst) == now
                                {
                                    heard(Heard::Picked {
                                        words,
                                        at: [at.x as f32, at.y as f32],
                                        area: area(at),
                                        app: named,
                                        held,
                                    });
                                }
                            });
                        }
                        NSEventType::LeftMouseDown => {
                            down.set(at);
                            if super::selection_enabled() && BAR_VISIBLE.load(Ordering::Acquire) {
                                global_heard(Heard::Away);
                            }
                        }
                        _ => {
                            if super::selection_enabled() && BAR_VISIBLE.load(Ordering::Acquire) {
                                global_heard(Heard::Away);
                            }
                        }
                    }
                }));
            });
            let mask = NSEventMask::LeftMouseDown
                | NSEventMask::LeftMouseUp
                | NSEventMask::RightMouseDown
                | NSEventMask::KeyDown
                | NSEventMask::ScrollWheel;
            NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &global_block)
        } else {
            None
        };
        (global.is_some() || hotkey.is_some()).then_some(Watch { global, hotkey })
    }
}

/// The display under `at`, in the same points.
fn area(at: Point) -> [f32; 4] {
    let mut display = 0;
    let mut count = 0;
    // SAFETY: `max` is 1 and `display` holds one u32; `display` and `count` are live locals.
    let found =
        unsafe { CGGetDisplaysWithPoint(at, 1, &mut display, &mut count) } == 0 && count > 0;
    // SAFETY: takes and returns plain values; an unknown display ID yields an empty rect.
    let bounds = unsafe { CGDisplayBounds(if found { display } else { CGMainDisplayID() }) };
    [
        bounds.origin.x,
        bounds.origin.y,
        bounds.size.x,
        bounds.size.y,
    ]
    .map(|v| v as f32)
}

/// What the focused element of the app `pid` has selected, if it says. Asked of the app: the
/// system-wide element's focus can't complete on recent macOS.
// Known limit: accessibility only, as PopClip's first try; apps that don't expose a selection
// (some Electron and game windows) show no bar. A ⌘C fallback is the upgrade if that matters.
fn selected(pid: i32) -> Option<String> {
    use crate::view::selection_bar::{MAX_SELECTION_BYTES, clip};
    // SAFETY: `app` follows the Create rule and is null-checked; every `copy` result is a
    // retained, non-null CF object passed to `string`/`copy` while live and released once.
    unsafe {
        let app = AXUIElementCreateApplication(pid);
        if app.is_null() {
            return None;
        }
        AXUIElementSetMessagingTimeout(app, 0.3);
        let focused = copy(app, "AXFocusedUIElement");
        CFRelease(app);
        let focused = focused?;
        if let Some(subrole) = copy(focused, "AXSubrole") {
            let secure = string(subrole).as_deref() == Some("AXSecureTextField");
            CFRelease(subrole);
            if secure {
                CFRelease(focused);
                return None;
            }
        }
        let value = copy(focused, "AXSelectedText");
        CFRelease(focused);
        let value = value?;
        let words = string(value);
        CFRelease(value);
        words
            .map(|words| clip(words.trim(), MAX_SELECTION_BYTES).to_owned())
            .filter(|words| !words.is_empty())
    }
}

/// `value` as a Rust string, if it is a CFString.
///
/// # Safety
/// `value` must be a valid, non-null CoreFoundation object for the duration of the call.
unsafe fn string(value: Ref) -> Option<String> {
    // SAFETY: the caller guarantees `value` is a live CF object; it is only cast to `NSString`
    // (toll-free bridged with CFString) after its type ID says it is one.
    unsafe {
        if value.is_null() || CFGetTypeID(value) != CFStringGetTypeID() {
            return None;
        }
        value.cast::<NSString>().as_ref().map(ToString::to_string)
    }
}

/// `element`'s `name`, retained, which the caller releases.
///
/// # Safety
/// `element` must be a valid, non-null `AXUIElementRef` for the duration of the call.
unsafe fn copy(element: Ref, name: &str) -> Option<Ref> {
    let name = NSString::from_str(name);
    let mut value: Ref = std::ptr::null();
    // SAFETY: the caller guarantees `element`; `name` is a live NSString (toll-free bridged
    // CFString) held across the call, and `value` is a valid out-pointer.
    let status = unsafe {
        AXUIElementCopyAttributeValue(element, Retained::as_ptr(&name).cast(), &mut value)
    };
    (status == 0 && !value.is_null()).then_some(value)
}

#[cfg(test)]
mod tests {
    /// Reads what the app in front has selected; run by hand with words selected there, from a
    /// process Accessibility trusts.
    #[test]
    #[ignore]
    fn reads_the_selection_of_the_app_in_front() {
        assert!(super::trusted());
        let app = objc2_app_kit::NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .expect("an app in front");
        println!("selected: {:?}", super::selected(app.processIdentifier()));
    }
}
