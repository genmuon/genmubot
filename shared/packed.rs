//! The big texts ride in the programs deflated, a third of their size. A crate's build.rs packs
//! them into its OUT_DIR, and `packed!` opens one where it is first read.
use std::{
    collections::BTreeSet,
    env, fs,
    io::{Read, Write},
    path::Path,
};

/// For build.rs: writes `content` to `path` only when its bytes differ from what is already on disk.
#[allow(dead_code)]
pub fn write_if_changed(path: &Path, content: impl AsRef<[u8]>) {
    let content = content.as_ref();
    if fs::read(path).ok().as_deref() != Some(content) {
        fs::write(path, content).unwrap();
    }
}

/// For build.rs: `raw` deflated into `OUT_DIR/<name>` whenever it changes.
pub fn pack_bytes(name: &str, raw: &[u8]) {
    let out = Path::new(&env::var_os("OUT_DIR").unwrap()).join(name);
    let level = if matches!(
        env::var("PROFILE").as_deref(),
        Ok("release" | "setup" | "dist")
    ) {
        flate2::Compression::best()
    } else {
        flate2::Compression::fast()
    };
    let mut packed = flate2::write::DeflateEncoder::new(Vec::new(), level);
    packed.write_all(raw).unwrap();
    let bytes = packed.finish().unwrap();
    write_if_changed(&out, &bytes);
}

/// For build.rs: `file` deflated into OUT_DIR under its own name, again whenever it changes.
pub fn pack(file: impl AsRef<Path>) {
    let file = file.as_ref();
    println!("cargo:rerun-if-changed={}", file.display());
    let name = file.file_name().unwrap().to_str().unwrap();
    pack_bytes(name, &fs::read(file).unwrap());
}

/// For build.rs: deflates `file` into `OUT_DIR`, skipping re-compression when that was last done
/// after the latest change to both the source file and `build.rs`, for the same build profile.
pub fn pack_cached(file: impl AsRef<Path>) {
    let src = file.as_ref();
    println!("cargo:rerun-if-changed={}", src.display());
    let out_dir = Path::new(&env::var_os("OUT_DIR").unwrap()).to_path_buf();
    let name = src.file_name().unwrap().to_string_lossy();
    let out = out_dir.join(name.as_ref());
    let stamp = out_dir.join(format!("{name}.profile"));
    let profile = env::var("PROFILE").unwrap_or_default();
    let fresh = out.exists()
        && fs::read_to_string(&stamp).ok().as_deref() == Some(profile.as_str())
        && (|| -> Option<bool> {
            let stamp_mtime = fs::metadata(&stamp).ok()?.modified().ok()?;
            let src_mtime = fs::metadata(src).ok()?.modified().ok()?;
            let build_mtime = fs::metadata("build.rs").ok()?.modified().ok()?;
            Some(stamp_mtime >= src_mtime && stamp_mtime >= build_mtime)
        })()
        .unwrap_or(false);
    if !fresh {
        pack(src);
        // Every time: output that comes out the same is not written, and keeps its old mtime.
        fs::write(&stamp, profile).unwrap();
    }
}

/// For build.rs: every dictionary in shared/locales but zh.json, which is too small to gain.
pub fn pack_dictionaries(folder: &str) {
    // A language added later is a new file here.
    println!("cargo:rerun-if-changed={folder}");
    for entry in fs::read_dir(folder).unwrap() {
        let file = entry.unwrap().path();
        if file.extension().is_some_and(|kind| kind == "json") && !file.ends_with("zh.json") {
            pack(file);
        }
    }
}

/// For build.rs: extracts `{label}` tokens from manuals and seed templates for UI dictionary subsetting.
#[allow(dead_code)]
pub fn collect_braced_labels(text: &str, out: &mut BTreeSet<String>) {
    let mut rest = text;
    while let Some(start) = rest.find('{') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else {
            break;
        };
        let candidate = &after[..end];
        if !candidate.is_empty() && !candidate.contains('\n') && !candidate.contains('{') {
            out.insert(candidate.to_owned());
        }
        rest = &after[end + 1..];
    }
}

/// For build.rs: collects all 2+-character substrings of markdown `#` headings for manual section matching.
#[allow(dead_code)]
pub fn collect_heading_substrings(text: &str, out: &mut BTreeSet<String>) {
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('#') {
            continue;
        }
        let title = trimmed.trim_start_matches('#').trim();
        let chars: Vec<char> = title.chars().collect();
        for start in 0..chars.len() {
            for end in (start + 2)..=chars.len() {
                out.insert(chars[start..end].iter().collect());
            }
        }
    }
}

