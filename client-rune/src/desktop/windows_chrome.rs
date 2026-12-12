//! Rune's `CustomFrame` strips the native Win32 titlebar and handles resizing; this module tracks
//! the pre-minimized maximized state and draws our caption buttons alongside the team switcher.
use rune::{El, Icon, Tx, WindowHandle, el, icon, raw_window_handle::RawWindowHandle, row};
use rune_kit::Kit;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
    UI::{
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::{
            EnableMenuItem, GetCursorPos, GetSystemMenu, IsZoomed, MF_BYCOMMAND, MF_ENABLED,
            MF_GRAYED, PostMessageW, SC_MAXIMIZE, SC_MINIMIZE, SC_MOVE, SC_RESTORE, SC_SIZE,
            SIZE_MAXIMIZED, SIZE_RESTORED, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu,
            WM_NCDESTROY, WM_SIZE, WM_SYSCOMMAND,
        },
    },
};

use crate::model::State;

pub(crate) const HEIGHT: f32 = 34.0;
const STATE_SUBCLASS: usize = 0x474d_4652;

thread_local! {
    // The minimized placement reports only that it is minimized.
    pub(super) static LAST_MAXIMIZED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) fn with_hwnd<T>(window: &WindowHandle, action: impl FnOnce(HWND) -> T) -> Option<T> {
    window
        .with_raw_handle(|handle| match handle.as_raw() {
            RawWindowHandle::Win32(raw) => Some(action(raw.hwnd.get() as HWND)),
            _ => None,
        })
        .ok()
        .flatten()
}

pub(crate) fn install(window: &WindowHandle) {
    LAST_MAXIMIZED.set(false);
    let installed = with_hwnd(window, |hwnd| {
        // SAFETY: Rune invokes this on the owning thread, with a live HWND. The callback
        // carries no Rust data and removes itself when the native window is destroyed.
        // Do NOT intercept WM_NCHITTEST here: Rune's CustomFrame owns non-client hit testing,
        // WM_NCCALCSIZE, WM_NCACTIVATE, and Win11 rounded corners.
        unsafe { SetWindowSubclass(hwnd, Some(track_state), STATE_SUBCLASS, 0) != 0 }
    });
    if installed != Some(true) {
        eprintln!("Genmubot: could not install Windows window-state tracker");
    }
}

unsafe extern "system" fn track_state(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    if message == WM_NCDESTROY {
        // SAFETY: the function and ID are the pair registered for this HWND.
        unsafe { RemoveWindowSubclass(hwnd, Some(track_state), id) };
    }
    if message == WM_SIZE {
        match wparam as u32 {
            SIZE_MAXIMIZED => LAST_MAXIMIZED.set(true),
            SIZE_RESTORED => LAST_MAXIMIZED.set(false),
            _ => {}
        }
    }
    // SAFETY: Windows supplied the current message and subclass context.
    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
}

static MINIMIZE: Icon = Icon {
    name: "windows-minimize",
    view: 16.0,
    body: r#"<path d="M3 8h10" stroke="currentColor"/>"#,
};
static MAXIMIZE: Icon = Icon {
    name: "windows-maximize",
    view: 16.0,
    body: r#"<rect x="3.5" y="3.5" width="9" height="9" fill="none" stroke="currentColor"/>"#,
};
static RESTORE: Icon = Icon {
    name: "windows-restore",
    view: 16.0,
    body: r#"<path d="M6 5V3.5h6.5V10H11m-7.5-4.5H10v7H3.5z" fill="none" stroke="currentColor"/>"#,
};
static CLOSE: Icon = Icon {
    name: "windows-close",
    view: 16.0,
    body: r#"<path d="m3 3 10 10M13 3 3 13" stroke="currentColor"/>"#,
};

/// The caption strip: drags the window and opens the system menu, under whatever sits on it.
pub(crate) fn drag() -> El {
    el().key("windows-drag")
        .absolute(0.0, 0.0)
        .w_full()
        .h(HEIGHT)
        .window_drag()
        .on_secondary_press(|s: &mut State, _, _| system_menu(s))
}

