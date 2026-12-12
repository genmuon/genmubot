//! The Git checkout is private until copied under the authorized workspace handle.
use super::{open_workspace_child, open_workspace_root};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, Permissions};
use std::io;
use std::path::{Path, PathBuf};

#[cfg(unix)]
#[path = "clone_install_unix.rs"]
mod platform;
#[cfg(windows)]
use super::clone_install_windows as platform;

fn unavailable(_: crate::ApiError) -> io::Error {
    io::ErrorKind::NotFound.into()
}

pub struct CloneDestination {
    path: PathBuf,
    root: File,
    name: OsString,
}

impl CloneDestination {
    pub fn open(path: PathBuf, name: &OsStr) -> io::Result<Self> {
        if Path::new(name).file_name() != Some(name) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let root = open_workspace_root(&path).map_err(unavailable)?;
        Ok(Self {
            path,
            root,
            name: name.to_owned(),
        })
    }

    #[cfg(windows)]
    pub fn supports_native_links(&self, scratch: &Path) -> bool {
        platform::clone_handles_support_links(&self.root, scratch)
    }

    pub fn stage(self, source: &Path, shared: bool) -> io::Result<StagedClone> {
        let stage_name = OsString::from(format!(".genmubot-clone-{}", uuid::Uuid::new_v4()));
        let source_permissions = source.metadata()?.permissions();
        let staged = platform::create_dir(&self.root, &stage_name)?;
        let clone = StagedClone {
            destination: self,
            staged,
            stage_name,
            source_permissions,
            shared,
            published: false,
        };
        copy_tree(source, &clone.staged, shared)?;
        Ok(clone)
    }
}

pub struct StagedClone {
    destination: CloneDestination,
    staged: File,
    stage_name: OsString,
    source_permissions: Permissions,
    shared: bool,
    published: bool,
}

impl StagedClone {
    /// Only the workspace captured at the start is eligible, even if it was later moved.
    pub fn publish(&mut self, current_root: &Path) -> io::Result<()> {
        let target = &self.destination;
        if current_root != target.path
            || !platform::same_directory(
                &target.root,
                &open_workspace_root(current_root).map_err(unavailable)?,
            )?
        {
            return Err(io::Error::other(
                "The Bot workspace changed during the clone",
            ));
        }
        platform::publish(&target.root, &self.staged, &self.stage_name, &target.name)?;
        self.published = true;
        let live_root = open_workspace_root(current_root).map_err(unavailable)?;
        if !platform::same_directory(&target.root, &live_root)? {
            return Err(io::Error::other(
                "The Bot workspace changed during the clone",
            ));
        }
        let named = open_workspace_child(&live_root, &target.name, true).map_err(unavailable)?;
        if !platform::same_directory(&self.staged, &named)? {
            return Err(io::Error::other("The installed Git directory changed"));
        }
        apply_permissions(&self.staged, self.source_permissions.clone(), self.shared)
    }
}

impl Drop for StagedClone {
    fn drop(&mut self) {
        if !self.published {
            let _ = platform::discard(&self.destination.root, &self.staged, &self.stage_name);
        }
    }
}

fn read_entries(path: &Path) -> io::Result<impl Iterator<Item = io::Result<fs::DirEntry>>> {
    let entries = fs::read_dir(path)?;
    #[cfg(unix)]
    return Ok(entries);
    #[cfg(windows)]
    {
        // Windows may move symlinks to the same-volume staging tree. Finish enumerating the
        // private directory before moving any of its entries.
        let entries = entries.collect::<io::Result<Vec<_>>>()?;
        Ok(entries.into_iter().map(Ok))
    }
}

