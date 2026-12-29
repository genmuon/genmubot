//! Loads the app's UI library and finds one of its entry points. Shared by the launcher
//! (`main.rs`), which loads the bundled library, and the bundled library, which loads a hot one.

use std::path::Path;

/// `symbol` in `library`, which is loaded for good: whatever runs in it runs until the process
/// ends. Every entry point of the UI library is `extern "C" fn() -> i32`.
pub fn entry(library: &Path, symbol: &str) -> Result<extern "C" fn() -> i32, String> {
    let entry = load(library, symbol).map_err(|error| format!("{}: {error}", library.display()))?;
    // SAFETY: the UI library's entry points (lib.rs) all have this signature.
    Ok(unsafe { std::mem::transmute::<*const (), extern "C" fn() -> i32>(entry) })
}

fn load(library: &Path, symbol: &str) -> Result<*const (), String> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let path = CString::new(library.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    let name = CString::new(symbol).map_err(|e| e.to_string())?;
    // SAFETY: dlerror returns null or a NUL-terminated message, read before any other dl* call
    // on this thread can replace it.
    let error = || unsafe {
        let text = libc::dlerror();
        if text.is_null() {
            "dlopen failed".to_owned()
        } else {
            std::ffi::CStr::from_ptr(text)
                .to_string_lossy()
                .into_owned()
        }
    };
    // SAFETY: both strings are NUL-terminated and outlive the calls.
    let handle = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    if handle.is_null() {
        return Err(error());
    }
    // SAFETY: `handle` is a non-null dlopen handle that is never closed, and `name` outlives
    // the call.
    let entry = unsafe { libc::dlsym(handle, name.as_ptr()) };
    if entry.is_null() {
        return Err(error());
    }
    Ok(entry.cast())
}
