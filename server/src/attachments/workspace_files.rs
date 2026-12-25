//! Browsing and sharing files from a bot workspace.
use super::*;
use std::{ffi::OsStr, fs::File, io::Read};

mod clone_install;
#[cfg(windows)]
mod clone_install_windows;
pub use super::workspace_search::search;
pub use clone_install::CloneDestination;

pub(super) fn is_hidden_or_excluded(name: &str, excluded: &[&str]) -> bool {
    name.starts_with('.')
        || excluded.iter().any(|&ex| {
            name == ex || cfg!(any(windows, target_os = "macos")) && name.eq_ignore_ascii_case(ex)
        })
}

/// One directory at a time, so a large repository stays cheap to open.
pub async fn files(
    State(a): State<App>,
    Path(bot): Path<String>,
    headers: HeaderMap,
    Query(query): Query<FileQuery>,
) -> ApiResult {
    crate::memory::check_bot_allowed(&a, &headers, &bot)?;
    tokio::task::spawn_blocking(move || -> ApiResult {
        let project = workspace(&a, &a.read_db(), &bot)?;
        let dir = inside(&a, &project, &query.path)?;
        #[cfg(target_os = "linux")]
        let directory = if a.hooks.policy().member(&a).is_some() {
            Some(open_workspace_root(
                &FsPath::new(&project).join(&query.path),
            )?)
        } else {
            None
        };
        #[cfg(target_os = "linux")]
        let dir = {
            use std::os::fd::AsRawFd;
            directory.as_ref().map_or(dir, |directory| {
                PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd()))
            })
        };
        // Both clients use `/` to navigate. On Unix, `\` can be part of a file name.
        let api_path = |path: &str| path.replace(std::path::MAIN_SEPARATOR, "/");
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(dir).map_err(|_| missing())?.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if name.starts_with('.')
                || name == "node_modules"
                || name == "target"
                || kind.is_symlink()
            {
                continue;
            }
            let meta = entry.metadata().ok();
            entries.push(json!({
                "name": name,
                "path": api_path(&FsPath::new(&query.path).join(&name).to_string_lossy()),
                "directory": kind.is_dir(),
                "size_bytes": meta.as_ref().map(|m| m.len()),
                "modified_at": meta
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
            }));
        }
        entries.sort_by_key(|e| {
            (
                !e["directory"].as_bool().unwrap_or(false),
                e["name"].as_str().unwrap_or("").to_lowercase(),
            )
        });
        entries.truncate(LISTING_LIMIT);
        Ok(Json(
            json!({"path":api_path(&query.path),"entries":entries}),
        ))
    })
    .await
    .map_err(|_| missing())?
}
pub async fn file_download(
    State(a): State<App>,
    Path(bot): Path<String>,
    headers: HeaderMap,
    Query(query): Query<FileQuery>,
) -> Result<Response, ApiError> {
    crate::memory::check_bot_allowed(&a, &headers, &bot)?;
    tokio::task::spawn_blocking(move || {
        let project = workspace(&a, &a.read_db(), &bot)?;
        let root = inside(&a, &project, "")?;
        let root = if a.hooks.policy().member(&a).is_some() {
            PathBuf::from(project)
        } else {
            root
        };
        let (file, name) = open_under(
            open_workspace_root(&root)?,
            FsPath::new(&query.path),
            |_| true,
        )?;
        let bytes = bounded_bytes(file, 256 * 1024 * 1024, "只能下载 256 MiB 以内的普通文件")?;
        Ok(file_response(bytes, &name, query.inline))
    })
    .await
    .map_err(|_| missing())?
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceAttachment {
    pub(super) path: String,
    #[serde(default)]
    pub(super) thread: String,
}

/// Attaches a bounded snapshot from the same directory picker the library uses.
pub async fn draft_from_workspace(
    State(a): State<App>,
    Path(bot): Path<String>,
    headers: HeaderMap,
    Query(query): Query<WorkspaceAttachment>,
) -> ApiResult {
    crate::memory::check_bot_allowed(&a, &headers, &bot)?;
    check_central_draft_write(&a, &headers, &query.thread)?;
    tokio::task::spawn_blocking(move || {
        let project = workspace(&a, &a.read_db(), &bot)?;
        if project.is_empty() {
            return Err(missing());
        }
        inside(&a, &project, "")?;
        let root = open_workspace_root(FsPath::new(&project))?;
        save_workspace_draft(&a, bot, query, root)
    })
    .await
    .map_err(|_| missing())?
}

fn save_workspace_draft(a: &App, bot: String, query: WorkspaceAttachment, root: File) -> ApiResult {
    let (file, filename) = open_under(root, FsPath::new(&query.path), |name| {
        !is_hidden_or_excluded(name, &["node_modules", "target"])
    })?;
    save_draft(
        a,
        bot,
        Upload {
            filename,
            request_id: None,
            thread: query.thread,
        },
        &chat_sized(file)?,
    )
}

/// Opens `path` under `root` one name at a time, never through a link, so a Bot that swaps a
/// folder for a link mid-way cannot point it outside. `shown` says which names may be crossed.
fn open_under(
    mut root: File,
    path: &FsPath,
    shown: impl Fn(&str) -> bool,
) -> Result<(File, String), ApiError> {
    let mut parts = path
        .components()
        .filter(|part| *part != Component::CurDir)
        .peekable();
    loop {
        let Some(Component::Normal(name)) = parts.next() else {
            return Err(missing());
        };
        let visible = name
            .to_str()
            .filter(|name| shown(name))
            .ok_or_else(missing)?;
        let directory = parts.peek().is_some();
        let child = open_workspace_child(&root, name, directory)?;
        if !directory {
            return Ok((child, visible.to_owned()));
        }
        root = child;
    }
}

/// Verify the path in a team's workspace without resolving links into a new ambient path.
pub(super) fn check_workspace_entry(root: &FsPath, path: &FsPath) -> Result<(), ApiError> {
    let root = open_workspace_root(root)?;
    if path.components().all(|part| part == Component::CurDir) {
        return Ok(());
    }
    open_under(root, path, |_| true).map(drop)
}

/// A regular file's bytes, read no further than what may go in the chat.
fn chat_sized(file: File) -> Result<Vec<u8>, ApiError> {
    bounded_bytes(
        file,
        FILE_LIMIT as u64,
        "只能把 25 MiB 以内的普通文件发进聊天",
    )
}

enum BoundedError {
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Io(std::io::Error),
    TooLarge,
}

fn read_file_bounded(file: File, limit: u64) -> Result<Vec<u8>, BoundedError> {
    let meta = file.metadata().map_err(BoundedError::Io)?;
    if !meta.is_file() || meta.len() > limit {
        return Err(BoundedError::TooLarge);
    }
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(BoundedError::Io)?;
    if bytes.len() as u64 > limit {
        return Err(BoundedError::TooLarge);
    }
    Ok(bytes)
}

pub fn bounded_bytes(file: File, limit: u64, too_large: &str) -> Result<Vec<u8>, ApiError> {
    read_file_bounded(file, limit).map_err(|error| match error {
        BoundedError::TooLarge => bad(too_large),
        BoundedError::Io(_) => missing(),
    })
}

fn open_path_no_follow(path: &FsPath) -> Result<File, ApiError> {
    let root = open_workspace_root(path.parent().ok_or_else(missing)?)?;
    open_workspace_child(&root, path.file_name().ok_or_else(missing)?, false)
}

#[cfg(target_os = "linux")]
pub fn read_regular_file(path: &FsPath, limit: u64, too_large: &str) -> Result<Vec<u8>, ApiError> {
    let file = open_path_no_follow(path)?;
    if !file.metadata().map_err(|_| missing())?.is_file() {
        return Err(missing());
    }
    bounded_bytes(file, limit, too_large)
}

/// A file under the Bot's folder (as `inside` resolved it), read the same careful way.
pub async fn read_under(root: PathBuf, path: PathBuf) -> Result<(String, Vec<u8>), ApiError> {
    tokio::task::spawn_blocking(move || {
        let (file, filename) = open_under(open_workspace_root(&root)?, &path, |_| true)?;
        Ok((filename, chat_sized(file)?))
    })
    .await
    .map_err(|_| missing())?
}
#[cfg(target_os = "macos")]
pub async fn read_team_file_under(
    root: PathBuf,
    path: PathBuf,
    limit: u64,
) -> Result<Vec<u8>, ApiError> {
    use std::os::unix::fs::MetadataExt;
    tokio::task::spawn_blocking(move || {
        let (file, _) = open_under(open_workspace_root(&root)?, &path, |_| true)?;
        if file.metadata().map_err(|_| missing())?.nlink() != 1 {
            return Err(missing());
        }
        bounded_bytes(file, limit, "工作电脑传回的文件超过大小上限。")
    })
    .await
    .map_err(|_| missing())?
}

pub fn file_checksum(path: &FsPath) -> Result<String, ApiError> {
    #[cfg(unix)]
    let file = open_bounded_regular_file(path, FILE_LIMIT as u64).ok_or_else(missing)?;
    #[cfg(windows)]
    let file = {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        };

        let file = open_path_no_follow(path)?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: The file owns the handle, and info is valid for this call.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
            || info.nNumberOfLinks != 1
        {
            return Err(missing());
        }
        file
    };
    Ok(content_sha256(&chat_sized(file)?))
}