fn copy_tree(source: &Path, destination: &File, shared: bool) -> io::Result<()> {
    let mut pending = vec![(read_entries(source)?, destination.try_clone()?, None)];
    while let Some((entries, directory, _)) = pending.last_mut() {
        let Some(entry) = entries.next() else {
            if let Some((_, child, Some(mode))) = pending.pop() {
                apply_permissions(&child, mode, shared)?;
            }
            continue;
        };
        let entry = entry?;
        let name = entry.file_name();
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.is_symlink() {
            #[cfg(windows)]
            let is_dir = std::os::windows::fs::FileTypeExt::is_symlink_dir(&metadata.file_type());
            #[cfg(unix)]
            let is_dir = false;
            platform::create_link(directory, &name, &path, is_dir)?;
            continue;
        }
        #[cfg(windows)]
        if std::os::windows::fs::MetadataExt::file_attributes(&metadata)
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid clone reparse point",
            ));
        }
        if metadata.is_dir() {
            let child = platform::create_dir(directory, &name)?;
            pending.push((read_entries(&path)?, child, Some(metadata.permissions())));
        } else if metadata.is_file() {
            let mut input = File::open(&path)?;
            let mut target = platform::create_file(directory, &name)?;
            io::copy(&mut input, &mut target)?;
            apply_permissions(&target, metadata.permissions(), shared)?;
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid clone entry",
            ));
        }
    }
    Ok(())
}

fn apply_permissions(file: &File, permissions: Permissions, shared: bool) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut mode = permissions.mode() & 0o777;
        if shared {
            // The entry and its sandboxes share the work directory's setgid group.
            mode = (mode & 0o700) | ((mode & 0o700) >> 3);
            if file.metadata()?.is_dir() {
                mode |= 0o2000;
            }
        }
        file.set_permissions(Permissions::from_mode(mode))
    }
    #[cfg(windows)]
    {
        // Let inherited Windows ACLs control access, as they do for a normal checkout.
        let _ = (file, permissions, shared);
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};

    #[test]
    fn clone_install_preserves_links_and_executable_mode() {
        let source = tempfile::tempdir().unwrap();
        let program = source.path().join("program");
        fs::write(&program, "fixture").unwrap();
        fs::set_permissions(&program, Permissions::from_mode(0o755)).unwrap();
        symlink("program", source.path().join("alias")).unwrap();
        let workspace = match std::env::var_os("GENMUBOT_CLONE_TEST_OTHER_VOLUME") {
            Some(volume) => {
                let workspace = tempfile::tempdir_in(volume).unwrap();
                assert_ne!(
                    source.path().metadata().unwrap().dev(),
                    workspace.path().metadata().unwrap().dev()
                );
                workspace
            }
            None => tempfile::tempdir().unwrap(),
        };
        let root = workspace.path().canonicalize().unwrap();
        let mut stage = CloneDestination::open(root.clone(), OsStr::new("repo"))
            .unwrap()
            .stage(source.path(), true)
            .unwrap();
        assert!(!root.join("repo").exists());
        stage.publish(&root).unwrap();
        assert_eq!(
            fs::read_link(root.join("repo/alias")).unwrap(),
            Path::new("program")
        );
        assert_eq!(
            fs::read_to_string(root.join("repo/alias")).unwrap(),
            "fixture"
        );
        assert_eq!(
            root.join("repo/program")
                .metadata()
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o770
        );
    }

    #[test]
    fn clone_install_keeps_concurrent_destination_and_cleans_staging() {
        let source = tempfile::tempdir().unwrap();
        fs::write(source.path().join("readme"), "fixture").unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().canonicalize().unwrap();
        let mut stage = CloneDestination::open(root.clone(), OsStr::new("repo"))
            .unwrap()
            .stage(source.path(), false)
            .unwrap();
        fs::create_dir(root.join("repo")).unwrap();
        assert_eq!(
            stage.publish(&root).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        drop(stage);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        assert_eq!(fs::read_dir(root.join("repo")).unwrap().count(), 0);
    }

    #[test]
    fn clone_install_refuses_a_changed_workspace() {
        let source = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let parent = workspace.path().canonicalize().unwrap();
        let root = parent.join("work");
        fs::create_dir(&root).unwrap();
        let mut stage = CloneDestination::open(root.clone(), OsStr::new("repo"))
            .unwrap()
            .stage(source.path(), false)
            .unwrap();
        let moved = parent.join("moved");
        fs::rename(&root, &moved).unwrap();
        fs::create_dir(&root).unwrap();
        assert!(stage.publish(&root).is_err());
        drop(stage);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        assert_eq!(fs::read_dir(&moved).unwrap().count(), 0);
    }
}
