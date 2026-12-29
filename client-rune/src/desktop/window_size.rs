//! The last placement of the main window, shared by the accounts on this computer.
use serde::{Deserialize, Serialize};
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
};

const FILE: &str = ".genmubot/app/window-size";

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "platform", rename_all = "lowercase")]
enum Placement {
    Size { width: f32, height: f32 },
    Mac { frame: String, fullscreen: bool },
    Windows { normal: [i32; 4], maximized: bool },
}

#[derive(Default)]
struct Memory {
    profile: PathBuf,
    current: Option<Placement>,
    written: Option<Placement>,
}

thread_local! {
    static MEMORY: RefCell<Memory> = RefCell::new(Memory::default());
    #[cfg(any(target_os = "macos", windows))]
    static RESTORE_ON_SHOW: Cell<bool> = const { Cell::new(false) };
    static MIN: Cell<(f32, f32)> = const { Cell::new((0.0, 0.0)) };
}

fn possible((width, height): (f32, f32), min: (f32, f32)) -> bool {
    width >= min.0 - 1.0 && height >= min.1 - 1.0
}

/// Keep reading the old `1280x860` size-only file.
fn parse(text: &str, min: (f32, f32), screen: Option<(f32, f32)>) -> Option<Placement> {
    if let Ok(placement) = serde_json::from_str(text) {
        match &placement {
            Placement::Mac { frame, .. }
                if frame.split_whitespace().count() == 8
                    && frame
                        .split_whitespace()
                        .all(|part| part.parse::<i32>().is_ok()) =>
            {
                return Some(placement);
            }
            Placement::Windows {
                normal: [left, top, right, bottom],
                ..
            } if right > left && bottom > top => {
                return Some(placement);
            }
            _ => return None,
        }
    }
    let (width, height) = text.trim().split_once('x')?;
    let size = (width.parse::<f32>().ok()?, height.parse::<f32>().ok()?);
    if !size.0.is_finite() || !size.1.is_finite() || !possible(size, min) {
        return None;
    }
    let limit = screen
        .filter(|screen| screen.0 >= min.0 && screen.1 >= min.1)
        .unwrap_or((f32::INFINITY, f32::INFINITY));
    Some(Placement::Size {
        width: size.0.min(limit.0),
        height: size.1.min(limit.1),
    })
}

pub(crate) fn restore(profile: &Path, min: (f32, f32)) -> Option<(f32, f32)> {
    MIN.set(min);
    #[cfg(any(target_os = "macos", windows))]
    let screen = super::edge::screen();
    #[cfg(not(any(target_os = "macos", windows)))]
    let screen = None;
    let current = std::fs::read_to_string(profile.join(FILE))
        .ok()
        .and_then(|text| parse(&text, min, screen));
    let size = match current {
        Some(Placement::Size { width, height }) => Some((width, height)),
        _ => None,
    };
    MEMORY.with(|memory| {
        *memory.borrow_mut() = Memory {
            profile: profile.to_owned(),
            written: current.clone(),
            current,
        };
    });
    size
}

#[cfg(any(test, not(any(target_os = "macos", windows))))]
pub(crate) fn observe([width, height]: [f32; 2]) {
    let size = (width.round(), height.round());
    if size.0 >= 1.0 && size.1 >= 1.0 && possible(size, MIN.get()) {
        remember(Placement::Size {
            width: size.0,
            height: size.1,
        });
    }
}

fn remember(placement: Placement) {
    MEMORY.with(|memory| memory.borrow_mut().current = Some(placement));
}

#[cfg(any(target_os = "macos", windows))]
pub(crate) fn on_window(window: &rune::WindowHandle) {
    RESTORE_ON_SHOW.set(false);
    let placement = MEMORY.with(|memory| memory.borrow().current.clone());
    #[cfg(target_os = "macos")]
    mac::attach(window, placement);
    #[cfg(windows)]
    {
        RESTORE_ON_SHOW.set(matches!(placement, Some(Placement::Windows { .. })));
        on_show(window);
    }
}

