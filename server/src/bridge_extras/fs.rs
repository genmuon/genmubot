//! No-follow workspace file I/O, bounded reads, session persistence, and optimistic file versioning.
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::path::Component;
use std::{
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[cfg(target_os = "linux")]
const BRIDGE_DIR_FLAGS: libc::c_int = libc::O_DIRECTORY | libc::O_PATH;
#[cfg(target_os = "macos")]
const BRIDGE_DIR_FLAGS: libc::c_int = libc::O_SEARCH | libc::O_DIRECTORY;
#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
const BRIDGE_DIR_FLAGS: libc::c_int = libc::O_DIRECTORY;

fn normalized_anchor_path(path: &Path) -> std::io::Result<PathBuf> {
    if path.as_os_str().is_empty() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    #[cfg(target_os = "macos")]
    {
        for (link, real) in [
            ("/var", "/private/var"),
            ("/tmp", "/private/tmp"),
            ("/etc", "/private/etc"),
        ] {
            if let Ok(rest) = abs.strip_prefix(link) {
                return Ok(Path::new(real).join(rest));
            }
        }
    }
    Ok(abs)
}

#[cfg(unix)]
fn open_dir_no_follow(path: &Path) -> std::io::Result<std::fs::File> {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::OpenOptionsExt;

    let abs = normalized_anchor_path(path)?;
    let mut parts = abs.components().filter(|c| *c != Component::CurDir);
    if parts.next() != Some(Component::RootDir) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let mut dir = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(BRIDGE_DIR_FLAGS | libc::O_NOFOLLOW)
        .open("/")?;
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(std::io::ErrorKind::InvalidInput.into());
        };
        let c_name = CString::new(name.as_bytes()).map_err(|_| std::io::ErrorKind::InvalidInput)?;
        let flags = libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | BRIDGE_DIR_FLAGS;
        // SAFETY: `dir` is an open directory fd and `c_name` is a NUL-terminated component.
        let fd = unsafe { libc::openat(dir.as_raw_fd(), c_name.as_ptr(), flags) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: `openat` returned a fresh owned file descriptor.
        dir = unsafe { std::fs::File::from_raw_fd(fd) };
    }
    Ok(dir)
}

#[cfg(unix)]
fn split_parent_and_leaf(path: &Path) -> std::io::Result<(std::fs::File, std::ffi::CString)> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let abs = normalized_anchor_path(path)?;
    let mut parts: Vec<&std::ffi::OsStr> = Vec::new();
    let mut saw_root = false;
    for part in abs.components() {
        match part {
            Component::RootDir => saw_root = true,
            Component::CurDir => {}
            Component::Normal(name) => parts.push(name),
            Component::ParentDir | Component::Prefix(_) => {
                return Err(std::io::ErrorKind::InvalidInput.into());
            }
        }
    }
    let Some(leaf) = parts.pop() else {
        return Err(std::io::ErrorKind::InvalidInput.into());
    };
    if !saw_root {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let mut parent = PathBuf::from("/");
    for part in parts {
        parent.push(part);
    }
    let dir = open_dir_no_follow(&parent)?;
    let c_leaf = CString::new(leaf.as_bytes()).map_err(|_| std::io::ErrorKind::InvalidInput)?;
    Ok((dir, c_leaf))
}