/// For build.rs: scans Rust source text (skipping line/block comments) for plain string and raw string literals up to 256 bytes.
#[allow(dead_code)]
pub fn collect_rust_string_literals(text: &str, out: &mut BTreeSet<String>) {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'/' && i + 1 < bytes.len() {
            if bytes[i + 1] == b'/' {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            if bytes[i + 1] == b'*' {
                i += 2;
                let mut depth = 1usize;
                while i + 1 < bytes.len() && depth > 0 {
                    if bytes[i] == b'/' && bytes[i + 1] == b'*' {
                        depth += 1;
                        i += 2;
                    } else if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                        depth -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                continue;
            }
        }
        if bytes[i] == b'r' {
            let is_raw_prefix = i == 0
                || (!bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_')
                || (matches!(bytes[i - 1], b'b' | b'c')
                    && (i == 1 || (!bytes[i - 2].is_ascii_alphanumeric() && bytes[i - 2] != b'_')));
            if is_raw_prefix {
                let mut j = i + 1;
                while j < bytes.len() && bytes[j] == b'#' {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'"' {
                    let is_plain_str = i == 0 || !matches!(bytes[i - 1], b'b' | b'c');
                    let hashes = j - (i + 1);
                    let content_start = j + 1;
                    i = content_start;
                    let mut content_end = None;
                    while i < bytes.len() {
                        if bytes[i] == b'"'
                            && i + 1 + hashes <= bytes.len()
                            && bytes[i + 1..i + 1 + hashes].iter().all(|&b| b == b'#')
                        {
                            content_end = Some(i);
                            i += 1 + hashes;
                            break;
                        }
                        i += 1;
                    }
                    if let (true, Some(end)) = (is_plain_str, content_end) {
                        let literal = &text[content_start..end];
                        if !literal.is_empty() && literal.len() <= 256 {
                            out.insert(literal.to_owned());
                        }
                    }
                    continue;
                }
            }
        }
        if bytes[i] == b'"' && (i == 0 || bytes[i - 1] != b'\'') {
            i += 1;
            let mut literal = String::new();
            let mut valid = true;
            while i < bytes.len() {
                if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                if bytes[i] == b'\\' {
                    i += 1;
                    if i >= bytes.len() {
                        valid = false;
                        break;
                    }
                    match bytes[i] {
                        b'"' if valid => literal.push('"'),
                        b'\\' if valid => literal.push('\\'),
                        b'n' if valid => literal.push('\n'),
                        b'r' if valid => literal.push('\r'),
                        b't' if valid => literal.push('\t'),
                        b'"' | b'\\' | b'n' | b'r' | b't' => {}
                        _ => {
                            valid = false;
                        }
                    }
                    i += text[i..].chars().next().map_or(1, char::len_utf8);
                } else {
                    let ch = text[i..].chars().next().unwrap();
                    if valid {
                        literal.push(ch);
                    }
                    i += ch.len_utf8();
                }
            }
            if valid && !literal.is_empty() && literal.len() <= 256 {
                out.insert(literal);
            }
            continue;
        }
        i += text[i..].chars().next().map_or(1, char::len_utf8);
    }
}

/// For build.rs: walks `dir` in sorted order, registering `cargo:rerun-if-changed` and extracting Rust string literals.
#[allow(dead_code)]
pub fn collect_rust_sources(dir: &Path, out: &mut BTreeSet<String>) {
    println!("cargo:rerun-if-changed={}", dir.display());
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            collect_rust_sources(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            println!("cargo:rerun-if-changed={}", path.display());
            if let Ok(text) = fs::read_to_string(&path) {
                collect_rust_string_literals(&text, out);
            }
        }
    }
}

/// What `pack` packed, as the file's bytes were.
pub fn bytes(packed: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    flate2::read::DeflateDecoder::new(packed)
        .read_to_end(&mut bytes)
        .expect("packed by build.rs");
    bytes
}

/// What `pack` packed, as the file was.
pub fn open(packed: &[u8]) -> String {
    let mut text = String::new();
    flate2::read::DeflateDecoder::new(packed)
        .read_to_string(&mut text)
        .expect("packed by build.rs");
    text
}

/// The text of a file the calling crate's build.rs packed, by its file name.
#[macro_export]
macro_rules! packed {
    ($name:literal) => {
        $crate::packed::open(include_bytes!(concat!(env!("OUT_DIR"), "/", $name)))
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    #[test]
    fn a_file_touched_without_a_change_is_packed_once_more_and_then_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let (src, out) = (dir.path().join("source/words"), dir.path().join("words"));
        fs::create_dir(dir.path().join("source")).unwrap();
        fs::write(&src, "words").unwrap();
        // Nothing else reads this one while tests run.
        env::set_var("OUT_DIR", dir.path());
        let age = |path: &Path| {
            let file = fs::File::options().write(true).open(path).unwrap();
            let long_ago = SystemTime::UNIX_EPOCH + Duration::from_secs(86_400);
            file.set_modified(long_ago).unwrap();
        };
        pack_cached(&src);
        age(&out);
        age(&dir.path().join("words.profile"));
        // Newer than what was packed, but it packs to the same bytes, which are not written again.
        pack_cached(&src);
        fs::write(&out, "left alone").unwrap();
        age(&out);
        pack_cached(&src);
        assert_eq!(fs::read(&out).unwrap(), b"left alone");
        fs::remove_file(&out).unwrap();
        pack_cached(&src);
        assert_eq!(bytes(&fs::read(&out).unwrap()), b"words");
    }
}
