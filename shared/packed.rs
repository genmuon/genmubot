//! The big texts ride in the programs deflated, a third of their size. A crate's build.rs packs
//! them into its OUT_DIR, and `packed!` opens one where it is first read.
use std::{
    env, fs,
    io::{Read, Write},
    path::Path,
};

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
    if fs::read(&out).ok().as_deref() != Some(bytes.as_slice()) {
        fs::write(out, bytes).unwrap();
    }
}

/// For build.rs: `file` deflated into OUT_DIR under its own name, again whenever it changes.
pub fn pack(file: impl AsRef<Path>) {
    let file = file.as_ref();
    println!("cargo:rerun-if-changed={}", file.display());
    let name = file.file_name().unwrap().to_str().unwrap();
    pack_bytes(name, &fs::read(file).unwrap());
}

/// For build.rs: deflates `file` into `OUT_DIR`, skipping re-compression when the cached output
/// is already newer than both the source file and `build.rs` for the same build profile.
pub fn pack_cached(file: impl AsRef<Path>) {
    let src = file.as_ref();
    println!("cargo:rerun-if-changed={}", src.display());
    let out_dir = Path::new(&env::var_os("OUT_DIR").unwrap()).to_path_buf();
    let name = src.file_name().unwrap().to_string_lossy();
    let out = out_dir.join(name.as_ref());
    let stamp = out_dir.join(format!("{name}.profile"));
    let profile = env::var("PROFILE").unwrap_or_default();
    let fresh = fs::read_to_string(&stamp).ok().as_deref() == Some(profile.as_str())
        && (|| -> Option<bool> {
            let out_mtime = fs::metadata(&out).ok()?.modified().ok()?;
            let src_mtime = fs::metadata(src).ok()?.modified().ok()?;
            let build_mtime = fs::metadata("build.rs").ok()?.modified().ok()?;
            Some(out_mtime >= src_mtime && out_mtime >= build_mtime)
        })()
        .unwrap_or(false);
    if !fresh {
        pack(src);
        if fs::read(&stamp).ok().as_deref() != Some(profile.as_bytes()) {
            fs::write(&stamp, profile.as_bytes()).unwrap();
        }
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