/// Open a small local file without following links at any component, including the parent.
#[cfg(unix)]
pub fn open_bounded_regular_file(path: &FsPath, limit: u64) -> Option<File> {
    use std::os::unix::fs::MetadataExt;

    let file = open_path_no_follow(path).ok()?;
    let metadata = file.metadata().ok()?;
    (metadata.is_file() && metadata.nlink() == 1 && metadata.len() <= limit).then_some(file)
}

#[cfg(unix)]
pub(super) fn fstatat_no_follow(dir: &File, name: &OsStr) -> Option<libc::stat> {
    use std::ffi::CString;
    use std::mem::MaybeUninit;
    use std::os::{fd::AsRawFd, unix::ffi::OsStrExt};

    let name = CString::new(name.as_bytes()).ok()?;
    let mut info = MaybeUninit::<libc::stat>::uninit();
    // SAFETY: dir is an open directory, name is NUL-terminated, and info has space for a stat.
    if unsafe {
        libc::fstatat(
            dir.as_raw_fd(),
            name.as_ptr(),
            info.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } != 0
    {
        return None;
    }
    // SAFETY: a successful fstatat initialized info.
    Some(unsafe { info.assume_init() })
}

/// Check a saved credential's inode without asking for permission to open or read its
/// contents. Pin the no-follow parent and inspect the last component without following it.
#[cfg(unix)]
pub fn has_nonempty_bounded_regular_file(path: &FsPath, limit: u64) -> bool {
    let Some((parent, name)) = path.parent().zip(path.file_name()) else {
        return false;
    };
    let Ok(dir) = open_workspace_root(parent) else {
        return false;
    };
    let Some(info) = fstatat_no_follow(&dir, name) else {
        return false;
    };
    info.st_mode & libc::S_IFMT == libc::S_IFREG
        && info.st_nlink == 1
        && info.st_size > 0
        && info.st_size as u64 <= limit
}

/// Set once when this process is the team service, which serves everyone: from then on nothing on
/// the way to a file in a folder a Bot can write is followed if it is a link, since one swapped in
/// at any moment could point at another person's files. A personal workbench's Bots run as its own
/// user, and its folders may sit behind links (another disk, macOS `/var`): there only the file
/// itself must not be one.
static SHARED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(unix)]
pub fn serve_shared() {
    SHARED.store(true, std::sync::atomic::Ordering::Relaxed);
}

pub fn shared_fs() -> bool {
    #[cfg(test)]
    if tests::TEST_SHARED.with(std::cell::Cell::get) {
        return true;
    }
    SHARED.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(all(test, target_os = "linux"))]
pub fn with_shared_fs<T>(work: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            tests::TEST_SHARED.with(|setting| setting.set(self.0));
        }
    }
    let _restore = Restore(tests::TEST_SHARED.with(|setting| setting.replace(true)));
    work()
}

/// Keep a directory open across operations that use its path (enumeration, rename, unlink).
/// An entry path below it still needs a no-follow open if its contents will be used.
pub struct PinnedPath {
    path: std::path::PathBuf,
    #[cfg(target_os = "linux")]
    _directory: Option<File>,
}

pub fn is_link(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    metadata.file_type().is_symlink()
}

/// A socket, pipe or device: opening one to copy it fails or never returns.
pub fn is_special(kind: std::fs::FileType) -> bool {
    !kind.is_file() && !kind.is_dir() && !kind.is_symlink()
}

impl PinnedPath {
    #[cfg(target_os = "linux")]
    fn from_dir(directory: File) -> Self {
        use std::os::fd::AsRawFd;
        Self {
            path: format!("/proc/self/fd/{}/.", directory.as_raw_fd()).into(),
            _directory: Some(directory),
        }
    }

    pub fn directory(path: &FsPath) -> std::io::Result<Self> {
        #[cfg(target_os = "linux")]
        if shared_fs() {
            let directory = open_workspace_root(path).map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::NotFound, "Directory unavailable")
            })?;
            return Ok(Self::from_dir(directory));
        }
        Ok(Self {
            path: path.to_owned(),
            #[cfg(target_os = "linux")]
            _directory: None,
        })
    }

    pub fn entry(path: &FsPath) -> std::io::Result<Self> {
        #[cfg(target_os = "linux")]
        if shared_fs() {
            let mut parent =
                Self::directory(path.parent().ok_or(std::io::ErrorKind::InvalidInput)?)?;
            parent
                .path
                .push(path.file_name().ok_or(std::io::ErrorKind::InvalidInput)?);
            return Ok(parent);
        }
        Self::directory(path)
    }

    /// Only for an entry already addressed through a live directory handle.
    #[cfg(target_os = "linux")]
    pub fn open_pinned_directory(path: &FsPath) -> std::io::Result<Self> {
        use std::os::unix::fs::OpenOptionsExt;
        let directory = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(DIRECTORY_FLAGS | libc::O_NOFOLLOW)
            .open(path)?;
        Ok(Self::from_dir(directory))
    }

    pub fn as_path(&self) -> &FsPath {
        &self.path
    }
}

pub fn create_dir_no_follow(path: &FsPath) -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    if shared_fs() {
        if open_workspace_root(path).is_ok() {
            return Ok(());
        }
        let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
        create_dir_no_follow(parent)?;
        let entry = PinnedPath::entry(path)?;
        match std::fs::create_dir(entry.as_path()) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return open_workspace_root(path)
                    .map(drop)
                    .map_err(|_| std::io::ErrorKind::PermissionDenied.into());
            }
            Err(e) => return Err(e),
        }
    }
    std::fs::create_dir_all(path)
}

/// Open an entry already anchored to its parent. Its inode is checked before any data is read.
#[cfg(target_os = "linux")]
pub fn open_pinned_regular(path: &FsPath) -> std::io::Result<File> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    Ok(file)
}

pub fn read_bytes_no_follow(path: &FsPath, limit: u64) -> std::io::Result<Vec<u8>> {
    #[cfg(target_os = "linux")]
    if shared_fs() {
        let pinned = PinnedPath::entry(path)?;
        return read_pinned_bytes(pinned.as_path(), limit);
    }
    let _ = limit;
    std::fs::read(path)
}

#[cfg(target_os = "linux")]
pub fn read_pinned_bytes(path: &FsPath, limit: u64) -> std::io::Result<Vec<u8>> {
    read_file_bounded(open_pinned_regular(path)?, limit).map_err(|error| match error {
        BoundedError::TooLarge => std::io::ErrorKind::InvalidData.into(),
        BoundedError::Io(io) => io,
    })
}

/// A text file in a folder a Bot can write, never read through a link. `None`: there is none, or
/// it is not a plain file of at most `limit` bytes.
pub fn read_text_no_follow(path: &FsPath, limit: u64) -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        if shared_fs() {
            return read_text_strict(path, limit);
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .ok()?;
        read_small_text(file, limit)
    }
    #[cfg(not(unix))]
    {
        let meta = std::fs::symlink_metadata(path).ok()?;
        if is_link(&meta) || !meta.is_file() || meta.len() > limit {
            return None;
        }
        std::fs::read_to_string(path).ok()
    }
}

/// `path` written whole in a folder a Bot can write: a new file there renamed over the old one, so
/// a link left in its place is replaced, not written through.
pub fn write_no_follow(path: &FsPath, bytes: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    if shared_fs() {
        return write_strict(path, bytes);
    }
    use std::io::Write;
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    let mut saved = tempfile::NamedTempFile::new_in(parent)?;
    saved.write_all(bytes)?;
    // A script stays one that runs, and a file others may read stays so.
    if let Some(was) = std::fs::symlink_metadata(path).ok().filter(|m| m.is_file()) {
        saved.as_file().set_permissions(was.permissions())?;
    }
    saved.persist(path)?;
    Ok(())
}

