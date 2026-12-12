//! The Windows half: native `RegisterHotKey` hears the global Quick-Ask shortcut on the listener
//! thread without low-level hooks; when selection-anywhere is enabled, low-level mouse and
//! keyboard hooks hear presses everywhere and UI Automation's text pattern reads the selection.
//! Windows asks for no permission.
use super::Heard;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, GetCurrentThreadId, OpenProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetDoubleClickTime, MOD_ALT, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey,
    UnregisterHotKey, VK_MENU, VK_SPACE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GA_ROOT, GWL_EXSTYLE, GetAncestor, GetCursorPos, GetMessageW,
    GetWindowLongPtrW, GetWindowThreadProcessId, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, PeekMessageW,
    PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL,
    WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEWHEEL, WM_QUIT, WM_RBUTTONDOWN,
    WM_SYSKEYDOWN, WS_EX_NOACTIVATE, WindowFromPoint,
};

/// Identifier for our thread-level `RegisterHotKey` registration (`Alt+Shift+Space`).
const HOTKEY_ID: i32 = 1;

pub(super) fn trusted() -> bool {
    true
}

pub(crate) fn ask() {}

type Hear = Arc<dyn Fn(Heard) + Send + Sync>;

/// The hooks have no context of their own, so what they need lives here, for the one listener.
struct Hooked {
    heard: Hear,
    down: POINT,
    press_pid: Option<u32>,
    /// Where and when the last left button went up, for a double-click.
    up: (POINT, u32),
}

static HOOKED: Mutex<Option<Hooked>> = Mutex::new(None);
/// Each press or key turns it, so words read after one are dropped.
static TURN: AtomicU64 = AtomicU64::new(0);
static READING: AtomicBool = AtomicBool::new(false);
/// Native HWND of the secondary selection popup window, so `under(at)` treats it as ours without
/// calling `GetWindowTextW` on the UI thread.
static POPUP_HWND: AtomicUsize = AtomicUsize::new(0);
/// Whether the selection-pick bar overlay is currently shown; while hidden, `WH_KEYBOARD_LL` and
/// `WH_MOUSE_LL` skip waking the UI thread with `Heard::Away` (including while typing inside
/// Quick-Ask).
static BAR_VISIBLE: AtomicBool = AtomicBool::new(false);

pub(super) fn set_popup_hwnd(hwnd: usize) {
    POPUP_HWND.store(hwnd, Ordering::Release);
}

pub(super) fn set_bar_visible(visible: bool) {
    BAR_VISIBLE.store(visible, Ordering::Release);
}

struct Reading;

impl Drop for Reading {
    fn drop(&mut self) {
        READING.store(false, Ordering::Release);
    }
}