#[cfg(unix)]
pub(super) fn open_file_no_follow_read(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::fd::{AsRawFd, FromRawFd};

    let (dir, c_leaf) = split_parent_and_leaf(path)?;
    let flags = libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK;
    // SAFETY: `dir` is a pinned directory fd and `c_leaf` is a NUL-terminated single segment.
    let fd = unsafe { libc::openat(dir.as_raw_fd(), c_leaf.as_ptr(), flags) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `openat` returned a fresh owned file descriptor.
    Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

#[cfg(unix)]
pub(super) fn open_file_no_follow_write(
    path: &Path,
    create_new: bool,
) -> std::io::Result<std::fs::File> {
    use std::os::fd::{AsRawFd, FromRawFd};

    let (dir, c_leaf) = split_parent_and_leaf(path)?;
    let mut flags = libc::O_RDWR | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK;
    if create_new {
        flags |= libc::O_CREAT | libc::O_EXCL;
    }
    // SAFETY: `dir` is a pinned directory fd and `c_leaf` is a NUL-terminated single segment.
    let fd = unsafe { libc::openat(dir.as_raw_fd(), c_leaf.as_ptr(), flags, 0o666) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `openat` returned a fresh owned file descriptor.
    Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

#[cfg(not(unix))]
pub(super) fn open_file_no_follow_read(path: &Path) -> std::io::Result<std::fs::File> {
    let abs = normalized_anchor_path(path)?;
    let parent = abs.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    let leaf = abs.file_name().ok_or(std::io::ErrorKind::InvalidInput)?;
    let dir = crate::attachments::workspace_files::open_workspace_root(parent)
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::NotFound))?;
    crate::attachments::workspace_files::open_existing_workspace_child(&dir, leaf, false)
}

#[cfg(windows)]
pub(super) fn open_file_no_follow_write(
    path: &Path,
    create_new: bool,
) -> std::io::Result<std::fs::File> {
    use std::os::windows::{fs::MetadataExt, io::AsRawHandle};
    use windows_sys::Wdk::Storage::FileSystem::{FILE_CREATE, FILE_NON_DIRECTORY_FILE, FILE_OPEN};
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileType, FILE_ATTRIBUTE_REPARSE_POINT, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_DISK,
    };

    let abs = normalized_anchor_path(path)?;
    let parent = abs.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    let leaf = abs.file_name().ok_or(std::io::ErrorKind::InvalidInput)?;
    let dir = crate::attachments::workspace_files::open_workspace_root(parent)
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::NotFound))?;
    let disposition = if create_new { FILE_CREATE } else { FILE_OPEN };
    let file = crate::attachments::workspace_files::nt_workspace_child_secured(
        &dir,
        leaf,
        FILE_GENERIC_READ | FILE_GENERIC_WRITE,
        FILE_NON_DIRECTORY_FILE,
        disposition,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        None,
    )?;
    // SAFETY: `file` is a live handle owned by this function.
    if unsafe { GetFileType(file.as_raw_handle()) } != FILE_TYPE_DISK {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let meta = file.metadata()?;
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || meta.is_dir() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    Ok(file)
}

#[cfg(all(not(unix), not(windows)))]
pub(super) fn open_file_no_follow_write(
    _path: &Path,
    _create_new: bool,
) -> std::io::Result<std::fs::File> {
    Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
}

/// Opens `path` without following symlinks (`O_NOFOLLOW` traversal from root), verifies it is a
/// regular file on the open handle, checks `meta.len() <= max_bytes` before allocating, and
/// enforces the cap via `Read::take`.
pub fn read_file_bounded(path: &Path, max_bytes: u64, label: &str) -> Result<Vec<u8>, String> {
    let file = open_file_no_follow_read(path).map_err(|e| format!("Failed to open file: {e}"))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("Failed to read file metadata: {e}"))?;
    if !meta.is_file() {
        return Err("Not a regular file".into());
    }
    if meta.len() > max_bytes {
        return Err(format!(
            "File exceeds {label} limit by {} bytes",
            meta.len() - max_bytes
        ));
    }
    let mut buf = Vec::with_capacity((meta.len() as usize).min(64 * 1024));
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|e| format!("Failed to read file: {e}"))?;
    if buf.len() as u64 > max_bytes {
        return Err(format!(
            "File grew beyond {label} limit by at least {} bytes",
            buf.len() as u64 - max_bytes
        ));
    }
    Ok(buf)
}

const MAX_SESSION_FILE_BYTES: u64 = 16 * 1024 * 1024;
pub(crate) const NO_HISTORY: &str = "Cannot resume: session history is missing or invalid";

pub(crate) fn read_session<T: serde::de::DeserializeOwned>(
    dir: &Path,
    id: &str,
) -> Result<T, String> {
    if !crate::runner::valid_session_id(id) {
        return Err(NO_HISTORY.into());
    }
    let path = dir.join(format!("{id}.json"));
    let bytes = read_file_bounded(&path, MAX_SESSION_FILE_BYTES, "16 MiB session")
        .map_err(|error| format!("{NO_HISTORY} ({error})"))?;
    serde_json::from_slice(&bytes).map_err(|_| NO_HISTORY.into())
}