/// The caption with its own strip, for screens that leave the caption's height empty.
pub(crate) fn controls(s: &State, k: &Kit) -> El {
    el().w_full()
        .h(HEIGHT)
        .absolute(0.0, 0.0)
        .child(drag())
        .child(buttons(s, k))
}

/// Minimize, maximize and close in the top-right corner, over the content.
pub(crate) fn buttons(s: &State, k: &Kit) -> El {
    // SAFETY: the native handle is borrowed only for the duration of IsZoomed.
    let maximized = s
        .caption_window
        .as_ref()
        .and_then(|window| with_hwnd(window, |hwnd| unsafe { IsZoomed(hwnd) != 0 }))
        .unwrap_or(false);
    let (label, glyph) = if maximized {
        ("还原窗口", &RESTORE)
    } else {
        ("最大化", &MAXIMIZE)
    };
    let switcher = (!s.onboarding.active() && !s.startup_update && s.fatal.is_none())
        .then(|| s.hooks.navigation().team_switcher_trigger(s, k, false))
        .flatten()
        .map(|trigger| row().h(HEIGHT).center_y().mr(4.0).child(trigger));
    row()
        .key("windows-caption")
        .pin(None, Some(0.0), Some(0.0), None)
        .h(HEIGHT)
        .center_y()
        .children(switcher)
        .child(
            button(k, "window-minimize", "最小化", &MINIMIZE)
                .on_press(|s: &mut State| system_command(s, |_| SC_MINIMIZE)),
        )
        .child(
            button(k, "window-maximize", label, glyph).on_press(|s: &mut State| {
                // SAFETY: with_hwnd holds the live window through the call.
                system_command(s, |hwnd| unsafe {
                    if IsZoomed(hwnd) != 0 {
                        SC_RESTORE
                    } else {
                        SC_MAXIMIZE
                    }
                });
            }),
        )
        .child(
            button(k, "window-close", "关闭窗口", &CLOSE)
                .hover(k.c.danger.bg)
                .on_press(|_: &mut State, tx: &mut Tx| tx.close_window()),
        )
}

fn button(k: &Kit, key: &str, label: &str, glyph: &'static Icon) -> El {
    el().key(key)
        .role("button")
        .label(crate::theme::tr(label))
        .focusable(true)
        .focus_ring(1.5, -1.0, k.c.border_focus)
        .size(46.0, HEIGHT)
        .center()
        .hover(crate::theme::hover_fill(k))
        .child(icon(glyph, 16.0).color(k.c.text_base))
}

fn system_command(s: &State, command: impl FnOnce(HWND) -> u32) {
    if let Some(window) = &s.caption_window {
        let _ = with_hwnd(window, |hwnd| {
            // SAFETY: post to the live HWND without reentering the Rune event loop.
            unsafe { PostMessageW(hwnd, WM_SYSCOMMAND, command(hwnd) as WPARAM, 0) }
        });
    }
}

fn system_menu(s: &State) {
    let Some(window) = &s.caption_window else {
        return;
    };
    let _ = with_hwnd(window, |hwnd| {
        let mut point = POINT::default();
        // SAFETY: Rune invokes this on the HWND's owner thread. The OS owns this menu;
        // its selection is posted back through the same system-command path as the buttons.
        unsafe {
            let menu = GetSystemMenu(hwnd, 0);
            if menu.is_null() || GetCursorPos(&mut point) == 0 {
                return;
            }
            let maximized = IsZoomed(hwnd) != 0;
            for (command, enabled) in [
                (SC_RESTORE, maximized),
                (SC_MAXIMIZE, !maximized),
                (SC_SIZE, !maximized),
                (SC_MOVE, !maximized),
            ] {
                EnableMenuItem(
                    menu,
                    command,
                    MF_BYCOMMAND | if enabled { MF_ENABLED } else { MF_GRAYED },
                );
            }
            let command = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                point.x,
                point.y,
                0,
                hwnd,
                std::ptr::null(),
            );
            if command != 0 {
                PostMessageW(hwnd, WM_SYSCOMMAND, command as WPARAM, 0);
            }
        }
    });
}
