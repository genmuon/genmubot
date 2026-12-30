use std::ptr::{addr_of_mut, null_mut};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, RECT},
    Graphics::{
        Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
        Gdi::*,
    },
    System::Threading::GetCurrentProcessId,
    UI::WindowsAndMessaging::{
        EnumWindows, GWL_EXSTYLE, GetWindowLongW, GetWindowRect, GetWindowThreadProcessId,
        IsIconic, IsWindowVisible, WS_EX_TOPMOST,
    },
};

pub(crate) fn windows() -> Vec<[f32; 4]> {
    unsafe extern "system" fn each(handle: HWND, data: LPARAM) -> i32 {
        let mut r = RECT::default();
        let mut cloaked = 0u32;
        let mut pid = 0u32;
        // SAFETY: EnumWindows supplies a valid HWND. Outputs have the exact
        // requested sizes and data borrows the caller's live vector.
        unsafe {
            if IsWindowVisible(handle) == 0 || IsIconic(handle) != 0 {
                return 1;
            }
            GetWindowThreadProcessId(handle, &mut pid);
            if pid == GetCurrentProcessId()
                && (GetWindowLongW(handle, GWL_EXSTYLE) & WS_EX_TOPMOST as i32) != 0
            {
                return 1;
            }
            if DwmGetWindowAttribute(
                handle,
                DWMWA_CLOAKED as u32,
                addr_of_mut!(cloaked).cast(),
                size_of::<u32>() as u32,
            ) >= 0
                && cloaked != 0
            {
                return 1;
            }
            if DwmGetWindowAttribute(
                handle,
                DWMWA_EXTENDED_FRAME_BOUNDS as u32,
                addr_of_mut!(r).cast(),
                size_of::<RECT>() as u32,
            ) < 0
                && GetWindowRect(handle, &mut r) == 0
            {
                return 1;
            }
            let out = &mut *(data as *mut Vec<[f32; 4]>);
            out.push([
                r.left as f32,
                r.top as f32,
                (r.right - r.left) as f32,
                (r.bottom - r.top) as f32,
            ]);
        }
        1
    }
    let mut areas = Vec::new();
    // SAFETY: enumeration is synchronous, the callback cannot outlive areas.
    unsafe {
        EnumWindows(Some(each), addr_of_mut!(areas) as LPARAM);
    }
    areas
}

pub(super) fn read([x, y, w, h]: [i32; 4]) -> Option<Vec<u8>> {
    use image::ImageEncoder;
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut data = null_mut();
    // SAFETY: the caller has bounded the pixel count. The selected top-down
    // 32-bit DIB has no row padding. Copy its bytes after flushing GDI and
    // restore the previous selection before releasing any native objects.
    let mut pixels = unsafe {
        let screen = GetDC(null_mut());
        if screen.is_null() {
            return None;
        }
        let dst = CreateCompatibleDC(screen);
        if dst.is_null() {
            ReleaseDC(null_mut(), screen);
            return None;
        }
        let bmp = CreateDIBSection(screen, &info, DIB_RGB_COLORS, &mut data, null_mut(), 0);
        let mut copy = None;
        if !bmp.is_null() {
            let old = SelectObject(dst, bmp);
            if !old.is_null() {
                if !data.is_null()
                    && BitBlt(dst, 0, 0, w, h, screen, x, y, SRCCOPY | CAPTUREBLT) != 0
                    && GdiFlush() != 0
                {
                    copy = Some(
                        std::slice::from_raw_parts(data.cast::<u8>(), (w * h * 4) as usize)
                            .to_vec(),
                    );
                }
                SelectObject(dst, old);
            }
            DeleteObject(bmp);
        }
        DeleteDC(dst);
        ReleaseDC(null_mut(), screen);
        copy?
    };
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        pixel[3] = 255;
    }
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(&pixels, w as u32, h as u32, image::ExtendedColorType::Rgba8)
        .ok()?;
    Some(png)
}