#[cfg(any(target_os = "macos", windows))]
pub(crate) fn on_show(window: &rune::WindowHandle) {
    if RESTORE_ON_SHOW.get() {
        #[cfg(target_os = "macos")]
        mac::restore_fullscreen(window);
        #[cfg(windows)]
        win::restore(window);
    }
}

/// Capture before Rune releases the native window. The return value keeps Linux's
/// size-only restore when the compositor creates a replacement window.
pub(crate) fn save() -> Option<(f32, f32)> {
    #[cfg(any(target_os = "macos", windows))]
    if !RESTORE_ON_SHOW.get() {
        super::NATIVE_WINDOW.with(|slot| {
            if let Some(window) = slot.borrow().as_ref() {
                #[cfg(target_os = "macos")]
                mac::capture(window);
                #[cfg(windows)]
                win::capture(window);
            }
        });
    }
    MEMORY.with(|memory| {
        let mut memory = memory.borrow_mut();
        let current = memory.current.clone()?;
        if memory.written.as_ref() != Some(&current) && !memory.profile.as_os_str().is_empty() {
            let text = match &current {
                Placement::Size { width, height } => format!("{width}x{height}"),
                _ => serde_json::to_string(&current).ok()?,
            };
            if super::accounts::note(&memory.profile, FILE, &text).is_ok() {
                memory.written = Some(current.clone());
            }
        }
        match current {
            Placement::Size { width, height } => Some((width, height)),
            _ => None,
        }
    })
}

#[cfg(target_os = "macos")]
pub(crate) use mac::prepare_widget;

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use objc2::{MainThreadMarker, rc::Retained, runtime::ProtocolObject};
    use objc2_app_kit::{
        NSView, NSWindow, NSWindowStyleMask, NSWindowWillCloseNotification,
        NSWindowWillEnterFullScreenNotification,
    };
    use objc2_foundation::{NSNotificationCenter, NSObjectProtocol, NSString};

    struct Observer(Retained<ProtocolObject<dyn NSObjectProtocol>>);

    impl Drop for Observer {
        fn drop(&mut self) {
            // SAFETY: removes the observer installed by attach on this thread.
            unsafe { NSNotificationCenter::defaultCenter().removeObserver((*self.0).as_ref()) };
        }
    }

    thread_local! {
        static OBSERVERS: RefCell<Vec<Observer>> = const { RefCell::new(Vec::new()) };
    }

    fn with_window(window: &rune::WindowHandle, action: impl FnOnce(&NSWindow)) {
        let _ = window.with_raw_handle(|handle| {
            let rune::raw_window_handle::RawWindowHandle::AppKit(raw) = handle.as_raw() else {
                return;
            };
            if MainThreadMarker::new().is_none() {
                return;
            }
            // SAFETY: Rune lends its live NSView on the checked main thread.
            let view = unsafe { raw.ns_view.cast::<NSView>().as_ref() };
            if let Some(native) = view.window() {
                action(&native);
            }
        });
    }

    // A widget can change native windows under the pointer. An AppKit closing
    // animation would leave the previous size visible behind the new surface.
    pub(crate) fn prepare_widget(window: rune::WindowHandle) {
        with_window(&window, |native| {
            native.setAnimationBehavior(objc2_app_kit::NSWindowAnimationBehavior::None);
        });
    }

    fn fullscreen(window: &NSWindow) -> bool {
        window.styleMask().contains(NSWindowStyleMask::FullScreen)
    }

    fn capture_frame(native: &NSWindow, fullscreen: bool) {
        remember(Placement::Mac {
            frame: native.stringWithSavedFrame().to_string(),
            fullscreen,
        });
    }

    pub(super) fn attach(window: &rune::WindowHandle, placement: Option<Placement>) {
        with_window(window, |native| {
            if let Some(Placement::Mac { frame, fullscreen }) = placement {
                // AppKit saves the display along with the frame and adjusts it when that display is gone.
                native.setFrameFromString(&NSString::from_str(&frame));
                RESTORE_ON_SHOW.set(fullscreen);
            }
            // SAFETY: AppKit delivers these notifications for this NSWindow on the main thread.
            let observers = unsafe {
                [
                    (NSWindowWillEnterFullScreenNotification, true),
                    (NSWindowWillCloseNotification, false),
                ]
                .into_iter()
                .map(|(name, entering_fullscreen)| {
                    let handle = window.clone();
                    let block = block2::RcBlock::new(move |_| {
                        with_window(&handle, |native| {
                            // AppKit closes the native window before Rune's quit callback.
                            if entering_fullscreen || !RESTORE_ON_SHOW.get() && !fullscreen(native)
                            {
                                capture_frame(native, entering_fullscreen);
                            }
                        });
                    });
                    Observer(
                        NSNotificationCenter::defaultCenter()
                            .addObserverForName_object_queue_usingBlock(
                                Some(name),
                                Some(native),
                                None,
                                &block,
                            ),
                    )
                })
                .collect()
            };
            OBSERVERS.replace(observers);
        });
    }

    pub(super) fn restore_fullscreen(window: &rune::WindowHandle) {
        with_window(window, |native| {
            if native.isVisible() {
                RESTORE_ON_SHOW.set(false);
                if !fullscreen(native) {
                    native.toggleFullScreen(None);
                }
            }
        });
    }

    pub(super) fn capture(window: &rune::WindowHandle) {
        with_window(window, |native| {
            if (native.isVisible() || native.isMiniaturized()) && !fullscreen(native) {
                capture_frame(native, false);
            }
        });
    }
}

