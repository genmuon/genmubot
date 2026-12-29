//! Authenticate the desktop Unix socket against the installed helper's running code.
use std::ffi::{c_char, c_void, CStr, CString, OsStr};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::null;
use tokio::net::UnixStream;

type CFType = *const c_void;

extern "C" {
    static mach_task_self_: u32;
    fn task_info(task: u32, flavor: u32, info: *mut i32, count: *mut u32) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(value: CFType);
    fn CFDataCreate(allocator: CFType, bytes: *const u8, count: isize) -> CFType;
    fn CFDataGetBytePtr(data: CFType) -> *const u8;
    fn CFDataGetLength(data: CFType) -> isize;
    fn CFDictionaryCreate(
        allocator: CFType,
        keys: *const CFType,
        values: *const CFType,
        count: isize,
        key_callbacks: CFType,
        value_callbacks: CFType,
    ) -> CFType;
    fn CFDictionaryGetValue(dict: CFType, key: CFType) -> CFType;
    fn CFNumberGetValue(number: CFType, kind: isize, value: *mut c_void) -> u8;
    fn CFStringCreateWithCString(allocator: CFType, text: *const c_char, encoding: u32) -> CFType;
    fn CFURLCreateFromFileSystemRepresentation(
        allocator: CFType,
        path: *const u8,
        length: isize,
        directory: u8,
    ) -> CFType;
    fn CFURLGetFileSystemRepresentation(
        url: CFType,
        resolve_against_base: u8,
        path: *mut u8,
        max_length: isize,
    ) -> u8;
}

#[link(name = "Security", kind = "framework")]
extern "C" {
    static kSecGuestAttributeAudit: CFType;
    static kSecCodeInfoFlags: CFType;
    static kSecCodeInfoUnique: CFType;
    fn SecStaticCodeCreateWithPath(url: CFType, flags: u32, code: *mut CFType) -> i32;
    fn SecStaticCodeCheckValidity(code: CFType, flags: u32, requirement: CFType) -> i32;
    fn SecCodeCopySigningInformation(code: CFType, flags: u32, info: *mut CFType) -> i32;
    fn SecRequirementCreateWithString(text: CFType, flags: u32, requirement: *mut CFType) -> i32;
    fn SecCodeCopyGuestWithAttributes(
        host: CFType,
        attributes: CFType,
        flags: u32,
        guest: *mut CFType,
    ) -> i32;
    fn SecCodeCheckValidity(code: CFType, flags: u32, requirement: CFType) -> i32;
    fn SecCodeCopyPath(code: CFType, flags: u32, url: *mut CFType) -> i32;
}

struct Owned(CFType);

impl Owned {
    fn new(value: CFType) -> Option<Self> {
        if value.is_null() {
            return None;
        }
        Some(Self(value))
    }

    fn from_result(call: impl FnOnce(*mut CFType) -> i32) -> Option<Self> {
        let mut value = null();
        if call(&mut value) != 0 {
            return None;
        }
        Self::new(value)
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: `Owned` only wraps non-null objects from Create/Copy calls, which return a +1
        // reference this value alone owns, and it releases that reference exactly once.
        unsafe { CFRelease(self.0) };
    }
}

const SIGNING_INFORMATION: u32 = 1 << 1;
const HARDENED_RUNTIME: i32 = 1 << 16;
const CF_NUMBER_SINT32: isize = 3;
const UTF8: u32 = 0x08000100;

fn signed_hash(app: &Path) -> Option<[u8; 20]> {
    let path = app.as_os_str().as_bytes();
    // SAFETY: `path` outlives the URL creation and its length is passed alongside it; every CF
    // object is null-checked and held in `Owned` while used; the signing dictionary's values are
    // Apple-documented CFNumber/CFData, and the 20 hash bytes are copied out while `info` lives.
    unsafe {
        let url = Owned::new(CFURLCreateFromFileSystemRepresentation(
            null(),
            path.as_ptr(),
            path.len().try_into().ok()?,
            1,
        ))?;
        let code = Owned::from_result(|out| SecStaticCodeCreateWithPath(url.0, 0, out))?;
        if SecStaticCodeCheckValidity(code.0, 0, null()) != 0 {
            return None;
        }
        let info = Owned::from_result(|out| {
            SecCodeCopySigningInformation(code.0, SIGNING_INFORMATION, out)
        })?;
        let flags = CFDictionaryGetValue(info.0, kSecCodeInfoFlags);
        let mut value = 0i32;
        if flags.is_null()
            || CFNumberGetValue(flags, CF_NUMBER_SINT32, (&mut value as *mut i32).cast()) == 0
            || value & HARDENED_RUNTIME == 0
        {
            return None;
        }
        let hash = CFDictionaryGetValue(info.0, kSecCodeInfoUnique);
        if hash.is_null() || CFDataGetLength(hash) != 20 {
            return None;
        }
        std::slice::from_raw_parts(CFDataGetBytePtr(hash), 20)
            .try_into()
            .ok()
    }
}