/// Listening on the hooks/hotkey thread; dropping it stops that thread and waits for hooks and
/// hotkeys to be cleanly released before another listener can start.
pub(super) struct Watch {
    thread_id: u32,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Ok(mut hooked) = HOOKED.lock() {
            *hooked = None;
        }
        // SAFETY: no pointers; `thread_id` is the listener's, whose queue existed before the id
        // was published, and posting to a thread that has already ended just fails.
        unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0) };
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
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
        *HOOKED.lock().ok()? = Some(Hooked {
            heard: Arc::new(heard),
            down: POINT { x: 0, y: 0 },
            press_pid: None,
            up: (POINT { x: 0, y: 0 }, 0),
        });
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            // SAFETY: `MSG` is a plain repr(C) struct of integers and a handle; all-zero is valid.
            let mut msg: MSG = unsafe { std::mem::zeroed() };
            // Force creation of this thread's message queue before publishing our thread id so
            // `Watch::drop` can never race `PostThreadMessageW(WM_QUIT)`.
            // SAFETY: `msg` is a live local out-param; a null HWND means this thread's queue.
            unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE) };

            // Treat RegisterHotKey conflict (returns 0) as non-fatal.
            // SAFETY: no pointers; a null HWND ties the hotkey to this thread's message queue,
            // which this same thread unregisters before it ends.
            let hotkey_registered = quick_ask
                && unsafe {
                    RegisterHotKey(
                        std::ptr::null_mut(),
                        HOTKEY_ID,
                        MOD_ALT | MOD_SHIFT | MOD_NOREPEAT,
                        VK_SPACE as u32,
                    )
                } != 0;
            let (mouse, keys) = if selection {
                // SAFETY: `mouse`/`keys` are `extern "system"` HOOKPROCs that live for the whole
                // program, and the module is this executable's own. Low-level hooks run on this
                // thread, which pumps messages below and unhooks them before it ends.
                unsafe {
                    let module = GetModuleHandleW(std::ptr::null());
                    (
                        SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), module, 0),
                        SetWindowsHookExW(WH_KEYBOARD_LL, Some(keys), module, 0),
                    )
                }
            } else {
                (std::ptr::null_mut(), std::ptr::null_mut())
            };
            let active = hotkey_registered || !mouse.is_null() || !keys.is_null();
            if !active && let Ok(mut hooked) = HOOKED.lock() {
                *hooked = None;
            }
            // SAFETY: `GetCurrentThreadId` has no preconditions; `msg` is a live local out-param
            // for `GetMessageW`, and a null HWND reads this thread's own queue.
            let _ = tx.send(active.then(|| unsafe { GetCurrentThreadId() }));
            while active && unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
                if msg.message == WM_HOTKEY && msg.wParam == HOTKEY_ID as WPARAM {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        if super::quick_ask_enabled() {
                            let heard = HOOKED
                                .lock()
                                .ok()
                                .and_then(|h| h.as_ref().map(|h| h.heard.clone()));
                            if let Some(heard) = heard {
                                let mut pt = POINT { x: 0, y: 0 };
                                // SAFETY: `pt` is a live local out-param.
                                unsafe { GetCursorPos(&mut pt) };
                                let (area, _) = monitor_area_and_scale(pt);
                                heard(Heard::QuickAsk { area });
                            }
                        }
                    }));
                }
            }
            if hotkey_registered {
                // SAFETY: no pointers; the hotkey was registered on this thread with a null HWND.
                unsafe { UnregisterHotKey(std::ptr::null_mut(), HOTKEY_ID) };
            }
            for hook in [mouse, keys] {
                if !hook.is_null() {
                    // SAFETY: a non-null hook this thread installed above, unhooked once.
                    unsafe { UnhookWindowsHookEx(hook) };
                }
            }
            if let Ok(mut hooked) = HOOKED.lock() {
                *hooked = None;
            }
        });
        match rx.recv().ok().flatten() {
            Some(thread_id) => Some(Watch {
                thread_id,
                handle: Some(handle),
            }),
            None => {
                if let Ok(mut hooked) = HOOKED.lock() {
                    *hooked = None;
                }
                let _ = handle.join();
                None
            }
        }
    }
}

/// Whose window is under `at`: the bar's own (its buttons are being pressed), another of
/// Genmubot's (which has its own in-app bar, and still sends the outside one away), or another
/// app's (`External(pid)`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Bar,
    Ours,
    External(u32),
}

