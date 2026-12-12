//! Handle-relative writes for installing a private Git checkout into a workspace.
use super::{
    check_workspace_handle, delete_workspace_handle, nt_workspace_child, rename_workspace_handle,
    windows_component, workspace_names,
};
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::{fs::MetadataExt, fs::OpenOptionsExt, io::AsRawHandle};
use std::path::Path;
use std::ptr::{null, null_mut};
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_CREATE, FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN,
};
use windows_sys::Win32::Foundation::ERROR_NOT_SAME_DEVICE;
use windows_sys::Win32::Storage::FileSystem::{
    FileIdInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
    BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_GENERIC_WRITE, FILE_ID_INFO, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE, FILE_WRITE_DATA,
    MAXIMUM_REPARSE_DATA_BUFFER_SIZE, SYNCHRONIZE,
};
use windows_sys::Win32::System::Ioctl::{FSCTL_GET_REPARSE_POINT, FSCTL_SET_REPARSE_POINT};
use windows_sys::Win32::System::SystemServices::IO_REPARSE_TAG_SYMLINK;
use windows_sys::Win32::System::IO::DeviceIoControl;

/// On the same volume Git's links can be moved. For other volumes, check that the
/// installer can set a reparse point on the actual destination through its handle.
pub(super) fn clone_handles_support_links(root: &File, scratch: &Path) -> bool {
    let Ok(path) = scratch.canonicalize() else {
        return false;
    };
    let Ok(directory) = super::open_workspace_root(&path) else {
        return false;
    };
    if same_volume(root, &directory).unwrap_or(false) {
        return true;
    }
    let source = path.join("symlink-probe-source");
    if std::os::windows::fs::symlink_file("symlink-probe-target", &source).is_err() {
        return false;
    }
    let name = format!(".genmubot-link-probe-{}", uuid::Uuid::new_v4());
    let name = OsStr::new(&name);
    let Ok(probe) = create_dir(root, name) else {
        return false;
    };
    let supported = install_link(&probe, OsStr::new("link"), &source, false, false).is_ok();
    let removed = discard(root, &probe, name).is_ok();
    supported && removed
}

pub(super) fn create_dir(parent: &File, name: &OsStr) -> io::Result<File> {
    let dir = nt_workspace_child(
        parent,
        name,
        DELETE
            | FILE_ADD_FILE
            | FILE_ADD_SUBDIRECTORY
            | FILE_LIST_DIRECTORY
            | FILE_TRAVERSE
            | FILE_READ_ATTRIBUTES
            | SYNCHRONIZE,
        FILE_DIRECTORY_FILE,
        FILE_CREATE,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
    )?;
    check_workspace_handle(dir, true).map_err(|_| io::ErrorKind::InvalidData.into())
}

pub(super) fn create_file(parent: &File, name: &OsStr) -> io::Result<File> {
    let file = nt_workspace_child(
        parent,
        name,
        FILE_READ_ATTRIBUTES | FILE_WRITE_DATA | SYNCHRONIZE,
        FILE_NON_DIRECTORY_FILE,
        FILE_CREATE,
        0,
    )?;
    check_workspace_handle(file, false).map_err(|_| io::ErrorKind::InvalidData.into())
}

pub(super) fn create_link(
    parent: &File,
    name: &OsStr,
    source: &Path,
    is_dir: bool,
) -> io::Result<()> {
    install_link(parent, name, source, is_dir, true)
}