/// Through no link at all, from `/` down.
#[cfg(unix)]
pub(super) fn read_text_strict(path: &FsPath, limit: u64) -> Option<String> {
    read_small_text(open_bounded_regular_file(path, limit)?, limit)
}

#[cfg(unix)]
fn read_small_text(file: File, limit: u64) -> Option<String> {
    String::from_utf8(read_file_bounded(file, limit).ok()?).ok()
}

/// Through its folder, opened with no link at all on the way. In a folder shared with a group,
/// the group may read and write the file too.
#[cfg(unix)]
pub(super) fn write_strict(path: &FsPath, bytes: &[u8]) -> std::io::Result<()> {
    let invalid = || std::io::Error::from(std::io::ErrorKind::InvalidInput);
    let dir = open_workspace_root(path.parent().ok_or_else(invalid)?)
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::NotFound))?;
    write_in(&dir, path.file_name().ok_or_else(invalid)?, bytes)
}

/// `name` in an open folder, written as a new file renamed into place, so a link already there is
/// replaced, not written through.
#[cfg(unix)]
fn write_in(dir: &File, name: &OsStr, bytes: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let shared = dir.metadata()?.permissions().mode() & 0o070 != 0;
    let mode = if shared { 0o660 } else { 0o600 };
    // Without `name`: one near the length limit has no room for more.
    let part = format!(".{}.part", uuid::Uuid::new_v4());
    replace_workspace_file_unix(dir, name, &part, bytes, mode, || Ok(()))
}

#[cfg(unix)]
pub fn replace_workspace_file_unix(
    dir: &File,
    name: &OsStr,
    part: &str,
    bytes: &[u8],
    mode: libc::c_uint,
    before_commit: impl FnOnce() -> std::io::Result<()>,
) -> std::io::Result<()> {
    use std::ffi::CString;
    use std::io::Write;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    let invalid = || std::io::Error::from(std::io::ErrorKind::InvalidInput);
    let part = CString::new(part).map_err(|_| invalid())?;
    let target = CString::new(name.as_bytes()).map_err(|_| invalid())?;
    // SAFETY: both names are NUL-terminated and `dir` is an open directory for the call.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            part.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            mode,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `fd` was just opened and is owned by nothing else.
    let mut file = unsafe { File::from_raw_fd(fd) };
    let written = file.write_all(bytes).and_then(|()| {
        before_commit()?;
        // SAFETY: as above.
        match unsafe {
            libc::renameat(
                dir.as_raw_fd(),
                part.as_ptr(),
                dir.as_raw_fd(),
                target.as_ptr(),
            )
        } {
            0 => Ok(()),
            _ => Err(std::io::Error::last_os_error()),
        }
    });
    if written.is_err() {
        // SAFETY: as above.
        unsafe { libc::unlinkat(dir.as_raw_fd(), part.as_ptr(), 0) };
    }
    written
}

/// Writes `path` under `root`, making the folders on the way. Each name is opened from the folder
/// before it and none may be a link, so a Bot cannot point the bytes outside its folder.
pub fn write_under(root: &FsPath, path: &FsPath, bytes: &[u8]) -> Result<(), ApiError> {
    let mut names = path
        .components()
        .filter(|part| *part != Component::CurDir)
        .map(|part| match part {
            Component::Normal(name) => Ok(name),
            _ => Err(missing()),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let name = names.pop().ok_or_else(missing)?;
    let mut dir = open_workspace_root(root)?;
    #[cfg(windows)]
    let names = {
        let mut names = names.into_iter();
        if let Some(first) = names.next() {
            let child = open_or_create_windows_directory(&dir, first)?;
            reject_managed_directory(&dir, &child)?;
            dir = child;
        }
        names
    };
    for folder in names {
        #[cfg(unix)]
        {
            dir = ensure_child_dir_unix(&dir, folder, 0o777).map_err(|_| missing())?;
        }
        #[cfg(windows)]
        {
            dir = open_or_create_windows_directory(&dir, folder)?;
        }
    }
    #[cfg(unix)]
    return write_in(&dir, name, bytes).map_err(|_| missing());
    #[cfg(windows)]
    write_in_windows(&dir, name, bytes).map_err(|_| missing())
}

#[cfg(target_os = "linux")]
pub fn open_directory_no_follow(path: &FsPath) -> Option<File> {
    open_workspace_root(path).ok()
}

// Only the filesystem root is opened by path. Each saved project component must be
// opened relative to the preceding directory handle, just like the attachment path.
pub fn open_workspace_root(path: &FsPath) -> Result<File, ApiError> {
    open_workspace_root_inner(path, false)
}

/// Opens the workspace root directory itself with directory-enumeration rights on Windows
/// (`FILE_LIST_DIRECTORY`) so `workspace_names_up_to(&root_fd, ...)` works on Windows too.
pub fn open_workspace_list_root(path: &FsPath) -> Result<File, ApiError> {
    open_workspace_root_inner(path, true)
}

fn open_workspace_root_inner(path: &FsPath, list_final: bool) -> Result<File, ApiError> {
    let mut parts = path.components().peekable();
    #[cfg(unix)]
    let mut root = {
        use std::os::unix::fs::OpenOptionsExt;
        if parts.next() != Some(Component::RootDir) {
            return Err(missing());
        }
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(DIRECTORY_FLAGS | libc::O_NOFOLLOW)
            .open("/")
            .map_err(|_| missing())?
    };
    #[cfg(windows)]
    let mut root = {
        use std::os::windows::fs::OpenOptionsExt;
        use std::path::Prefix;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY,
            FILE_READ_ATTRIBUTES, FILE_TRAVERSE, SYNCHRONIZE,
        };

        let Some(Component::Prefix(prefix)) = parts.next() else {
            return Err(missing());
        };
        // A bare verbatim UNC share may have no separate root component.
        let rooted = parts.next_if_eq(&Component::RootDir).is_some();
        match prefix.kind() {
            Prefix::Disk(_) | Prefix::VerbatimDisk(_) if rooted => {}
            Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share)
                if [server, share].into_iter().all(|part| {
                    !part.is_empty()
                        && part != "."
                        && part != ".."
                        && !part
                            .as_encoded_bytes()
                            .iter()
                            .any(|&byte| matches!(byte, b'/' | b'?' | b':' | 0))
                }) => {}
            _ => return Err(missing()),
        }
        let mut anchor = prefix.as_os_str().to_os_string();
        anchor.push(r"\");
        let mut access = FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE;
        if list_final && parts.peek().is_none() {
            access |= FILE_LIST_DIRECTORY;
        }
        let file = std::fs::OpenOptions::new()
            .access_mode(access)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(anchor)
            .map_err(|_| missing())?;
        check_workspace_handle(file, true)?
    };
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else {
            return Err(missing());
        };
        root = if list_final && parts.peek().is_none() {
            open_workspace_list_dir(&root, name)?
        } else {
            open_workspace_child(&root, name, true)?
        };
    }
    Ok(root)
}

// Traversing an ancestor does not require permission to list it.
#[cfg(target_os = "linux")]
const DIRECTORY_FLAGS: libc::c_int = libc::O_DIRECTORY | libc::O_PATH;
#[cfg(target_os = "macos")]
const DIRECTORY_FLAGS: libc::c_int = libc::O_SEARCH;
#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
const DIRECTORY_FLAGS: libc::c_int = libc::O_DIRECTORY;

#[cfg(unix)]
pub fn open_workspace_child(
    parent: &File,
    name: &OsStr,
    directory: bool,
) -> Result<File, ApiError> {
    open_workspace_child_unix(parent, name, directory).map_err(|_| missing())
}

#[cfg(unix)]
fn open_workspace_child_unix(
    parent: &File,
    name: &OsStr,
    directory: bool,
) -> std::io::Result<File> {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;

    let name = CString::new(name.as_bytes()).map_err(|_| std::io::ErrorKind::InvalidInput)?;
    // A FIFO must not block the open before we can check the opened file's type.
    let kind = if directory {
        DIRECTORY_FLAGS
    } else {
        libc::O_NONBLOCK
    };
    let flags = libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | kind;
    // SAFETY: The directory handle and NUL-terminated name live through the call.
    let fd = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: openat returned a new descriptor owned by this call.
    Ok(unsafe { File::from_raw_fd(fd) })
}

#[cfg(windows)]
pub fn open_workspace_child(
    parent: &File,
    name: &OsStr,
    directory: bool,
) -> Result<File, ApiError> {
    open_workspace_child_windows(parent, name, directory, 0)
}