pub(crate) fn persist_session(
    dir: &Path,
    id: &str,
    history: &impl serde::Serialize,
) -> Result<(), String> {
    if !crate::runner::valid_session_id(id) {
        return Err("Invalid session ID".into());
    }
    let bytes = serde_json::to_vec(history).map_err(|_| "Cannot encode session history")?;
    if bytes.len() as u64 > MAX_SESSION_FILE_BYTES {
        return Err(format!(
            "Session history exceeds 16 MiB by {} bytes",
            bytes.len() as u64 - MAX_SESSION_FILE_BYTES
        ));
    }
    crate::service::private_dir(std::fs::DirBuilder::new().recursive(true))
        .create(dir)
        .map_err(|_| "Cannot create sessions directory")?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|_| "Cannot create session file")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|_| "Cannot set session permissions")?;
    }
    std::io::Write::write_all(&mut tmp, &bytes).map_err(|_| "Cannot write session file")?;
    tmp.persist(dir.join(format!("{id}.json")))
        .map_err(|_| "Cannot persist session file")?;
    Ok(())
}

// One per bridge run. Retain only the fingerprint of what the model saw, never a file copy.
#[derive(Clone, Default)]
pub(crate) struct FileVersions(Arc<Mutex<HashMap<PathBuf, FileVersion>>>);

#[derive(Clone, Copy)]
struct FileVersion {
    hash: [u8; 32],
    sampled: u64,
    // Reads of large files are capped. Also check the size and timestamp beyond that prefix.
    remainder: Option<(u64, Option<std::time::SystemTime>)>,
}

impl FileVersions {
    /// A fresh read can establish absence after a deletion. The next write
    /// still uses create_new, so a concurrent replacement is never overwritten.
    pub(crate) fn begin_read(&self, path: &Path) -> Result<(), String> {
        match open_file_no_follow_read(path) {
            Ok(file) => match file.metadata() {
                Ok(meta) if meta.is_file() => Ok(()),
                Ok(_) => Err("Not a regular file".into()),
                Err(error) => Err(format!("Failed to read file metadata: {error}")),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                self.0.lock().unwrap().remove(path);
                Err("File does not exist".into())
            }
            Err(error) => Err(format!("Failed to read file metadata: {error}")),
        }
    }

    pub(crate) fn observe(&self, path: &Path, bytes: &[u8], partial: Option<&std::fs::Metadata>) {
        let observed = FileVersion {
            hash: Sha256::digest(bytes).into(),
            sampled: bytes.len() as u64,
            remainder: partial.map(|m| (m.len(), m.modified().ok())),
        };
        self.0.lock().unwrap().insert(path.to_owned(), observed);
    }

