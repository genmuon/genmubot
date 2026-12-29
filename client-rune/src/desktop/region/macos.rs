use std::{
    ffi::c_void,
    process::{Command, Stdio},
};

type Ref = *const c_void;

// CGPoint + CGSize use doubles on both supported macOS architectures.
#[repr(C)]
#[derive(Default)]
struct Bounds {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
    fn CGWindowListCopyWindowInfo(options: u32, relative: u32) -> Ref;
    fn CGRectMakeWithDictionaryRepresentation(values: Ref, out: *mut Bounds) -> bool;
    static kCGWindowBounds: Ref;
    static kCGWindowLayer: Ref;
}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFArrayGetCount(array: Ref) -> isize;
    fn CFArrayGetValueAtIndex(array: Ref, idx: isize) -> Ref;
    fn CFDictionaryGetValue(dict: Ref, key: Ref) -> Ref;
    fn CFNumberGetValue(number: Ref, ty: isize, value: *mut i32) -> bool;
    fn CFRelease(obj: Ref);
}

pub(crate) fn permit() -> bool {
    // SAFETY: No argument lifetimes. Called only by the explicit selection button.
    unsafe { CGPreflightScreenCaptureAccess() || CGRequestScreenCaptureAccess() }
}

pub(crate) fn windows() -> Vec<[f32; 4]> {
    let mut areas = Vec::new();
    // SAFETY: the owned list contains window dictionaries in front-to-back
    // order. Their values remain borrowed until the matching CFRelease.
    unsafe {
        let list = CGWindowListCopyWindowInfo(1 | 16, 0); // on-screen, exclude desktop elements
        if list.is_null() {
            return areas;
        }
        for i in 0..CFArrayGetCount(list) {
            let dict = CFArrayGetValueAtIndex(list, i);
            let layer = CFDictionaryGetValue(dict, kCGWindowLayer);
            let bounds = CFDictionaryGetValue(dict, kCGWindowBounds);
            let mut z = 0;
            let mut r = Bounds::default();
            if !layer.is_null()
                && CFNumberGetValue(layer, 3, &mut z)
                && z == 0
                && !bounds.is_null()
                && CGRectMakeWithDictionaryRepresentation(bounds, &mut r)
            {
                areas.push([r.x as f32, r.y as f32, r.width as f32, r.height as f32]);
            }
        }
        CFRelease(list);
    }
    areas
}

pub(super) fn read([x, y, w, h]: [i32; 4]) -> Option<Vec<u8>> {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .ok()?;
    let file = dir.path().join("region.png");
    let status = Command::new("/usr/sbin/screencapture")
        .args(["-x", "-t", "png"])
        .arg(format!("-R{x},{y},{w},{h}"))
        .arg(&file)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?;
    if !status.success() {
        return None;
    }
    crate::attachments::read_file(&file).ok()
}