#[cfg(windows)]
fn open_workspace_child_windows(
    parent: &File,
    name: &OsStr,
    directory: bool,
    extra_access: u32,
) -> Result<File, ApiError> {
    let file = open_workspace_child_windows_io(parent, name, directory, extra_access)
        .map_err(|_| missing())?;
    check_workspace_handle(file, directory)
}

#[cfg(windows)]
fn open_workspace_child_windows_io(
    parent: &File,
    name: &OsStr,
    directory: bool,
    extra_access: u32,
) -> std::io::Result<File> {
    use windows_sys::Wdk::Storage::FileSystem::{
        FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_GENERIC_READ, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FILE_TRAVERSE, SYNCHRONIZE,
    };
    let (access, kind) = if directory {
        (
            FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            FILE_DIRECTORY_FILE,
        )
    } else {
        (FILE_GENERIC_READ, FILE_NON_DIRECTORY_FILE)
    };
    nt_workspace_child(
        parent,
        name,
        access | extra_access,
        kind,
        FILE_OPEN,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
    )
}

fn ensure_single_component(name: &OsStr) -> std::io::Result<()> {
    let mut parts = FsPath::new(name).components();
    if parts.next() != Some(Component::Normal(name)) || parts.next().is_some() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    Ok(())
}

#[cfg(unix)]
fn ensure_child_dir_unix(parent: &File, name: &OsStr, mode: libc::mode_t) -> std::io::Result<File> {
    use std::ffi::CString;
    use std::os::{fd::AsRawFd, unix::ffi::OsStrExt};

    if let Ok(child) = open_workspace_child_unix(parent, name, true) {
        return Ok(child);
    }
    let c_name = CString::new(name.as_bytes()).map_err(|_| std::io::ErrorKind::InvalidInput)?;
    // SAFETY: the pinned directory and NUL-terminated component live through the call.
    if unsafe { libc::mkdirat(parent.as_raw_fd(), c_name.as_ptr(), mode) } != 0 {
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::AlreadyExists {
            return Err(error);
        }
    }
    open_workspace_child_unix(parent, name, true)
}

/// Open an existing directory or regular file below an already pinned directory. Preserve a
/// genuinely missing name, but reject links, devices and directories used as files.
pub fn open_existing_workspace_child(
    parent: &File,
    name: &OsStr,
    directory: bool,
) -> std::io::Result<File> {
    ensure_single_component(name)?;
    #[cfg(unix)]
    let file = open_workspace_child_unix(parent, name, directory)?;
    #[cfg(windows)]
    let file = open_workspace_child_windows_io(parent, name, directory, 0)?;
    #[cfg(windows)]
    let file =
        check_workspace_handle(file, directory).map_err(|_| std::io::ErrorKind::InvalidData)?;
    let meta = file.metadata()?;
    if (directory && !meta.is_dir()) || (!directory && !meta.is_file()) {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    Ok(file)
}

pub fn ensure_workspace_child_directory(parent: &File, name: &OsStr) -> std::io::Result<File> {
    #[cfg(unix)]
    {
        ensure_single_component(name)?;
        let dir = ensure_child_dir_unix(parent, name, 0o700)?;
        if !dir.metadata()?.is_dir() {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        Ok(dir)
    }
    #[cfg(windows)]
    {
        open_or_create_windows_directory(parent, name)
            .map_err(|_| std::io::ErrorKind::PermissionDenied.into())
    }
}

pub fn remove_workspace_file(dir: &File, name: &OsStr) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::{fd::AsRawFd, unix::ffi::OsStrExt};
        ensure_single_component(name)?;
        let name = CString::new(name.as_bytes()).map_err(|_| std::io::ErrorKind::InvalidInput)?;
        // SAFETY: the pinned directory and NUL-terminated component live through the call.
        if unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), 0) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::DELETE;
        let file = open_workspace_child_windows_io(dir, name, false, DELETE)?;
        let file =
            check_workspace_handle(file, false).map_err(|_| std::io::ErrorKind::InvalidData)?;
        delete_workspace_handle(&file)
    }
}

#[cfg(windows)]
fn windows_component(name: &OsStr) -> std::io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    if name.is_empty()
        || name == "."
        || name == ".."
        || name
            .as_encoded_bytes()
            .iter()
            .any(|&byte| matches!(byte, b'/' | b'\\' | b':' | 0))
    {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    Ok(name.encode_wide().collect())
}

#[cfg(windows)]
fn nt_workspace_child(
    parent: &File,
    name: &OsStr,
    access: u32,
    kind: u32,
    disposition: u32,
    share: u32,
) -> std::io::Result<File> {
    nt_workspace_child_secured(parent, name, access, kind, disposition, share, None)
}

#[cfg(windows)]
pub fn nt_workspace_child_secured(
    parent: &File,
    name: &OsStr,
    access: u32,
    kind: u32,
    disposition: u32,
    share: u32,
    security_descriptor: Option<&windows_sys::Win32::Security::SECURITY_DESCRIPTOR>,
) -> std::io::Result<File> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use std::ptr::null;
    use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
    use windows_sys::Wdk::Storage::FileSystem::{
        NtCreateFile, FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT,
    };
    use windows_sys::Win32::Foundation::{
        RtlNtStatusToDosError, OBJ_CASE_INSENSITIVE, UNICODE_STRING,
    };
    use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

    let mut wide = windows_component(name)?;
    let length = u16::try_from(wide.len() * 2).map_err(|_| std::io::ErrorKind::InvalidInput)?;
    let name = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: wide.as_mut_ptr(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: std::mem::size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.as_raw_handle(),
        ObjectName: &name,
        Attributes: OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: security_descriptor.map_or(std::ptr::null_mut(), |descriptor| {
            std::ptr::from_ref(descriptor).cast_mut().cast()
        }),
        ..Default::default()
    };
    let mut handle = std::ptr::null_mut();
    // SAFETY: the parent handle and name buffers live through the synchronous call.
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            access,
            &attributes,
            &mut IO_STATUS_BLOCK::default(),
            null(),
            0,
            share,
            disposition,
            FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT | kind,
            null(),
            0,
        )
    };
    if status < 0 {
        // SAFETY: converts an NTSTATUS value and does not dereference memory.
        let code = unsafe { RtlNtStatusToDosError(status) };
        return Err(std::io::Error::from_raw_os_error(code as i32));
    }
    // SAFETY: NtCreateFile returned a new handle owned by this call.
    Ok(unsafe { File::from_raw_handle(handle) })
}

#[cfg(windows)]
fn open_or_create_windows_directory(parent: &File, name: &OsStr) -> Result<File, ApiError> {
    use windows_sys::Wdk::Storage::FileSystem::{FILE_DIRECTORY_FILE, FILE_OPEN_IF};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE, SYNCHRONIZE,
    };

    let dir = nt_workspace_child(
        parent,
        name,
        FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        FILE_DIRECTORY_FILE,
        FILE_OPEN_IF,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
    )
    .map_err(|_| missing())?;
    check_workspace_handle(dir, true)
}

#[cfg(windows)]
fn reject_managed_directory(parent: &File, candidate: &File) -> Result<(), ApiError> {
    use windows_sys::Wdk::Storage::FileSystem::{FILE_DIRECTORY_FILE, FILE_OPEN};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, SYNCHRONIZE,
    };

    let managed = match nt_workspace_child(
        parent,
        OsStr::new(".genmubot"),
        FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        FILE_DIRECTORY_FILE,
        FILE_OPEN,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
    ) {
        Ok(managed) => managed,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(missing()),
    };
    if workspace_file_id(&managed).map_err(|_| missing())?
        == workspace_file_id(candidate).map_err(|_| missing())?
    {
        return Err(missing());
    }
    Ok(())
}

#[cfg(windows)]
pub fn workspace_file_id(file: &File) -> std::io::Result<(u64, [u8; 16])> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileIdInfo, GetFileInformationByHandleEx, FILE_ID_INFO,
    };
    let mut info = FILE_ID_INFO::default();
    // SAFETY: the handle and the correctly sized output buffer live through the call.
    let read = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&mut info as *mut FILE_ID_INFO).cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if read == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok((info.VolumeSerialNumber, info.FileId.Identifier))
}