fn install_link(
    parent: &File,
    name: &OsStr,
    source: &Path,
    is_dir: bool,
    allow_move: bool,
) -> io::Result<()> {
    let source = OpenOptions::new()
        .access_mode(DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(source)?;
    let mut data = [0u8; MAXIMUM_REPARSE_DATA_BUFFER_SIZE as usize];
    let mut length = 0;
    // SAFETY: Query only the already-open link, using a writable buffer of its maximum size.
    if unsafe {
        DeviceIoControl(
            source.as_raw_handle(),
            FSCTL_GET_REPARSE_POINT,
            null(),
            0,
            data.as_mut_ptr().cast(),
            data.len() as u32,
            &mut length,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let tag = u32::from_le_bytes(data[..4].try_into().unwrap());
    let data_length = u16::from_le_bytes(data[4..6].try_into().unwrap());
    if tag != IO_REPARSE_TAG_SYMLINK
        || length < 20
        || length as usize > data.len()
        || length != u32::from(data_length) + 8
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    if allow_move && same_volume(parent, &source).unwrap_or(false) {
        // The handle refers to Git's private link itself. Moving it on this volume
        // preserves its target, and does not require permission to create a symbolic link.
        match rename_workspace_handle(&source, parent, &windows_component(name)?, false) {
            Ok(()) => return Ok(()),
            Err(error) if error.raw_os_error() == Some(ERROR_NOT_SAME_DEVICE as i32) => {}
            Err(error) => return Err(error),
        }
    }
    let kind = if is_dir {
        FILE_DIRECTORY_FILE
    } else {
        FILE_NON_DIRECTORY_FILE
    };
    let link = nt_workspace_child(
        parent,
        name,
        DELETE | FILE_GENERIC_WRITE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        kind,
        FILE_CREATE,
        0,
    )?;
    let mut written = 0;
    // SAFETY: The handle names our fresh file or directory, and the checked buffer is live.
    if unsafe {
        DeviceIoControl(
            link.as_raw_handle(),
            FSCTL_SET_REPARSE_POINT,
            data.as_ptr().cast(),
            length,
            null_mut(),
            0,
            &mut written,
            null_mut(),
        )
    } == 0
    {
        let error = io::Error::last_os_error();
        let _ = delete_workspace_handle(&link);
        return Err(error);
    }
    Ok(())
}

fn file_id(file: &File) -> io::Result<(u64, [u8; 16])> {
    let mut id = FILE_ID_INFO::default();
    // SAFETY: The handle is valid and the output buffer holds a FILE_ID_INFO.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&mut id as *mut FILE_ID_INFO).cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if id.FileId.Identifier == [0; 16] {
        return Err(io::ErrorKind::Unsupported.into());
    }
    Ok((id.VolumeSerialNumber, id.FileId.Identifier))
}

fn legacy_file_id(file: &File) -> io::Result<(u32, u64)> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: The handle is valid and the output buffer holds a BY_HANDLE_FILE_INFORMATION.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    if index == 0 {
        return Err(io::ErrorKind::Unsupported.into());
    }
    Ok((info.dwVolumeSerialNumber, index))
}

fn same_volume(left: &File, right: &File) -> io::Result<bool> {
    if let (Ok((left, _)), Ok((right, _))) = (file_id(left), file_id(right)) {
        return Ok(left == right);
    }
    Ok(legacy_file_id(left)?.0 == legacy_file_id(right)?.0)
}

pub(super) fn same_directory(left: &File, right: &File) -> io::Result<bool> {
    if let (Ok(left), Ok(right)) = (file_id(left), file_id(right)) {
        return Ok(left == right);
    }
    // Some file systems expose only a 64-bit file index. The directory handles stay open.
    Ok(legacy_file_id(left)? == legacy_file_id(right)?)
}

pub(super) fn publish(
    root: &File,
    staged: &File,
    _stage_name: &OsStr,
    name: &OsStr,
) -> io::Result<()> {
    rename_workspace_handle(staged, root, &windows_component(name)?, false)
}

fn open_for_removal(dir: &File, name: &OsStr) -> io::Result<File> {
    // FILE_LIST_DIRECTORY has the same access bit as FILE_READ_DATA. `kind` is zero because
    // the next component can be either a directory or a leaf, including a reparse point.
    nt_workspace_child(
        dir,
        name,
        DELETE | FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        0,
        FILE_OPEN,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
    )
}

fn remove_contents(root: &File) -> io::Result<()> {
    let mut pending = vec![(
        root.try_clone()?,
        workspace_names(root)
            .map_err(|_| io::ErrorKind::Other)?
            .into_iter(),
    )];
    while let Some((dir, names)) = pending.last_mut() {
        if let Some(name) = names.next() {
            let entry = open_for_removal(dir, &name)?;
            let meta = entry.metadata()?;
            if meta.is_dir() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
                let entries = workspace_names(&entry).map_err(|_| io::ErrorKind::Other)?;
                pending.push((entry, entries.into_iter()));
            } else {
                delete_workspace_handle(&entry)?;
            }
        } else if let Some((finished, _)) = pending.pop() {
            if !pending.is_empty() {
                delete_workspace_handle(&finished)?;
            }
        }
    }
    Ok(())
}

