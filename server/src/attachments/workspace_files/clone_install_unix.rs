use super::super::{open_workspace_list_dir, workspace_names};
use std::ffi::{CString, OsStr};
use std::fs::{self, File};
use std::io;
use std::os::{
    fd::{AsRawFd, FromRawFd},
    unix::{ffi::OsStrExt, fs::MetadataExt},
};
use std::path::Path;

fn name(raw: &OsStr) -> io::Result<CString> {
    if Path::new(raw).file_name() != Some(raw) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    CString::new(raw.as_bytes()).map_err(|_| io::ErrorKind::InvalidInput.into())
}

fn result(value: libc::c_int) -> io::Result<()> {
    match value {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

pub(super) fn create_dir(parent: &File, raw: &OsStr) -> io::Result<File> {
    let name = name(raw)?;
    // SAFETY: the directory is open and the name is one NUL-terminated component.
    result(unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o700) })?;
    // SAFETY: the fresh directory is opened through the same parent descriptor without following
    // a link. Use a regular directory descriptor so its final permissions can be set.
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the new descriptor is uniquely owned.
    let dir = unsafe { File::from_raw_fd(fd) };
    let meta = dir.metadata()?;
    // SAFETY: geteuid has no arguments or memory access.
    let uid = unsafe { libc::geteuid() };
    if meta.uid() != uid || meta.mode() & 0o077 != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(dir)
}

pub(super) fn create_file(parent: &File, raw: &OsStr) -> io::Result<File> {
    let name = name(raw)?;
    // SAFETY: the directory is open and the name is a single NUL-terminated component.
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o600,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the new descriptor is uniquely owned.
    Ok(unsafe { File::from_raw_fd(fd) })
}

pub(super) fn create_link(parent: &File, raw: &OsStr, source: &Path, _: bool) -> io::Result<()> {
    let name = name(raw)?;
    let target = fs::read_link(source)?;
    let target =
        CString::new(target.as_os_str().as_bytes()).map_err(|_| io::ErrorKind::InvalidInput)?;
    // SAFETY: the directory is open and the two strings live through the call. The link is new.
    result(unsafe { libc::symlinkat(target.as_ptr(), parent.as_raw_fd(), name.as_ptr()) })
}

pub(super) fn same_directory(first: &File, second: &File) -> io::Result<bool> {
    let first = first.metadata()?;
    let second = second.metadata()?;
    Ok((first.dev(), first.ino()) == (second.dev(), second.ino()))
}

fn still_named(root: &File, stage: &File, at: &OsStr) -> io::Result<bool> {
    let candidate =
        super::super::open_workspace_child(root, at, true).map_err(|_| io::ErrorKind::NotFound)?;
    same_directory(stage, &candidate)
}

pub(super) fn publish(root: &File, stage: &File, from: &OsStr, to: &OsStr) -> io::Result<()> {
    if !still_named(root, stage, from)? {
        return Err(io::Error::other("The clone staging directory changed"));
    }
    let from = name(from)?;
    let to = name(to)?;
    let root = root.as_raw_fd();
    // SAFETY: both components are NUL-terminated and the directory stays open for the call.
    #[cfg(target_os = "macos")]
    return result(unsafe {
        libc::renameatx_np(root, from.as_ptr(), root, to.as_ptr(), libc::RENAME_EXCL)
    });
    // SAFETY: as above. The flags reject an existing target instead of replacing it.
    #[cfg(target_os = "linux")]
    return result(unsafe {
        // A direct syscall works with both libc variants and doesn't need glibc's symbol.
        libc::syscall(
            libc::SYS_renameat2,
            root,
            from.as_ptr(),
            root,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        ) as libc::c_int
    });
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    return Err(io::ErrorKind::Unsupported.into());
}

pub(super) fn discard(root: &File, stage: &File, at: &OsStr) -> io::Result<()> {
    if !still_named(root, stage, at)? {
        return Err(io::Error::other("The clone staging directory changed"));
    }
    empty(stage)?;
    if !still_named(root, stage, at)? {
        return Err(io::Error::other("The clone staging directory changed"));
    }
    unlink(root, at, libc::AT_REMOVEDIR)
}

fn empty(parent: &File) -> io::Result<()> {
    let names = |dir: &File| {
        workspace_names(dir)
            .map(Vec::into_iter)
            .map_err(|_| io::Error::from(io::ErrorKind::NotFound))
    };
    let mut pending = vec![(parent.try_clone()?, names(parent)?, None)];
    while let Some((directory, entries, _)) = pending.last_mut() {
        if let Some(raw) = entries.next() {
            match open_workspace_list_dir(directory, &raw) {
                Ok(child) => {
                    let entries = names(&child)?;
                    pending.push((child, entries, Some(raw)));
                }
                Err(_) => unlink(directory, &raw, 0)?,
            }
        } else if let Some((finished, _, Some(name))) = pending.pop() {
            let (parent, _, _) = pending.last().expect("a child has a parent");
            if !still_named(parent, &finished, &name)? {
                return Err(io::Error::other("The clone staging directory changed"));
            }
            unlink(parent, &name, libc::AT_REMOVEDIR)?;
        }
    }
    Ok(())
}

fn unlink(parent: &File, raw: &OsStr, flags: libc::c_int) -> io::Result<()> {
    let name = name(raw)?;
    // SAFETY: the parent is open and the name is a single NUL-terminated component. unlinkat
    // removes the entry itself and cannot traverse a link.
    result(unsafe { libc::unlinkat(parent.as_raw_fd(), name.as_ptr(), flags) })
}