#[cfg(windows)]
mod win {
    use super::super::windows_chrome::{LAST_MAXIMIZED, with_hwnd};
    use super::*;
    use windows_sys::Win32::{
        Foundation::RECT,
        UI::WindowsAndMessaging::{
            GetWindowPlacement, IsIconic, IsWindowVisible, SW_SHOWMAXIMIZED, SW_SHOWNORMAL,
            SetWindowPlacement, ShowWindow, WINDOWPLACEMENT,
        },
    };

    pub(super) fn capture(window: &rune::WindowHandle) {
        with_hwnd(window, |hwnd| {
            let mut placement = WINDOWPLACEMENT {
                length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            // SAFETY: Rune lends the live HWND on its owner thread; the output is initialized.
            unsafe {
                if IsWindowVisible(hwnd) != 0 && GetWindowPlacement(hwnd, &mut placement) != 0 {
                    let RECT {
                        left,
                        top,
                        right,
                        bottom,
                    } = placement.rcNormalPosition;
                    remember(Placement::Windows {
                        normal: [left, top, right, bottom],
                        maximized: if IsIconic(hwnd) != 0 {
                            LAST_MAXIMIZED.get()
                        } else {
                            placement.showCmd == SW_SHOWMAXIMIZED as u32
                        },
                    });
                }
            }
        });
    }

    pub(super) fn restore(window: &rune::WindowHandle) {
        let Some(Placement::Windows {
            normal: [left, top, right, bottom],
            maximized,
        }) = MEMORY.with(|memory| memory.borrow().current.clone())
        else {
            return;
        };
        with_hwnd(window, |hwnd| {
            // SAFETY: Rune lends the live HWND on its owner thread. SetWindowPlacement
            // uses the same workspace coordinates as GetWindowPlacement and keeps it onscreen.
            unsafe {
                if IsWindowVisible(hwnd) != 0 {
                    RESTORE_ON_SHOW.set(false);
                    let placed = SetWindowPlacement(
                        hwnd,
                        &WINDOWPLACEMENT {
                            length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                            showCmd: SW_SHOWNORMAL as u32,
                            rcNormalPosition: RECT {
                                left,
                                top,
                                right,
                                bottom,
                            },
                            ..Default::default()
                        },
                    );
                    // Move to the saved display before maximizing on it.
                    if placed != 0 && maximized {
                        ShowWindow(hwnd, SW_SHOWMAXIMIZED);
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_size_stays_between_the_minimum_and_the_screen() {
        let min = (380.0, 500.0);
        let size = |width, height| Some(Placement::Size { width, height });
        assert_eq!(parse("1400x900\n", min, None), size(1400.0, 900.0));
        assert_eq!(
            parse("3000x2000", min, Some((1512.0, 982.0))),
            size(1512.0, 982.0)
        );
        assert_eq!(parse("100x-5", min, None), None);
        assert_eq!(parse("380x500", min, None), size(380.0, 500.0));
        assert_eq!(parse("900x700", min, Some((0.0, 0.0))), size(900.0, 700.0));
        for broken in ["", "1400", "x", "wide x tall", "NaNx900", "1400xinf"] {
            assert_eq!(parse(broken, min, None), None, "{broken:?}");
        }
    }

    #[test]
    fn placement_round_trips_without_losing_normal_bounds_when_expanded() {
        let home = tempfile::tempdir().unwrap();
        let min = (380.0, 500.0);
        assert_eq!(restore(home.path(), min), None);
        for placement in [
            Placement::Mac {
                frame: "-900 30 840 600 -1000 0 1000 1000 ".into(),
                fullscreen: true,
            },
            Placement::Windows {
                normal: [-900, 30, -60, 630],
                maximized: true,
            },
        ] {
            remember(placement.clone());
            assert_eq!(save(), None);
            assert_eq!(restore(home.path(), min), None);
            MEMORY.with(|memory| assert_eq!(memory.borrow().current.as_ref(), Some(&placement)));
        }
    }

    #[test]
    fn a_closed_window_saves_its_size_once() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(restore(home.path(), (380.0, 500.0)), None);
        assert_eq!(save(), None);
        observe([1400.4, 900.0]);
        observe([0.0, 0.0]);
        observe([128.0, 22.4]);
        assert_eq!(save(), Some((1400.0, 900.0)));
        let file = home.path().join(FILE);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "1400x900");
        std::fs::remove_file(&file).unwrap();
        assert_eq!(save(), Some((1400.0, 900.0)));
        assert!(!file.exists());
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(96))]

        /// `parse()` clamps saved sizes to `[min - 1, screen]` when screen >= min, rejects
        /// sub-minimum or inverted Windows rects, and requires exactly 8 integer tokens for Mac
        /// frames.
        #[test]
        fn window_placement_parse_clamps_sizes_and_validates_platform_bounds(
            w in 100.0f32..4000.0,
            h in 100.0f32..3000.0,
            sw in 380.0f32..3840.0,
            sh in 500.0f32..2160.0,
            left in -2000i32..2000,
            top in -2000i32..2000,
            dx in -500i32..1500,
            dy in -500i32..1500,
            mac_tokens in proptest::collection::vec(-2000i32..2000, 0..=10),
        ) {
            let min = (380.0, 500.0);
            let w0 = w.round();
            let h0 = h.round();
            let parsed = parse(&format!("{w0:.0}x{h0:.0}"), min, Some((sw, sh)));
            if w0 >= min.0 - 1.0 && h0 >= min.1 - 1.0 {
                match parsed {
                    Some(Placement::Size { width, height }) => {
                        proptest::prop_assert!(width <= sw + 0.01 && height <= sh + 0.01);
                        proptest::prop_assert!(width >= min.0 - 1.0 && height >= min.1 - 1.0);
                    }
                    other => proptest::prop_assert!(false, "expected Size, got {:?}", other),
                }
            } else {
                proptest::prop_assert_eq!(parsed, None);
            }

            let win_json = serde_json::json!({
                "platform": "windows",
                "normal": [left, top, left + dx, top + dy],
                "maximized": false
            })
            .to_string();
            proptest::prop_assert_eq!(parse(&win_json, min, None).is_some(), dx > 0 && dy > 0);

            let frame = mac_tokens
                .iter()
                .map(i32::to_string)
                .collect::<Vec<_>>()
                .join(" ");
            let mac_json = serde_json::json!({
                "platform": "mac",
                "frame": frame,
                "fullscreen": false
            })
            .to_string();
            proptest::prop_assert_eq!(parse(&mac_json, min, None).is_some(), mac_tokens.len() == 8);
        }
    }
}
