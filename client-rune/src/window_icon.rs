//! The exe's own icon (resource 1, from build.rs) on a window, which the taskbar and Alt+Tab
//! show; a window without one gets Windows' generic app icon. Shared by the client and setup.

use std::sync::OnceLock;

pub fn set_window_icon(window: &rune::WindowHandle) {
    use rune::raw_window_handle::RawWindowHandle;
    use windows_sys::Win32::{
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{
            GetSystemMetrics, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW,
            PostMessageW, SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON, WM_SETICON,
        },
    };

    let _ = window.with_raw_handle(|handle| {
        let RawWindowHandle::Win32(raw) = handle.as_raw() else {
            return;
        };
        // The two sizes are process-owned and Windows reclaims them on exit. Sharing by
        // resource ordinal would let the first size win for both icon slots.
        static ICONS: OnceLock<[(usize, isize); 2]> = OnceLock::new();
        // SAFETY: a null name gets this exe's module, ordinal 1 is a MAKEINTRESOURCE id, and
        // PostMessageW takes a raw HWND by value, so a stale one only makes the post fail.
        unsafe {
            let icons = ICONS.get_or_init(|| {
                let module = GetModuleHandleW(std::ptr::null());
                [
                    (ICON_SMALL, SM_CXSMICON, SM_CYSMICON),
                    (ICON_BIG, SM_CXICON, SM_CYICON),
                ]
                .map(|(slot, width, height)| {
                    let icon = LoadImageW(
                        module,
                        std::ptr::without_provenance(1),
                        IMAGE_ICON,
                        GetSystemMetrics(width),
                        GetSystemMetrics(height),
                        LR_DEFAULTCOLOR,
                    );
                    (slot as usize, icon as isize)
                })
            });
            for &(slot, icon) in icons {
                if icon != 0 {
                    PostMessageW(raw.hwnd.get() as _, WM_SETICON, slot, icon);
                }
            }
        }
    });
}