pub(super) struct Identity {
    app: PathBuf,
    hash: [u8; 20],
    requirement: CString,
}

impl Identity {
    pub(super) fn new(app: &Path) -> Option<Self> {
        // Pin the code shipped with this installation before starting any bot.
        let expected = app.parent()?.canonicalize().ok()?.join(app.file_name()?);
        if app.canonicalize().ok()? != expected {
            return None;
        }
        let hash = signed_hash(&expected)?;
        let hex = hash
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let requirement = CString::new(format!("cdhash H\"{hex}\"")).ok()?;
        Some(Self {
            app: expected,
            hash,
            requirement,
        })
    }

    pub(super) fn is_installed(&self) -> bool {
        signed_hash(&self.app) == Some(self.hash)
    }

    pub(super) fn authenticate(&self, stream: &UnixStream) -> Option<[u8; 32]> {
        let token = peer_token(stream)?;
        self.validate(&token)?;
        // A listener can write and then exec into another image with the same PID.
        // An authenticated helper waits for our request before sending any bytes.
        let mut byte = 0u8;
        // SAFETY: the fd is borrowed from the live `stream`; `byte` is a writable 1-byte buffer.
        let read = unsafe {
            libc::recv(
                stream.as_raw_fd(),
                (&mut byte as *mut u8).cast(),
                1,
                libc::MSG_PEEK | libc::MSG_DONTWAIT,
            )
        };
        (read == -1 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock)
            .then_some(token)
    }

    fn validate(&self, token: &[u8; 32]) -> Option<()> {
        // SAFETY: `token` provides the 32 bytes CFDataCreate copies; CF objects are null-checked
        // and kept in `Owned` while used; `path` is a PATH_MAX buffer passed with its length.
        unsafe {
            let data = Owned::new(CFDataCreate(null(), token.as_ptr(), 32))?;
            // Security consumes the dictionary synchronously. The key is its own constant and
            // the CFData outlives the dictionary, so neither needs callbacks.
            let attrs = Owned::new(CFDictionaryCreate(
                null(),
                &kSecGuestAttributeAudit,
                &data.0,
                1,
                null(),
                null(),
            ))?;
            let guest =
                Owned::from_result(|out| SecCodeCopyGuestWithAttributes(null(), attrs.0, 0, out))?;
            let url = Owned::from_result(|out| SecCodeCopyPath(guest.0, 0, out))?;
            let mut path = [0u8; libc::PATH_MAX as usize];
            if CFURLGetFileSystemRepresentation(url.0, 1, path.as_mut_ptr(), path.len() as isize)
                == 0
                || Path::new(OsStr::from_bytes(
                    CStr::from_bytes_until_nul(&path).ok()?.to_bytes(),
                )) != self.app
            {
                return None;
            }
            let text = Owned::new(CFStringCreateWithCString(
                null(),
                self.requirement.as_ptr(),
                UTF8,
            ))?;
            let requirement =
                Owned::from_result(|out| SecRequirementCreateWithString(text.0, 0, out))?;
            (SecCodeCheckValidity(guest.0, 0, requirement.0) == 0).then_some(())
        }
    }
}

pub(super) fn peer_token(stream: &UnixStream) -> Option<[u8; 32]> {
    // Darwin's audit_token_t is eight 32-bit words, including PID and process generation.
    let mut token = [0u8; 32];
    let mut length = token.len() as libc::socklen_t;
    // SAFETY: the fd is borrowed from the live `stream`; `token` is a writable buffer whose size is
    // passed in `length`, which the kernel updates.
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERTOKEN,
            token.as_mut_ptr().cast(),
            &mut length,
        )
    };
    (result == 0 && length as usize == token.len()).then_some(token)
}

pub(super) fn self_token() -> Option<[u8; 32]> {
    const TASK_AUDIT_TOKEN: u32 = 15;
    let mut words = [0u32; 8];
    let mut count = words.len() as u32;
    // SAFETY: mach_task_self_ is set by the runtime before main and never changes; `words` holds
    // `count` writable 32-bit words, which is the size TASK_AUDIT_TOKEN writes.
    let result = unsafe {
        task_info(
            mach_task_self_,
            TASK_AUDIT_TOKEN,
            words.as_mut_ptr().cast(),
            &mut count,
        )
    };
    (result == 0 && count as usize == words.len()).then(|| {
        let mut token = [0u8; 32];
        for (bytes, word) in token.as_chunks_mut::<4>().0.iter_mut().zip(words) {
            bytes.copy_from_slice(&word.to_ne_bytes());
        }
        token
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn current_process_token_matches_its_socket_peer() {
        let (left, right) = UnixStream::pair().unwrap();
        let token = self_token().unwrap();
        assert_eq!(peer_token(&left), Some(token));
        assert_eq!(peer_token(&right), Some(token));
        assert_eq!(
            u32::from_ne_bytes(token[20..24].try_into().unwrap()),
            std::process::id()
        );
    }
}