fn under(at: POINT) -> Target {
    // SAFETY: the window calls take a POINT and HWND by value; a window that closes meanwhile
    // makes them fail rather than touch freed memory. `pid` is a live local out-param.
    unsafe {
        let window: HWND = GetAncestor(WindowFromPoint(at), GA_ROOT);
        if window.is_null() {
            return Target::Ours;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(window, &mut pid);
        if pid == 0 {
            return Target::Ours;
        }
        if pid != GetCurrentProcessId() {
            return Target::External(pid);
        }
        let popup = POPUP_HWND.load(Ordering::Acquire);
        if popup != 0 && window as usize == popup {
            return Target::Bar;
        }
        // Read window style bits without sending a synchronous WM_GETTEXT to our own UI thread.
        if GetWindowLongPtrW(window, GWL_EXSTYLE) & (WS_EX_NOACTIVATE as isize) != 0 {
            Target::Bar
        } else {
            Target::Ours
        }
    }
}

unsafe extern "system" fn keys(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if code >= 0 && matches!(w as u32, WM_KEYDOWN | WM_SYSKEYDOWN) {
            TURN.fetch_add(1, Ordering::SeqCst);
            if super::selection_enabled() && BAR_VISIBLE.load(Ordering::Acquire) {
                let heard = HOOKED
                    .lock()
                    .ok()
                    .and_then(|h| h.as_ref().map(|h| h.heard.clone()));
                if let Some(heard) = heard {
                    heard(Heard::Away);
                }
            }
        }
    }));
    // SAFETY: passes on exactly the arguments the system gave this hook; the hook handle is
    // ignored by Windows and may be null.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, w, l) }
}

unsafe extern "system" fn mouse(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if code >= 0 && super::selection_enabled() {
            // SAFETY: for `WH_MOUSE_LL` with `code >= 0`, `l` points to an `MSLLHOOKSTRUCT` the
            // system keeps valid for the duration of this callback.
            let info = unsafe { &*(l as *const MSLLHOOKSTRUCT) };
            heard_mouse(w as u32, info.pt, info.time);
        }
    }));
    // SAFETY: passes on exactly the arguments the system gave this hook; the hook handle is
    // ignored by Windows and may be null.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, w, l) }
}

fn heard_mouse(what: u32, at: POINT, time: u32) {
    if !matches!(
        what,
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_MOUSEWHEEL
    ) {
        return;
    }
    let target = under(at);
    if target == Target::Bar {
        return;
    }
    let Ok(mut guard) = HOOKED.lock() else {
        return;
    };
    let Some(hooked) = guard.as_mut() else {
        return;
    };
    if what != WM_LBUTTONUP {
        TURN.fetch_add(1, Ordering::SeqCst);
        if what == WM_LBUTTONDOWN {
            hooked.down = at;
            hooked.press_pid = match target {
                Target::External(pid) => Some(pid),
                _ => None,
            };
        } else {
            hooked.press_pid = None;
        }
        let away = BAR_VISIBLE
            .load(Ordering::Acquire)
            .then(|| hooked.heard.clone());
        drop(guard);
        if let Some(heard) = away {
            heard(Heard::Away);
        }
        return;
    }
    // Words selected in our own windows have the in-app bar; only a press and release in the
    // same external process reads its selection.
    let Target::External(pid) = target else {
        hooked.press_pid = None;
        return;
    };
    if hooked.press_pid.take() != Some(pid) {
        return;
    }
    let near = |a: POINT, b: POINT| (a.x - b.x).abs() <= 4 && (a.y - b.y).abs() <= 4;
    // SAFETY: `GetDoubleClickTime` takes no arguments and has no preconditions.
    let double =
        near(hooked.up.0, at) && time.wrapping_sub(hooked.up.1) <= unsafe { GetDoubleClickTime() };
    let dragged = !near(hooked.down, at);
    hooked.up = (at, time);
    if !dragged && !double {
        return;
    }
    if READING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let (heard, now) = (hooked.heard.clone(), TURN.load(Ordering::SeqCst));
    drop(guard);
    // SAFETY: takes a virtual-key code by value; no pointers.
    let held = unsafe { GetAsyncKeyState(VK_MENU as i32) } < 0;
    // The hook must return at once; the words are read on a thread of their own.
    std::thread::spawn(move || {
        let _reading = Reading;
        std::thread::sleep(super::SETTLE);
        if let Some(words) = selected(pid)
            && TURN.load(Ordering::SeqCst) == now
        {
            let (area, scale) = monitor_area_and_scale(at);
            heard(Heard::Picked {
                words,
                at: [at.x as f32 / scale, at.y as f32 / scale],
                area,
                app: program(pid),
                held,
            });
        }
    });
}