pub(super) fn discard(root: &File, staged: &File, stage_name: &OsStr) -> io::Result<()> {
    // Our staged handle already denies other opens for deletion, but a successfully published
    // directory must survive even if verification after rename reports an error.
    let candidate = match nt_workspace_child(
        root,
        stage_name,
        FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        FILE_DIRECTORY_FILE,
        FILE_OPEN,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
    ) {
        Ok(candidate) => candidate,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let candidate =
        check_workspace_handle(candidate, true).map_err(|_| io::ErrorKind::InvalidData)?;
    if same_directory(staged, &candidate)? {
        drop(candidate);
        remove_contents(staged)?;
        delete_workspace_handle(staged)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attachments::workspace_files::open_workspace_root;
    use std::io::Write;
    use std::os::windows::fs::symlink_file;
    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_PRIVILEGE_NOT_HELD};

    fn symlinks_unavailable(error: &io::Error) -> bool {
        error.raw_os_error().is_some_and(|code| {
            matches!(code as u32, ERROR_ACCESS_DENIED | ERROR_PRIVILEGE_NOT_HELD)
        })
    }

    #[test]
    fn completed_checkout_is_published_at_an_unused_name() {
        let temp = tempfile::tempdir().unwrap();
        let root = open_workspace_root(&temp.path().canonicalize().unwrap()).unwrap();
        let stage_name = OsStr::new(".stage");
        let final_name = OsStr::new("repository");
        let staged = create_dir(&root, stage_name).unwrap();
        let nested = create_dir(&staged, OsStr::new(".git")).unwrap();
        create_file(&nested, OsStr::new("HEAD"))
            .unwrap()
            .write_all(b"synthetic reference")
            .unwrap();
        assert!(create_file(&nested, OsStr::new("HEAD")).is_err());
        drop(nested);
        assert!(!temp.path().join(final_name).exists());
        publish(&root, &staged, stage_name, final_name).unwrap();
        discard(&root, &staged, stage_name).unwrap();
        drop(staged);
        assert_eq!(
            std::fs::read(temp.path().join(final_name).join(".git/HEAD")).unwrap(),
            b"synthetic reference"
        );
    }

    #[test]
    fn collision_preserves_existing_checkout_and_cleans_the_stage() {
        let temp = tempfile::tempdir().unwrap();
        let root = open_workspace_root(&temp.path().canonicalize().unwrap()).unwrap();
        let stage_name = OsStr::new(".stage");
        let final_name = OsStr::new("repository");
        let existing = temp.path().join(final_name);
        std::fs::create_dir(&existing).unwrap();
        std::fs::write(existing.join("keep"), b"original contents").unwrap();
        let staged = create_dir(&root, stage_name).unwrap();
        let nested = create_dir(&staged, OsStr::new(".git")).unwrap();
        create_file(&nested, OsStr::new("HEAD")).unwrap();
        drop(nested);
        assert!(publish(&root, &staged, stage_name, final_name).is_err());
        discard(&root, &staged, stage_name).unwrap();
        drop(staged);
        assert!(!temp.path().join(stage_name).exists());
        assert_eq!(
            std::fs::read(existing.join("keep")).unwrap(),
            b"original contents"
        );
    }

    #[test]
    fn same_volume_move_preserves_the_link_and_its_relative_target() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source-link");
        match symlink_file("answer.txt", &source) {
            Err(error) if symlinks_unavailable(&error) => return,
            result => result.unwrap(),
        }
        let root = open_workspace_root(&temp.path().canonicalize().unwrap()).unwrap();
        let stage_name = OsStr::new(".stage");
        let staged = create_dir(&root, stage_name).unwrap();
        let link = temp.path().join(stage_name).join("link");
        create_link(&staged, OsStr::new("link"), &source, false).unwrap();
        assert_eq!(std::fs::read_link(link).unwrap(), Path::new("answer.txt"));
        assert_eq!(
            std::fs::symlink_metadata(source).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        discard(&root, &staged, stage_name).unwrap();
        drop(staged);
        assert!(!temp.path().join(stage_name).exists());
    }
}