#[cfg(windows)]
fn rename_workspace_handle(
    file: &File,
    dir: &File,
    wide: &[u16],
    replace: bool,
) -> std::io::Result<()> {
    use std::mem::{offset_of, size_of};
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileRenameInfo, SetFileInformationByHandle, FILE_RENAME_INFO,
    };

    let length = std::mem::size_of_val(wide);
    let filename = offset_of!(FILE_RENAME_INFO, FileName);
    let buffer_len = (filename + length + size_of::<u16>()).max(size_of::<FILE_RENAME_INFO>());
    let mut buffer = vec![0u64; buffer_len.div_ceil(size_of::<u64>())];
    let rename = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // SAFETY: the buffer is aligned and long enough for the header, name and terminating NUL.
    unsafe {
        (*rename).Anonymous.ReplaceIfExists = replace;
        (*rename).RootDirectory = dir.as_raw_handle();
        (*rename).FileNameLength = length as u32;
        std::ptr::copy_nonoverlapping(
            wide.as_ptr(),
            rename.cast::<u8>().add(filename).cast::<u16>(),
            wide.len(),
        );
    };
    // SAFETY: the source and destination directory handles and rename buffer are live.
    let renamed = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileRenameInfo,
            rename.cast(),
            buffer_len as u32,
        )
    };
    if renamed == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(windows)]
fn delete_workspace_handle(file: &File) -> std::io::Result<()> {
    use std::mem::size_of;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO,
    };

    let delete = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: file still owns the entry, and the disposition buffer lives through the call.
    let deleted = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&delete as *const FILE_DISPOSITION_INFO).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    if deleted == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(windows)]
fn write_in_windows(dir: &File, name: &OsStr, bytes: &[u8]) -> std::io::Result<()> {
    use windows_sys::Wdk::Storage::FileSystem::{FILE_CREATE, FILE_NON_DIRECTORY_FILE};
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_READ_ATTRIBUTES, FILE_WRITE_DATA, SYNCHRONIZE,
    };

    let part = format!(".{}.part", uuid::Uuid::new_v4());
    replace_workspace_file_windows(
        dir,
        name,
        bytes,
        || {
            nt_workspace_child(
                dir,
                OsStr::new(&part),
                DELETE | FILE_READ_ATTRIBUTES | FILE_WRITE_DATA | SYNCHRONIZE,
                FILE_NON_DIRECTORY_FILE,
                FILE_CREATE,
                0,
            )
        },
        |_| Ok(()),
        || Ok(()),
    )
}

#[cfg(windows)]
pub fn replace_workspace_file_windows(
    dir: &File,
    name: &OsStr,
    bytes: &[u8],
    create: impl FnOnce() -> std::io::Result<File>,
    before_write: impl FnOnce(&File) -> std::io::Result<()>,
    before_commit: impl FnOnce() -> std::io::Result<()>,
) -> std::io::Result<()> {
    use std::io::Write;
    let wide = windows_component(name)?;
    let mut file = create()?;
    let result = before_write(&file)
        .and_then(|()| file.write_all(bytes))
        .and_then(|()| before_commit())
        .and_then(|()| rename_workspace_handle(&file, dir, &wide, true));
    if result.is_err() {
        let _ = delete_workspace_handle(&file);
    }
    result
}

#[cfg(all(test, windows))]
#[test]
fn workspace_download_replaces_a_file_below_the_open_directory() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let target = FsPath::new("结果/套件/报告.pdf");
    write_under(&root, target, b"first").unwrap();
    write_under(&root, target, b"replacement").unwrap();
    assert_eq!(std::fs::read(root.join(target)).unwrap(), b"replacement");
    assert_eq!(
        std::fs::read_dir(root.join(target).parent().unwrap())
            .unwrap()
            .count(),
        1
    );
}

#[cfg(all(test, windows))]
#[test]
fn workspace_download_protects_the_managed_directory_identity() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    std::fs::create_dir(root.join(".genmubot")).unwrap();

    let dir = open_workspace_root(&root).unwrap();
    let managed = open_or_create_windows_directory(&dir, OsStr::new(".GENMUBOT")).unwrap();
    assert!(reject_managed_directory(&dir, &managed).is_err());
    write_under(&root, FsPath::new("ordinary/report.pdf"), b"allowed").unwrap();
}

#[cfg(windows)]
fn check_workspace_handle(file: File, directory: bool) -> Result<File, ApiError> {
    use std::os::windows::{fs::MetadataExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileType, FILE_ATTRIBUTE_REPARSE_POINT, FILE_TYPE_DISK,
    };
    // SAFETY: The handle is valid and remains owned by file for the call.
    if unsafe { GetFileType(file.as_raw_handle()) } != FILE_TYPE_DISK {
        return Err(missing());
    }
    let meta = file.metadata().map_err(|_| missing())?;
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || meta.is_dir() != directory {
        return Err(missing());
    }
    Ok(file)
}

/// Opens a real child directory for enumeration, keeping it anchored to its parent.
pub fn open_workspace_list_dir(parent: &File, name: &OsStr) -> Result<File, ApiError> {
    #[cfg(unix)]
    return open_workspace_child(parent, name, true);
    #[cfg(windows)]
    return open_workspace_child_windows(
        parent,
        name,
        true,
        windows_sys::Win32::Storage::FileSystem::FILE_LIST_DIRECTORY,
    );
}

/// Names in the directory we opened, even if the path used to reach it changes.
pub fn workspace_names(dir: &File) -> Result<Vec<std::ffi::OsString>, ApiError> {
    workspace_names_up_to(dir, usize::MAX)
}

/// Stop enumerating once `max_names` entries are collected.
#[cfg(unix)]
pub fn workspace_names_up_to(
    dir: &File,
    max_names: usize,
) -> Result<Vec<std::ffi::OsString>, ApiError> {
    use std::ffi::{CStr, OsString};
    use std::os::{fd::AsRawFd, unix::ffi::OsStringExt};

    // SAFETY: The directory is live and "." is a NUL-terminated name for that directory itself.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            c".".as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(missing());
    }
    // SAFETY: fd is owned here. fdopendir adopts it only on success.
    let stream = unsafe { libc::fdopendir(fd) };
    if stream.is_null() {
        unsafe { libc::close(fd) };
        return Err(missing());
    }
    let mut names = Vec::new();
    // SAFETY: Read each entry before the next readdir call, while the stream is valid.
    unsafe {
        while names.len() < max_names {
            let entry = libc::readdir(stream);
            if entry.is_null() {
                break;
            }
            let name = CStr::from_ptr((*entry).d_name.as_ptr()).to_bytes();
            if name != b"." && name != b".." {
                names.push(OsString::from_vec(name.to_vec()));
            }
        }
        libc::closedir(stream);
    }
    Ok(names)
}

