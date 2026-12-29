//! Bounds only while pointing. Pixel access is a separate operation performed
//! for the final rectangle, on a worker, never via the system clipboard.
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "macos")]
pub(crate) use macos::{permit, windows};
#[cfg(target_os = "windows")]
pub(crate) use windows::windows;

#[cfg(not(target_os = "macos"))]
pub(crate) fn permit() -> bool {
    cfg!(target_os = "windows")
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(crate) fn windows() -> Vec<[f32; 4]> {
    Vec::new()
}

pub(crate) fn read(area: [i32; 4]) -> Option<Vec<u8>> {
    let [_, _, width, height] = area;
    if width <= 0 || height <= 0 || i64::from(width) * i64::from(height) > 32_000_000 {
        return None;
    }
    #[cfg(target_os = "macos")]
    let png = macos::read(area);
    #[cfg(target_os = "windows")]
    let png = windows::read(area);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let png: Option<Vec<u8>> = None;
    png.filter(|bytes| {
        bytes.len() <= crate::attachments::MAX_FILE_BYTES && bytes.starts_with(b"\x89PNG\r\n\x1a\n")
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn invalid_regions_are_rejected_before_any_screen_access() {
        for area in [[0, 0, 0, 15], [0, 0, 24, -1], [0, 0, i32::MAX, i32::MAX]] {
            assert!(super::read(area).is_none());
        }
    }
}