    pub(crate) fn write(
        &self,
        path: &Path,
        bytes: &[u8],
        original: Option<&[u8]>,
    ) -> Result<(), String> {
        use std::io::{Seek, Write};
        const STALE: &str = "File changed or is in use. Read it again before writing.";
        let expected = self.0.lock().unwrap().get(path).copied();
        let create = expected.is_none() && original.is_none();
        let mut file = open_file_no_follow_write(path, create).map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => {
                "File exists. Read it with read_file before replacing it.".to_string()
            }
            std::io::ErrorKind::NotFound => STALE.to_string(),
            _ => format!("Failed to open file for writing: {e}"),
        })?;
        // Serialize cooperating bridge processes from the comparison through the write.
        file.try_lock().map_err(|_| STALE.to_string())?;
        let meta = file.metadata().map_err(|e| e.to_string())?;
        if !meta.is_file() {
            return Err("Not a regular file".into());
        }
        if let Some(seen) = expected {
            if let Some((len, time)) = seen.remainder {
                if meta.len() != len || time.is_none() || meta.modified().ok() != time {
                    return Err(STALE.into());
                }
            } else if meta.len() != seen.sampled {
                return Err(STALE.into());
            }
        }
        // An edit has a full preimage, even when the original read was only a prefix.
        if let Some(before) = original {
            if meta.len() != before.len() as u64
                || expected.is_some_and(|v| {
                    before
                        .get(..v.sampled as usize)
                        .is_none_or(|part| Sha256::digest(part)[..] != v.hash)
                })
            {
                return Err(STALE.into());
            }
        }
        let check = original
            .map(|b| (b.len() as u64, <[u8; 32]>::from(Sha256::digest(b))))
            .or_else(|| expected.map(|v| (v.sampled, v.hash)));
        if let Some((len, hash)) = check {
            let mut digest = Sha256::new();
            let count = std::io::copy(&mut Read::take(&mut file, len), &mut digest)
                .map_err(|e| e.to_string())?;
            if count != len || digest.finalize()[..] != hash {
                return Err(STALE.into());
            }
            file.rewind().map_err(|e| e.to_string())?;
        } else if meta.len() != 0 {
            return Err(STALE.into());
        }
        file.write_all(bytes)
            .and_then(|_| file.set_len(bytes.len() as u64))
            .map_err(|e| format!("Failed to write file: {e}"))?;
        self.observe(path, bytes, None);
        Ok(())
    }

    pub(crate) fn edit(
        &self,
        path: &Path,
        old_string: &str,
        new_string: &str,
        replace_all: bool,
        max_bytes: u64,
    ) -> Result<usize, String> {
        if old_string.is_empty() {
            return Err("old_string must not be empty".into());
        }
        let bytes = read_file_bounded(path, max_bytes, "2 MiB edit")?;
        let original = String::from_utf8(bytes).map_err(|_| "File is not valid UTF-8")?;
        let count = original.matches(old_string).count();
        if count == 0 {
            return Err("old_string not found in file".into());
        }
        if count > 1 && !replace_all {
            return Err(format!(
                "old_string matched {count} times; provide more context or set replace_all=true"
            ));
        }
        let updated = if replace_all {
            original.replace(old_string, new_string)
        } else {
            original.replacen(old_string, new_string, 1)
        };
        self.write(path, updated.as_bytes(), Some(original.as_bytes()))?;
        Ok(if replace_all { count } else { 1 })
    }
}

#[cfg(all(test, unix))]
mod symlink_tests {
    use super::{read_file_bounded, FileVersions};

    #[test]
    fn read_file_bounded_and_file_versions_reject_leaf_and_intermediate_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("workspace");
        let outside = dir.path().join("outside");
        let sub = workspace.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let secret = outside.join("secret.txt");
        std::fs::write(&secret, b"outside-secret").unwrap();
        let inside = sub.join("real.txt");
        std::fs::write(&inside, b"hello").unwrap();

        // 1. Target leaf symlink.
        let leaf_link = workspace.join("leaf-link.txt");
        std::os::unix::fs::symlink(&secret, &leaf_link).unwrap();
        assert!(read_file_bounded(&leaf_link, 4096, "4 KiB").is_err());

        let versions = FileVersions::default();
        assert!(versions.begin_read(&leaf_link).is_err());
        assert!(versions.write(&leaf_link, b"overwrite", None).is_err());
        versions.observe(&leaf_link, b"outside-secret", None);
        assert!(versions.write(&leaf_link, b"overwrite", None).is_err());
        assert_eq!(std::fs::read(&secret).unwrap(), b"outside-secret");

        // Dangling symlink cannot be created through FileVersions::write.
        let dangling = workspace.join("dangling.txt");
        std::os::unix::fs::symlink(outside.join("new.txt"), &dangling).unwrap();
        assert!(FileVersions::default()
            .write(&dangling, b"created", None)
            .is_err());
        assert!(!outside.join("new.txt").exists());

        // 2. Intermediate directory symlink.
        let dir_link = workspace.join("dir-link");
        std::os::unix::fs::symlink(&outside, &dir_link).unwrap();
        let via_dir_link = dir_link.join("secret.txt");
        assert!(read_file_bounded(&via_dir_link, 4096, "4 KiB").is_err());
        assert!(FileVersions::default().begin_read(&via_dir_link).is_err());
        assert!(FileVersions::default()
            .write(&dir_link.join("created.txt"), b"x", None)
            .is_err());
        assert!(!outside.join("created.txt").exists());

        // 3. Legitimate regular files under workspace still succeed.
        assert_eq!(read_file_bounded(&inside, 4096, "4 KiB").unwrap(), b"hello");
        versions.begin_read(&inside).unwrap();
        versions.observe(&inside, b"hello", None);
        versions.write(&inside, b"updated", None).unwrap();
        assert_eq!(std::fs::read(&inside).unwrap(), b"updated");
    }
}
