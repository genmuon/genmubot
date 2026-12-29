use std::{
    fs,
    path::{Path, PathBuf},
};

pub const PROFILE_DIRECTORY: &str = ".genmubot-rune";
pub const DEFAULT_PORT: u16 = 4438;

pub fn number(name: &str) -> Option<u16> {
    if name == PROFILE_DIRECTORY {
        return Some(1);
    }
    let suffix = name.strip_prefix(PROFILE_DIRECTORY)?.strip_prefix('-')?;
    let number = suffix.parse::<u16>().ok()?;
    (number >= 2 && suffix == number.to_string() && port(number).is_some()).then_some(number)
}

pub fn port(number: u16) -> Option<u16> {
    DEFAULT_PORT.checked_add(number.checked_sub(1)?)
}

pub fn real_directory(path: &Path) -> bool {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return false;
    };
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x0400 != 0 {
            return false;
        }
    }
    path.is_absolute() && path.canonicalize().is_ok_and(|actual| actual == path)
}

pub fn real_child(root: &Path, relative: &Path) -> Option<PathBuf> {
    let mut path = root.canonicalize().ok()?;
    for part in relative.components() {
        let std::path::Component::Normal(part) = part else {
            return None;
        };
        path.push(part);
        if !real_directory(&path) {
            return None;
        }
    }
    (path != root.canonicalize().ok()?).then_some(path)
}

pub fn all(home: &Path) -> Vec<(PathBuf, u16)> {
    let Ok(entries) = fs::read_dir(home) else {
        return Vec::new();
    };
    let mut profiles: Vec<_> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name();
            let number = number(name.to_str()?)?;
            let path = real_child(home, Path::new(&name))?;
            Some((number, path, port(number)?))
        })
        .collect();
    profiles.sort_unstable_by_key(|(number, _, _)| *number);
    profiles
        .into_iter()
        .map(|(_, path, port)| (path, port))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_exact_managed_names_have_ports() {
        assert_eq!(number(".genmubot-rune"), Some(1));
        assert_eq!(number(".genmubot-rune-3"), Some(3));
        for name in [
            ".genmubot-rune-1",
            ".genmubot-rune-02",
            ".genmubot-rune-65535",
            ".genmubot-rune-backup",
            "unrelated",
        ] {
            assert_eq!(number(name), None);
        }
        assert_eq!(port(3), Some(4440));
    }

    #[test]
    fn managed_directories_are_found_after_missing_numbers() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().canonicalize().unwrap();
        for name in [".genmubot-rune-3", ".genmubot-rune-5", "unrelated"] {
            fs::create_dir(home.join(name)).unwrap();
        }
        fs::write(home.join(".genmubot-rune-2"), "not a directory").unwrap();
        assert_eq!(
            all(&home),
            vec![
                (home.join(".genmubot-rune-3"), 4440),
                (home.join(".genmubot-rune-5"), 4442)
            ]
        );
        assert!(real_child(&home, Path::new("..")).is_none());
        assert!(real_child(&home, &home).is_none());
    }
}
