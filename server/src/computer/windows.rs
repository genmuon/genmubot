//! This PC, when its Genmubot forwards to the owner's primary: the owner's own eyes and hands
//! on it, done in this process. There is no helper to install, and no bot comes this way.
use super::screen::Button as MouseButton;
use super::windows_input::{Button, Desktop, Event, State};
use desktop::Windows;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

/// Stands for this process where a Mac's helper proves its own.
#[cfg(windows)]
pub(super) const SELF: [u8; 32] = [1; 32];
static HELD: AtomicBool = AtomicBool::new(false);
static INPUT_STATE: Mutex<State> = Mutex::new(State::new());

const UNAVAILABLE: &str = "电脑未解锁或桌面会话不可用。";
const MAX_CLIPBOARD_BYTES: usize = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Monitor {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) left: i32,
    pub(super) top: i32,
    pub(super) width: i32,
    pub(super) height: i32,
    pub(super) main: bool,
}

impl Monitor {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "width": self.width,
            "height": self.height,
            "main": self.main,
        })
    }
}

pub(super) fn call(
    tool: &str,
    arguments: Value,
    mut current: impl FnMut() -> bool,
) -> Result<Value, String> {
    if !current() {
        return Err("电脑操作所属会话已变化。".into());
    }
    let releasing = tool == "control" && arguments["held"] != true;
    if releasing {
        release_input()?;
    }
    let available = desktop::available();
    if !available {
        release_input()?;
    }
    let done = desktop::with_dpi(|| match tool {
        "status" | "control" => {
            if tool == "control" {
                let held = arguments["held"] == true;
                if held && !available {
                    return Err(UNAVAILABLE.into());
                }
                HELD.store(held, Ordering::SeqCst);
            }
            Ok(status(available))
        }
        "request_permissions" if available => Ok(text("ok")),
        "displays" if available => {
            let list: Vec<Value> = desktop::monitors()
                .into_iter()
                .map(|m| m.to_json())
                .collect();
            Ok(text(&json!({ "displays": list }).to_string()))
        }
        "clipboard" if available => match arguments["action"].as_str() {
            Some("read") => {
                let (value, skipped) = desktop::clipboard_read()?;
                let reply = if skipped {
                    json!({ "text": "", "skipped": true })
                } else {
                    json!({ "text": value })
                };
                Ok(text(&reply.to_string()))
            }
            Some("write") => {
                let content = arguments["text"]
                    .as_str()
                    .ok_or_else(|| "输入无效".to_owned())?;
                if content.len() > MAX_CLIPBOARD_BYTES {
                    return Err("附件过大".into());
                }
                desktop::clipboard_write(content)?;
                Ok(text(&json!({ "ok": true }).to_string()))
            }
            _ => Err("输入无效".into()),
        },
        "power" => match arguments["action"].as_str() {
            Some("wake") => {
                desktop::wake()?;
                Ok(text(&json!({ "ok": true }).to_string()))
            }
            Some("lock") if available => {
                let _ = release_input();
                desktop::lock()?;
                Ok(text(&json!({ "ok": true }).to_string()))
            }
            Some("lock") => Err(UNAVAILABLE.into()),
            _ => Err("输入无效".into()),
        },
        "screen" if available => {
            check(&mut current)?;
            let display = arguments["display"].as_str();
            let data = desktop::screen(display)?;
            check(&mut current)?;
            Ok(
                json!({"isError":false,"content":[{"type":"image","data":data,"mimeType":"image/jpeg"}]}),
            )
        }
        "input" if available => serde_json::from_value(arguments)
            .map_err(|_| "输入无效".to_owned())
            .and_then(|input| {
                INPUT_STATE
                    .lock()
                    .unwrap()
                    .input(input, &mut Windows, || current() && desktop::available())
            })
            .map(|()| text("ok")),
        "request_permissions" | "displays" | "clipboard" | "screen" | "input" => {
            Err(UNAVAILABLE.into())
        }
        _ => Err("这台电脑只能由用户本人远程查看和操作。".into()),
    });
    if !desktop::available() {
        if tool == "power" {
            let _ = release_input();
            return done;
        }
        release_input()?;
        return if tool == "status" || releasing {
            Ok(status(false))
        } else {
            Err(UNAVAILABLE.into())
        };
    }
    done
}

fn status(available: bool) -> Value {
    let held = HELD.load(Ordering::SeqCst);
    text(
        &json!({"held":held,"active":false,"accessibility":available,"screen_recording":available})
            .to_string(),
    )
}

fn check(current: &mut impl FnMut() -> bool) -> Result<(), String> {
    if !current() {
        Err("电脑操作所属会话已变化。".into())
    } else if !desktop::available() {
        Err(UNAVAILABLE.into())
    } else {
        Ok(())
    }
}

fn session_available(process: Option<u32>, console: u32, default: bool, input: bool) -> bool {
    process.is_some_and(|id| id != 0 && id != u32::MAX && id == console) && default && input
}

fn text(text: &str) -> Value {
    json!({"isError":false,"content":[{"type":"text","text":text}]})
}