/// Process `pid`'s program: its file name in lower case, as the rules list it, and that name
/// without `.exe` to show. Empty when Windows won't say.
fn program(pid: u32) -> (String, String) {
    let mut path = [0u16; 1024];
    let mut len = path.len() as u32;
    // SAFETY: the process handle is null-checked and closed once; `path` and `len` describe the
    // same live buffer in UTF-16 units, as `QueryFullProcessImageNameW` expects.
    let read = unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return Default::default();
        }
        let read =
            QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, path.as_mut_ptr(), &mut len);
        CloseHandle(process);
        read
    };
    if read == 0 {
        return Default::default();
    }
    let path = String::from_utf16_lossy(&path[..len as usize]);
    let file = path.rsplit('\\').next().unwrap_or_default();
    let name = file
        .get(..file.len().saturating_sub(4))
        .filter(|_| file.to_ascii_lowercase().ends_with(".exe"))
        .unwrap_or(file);
    (file.to_ascii_lowercase(), name.to_owned())
}

/// Pixels to points for `monitor`.
fn scale_for_monitor(monitor: HMONITOR) -> f32 {
    // SAFETY: `x` and `y` are live local out-params; the monitor handle is passed by value and an
    // invalid one only makes the call fail, which falls back to 96 DPI.
    unsafe {
        let (mut x, mut y) = (96, 96);
        let status = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y);
        let dpi = if status == 0 && x > 0 { x } else { 96 };
        dpi.max(96) as f32 / 96.0
    }
}

/// The work area of the display under `at` (in logical points) and that display's DPI scale,
/// queried from the same `HMONITOR` so mixed-DPI secondary displays place popups accurately.
fn monitor_area_and_scale(at: POINT) -> ([f32; 4], f32) {
    // SAFETY: `MONITOR_DEFAULTTONEAREST` always yields a monitor. `MONITORINFO` is a plain
    // repr(C) struct for which all-zero is valid, and `cbSize` is set before it is filled.
    unsafe {
        let monitor = MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST);
        let scale = scale_for_monitor(monitor);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(monitor, &mut info);
        let r = info.rcWork;
        let area = [r.left, r.top, r.right - r.left, r.bottom - r.top].map(|v| v as f32 / scale);
        (area, scale)
    }
}

/// What the focused element says it has selected, through UI Automation.
// Known limit: UI Automation only; apps without a text pattern (some Electron and game windows)
// show no bar. A Ctrl+C fallback is the upgrade if that matters, minding terminals.
fn selected(pid: u32) -> Option<String> {
    use crate::view::selection_bar::{MAX_SELECTION_BYTES, clip};
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    };
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationTextPattern, UIA_TextPatternId,
    };
    // SAFETY: COM is initialized on this thread before any call and uninitialized only after
    // the closure has dropped every interface it created; a failed init returns early.
    unsafe {
        // This thread is the read's own, so COM opens and closes with it.
        if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
            return None;
        }
        let words = (|| {
            let automation: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            let focused = automation.GetFocusedElement().ok()?;
            if focused
                .CurrentIsPassword()
                .map(|b| b.as_bool())
                .unwrap_or(true)
            {
                return None;
            }
            let focused_pid = focused.CurrentProcessId().ok()? as u32;
            if focused_pid == GetCurrentProcessId() || focused_pid != pid {
                return None;
            }
            let pattern: IUIAutomationTextPattern =
                focused.GetCurrentPatternAs(UIA_TextPatternId).ok()?;
            let ranges = pattern.GetSelection().ok()?;
            let mut out = String::new();
            for at in 0..ranges.Length().ok()? {
                let range = ranges.GetElement(at).ok()?;
                out.push_str(&range.GetText(32_000).ok()?.to_string());
                if out.len() >= MAX_SELECTION_BYTES {
                    break;
                }
            }
            Some(clip(out.trim(), MAX_SELECTION_BYTES).to_owned())
        })();
        CoUninitialize();
        words.filter(|words| !words.is_empty())
    }
}