#[cfg(windows)]
pub fn workspace_names_up_to(
    dir: &File,
    max_names: usize,
) -> Result<Vec<std::ffi::OsString>, ApiError> {
    use std::ffi::OsString;
    use std::mem::{offset_of, size_of_val};
    use std::os::windows::{ffi::OsStringExt, io::AsRawHandle};
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_NO_MORE_FILES};
    use windows_sys::Win32::Storage::FileSystem::{
        FileFullDirectoryInfo, FileFullDirectoryRestartInfo, GetFileInformationByHandleEx,
        FILE_FULL_DIR_INFO,
    };

    const NAME_OFFSET: usize = offset_of!(FILE_FULL_DIR_INFO, FileName);
    let mut names = Vec::new();
    let mut buffer = [0u64; 4096];
    let mut class = FileFullDirectoryRestartInfo;
    loop {
        // SAFETY: dir is valid and the aligned buffer is writable for its full byte length.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                dir.as_raw_handle(),
                class,
                buffer.as_mut_ptr().cast(),
                size_of_val(&buffer) as u32,
            )
        };
        if ok == 0 {
            // SAFETY: GetLastError returns the current thread's last Win32 error.
            return if unsafe { GetLastError() } == ERROR_NO_MORE_FILES {
                Ok(names)
            } else {
                Err(missing())
            };
        }
        class = FileFullDirectoryInfo;
        // SAFETY: The output buffer is fully initialized and held throughout this batch.
        let base = buffer.as_ptr().cast::<u8>();
        let bytes = unsafe { std::slice::from_raw_parts(base, size_of_val(&buffer)) };
        let mut offset = 0;
        loop {
            if offset + NAME_OFFSET > bytes.len() {
                return Err(missing());
            }
            let start = offset + NAME_OFFSET;
            let field = |at| {
                u32::from_ne_bytes(bytes[offset + at..offset + at + 4].try_into().unwrap()) as usize
            };
            let next = field(offset_of!(FILE_FULL_DIR_INFO, NextEntryOffset));
            let count = field(offset_of!(FILE_FULL_DIR_INFO, FileNameLength));
            let end = start.checked_add(count).ok_or_else(missing)?;
            let Some(name) = bytes.get(start..end).filter(|name| name.len() % 2 == 0) else {
                return Err(missing());
            };
            let wide: Vec<u16> = name
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&unit| u16::from_ne_bytes(unit))
                .collect();
            if wide.as_slice() != [46] && wide.as_slice() != [46, 46] {
                if names.len() == max_names {
                    return Ok(names);
                }
                names.push(OsString::from_wide(&wide));
            }
            if next == 0 {
                break;
            }
            offset = offset
                .checked_add(next)
                .filter(|&next| next >= end)
                .ok_or_else(missing)?;
        }
    }
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn workspace_attachment_rejects_a_parent_swapped_before_opening_the_root() {
    let (a, temp) = super::tests::fixture();
    let outer = temp.path().canonicalize().unwrap();
    let parent = outer.join("parent");
    let project = parent.join("project");
    let outside = outer.join("outside");
    let replacement = outside.join("project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&replacement).unwrap();
    std::fs::write(project.join("plan.md"), b"inside").unwrap();
    std::fs::write(replacement.join("plan.md"), b"outside").unwrap();
    a.db.lock()
        .unwrap()
        .execute(
            "UPDATE bots SET project=?1 WHERE id='b'",
            [project.to_str().unwrap()],
        )
        .unwrap();

    let original = outer.join("original-parent");
    std::fs::rename(&parent, &original).unwrap();
    std::os::unix::fs::symlink(&outside, &parent).unwrap();

    let result = draft_from_workspace(
        State(a.clone()),
        Path("b".into()),
        HeaderMap::new(),
        Query(WorkspaceAttachment {
            path: "plan.md".into(),
            thread: "reference-tab".into(),
        }),
    )
    .await;

    assert_eq!(result.unwrap_err().0, StatusCode::NOT_FOUND);
    assert!(!original.join("project/.genmubot").exists());
    assert!(!replacement.join(".genmubot").exists());
    let count: i64 =
        a.db.lock()
            .unwrap()
            .query_row("SELECT count(*) FROM attachments", [], |row| row.get(0))
            .unwrap();
    assert_eq!(count, 0);
}

#[cfg(all(test, unix))]
#[test]
fn workspace_attachment_rejects_a_directory_swapped_after_opening_the_root() {
    let (a, project) = super::tests::fixture();
    let outside = tempfile::tempdir().unwrap();
    let notes = project.path().join("notes");
    std::fs::create_dir(&notes).unwrap();
    std::fs::write(notes.join("plan.md"), b"inside").unwrap();
    std::fs::write(outside.path().join("plan.md"), b"outside").unwrap();

    let root = open_workspace_root(&project.path().canonicalize().unwrap()).unwrap();
    std::fs::rename(&notes, project.path().join("original-notes")).unwrap();
    std::os::unix::fs::symlink(outside.path(), &notes).unwrap();
    let result = save_workspace_draft(
        &a,
        "b".into(),
        WorkspaceAttachment {
            path: "notes/plan.md".into(),
            thread: "reference-tab".into(),
        },
        root,
    );

    assert_eq!(result.unwrap_err().0, StatusCode::NOT_FOUND);
    assert!(!project.path().join(".genmubot/attachments").exists());
    let count: i64 =
        a.db.lock()
            .unwrap()
            .query_row("SELECT count(*) FROM attachments", [], |row| row.get(0))
            .unwrap();
    assert_eq!(count, 0);
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn a_bot_cannot_send_a_link_out_of_its_folder_or_hang_on_a_pipe() {
    let (a, project) = super::tests::fixture();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret"), b"outside").unwrap();
    std::fs::write(project.path().join("plan.md"), b"inside").unwrap();
    let link = |to: &FsPath, at: &str| std::os::unix::fs::symlink(to, project.path().join(at));
    link(&outside.path().join("secret"), "secret").unwrap();
    link(outside.path(), "folder").unwrap();
    let pipe = std::ffi::CString::new(project.path().join("pipe").to_str().unwrap()).unwrap();
    // SAFETY: a NUL-terminated path that lives through the call.
    assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
    for path in ["secret", "folder/secret", "pipe", "../secret"] {
        let sent =
            tokio::time::timeout(std::time::Duration::from_secs(5), share(&a, "b", "t", path))
                .await
                .unwrap();
        assert!(sent.is_err(), "{path}");
    }
    a.db.lock().unwrap().execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','','running','t')", []).unwrap();
    let sent = share(&a, "b", "t", "./plan.md").await.unwrap();
    assert_eq!(sent["filename"], "plan.md");
    let count: i64 =
        a.db.lock()
            .unwrap()
            .query_row("SELECT count(*) FROM attachments", [], |row| row.get(0))
            .unwrap();
    assert_eq!(count, 1);
}

#[cfg(all(test, windows))]
#[test]
fn workspace_root_accepts_absolute_and_canonical_windows_paths() {
    let project = tempfile::tempdir().unwrap();
    assert!(open_workspace_root(project.path()).is_ok());
    assert!(open_workspace_root(&project.path().canonicalize().unwrap()).is_ok());
}

/// Puts a file the bot made in the chat. It is a copy, so it still opens as it was sent after the
/// bot changes or removes the original.
pub async fn share(a: &App, bot: &str, task: &str, path: &str) -> Result<Value, String> {
    let (project, thread, filename, bytes) = read_for_bot(a, bot, task, path).await?;
    let a = a.clone();
    let bot = bot.to_owned();
    let task = task.to_owned();
    tokio::task::spawn_blocking(move || {
        check_chat_file(&filename, &bytes).map_err(|error| error.1)?;
        let hash = content_sha256(&bytes);
        // Codex's pictures go in by themselves, and the bot often sends the same one again.
        // Looked up and saved under one lock, so two at once still make one.
        let c = a.db.lock().unwrap();
        if let Some(file) = sent(&c, &bot, &task, &hash) {
            return Ok(file);
        }
        let thread = if thread.starts_with(crate::fleet::background::THREAD_PREFIX) {
            c.query_row(
                "SELECT parent_task FROM background_runs WHERE task_id=?1",
                [&task],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(|e| e.to_string())?
            .map(|parent| bot_workbench::thread_of(&c, &parent))
            .transpose()
            .map_err(|e| e.to_string())?
            .unwrap_or(thread)
        } else {
            thread
        };
        let id = Uuid::new_v4().to_string();
        let stored = store(&a, &project, &thread, &id, &filename, &bytes).map_err(|e| e.1)?;
        let tx = c.unchecked_transaction().map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT INTO attachments(id,bot_id,filename,content,size_bytes,sha256,status,stored_path) VALUES(?1,?2,?3,x'',?4,?5,'sent',?6)",
            params![id, bot, filename, bytes.len() as i64, hash, stored],
        )
        .map_err(|e| e.to_string())?;
        if !thread.is_empty() {
            tx.execute(
                "INSERT INTO attachment_threads(attachment_id,thread_id) VALUES(?1,?2)",
                params![id, thread],
            )
            .map_err(|e| e.to_string())?;
        }
        let file = get(&tx, &bot, &id).map_err(|e| e.1)?;
        event(&tx, &task, "bot_file", json!({ "file": file })).map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(file)
    })
    .await
    .map_err(|_| "Cannot share file".to_owned())?
}

/// A file this run made or was sent, read where `share` reads it: the Bot's folder, its tab's
/// home or a team task's work folder, never through a link out of them. Gives the Bot's
/// project, the run's thread, the file's name and its bytes (25 MiB at most).
pub async fn read_for_bot(
    a: &App,
    bot: &str,
    task: &str,
    path: &str,
) -> Result<(String, String, String, Vec<u8>), String> {
    let (project, thread, root, relative) = locate(a, bot, task, path)?;
    let (filename, bytes) = read_under(root, relative).await.map_err(|e| {
        if e.0 == StatusCode::NOT_FOUND {
            format!("Cannot read {path}")
        } else {
            e.1
        }
    })?;
    validate_name(&filename).map_err(|e| e.1)?;
    Ok((project, thread, filename, bytes))
}

/// The designated key file in this turn's writable folder. This never reads from the
/// attachment directory, a different Bot's workspace, or the machine's SSH profile.
#[cfg(unix)]
pub async fn read_ssh_import(
    a: &App,
    bot: &str,
    task: &str,
    path: &str,
) -> Result<(String, Vec<u8>), String> {
    use crate::hooks::SshImportWorkspace;

    let unavailable = || "无法读取这个 Bot 工作目录里的 SSH 密钥".to_owned();
    if !a.hooks.policy().shared(a) || path.len() > 4096 || path.chars().any(char::is_control) {
        return Err(unavailable());
    }
    let requested = FsPath::new(path);
    let (workspace, root) = {
        let c = a.db();
        let task_home = a
            .hooks
            .execution()
            .task_home_name(&c, bot, task)
            .map_err(|_| unavailable())?;
        let work = a.profile.home.join(&task_home).join(super::WORK);
        if a.hooks
            .policy()
            .central_limited_turn(a, &c, task)
            .map_err(|_| unavailable())?
            || requested.is_absolute() && requested.starts_with(&work)
        {
            (SshImportWorkspace::Work(task_home), work)
        } else {
            let project = bot_workbench::bot(a, &c, bot).map_err(|_| unavailable())?;
            let project = FsPath::new(project["project"].as_str().ok_or_else(unavailable)?);
            if a.hooks
                .execution()
                .bot_of(a, project)
                .map_err(|_| unavailable())?
                != bot
            {
                return Err(unavailable());
            }
            (SshImportWorkspace::Bot(bot.to_owned()), project.to_owned())
        }
    };
    let relative = if requested.is_absolute() {
        requested.strip_prefix(&root).map_err(|_| unavailable())?
    } else {
        requested
    };
    let name = relative
        .strip_prefix(SSH_IMPORT_DIR)
        .ok()
        .filter(|key| key.components().count() == 1)
        .and_then(FsPath::file_name)
        .and_then(OsStr::to_str)
        .ok_or("请选择 .genmubot/ssh 下的 Bot 专用私钥文件")?
        .to_owned();
    let direct_name = name.clone();
    let direct = tokio::task::spawn_blocking(move || {
        read_ssh_import_bytes(open_ssh_import_file(&root, &direct_name)?)
    })
    .await
    .map_err(|_| unavailable())?;
    let bytes = match direct {
        Err(ApiError(StatusCode::NOT_FOUND, _)) => {
            // A task in Docker can make a 0600 key behind a 0700 directory. Only Docker
            // control can read it while preserving ownership and permissions on disk.
            a.hooks
                .execution()
                .read_ssh_import_key(workspace, &name)
                .await
        }
        result => result,
    }
    .map_err(|error| {
        if error.0 == StatusCode::BAD_REQUEST {
            error.1
        } else {
            unavailable()
        }
    })?;
    Ok((name, bytes))
}

#[cfg(unix)]
pub const SSH_IMPORT_DIR: &str = ".genmubot/ssh";

#[cfg(unix)]
pub fn open_ssh_import_file(root: &FsPath, name: &str) -> Result<File, ApiError> {
    use std::os::unix::fs::MetadataExt;

    if name.chars().any(char::is_control) || FsPath::new(name).file_name() != Some(OsStr::new(name))
    {
        return Err(missing());
    }
    let path = FsPath::new(SSH_IMPORT_DIR).join(name);
    let (file, _) = open_under(open_workspace_root(root)?, &path, |_| true)?;
    let meta = file.metadata().map_err(|_| missing())?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(missing());
    }
    Ok(file)
}

#[cfg(unix)]
pub fn read_ssh_import_bytes(file: File) -> Result<Vec<u8>, ApiError> {
    bounded_bytes(
        file,
        crate::hooks::VAULT_VALUE_LIMIT as u64,
        "SSH 私钥最多 64 KB",
    )
}

/// Saves bytes a connector sent this run at `path` inside the run's writable folder, making
/// subfolders on the way, never through a link, never into `.genmubot`, never into `tab_home`,
/// and never into a shared team Bot's `project` folder on a limited (non-admin / external) turn.
pub async fn save_for_bot(
    a: &App,
    bot: &str,
    task: &str,
    path: &str,
    bytes: Vec<u8>,
) -> Result<String, String> {
    let (root, relative) = locate_writable(a, bot, task, path)?;
    let name = relative.file_name().and_then(OsStr::to_str).unwrap_or("");
    validate_name(name).map_err(|e| e.1)?;
    if let Some(Component::Normal(first)) = relative.components().find(|c| *c != Component::CurDir)
    {
        let first = first.to_string_lossy();
        #[cfg(windows)]
        let first = first.trim_end_matches(['.', ' ']);
        if first.eq_ignore_ascii_case(".genmubot") {
            return Err(format!(
                "Cannot save to {path}: .genmubot is managed by Genmubot"
            ));
        }
    }
    let saved = root.join(&relative).display().to_string();
    tokio::task::spawn_blocking(move || write_under(&root, &relative, &bytes))
        .await
        .map_err(|_| missing())
        .and_then(|saved| saved)
        .map_err(|_| format!("Cannot save to {path}: use a path inside the working folder"))?;
    Ok(saved)
}

/// Strip an absolute path against a writable root without canonicalizing the target itself
/// (so an existing symlink inside the workspace is replaced by `write_under`, never followed).
fn strip_root_no_follow(
    path_on_disk: &FsPath,
    root: &FsPath,
    raw_root: Option<&FsPath>,
) -> Option<PathBuf> {
    if let Ok(rel) = path_on_disk.strip_prefix(root) {
        return Some(rel.to_path_buf());
    }
    if let Some(rel) = raw_root.and_then(|raw| path_on_disk.strip_prefix(raw).ok()) {
        return Some(rel.to_path_buf());
    }
    let canon = root.canonicalize().ok()?;
    path_on_disk
        .strip_prefix(&canon)
        .ok()
        .map(FsPath::to_path_buf)
}

/// Ensures `home/<task_name>/work` exists without following symlinks from `home`.
fn ensure_work_dir(home: &FsPath, task_name: &str) -> Result<PathBuf, String> {
    let mut dir = open_workspace_root(home).map_err(|_| "The working directory is gone")?;
    for segment in [OsStr::new(task_name), OsStr::new(super::WORK)] {
        #[cfg(unix)]
        {
            dir = ensure_child_dir_unix(&dir, segment, 0o700)
                .map_err(|_| "The working directory is gone")?;
        }
        #[cfg(windows)]
        {
            dir = open_or_create_windows_directory(&dir, segment)
                .map_err(|_| "The working directory is gone")?;
        }
    }
    Ok(home.join(task_name).join(super::WORK))
}

fn relative_under(
    path_on_disk: &FsPath,
    path: &str,
    root: &FsPath,
    raw_root: Option<&FsPath>,
) -> Result<PathBuf, String> {
    if !path_on_disk.is_absolute() {
        return Ok(path_on_disk.to_path_buf());
    }
    strip_root_no_follow(path_on_disk, root, raw_root)
        .ok_or_else(|| format!("Cannot save to {path}: use a path inside the working folder"))
}

/// Writable folder resolution for `save_for_bot`:
/// - On team Bot limited turns (non-admin members or external turns), only `<task_home>/work` is writable.
/// - On personal workbenches or team admin turns, `<task_home>/work` (if matched) or `project` is writable.
/// - `tab_home` is never writable.
fn locate_writable(
    a: &App,
    bot: &str,
    task: &str,
    path: &str,
) -> Result<(PathBuf, PathBuf), String> {
    let (project, task_home, limited) = {
        let c = a.db.lock().unwrap();
        let project = bot_workbench::bot(a, &c, bot).map_err(|e| e.1)?["project"]
            .as_str()
            .unwrap()
            .to_owned();
        let limited = a
            .hooks
            .policy()
            .central_limited_turn(a, &c, task)
            .map_err(|e| e.to_string())?;
        let task_home = if a.hooks.policy().shared(a) {
            Some(
                a.hooks
                    .execution()
                    .task_home_name(&c, bot, task)
                    .map_err(|e| e.to_string())?,
            )
        } else {
            None
        };
        (project, task_home, limited)
    };
    let path_on_disk = FsPath::new(path);
    if limited {
        let task_name = task_home.ok_or("这个任务没有可写的工作目录")?;
        let work = ensure_work_dir(&a.profile.home, &task_name)?;
        let relative = relative_under(path_on_disk, path, &work, None)?;
        return Ok((work, relative));
    }
    if let Some(task_name) = task_home {
        let work = a.profile.home.join(&task_name).join(super::WORK);
        if let Some(relative) = strip_root_no_follow(path_on_disk, &work, None) {
            let work = ensure_work_dir(&a.profile.home, &task_name)?;
            return Ok((work, relative));
        }
    }
    let root = inside(a, &project, "").map_err(|_| "The working directory is gone")?;
    let relative = relative_under(path_on_disk, path, &root, Some(FsPath::new(&project)))?;
    Ok((root, relative))
}

/// Which of the run's folders `path` is in, and where under it: the tab's home or a team task's
/// work folder when it names one, else the Bot's own folder.
fn locate(
    a: &App,
    bot: &str,
    task: &str,
    path: &str,
) -> Result<(String, String, PathBuf, PathBuf), String> {
    let (project, tab_home, work, thread) = {
        let c = a.db.lock().unwrap();
        let project = bot_workbench::bot(a, &c, bot).map_err(|e| e.1)?["project"]
            .as_str()
            .unwrap()
            .to_owned();
        let thread = bot_workbench::thread_of(&c, task).map_err(|e| e.to_string())?;
        let mut tab_home = attachment_home(a, &thread).map_err(|e| e.1)?;
        if tab_home.is_some()
            && a.hooks
                .policy()
                .central_external_turn(&c, task)
                .map_err(|e| e.to_string())?
        {
            // Authorless external turns mount a different home even when named.
            tab_home = None;
        }
        let work = if a.hooks.policy().shared(a) {
            let name = a
                .hooks
                .execution()
                .task_home_name(&c, bot, task)
                .map_err(|e| e.to_string())?;
            Some(a.profile.home.join(name).join(super::WORK))
        } else {
            None
        };
        (project, tab_home, work, thread)
    };
    let path_on_disk = FsPath::new(path);
    let private = [tab_home, work].into_iter().flatten().find_map(|root| {
        let relative = path_on_disk.strip_prefix(&root).ok()?.to_owned();
        Some((root, relative))
    });
    let (root, relative) = if let Some(private) = private {
        private
    } else {
        let root = inside(a, &project, "").map_err(|_| "The working directory is gone")?;
        // Match an absolute workspace path without following links in a team workbench.
        let relative = if a.hooks.policy().in_team(a) {
            path_on_disk
                .strip_prefix(&root)
                .unwrap_or(path_on_disk)
                .to_owned()
        } else {
            // A file not saved yet has no canonical path, but may still be named whole.
            path_on_disk
                .canonicalize()
                .ok()
                .and_then(|full| full.strip_prefix(&root).ok().map(FsPath::to_path_buf))
                .or_else(|| {
                    path_on_disk
                        .strip_prefix(&root)
                        .ok()
                        .map(FsPath::to_path_buf)
                })
                .unwrap_or_else(|| path.into())
        };
        if a.hooks.policy().shared(a)
            && a.hooks.policy().central_named_main(&thread)
            && relative.starts_with(super::ATTACHMENTS)
        {
            return Err("这个附件属于已归档的主对话。".into());
        }
        (root, relative)
    };
    Ok((project, thread, root, relative))
}

/// The file this run already put in the chat with these bytes.
fn sent(c: &Connection, bot: &str, task: &str, hash: &str) -> Option<Value> {
    let id: String = c
        .query_row(
            "SELECT a.id FROM attachments a JOIN events e ON e.task_id=?2 AND e.kind='bot_file' AND json_extract(e.data,'$.file.id')=a.id WHERE a.bot_id=?1 AND a.sha256=?3",
            params![bot, task, hash],
            |r| r.get(0),
        )
        .ok()?;
    get(c, bot, &id).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    thread_local! {
        pub(super) static TEST_SHARED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    fn hostile_path_strategy() -> impl Strategy<Value = String> {
        let seg = prop_oneof![
            Just("..".to_owned()),
            Just(".".to_owned()),
            Just("escape".to_owned()),
            Just("escape_dir".to_owned()),
            Just("outside.txt".to_owned()),
            Just("inside.txt".to_owned()),
            Just("sub".to_owned()),
            Just("中文".to_owned()),
            "[a-zA-Z0-9._-]{1,10}",
        ];
        let sep = prop_oneof![Just("/"), Just("\\")];
        prop_oneof![
            any::<String>(),
            (
                prop_oneof![Just(""), Just("/"), Just("../"), Just("..\\")],
                prop::collection::vec(seg, 1..=5),
                sep
            )
                .prop_map(|(prefix, parts, s)| format!("{prefix}{}", parts.join(s))),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn workspace_path_containment_never_escapes_root(candidate in hostile_path_strategy()) {
            let tmp = tempfile::tempdir().unwrap();
            let base = tmp.path().canonicalize().unwrap();
            let root = base.join("workspace");
            std::fs::create_dir_all(root.join("sub")).unwrap();
            std::fs::write(root.join("inside.txt"), b"ok").unwrap();
            std::fs::write(base.join("outside.txt"), b"secret").unwrap();
            #[cfg(unix)]
            {
                let _ = std::os::unix::fs::symlink(base.join("outside.txt"), root.join("escape"));
                let _ = std::os::unix::fs::symlink(&base, root.join("escape_dir"));
            }

            let a = crate::solo_app();
            let project = root.to_str().unwrap();

            // 1. `inside()` never resolves outside the canonical workspace root.
            if let Ok(resolved) = crate::attachments::inside(&a, project, &candidate) {
                prop_assert!(
                    resolved.starts_with(&root),
                    "inside() escaped root for {candidate:?}: {resolved:?} not under {root:?}"
                );
                let has_parent_or_root = FsPath::new(&candidate)
                    .components()
                    .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir));
                prop_assert!(!has_parent_or_root);
            }

            // 2. `check_workspace_entry()` rejects parent traversal, absolute paths, and symlink escapes.
            let candidate_path = FsPath::new(&candidate);
            let has_non_relative = candidate_path
                .components()
                .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir));
            if has_non_relative {
                prop_assert!(
                    check_workspace_entry(&root, candidate_path).is_err(),
                    "check_workspace_entry accepted non-relative path: {candidate:?}"
                );
            }
            #[cfg(unix)]
            if candidate == "escape" || candidate.starts_with("escape_dir/") {
                prop_assert!(
                    check_workspace_entry(&root, candidate_path).is_err(),
                    "check_workspace_entry followed escaping symlink: {candidate:?}"
                );
            }

            // 3. `CloneDestination::open()` only accepts a single plain filename segment.
            let opened = CloneDestination::open(root.clone(), OsStr::new(&candidate));
            if candidate.is_empty()
                || candidate == "."
                || candidate == ".."
                || candidate.contains('/')
                || (cfg!(windows) && candidate.contains('\\'))
            {
                prop_assert!(
                    opened.is_err(),
                    "CloneDestination::open accepted unsafe directory name: {candidate:?}"
                );
            }
        }

        /// `open_under` + `bounded_bytes` rejects symlinks and oversized files,
        /// and `open_ssh_import_file` + `read_ssh_import_bytes` only accepts single-segment
        /// regular non-symlink, single-link (`nlink == 1`) files within the 64 KiB cap.
        #[cfg(unix)]
        #[test]
        fn ssh_import_and_open_under_reject_symlinks_hardlinks_and_oversize(
            name in "[a-zA-Z0-9._/-]{0,20}",
            size in 0usize..=(crate::hooks::VAULT_VALUE_LIMIT + 1024),
        ) {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().canonicalize().unwrap();
            let ssh_dir = root.join(SSH_IMPORT_DIR);
            std::fs::create_dir_all(&ssh_dir).unwrap();
            std::fs::write(root.join("outside.key"), b"secret").unwrap();

            // Any control char, traversal, or multi-segment name must be rejected.
            let is_single_segment = !name.is_empty()
                && !name.chars().any(char::is_control)
                && FsPath::new(&name).file_name() == Some(OsStr::new(&name))
                && name != "."
                && name != "..";
            if !is_single_segment {
                prop_assert!(open_ssh_import_file(&root, &name).is_err());
            } else {
                // Symlink inside .genmubot/ssh must be rejected.
                let sym_name = format!("sym_{name}");
                let sym = ssh_dir.join(&sym_name);
                let _ = std::os::unix::fs::symlink(root.join("outside.key"), &sym);
                prop_assert!(open_ssh_import_file(&root, &sym_name).is_err());

                // Hardlink (nlink == 2) must be rejected.
                let hard_src = root.join("hard_src.key");
                std::fs::write(&hard_src, b"key").unwrap();
                let hard_name = format!("hard_{name}");
                let hard_dst = ssh_dir.join(&hard_name);
                if std::fs::hard_link(&hard_src, &hard_dst).is_ok() {
                    prop_assert!(open_ssh_import_file(&root, &hard_name).is_err());
                }

                // Regular single-link file opens cleanly and respects the 64 KiB cap.
                let reg = ssh_dir.join(&name);
                std::fs::write(&reg, vec![b'k'; size]).unwrap();
                let file = open_ssh_import_file(&root, &name).expect("regular ssh file opens");
                let read = read_ssh_import_bytes(file);
                if size <= crate::hooks::VAULT_VALUE_LIMIT {
                    prop_assert_eq!(read.expect("within limit").len(), size);
                } else {
                    prop_assert!(read.is_err(), "oversized ssh key ({size}) must be rejected");
                }
            }
        }
    }
}