/// Only the outstanding downs accepted from our own operations are released.
pub fn release_input() -> Result<(), String> {
    INPUT_STATE.lock().unwrap().release(&mut Windows)
}

fn select_monitor(list: &[Monitor], display: Option<&str>) -> Option<Monitor> {
    match display {
        None | Some("main") => list
            .iter()
            .find(|m| m.main)
            .cloned()
            .or_else(|| list.first().cloned()),
        Some(id) => list.iter().find(|m| m.id == id).cloned(),
    }
}

#[cfg(windows)]
pub(super) fn target_monitor(display: Option<&str>) -> Option<Monitor> {
    select_monitor(&desktop::monitors(), display)
}

#[cfg(windows)]
pub(super) use desktop::{capture_region_bgra, draw_pointer};

#[cfg(not(test))]
mod desktop {
    use super::{Button, Desktop, Event, Monitor, MouseButton, MAX_CLIPBOARD_BYTES};
    use std::ffi::c_void;
    use std::time::Duration;
    use windows_sys::core::BOOL;
    use windows_sys::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, RECT};
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::System::RemoteDesktop::{
        ProcessIdToSessionId, WTSGetActiveConsoleSessionId,
    };
    use windows_sys::Win32::System::StationsAndDesktops::{
        GetThreadDesktop, GetUserObjectInformationW, UOI_IO, UOI_NAME,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
    use windows_sys::Win32::UI::HiDpi::{
        SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    const CF_UNICODETEXT: u32 = 13;
    const GMEM_MOVEABLE: u32 = 0x0002;
    const MONITORINFOF_PRIMARY: u32 = 1;
    const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
    const ES_DISPLAY_REQUIRED: u32 = 0x0000_0002;

    #[link(name = "user32")]
    extern "system" {
        fn OpenClipboard(hwnd_new_owner: HWND) -> BOOL;
        fn CloseClipboard() -> BOOL;
        fn EmptyClipboard() -> BOOL;
        fn GetClipboardData(format: u32) -> HANDLE;
        fn SetClipboardData(format: u32, mem: HANDLE) -> HANDLE;
        fn RegisterClipboardFormatW(format_name: *const u16) -> u32;
        fn IsClipboardFormatAvailable(format: u32) -> BOOL;
        fn LockWorkStation() -> BOOL;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalAlloc(flags: u32, bytes: usize) -> HGLOBAL;
        fn GlobalLock(mem: HGLOBAL) -> *mut c_void;
        fn GlobalUnlock(mem: HGLOBAL) -> BOOL;
        fn GlobalSize(mem: HGLOBAL) -> usize;
        fn SetThreadExecutionState(flags: u32) -> u32;
    }

    pub(super) fn available() -> bool {
        // SAFETY: out-parameters are live locals whose byte sizes are passed alongside; the
        // desktop handle from GetThreadDesktop is checked for null and needs no closing.
        unsafe {
            let mut process = 0;
            if ProcessIdToSessionId(GetCurrentProcessId(), &mut process) == 0
                || !super::session_available(
                    Some(process),
                    WTSGetActiveConsoleSessionId(),
                    true,
                    true,
                )
            {
                return false;
            }
            let desktop = GetThreadDesktop(GetCurrentThreadId());
            if desktop.is_null() {
                return false;
            }
            let mut name = [0u16; 8];
            let mut input = 0i32;
            let named = GetUserObjectInformationW(
                desktop,
                UOI_NAME,
                name.as_mut_ptr().cast(),
                size_of_val(&name) as u32,
                std::ptr::null_mut(),
            ) != 0;
            let receiving = GetUserObjectInformationW(
                desktop,
                UOI_IO,
                (&mut input as *mut i32).cast(),
                size_of_val(&input) as u32,
                std::ptr::null_mut(),
            ) != 0;
            super::session_available(
                Some(process),
                WTSGetActiveConsoleSessionId(),
                named && name == (*b"Default\0").map(u16::from),
                receiving && input != 0,
            )
        }
    }

    pub(super) fn with_dpi<T>(run: impl FnOnce() -> T) -> T {
        // SAFETY: takes a predefined DPI_AWARENESS_CONTEXT constant and only affects this thread.
        let was =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let result = run();
        // SAFETY: restores the context this same thread returned above.
        unsafe { SetThreadDpiAwarenessContext(was) };
        result
    }

    fn sanitize_monitor_id(raw: &str, fallback_index: usize) -> String {
        let trimmed = raw.trim_start_matches(['\\', '.']);
        let clean: String = trimmed
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            .take(64)
            .collect();
        if clean.is_empty() {
            format!("display-{}", fallback_index + 1)
        } else {
            clean
        }
    }

    /// # Safety
    ///
    /// Only for EnumDisplayMonitors: `data` must be a `*mut Vec<Monitor>` that is valid and not
    /// otherwise borrowed for the duration of the enumeration.
    unsafe extern "system" fn enum_monitor_proc(
        hmonitor: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        let list = &mut *(data as *mut Vec<Monitor>);
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(hmonitor, (&mut info.monitorInfo) as *mut MONITORINFO) != 0 {
            let rc = info.monitorInfo.rcMonitor;
            let width = rc.right - rc.left;
            let height = rc.bottom - rc.top;
            if width > 0 && height > 0 {
                let end = info
                    .szDevice
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(info.szDevice.len());
                let raw = String::from_utf16_lossy(&info.szDevice[..end]);
                let id = sanitize_monitor_id(&raw, list.len());
                let main = (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0;
                list.push(Monitor {
                    name: id.clone(),
                    id,
                    left: rc.left,
                    top: rc.top,
                    width,
                    height,
                    main,
                });
            }
        }
        1
    }

    pub(super) fn monitors() -> Vec<Monitor> {
        let mut list = Vec::<Monitor>::new();
        // SAFETY: EnumDisplayMonitors is synchronous, so `list` outlives every callback and is not
        // touched elsewhere meanwhile, as enum_monitor_proc requires.
        unsafe {
            let ptr = (&mut list as *mut Vec<Monitor>) as LPARAM;
            EnumDisplayMonitors(
                std::ptr::null_mut(),
                std::ptr::null(),
                Some(enum_monitor_proc),
                ptr,
            );
        }
        if list.is_empty() {
            // SAFETY: GetSystemMetrics takes a plain index and has no preconditions.
            let (w, h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
            if w > 0 && h > 0 {
                list.push(Monitor {
                    id: "main".into(),
                    name: "Main Display".into(),
                    left: 0,
                    top: 0,
                    width: w,
                    height: h,
                    main: true,
                });
            }
        }
        list
    }

    fn target_monitor(display: Option<&str>) -> Option<Monitor> {
        super::select_monitor(&monitors(), display)
    }

    /// The pointer on the screen: its cursor, where its picture starts in a copy of the desktop
    /// rectangle scaled to `(dst_w, dst_h)`, and how many rows it takes. None while it is hidden
    /// or elsewhere.
    fn pointer(
        origin_x: i32,
        origin_y: i32,
        src_w: i32,
        src_h: i32,
        dst_w: i32,
        dst_h: i32,
    ) -> Option<(HCURSOR, i32, i32, i32)> {
        let mut cursor = CURSORINFO {
            cbSize: size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        let (mut icon, mut mask) = (ICONINFO::default(), BITMAP::default());
        // SAFETY: the out-structs are live locals, CURSORINFO with its size filled in, and both
        // bitmaps GetIconInfo hands over are deleted here.
        unsafe {
            if GetCursorInfo(&mut cursor) == 0 || cursor.flags & CURSOR_SHOWING == 0 {
                return None;
            }
            if GetIconInfo(cursor.hCursor, &mut icon) != 0 {
                if !icon.hbmMask.is_null() {
                    GetObjectW(
                        icon.hbmMask.cast(),
                        size_of::<BITMAP>() as i32,
                        (&raw mut mask).cast(),
                    );
                    DeleteObject(icon.hbmMask.cast());
                }
                if icon.hbmColor.is_null() {
                    // One without colours keeps two masks above each other.
                    mask.bmHeight /= 2;
                } else {
                    DeleteObject(icon.hbmColor.cast());
                }
            }
        }
        let rel_x = cursor.ptScreenPos.x - origin_x;
        let rel_y = cursor.ptScreenPos.y - origin_y;
        let near = rel_x >= -64 && rel_x < src_w + 64 && rel_y >= -64 && rel_y < src_h + 64;
        near.then(|| {
            let scale_x = f64::from(dst_w) / f64::from(src_w);
            let scale_y = f64::from(dst_h) / f64::from(src_h);
            // It is drawn at its own size, so its hot spot is not scaled.
            (
                cursor.hCursor,
                (f64::from(rel_x) * scale_x) as i32 - icon.xHotspot as i32,
                (f64::from(rel_y) * scale_y) as i32 - icon.yHotspot as i32,
                mask.bmHeight,
            )
        })
    }

    /// Top row first, 32 bits a pixel.
    fn bgra_info(width: i32, height: i32) -> BITMAPINFO {
        BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    /// Draws the live pointer into `pixels`, a picture laid out as [`capture_region_bgra`] does.
    pub(in crate::computer) fn draw_pointer(
        origin_x: i32,
        origin_y: i32,
        src_w: i32,
        src_h: i32,
        dst_w: i32,
        dst_h: i32,
        pixels: &mut [u8],
    ) {
        let Some((cursor, x, y, height)) = pointer(origin_x, origin_y, src_w, src_h, dst_w, dst_h)
        else {
            return;
        };
        // Only the rows it covers go through GDI.
        let (top, bottom) = (y.max(0), (y + height).min(dst_h));
        if top >= bottom {
            return;
        }
        let row = dst_w as usize * 4;
        let Some(covered) = pixels.get_mut(top as usize * row..bottom as usize * row) else {
            return;
        };
        // SAFETY: each GDI handle is null-checked and released on every path; the section holds
        // `dst_w * (bottom - top)` 32-bit pixels, which is `covered.len()` bytes, and is read back
        // after GdiFlush, before it is deleted.
        unsafe {
            let memory = CreateCompatibleDC(std::ptr::null_mut());
            if memory.is_null() {
                return;
            }
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(
                memory,
                &bgra_info(dst_w, bottom - top),
                DIB_RGB_COLORS,
                &mut bits,
                std::ptr::null_mut(),
                0,
            );
            if !bitmap.is_null() {
                let old = SelectObject(memory, bitmap);
                let bits = bits.cast::<u8>();
                bits.copy_from_nonoverlapping(covered.as_ptr(), covered.len());
                DrawIconEx(
                    memory,
                    x,
                    y - top,
                    cursor,
                    0,
                    0,
                    0,
                    std::ptr::null_mut(),
                    DI_NORMAL,
                );
                GdiFlush();
                bits.copy_to_nonoverlapping(covered.as_mut_ptr(), covered.len());
                SelectObject(memory, old);
                DeleteObject(bitmap);
            }
            DeleteDC(memory);
        }
    }

    /// Captures the `(origin_x, origin_y, src_w, src_h)` desktop rectangle into `pixels` as
    /// top-down 32-bit BGRA scaled to `(dst_w, dst_h)`, compositing the live cursor when visible.
    pub(in crate::computer) fn capture_region_bgra(
        origin_x: i32,
        origin_y: i32,
        src_w: i32,
        src_h: i32,
        dst_w: i32,
        dst_h: i32,
        pixels: &mut Vec<u8>,
    ) -> bool {
        if src_w <= 0 || src_h <= 0 || dst_w <= 0 || dst_h <= 0 {
            return false;
        }
        pixels.resize(dst_w as usize * dst_h as usize * 4, 0);
        // SAFETY: each GDI handle is null-checked and released on every path; `pixels` holds
        // `dst_w * dst_h` 32-bit pixels matching the top-down DIB that `GetDIBits` writes.
        unsafe {
            let screen = GetDC(std::ptr::null_mut());
            if screen.is_null() {
                return false;
            }
            let memory = CreateCompatibleDC(screen);
            if memory.is_null() {
                ReleaseDC(std::ptr::null_mut(), screen);
                return false;
            }
            let bitmap = CreateCompatibleBitmap(screen, dst_w, dst_h);
            if bitmap.is_null() {
                DeleteDC(memory);
                ReleaseDC(std::ptr::null_mut(), screen);
                return false;
            }
            let old = SelectObject(memory, bitmap);
            SetStretchBltMode(memory, HALFTONE);
            SetBrushOrgEx(memory, 0, 0, std::ptr::null_mut());
            let mut copied = StretchBlt(
                memory,
                0,
                0,
                dst_w,
                dst_h,
                screen,
                origin_x,
                origin_y,
                src_w,
                src_h,
                SRCCOPY | CAPTUREBLT,
            ) != 0;
            // A copy of the screen leaves the pointer out.
            if copied {
                if let Some((cursor, x, y, _)) =
                    pointer(origin_x, origin_y, src_w, src_h, dst_w, dst_h)
                {
                    DrawIconEx(
                        memory,
                        x,
                        y,
                        cursor,
                        0,
                        0,
                        0,
                        std::ptr::null_mut(),
                        DI_NORMAL,
                    );
                }
            }
            SelectObject(memory, old);
            if copied {
                let mut info = bgra_info(dst_w, dst_h);
                let rows = GetDIBits(
                    memory,
                    bitmap,
                    0,
                    dst_h as u32,
                    pixels.as_mut_ptr().cast(),
                    &mut info,
                    DIB_RGB_COLORS,
                );
                copied = rows == dst_h;
            }
            DeleteObject(bitmap);
            DeleteDC(memory);
            ReleaseDC(std::ptr::null_mut(), screen);
            copied
        }
    }

    /// The selected (or primary) display with the pointer in it, as a JPEG.
    pub(super) fn screen(display: Option<&str>) -> Result<String, String> {
        use base64::Engine;
        let failed = || "无法截取屏幕。".to_owned();
        let monitor = target_monitor(display).ok_or_else(failed)?;
        let (origin_x, origin_y, w, h) = (monitor.left, monitor.top, monitor.width, monitor.height);
        if w <= 0 || h <= 0 {
            return Err(failed());
        }
        // Larger than what a bot is shown: text has to stay readable on a phone.
        let scale = (1600.0 / f64::from(w.max(h))).min(1.0);
        let fit = |n: i32| ((f64::from(n) * scale) as i32).max(1);
        let (tw, th) = (fit(w), fit(h));
        let mut pixels = Vec::new();
        if !capture_region_bgra(origin_x, origin_y, w, h, tw, th, &mut pixels) {
            return Err(failed());
        }
        let mut jpeg = Vec::new();
        jpeg_encoder::Encoder::new(&mut jpeg, 75)
            .encode(&pixels, tw as u16, th as u16, jpeg_encoder::ColorType::Bgra)
            .map_err(|_| failed())?;
        Ok(base64::engine::general_purpose::STANDARD.encode(jpeg))
    }

    fn exclude_monitor_clipboard_format() -> u32 {
        static FORMAT: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
        *FORMAT.get_or_init(|| {
            let wide: Vec<u16> = "ExcludeClipboardContentFromMonitorProcessing\0"
                .encode_utf16()
                .collect();
            // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call.
            unsafe { RegisterClipboardFormatW(wide.as_ptr()) }
        })
    }

    pub(super) fn clipboard_read() -> Result<(String, bool), String> {
        let exclude_format = exclude_monitor_clipboard_format();
        // SAFETY: the clipboard is open while its handle is used; the slice covers at most
        // GlobalSize / 2 units of the locked block and is dropped before GlobalUnlock.
        unsafe {
            if OpenClipboard(std::ptr::null_mut()) == 0 {
                return Err("电脑操作失败了。".into());
            }
            if exclude_format != 0 && IsClipboardFormatAvailable(exclude_format) != 0 {
                CloseClipboard();
                return Ok((String::new(), true));
            }
            let handle = GetClipboardData(CF_UNICODETEXT);
            if handle.is_null() {
                CloseClipboard();
                return Ok((String::new(), false));
            }
            let byte_len = GlobalSize(handle);
            let ptr = GlobalLock(handle) as *const u16;
            if ptr.is_null() {
                CloseClipboard();
                return Err("电脑操作失败了。".into());
            }
            let max_units = (byte_len / 2).min(MAX_CLIPBOARD_BYTES);
            let slice = std::slice::from_raw_parts(ptr, max_units);
            let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
            let mut text = String::from_utf16_lossy(&slice[..end]);
            GlobalUnlock(handle);
            CloseClipboard();
            if text.len() > MAX_CLIPBOARD_BYTES {
                let mut boundary = MAX_CLIPBOARD_BYTES;
                while boundary > 0 && !text.is_char_boundary(boundary) {
                    boundary -= 1;
                }
                text.truncate(boundary);
            }
            Ok((text, false))
        }
    }

    pub(super) fn clipboard_write(content: &str) -> Result<(), String> {
        let mut wide: Vec<u16> = content.encode_utf16().collect();
        wide.push(0);
        let bytes = wide.len().saturating_mul(2);
        // SAFETY: the locked block is `bytes` long, exactly wide.len() u16s; ownership of `mem`
        // passes to the clipboard only when SetClipboardData succeeds, else it is freed.
        unsafe {
            let mem = GlobalAlloc(GMEM_MOVEABLE, bytes);
            if mem.is_null() {
                return Err("电脑操作失败了。".into());
            }
            let ptr = GlobalLock(mem) as *mut u16;
            if ptr.is_null() {
                GlobalFree(mem);
                return Err("电脑操作失败了。".into());
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
            GlobalUnlock(mem);
            if OpenClipboard(std::ptr::null_mut()) == 0 {
                GlobalFree(mem);
                return Err("电脑操作失败了。".into());
            }
            if EmptyClipboard() == 0 {
                CloseClipboard();
                GlobalFree(mem);
                return Err("电脑操作失败了。".into());
            }
            let set = SetClipboardData(CF_UNICODETEXT, mem);
            CloseClipboard();
            if set.is_null() {
                GlobalFree(mem);
                return Err("电脑操作失败了。".into());
            }
            Ok(())
        }
    }

    pub(super) fn wake() -> Result<(), String> {
        // SAFETY: SendInput reads exactly one INPUT from a live local with the correct cbSize.
        unsafe {
            SetThreadExecutionState(ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
            let nudge = mouse(MOUSEEVENTF_MOVE, 0);
            SendInput(1, &nudge, size_of::<INPUT>() as i32);
        }
        Ok(())
    }

    pub(super) fn lock() -> Result<(), String> {
        // SAFETY: LockWorkStation takes no arguments and has no preconditions.
        unsafe {
            if LockWorkStation() == 0 {
                Err("电脑操作失败了。".into())
            } else {
                Ok(())
            }
        }
    }

    fn mouse(flags: MOUSE_EVENT_FLAGS, data: i32) -> INPUT {
        INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dwFlags: flags,
                    mouseData: data as u32,
                    ..Default::default()
                },
            },
        }
    }

    fn key(vk: VIRTUAL_KEY, unit: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: unit,
                    dwFlags: flags,
                    ..Default::default()
                },
            },
        }
    }

    pub(super) struct Windows;

    impl Desktop for Windows {
        fn send(&mut self, events: &[Event]) -> usize {
            let inputs: Vec<_> = events
                .iter()
                .map(|event| match *event {
                    Event::Down(button) => button_input(button, false),
                    Event::Up(button) => button_input(button, true),
                    Event::Wheel { horizontal, amount } => mouse(
                        if horizontal {
                            MOUSEEVENTF_HWHEEL
                        } else {
                            MOUSEEVENTF_WHEEL
                        },
                        amount,
                    ),
                })
                .collect();
            // SAFETY: the count and element size describe the live `inputs` buffer exactly.
            unsafe {
                SendInput(
                    inputs.len() as u32,
                    inputs.as_ptr(),
                    size_of::<INPUT>() as i32,
                ) as usize
            }
        }

        fn pressed(&self, button: Button) -> bool {
            let vk = match button {
                Button::Key(vk) => vk,
                Button::Unicode(_) => return false,
                Button::Mouse(MouseButton::Middle) => VK_MBUTTON,
                // SAFETY: the GetAsyncKeyState calls in this arm take plain virtual-key codes.
                // Yield to either physical primary button, including when Windows swaps their roles.
                Button::Mouse(MouseButton::Left | MouseButton::Right) => {
                    return unsafe {
                        GetAsyncKeyState(i32::from(VK_LBUTTON)) < 0
                            || GetAsyncKeyState(i32::from(VK_RBUTTON)) < 0
                    }
                }
            };
            // SAFETY: GetAsyncKeyState takes a plain virtual-key code.
            unsafe { GetAsyncKeyState(i32::from(vk)) < 0 }
        }

        fn at(&mut self, x: f64, y: f64, display: Option<&str>) -> Result<(), String> {
            let monitor = target_monitor(display).ok_or_else(|| "无法移动指针。".to_owned())?;
            let px = monitor.left + (x * f64::from((monitor.width - 1).max(0))).round() as i32;
            let py = monitor.top + (y * f64::from((monitor.height - 1).max(0))).round() as i32;
            // SAFETY: SetCursorPos takes plain coordinates and reports failure through its result.
            match unsafe { SetCursorPos(px, py) } {
                0 => Err("无法移动指针。".to_owned()),
                _ => Ok(()),
            }
        }

        fn pause(&mut self) {
            std::thread::sleep(Duration::from_millis(20));
        }

        fn double_click_time(&self) -> Duration {
            // SAFETY: GetDoubleClickTime takes no arguments and has no preconditions.
            Duration::from_millis(unsafe { GetDoubleClickTime() }.into())
        }
    }

    fn button_input(button: Button, up: bool) -> INPUT {
        match button {
            Button::Key(vk) => {
                // Without the flag these are the keypad's: with Num Lock on, Shift+arrow then
                // moves the caret and selects nothing.
                let extended = matches!(vk, VK_PRIOR..=VK_DOWN | VK_INSERT | VK_DELETE);
                key(
                    vk,
                    0,
                    if extended { KEYEVENTF_EXTENDEDKEY } else { 0 }
                        | if up { KEYEVENTF_KEYUP } else { 0 },
                )
            }
            Button::Unicode(unit) => key(
                0,
                unit,
                KEYEVENTF_UNICODE | if up { KEYEVENTF_KEYUP } else { 0 },
            ),
            Button::Mouse(btn) => mouse(
                match (btn, up) {
                    (MouseButton::Left, false) => MOUSEEVENTF_LEFTDOWN,
                    (MouseButton::Left, true) => MOUSEEVENTF_LEFTUP,
                    (MouseButton::Right, false) => MOUSEEVENTF_RIGHTDOWN,
                    (MouseButton::Right, true) => MOUSEEVENTF_RIGHTUP,
                    (MouseButton::Middle, false) => MOUSEEVENTF_MIDDLEDOWN,
                    (MouseButton::Middle, true) => MOUSEEVENTF_MIDDLEUP,
                },
                0,
            ),
        }
    }
}

#[cfg(test)]
mod desktop {
    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::time::Duration;

    struct Memory {
        available: bool,
        current: bool,
        captures: usize,
        last_display: Option<String>,
        lock_on_return: bool,
        moves: usize,
        events: Vec<Event>,
        limits: VecDeque<usize>,
        lock_on_capture: bool,
        expire_on_capture: bool,
        lock_on_pause: bool,
        clipboard: String,
        clipboard_excluded: bool,
        wakes: usize,
        locks: usize,
        fail_send_when_unavailable: bool,
        events_at_lock: Option<usize>,
    }

    impl Default for Memory {
        fn default() -> Self {
            Self {
                available: true,
                current: true,
                captures: 0,
                last_display: None,
                lock_on_return: false,
                moves: 0,
                events: vec![],
                limits: VecDeque::new(),
                lock_on_capture: false,
                expire_on_capture: false,
                lock_on_pause: false,
                clipboard: String::new(),
                clipboard_excluded: false,
                wakes: 0,
                locks: 0,
                fail_send_when_unavailable: false,
                events_at_lock: None,
            }
        }
    }

    thread_local! {
        static MEMORY: RefCell<Memory> = RefCell::new(Memory::default());
    }

    pub(super) fn available() -> bool {
        MEMORY.with_borrow(|memory| memory.available)
    }

    pub(super) fn with_dpi<T>(run: impl FnOnce() -> T) -> T {
        let result = run();
        MEMORY.with_borrow_mut(|memory| memory.available &= !memory.lock_on_return);
        result
    }

    pub(super) fn monitors() -> Vec<Monitor> {
        vec![
            Monitor {
                id: "DISPLAY1".into(),
                name: "DISPLAY1".into(),
                left: 0,
                top: 0,
                width: 1920,
                height: 1080,
                main: true,
            },
            Monitor {
                id: "DISPLAY2".into(),
                name: "DISPLAY2".into(),
                left: 1920,
                top: 0,
                width: 2560,
                height: 1440,
                main: false,
            },
        ]
    }

    #[cfg(windows)]
    pub(in crate::computer) fn capture_region_bgra(
        _origin_x: i32,
        _origin_y: i32,
        _src_w: i32,
        _src_h: i32,
        _dst_w: i32,
        _dst_h: i32,
        _pixels: &mut Vec<u8>,
    ) -> bool {
        false
    }

    #[cfg(windows)]
    pub(in crate::computer) fn draw_pointer(
        _origin_x: i32,
        _origin_y: i32,
        _src_w: i32,
        _src_h: i32,
        _dst_w: i32,
        _dst_h: i32,
        _pixels: &mut [u8],
    ) {
    }

    pub(super) fn screen(display: Option<&str>) -> Result<String, String> {
        MEMORY.with_borrow_mut(|memory| {
            memory.captures += 1;
            memory.last_display = display.map(str::to_owned);
            memory.available &= !memory.lock_on_capture;
            memory.current &= !memory.expire_on_capture;
        });
        Ok("synthetic frame".into())
    }

    pub(super) fn clipboard_read() -> Result<(String, bool), String> {
        Ok(MEMORY.with_borrow(|memory| {
            if memory.clipboard_excluded {
                (String::new(), true)
            } else {
                (memory.clipboard.clone(), false)
            }
        }))
    }

    pub(super) fn clipboard_write(content: &str) -> Result<(), String> {
        MEMORY.with_borrow_mut(|memory| memory.clipboard = content.to_owned());
        Ok(())
    }

    pub(super) fn wake() -> Result<(), String> {
        MEMORY.with_borrow_mut(|memory| memory.wakes += 1);
        Ok(())
    }

    pub(super) fn lock() -> Result<(), String> {
        MEMORY.with_borrow_mut(|memory| {
            memory.events_at_lock = Some(memory.events.len());
            memory.locks += 1;
            memory.available = false;
        });
        Ok(())
    }

    pub(super) struct Windows;

    impl Desktop for Windows {
        fn send(&mut self, events: &[Event]) -> usize {
            MEMORY.with_borrow_mut(|memory| {
                if memory.fail_send_when_unavailable && !memory.available {
                    return 0;
                }
                let sent = memory
                    .limits
                    .pop_front()
                    .unwrap_or(events.len())
                    .min(events.len());
                memory.events.extend_from_slice(&events[..sent]);
                sent
            })
        }
        fn pressed(&self, _button: Button) -> bool {
            false
        }
        fn at(&mut self, _x: f64, _y: f64, display: Option<&str>) -> Result<(), String> {
            MEMORY.with_borrow_mut(|memory| {
                memory.moves += 1;
                memory.last_display = display.map(str::to_owned);
            });
            Ok(())
        }
        fn pause(&mut self) {
            MEMORY.with_borrow_mut(|memory| memory.available &= !memory.lock_on_pause);
        }
        fn double_click_time(&self) -> Duration {
            Duration::from_millis(500)
        }
    }

    fn run(tool: &str, arguments: Value) -> Result<Value, String> {
        call(tool, arguments, || {
            MEMORY.with_borrow(|memory| memory.current)
        })
    }

    fn reset() {
        release_input().unwrap();
        HELD.store(false, Ordering::SeqCst);
        MEMORY.set(Memory::default());
    }

    #[test]
    fn only_the_current_unlocked_console_desktop_is_available() {
        assert!(session_available(Some(1), 1, true, true));
        for (process, console, default, input) in [
            (None, 1, true, true),
            (Some(0), 0, true, true),
            (Some(u32::MAX), u32::MAX, true, true),
            (Some(1), u32::MAX, true, true),
            (Some(1), 2, true, true),
            (Some(1), 1, false, true),
            (Some(1), 1, true, false),
        ] {
            assert!(!session_available(process, console, default, input));
        }
    }

    #[test]
    fn desktop_dispatch_fails_closed_and_preserves_owned_input_cleanup() {
        reset();
        let status = run("status", json!({})).unwrap();
        let status: Value =
            serde_json::from_str(status["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(status["accessibility"], true);
        assert_eq!(status["screen_recording"], true);
        run("control", json!({"held":true})).unwrap();
        assert_eq!(
            run("screen", json!({"display":"DISPLAY2"})).unwrap()["content"][0]["data"],
            "synthetic frame"
        );
        MEMORY.with_borrow(|m| assert_eq!(m.last_display.as_deref(), Some("DISPLAY2")));
        run("input", json!({"kind":"key","key":"ctrl+c"})).unwrap();
        MEMORY.with_borrow(|m| {
            assert_eq!(m.captures, 1);
            assert_eq!(m.events.len(), 4);
        });

        // Multi-monitor list, clipboard read/write, and power actions.
        let disp = run("displays", json!({})).unwrap();
        let disp_json: Value =
            serde_json::from_str(disp["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(disp_json["displays"].as_array().unwrap().len(), 2);

        run("clipboard", json!({"action":"write","text":"hello pc"})).unwrap();
        let clip = run("clipboard", json!({"action":"read"})).unwrap();
        let clip_json: Value =
            serde_json::from_str(clip["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(clip_json["text"], "hello pc");

        run("power", json!({"action":"wake"})).unwrap();
        MEMORY.with_borrow(|m| assert_eq!(m.wakes, 1));
        run("power", json!({"action":"lock"})).unwrap();
        MEMORY.with_borrow(|m| assert_eq!(m.locks, 1));

        reset();
        MEMORY.with_borrow_mut(|m| m.available = false);
        let status = run("status", json!({})).unwrap();
        let status: Value =
            serde_json::from_str(status["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(status["accessibility"], false);
        assert_eq!(status["screen_recording"], false);
        for (tool, args) in [
            ("screen", json!({})),
            ("input", json!({"kind":"key","key":"ctrl+c"})),
            ("control", json!({"held":true})),
            ("request_permissions", json!({})),
            ("displays", json!({})),
            ("clipboard", json!({"action":"read"})),
            ("power", json!({"action":"lock"})),
        ] {
            assert!(run(tool, args).is_err(), "{tool} while unavailable");
        }
        run("control", json!({"held":false})).unwrap();
        MEMORY.with_borrow(|m| {
            assert_eq!(m.captures, 0);
            assert!(m.events.is_empty());
            assert_eq!(m.moves, 0);
        });

        for tool in ["screen", "request_permissions", "input"] {
            reset();
            MEMORY.with_borrow_mut(|m| m.lock_on_return = true);
            assert!(
                run(tool, json!({"kind":"key","key":"ctrl+c"})).is_err(),
                "{tool} at return boundary"
            );
        }
        for (tool, args) in [("status", json!({})), ("control", json!({"held":false}))] {
            reset();
            MEMORY.with_borrow_mut(|m| m.lock_on_return = true);
            let result = run(tool, args).unwrap();
            let status: Value =
                serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
            assert_eq!(status["accessibility"], false);
            assert_eq!(status["screen_recording"], false);
        }

        for locked in [false, true] {
            reset();
            MEMORY.with_borrow_mut(|m| {
                m.lock_on_capture = locked;
                m.expire_on_capture = !locked;
            });
            assert!(run("screen", json!({})).is_err());
            MEMORY.with_borrow(|m| assert_eq!(m.captures, 1));
        }

        reset();
        MEMORY.with_borrow_mut(|m| m.current = false);
        assert!(run("screen", json!({})).is_err());
        assert!(run("input", json!({"kind":"key","key":"ctrl+c"})).is_err());
        MEMORY.with_borrow(|m| {
            assert_eq!(m.captures, 0);
            assert!(m.events.is_empty());
        });

        reset();
        MEMORY.with_borrow_mut(|m| m.lock_on_pause = true);
        assert!(run(
            "input",
            json!({"kind":"drag","x":0.1,"y":0.2,"to_x":0.8,"to_y":0.9})
        )
        .is_err());
        MEMORY.with_borrow(|m| {
            assert_eq!(m.moves, 2);
            assert_eq!(
                m.events,
                vec![
                    Event::Down(Button::Mouse(MouseButton::Left)),
                    Event::Up(Button::Mouse(MouseButton::Left))
                ]
            );
        });

        reset();
        // A retained down still needs cleanup after the desktop becomes unavailable.
        MEMORY.with_borrow_mut(|m| m.limits = [1, 0].into());
        assert!(run("input", json!({"kind":"key","key":"ctrl+c"})).is_err());
        MEMORY.with_borrow_mut(|m| {
            m.events.clear();
            m.available = false;
        });
        run("control", json!({"held":false})).unwrap();
        MEMORY.with_borrow(|m| assert_eq!(m.events, vec![Event::Up(Button::Key(0x11))]));

        reset();
        MEMORY.with_borrow_mut(|m| {
            m.fail_send_when_unavailable = true;
            m.clipboard = "secret".into();
            m.clipboard_excluded = true;
        });
        let skipped = run("clipboard", json!({"action":"read"})).unwrap();
        let skipped_json: Value =
            serde_json::from_str(skipped["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(skipped_json["text"], "");
        assert_eq!(skipped_json["skipped"], true);

        // Hold a key, then lock: input must be released while Default desktop is still active,
        // and lock must succeed even though post-lock SendInput fails on the secure desktop.
        run("input", json!({"kind":"key_down","key":"shift"})).unwrap();
        run("power", json!({"action":"lock"})).unwrap();
        MEMORY.with_borrow(|m| {
            assert_eq!(m.locks, 1);
            assert_eq!(m.events_at_lock, Some(2));
            assert_eq!(
                m.events,
                vec![Event::Down(Button::Key(0x10)), Event::Up(Button::Key(0x10))]
            );
        });
        reset();
    }

    #[test]
    fn target_monitor_rejects_unknown_ids() {
        let list = monitors();
        assert_eq!(
            select_monitor(&list, None).map(|m| m.id),
            Some("DISPLAY1".into())
        );
        assert_eq!(
            select_monitor(&list, Some("main")).map(|m| m.id),
            Some("DISPLAY1".into())
        );
        assert_eq!(
            select_monitor(&list, Some("DISPLAY2")).map(|m| m.id),
            Some("DISPLAY2".into())
        );
        assert_eq!(select_monitor(&list, Some("UNKNOWN")), None);
    }
}
