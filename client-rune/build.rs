use std::{env, fs, path::PathBuf};

#[allow(dead_code)]
#[path = "../shared/packed.rs"]
mod packed;

#[path = "../shared/windows_resources.rs"]
mod windows_resources;

fn copy_if_changed(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    if let (Ok(src_meta), Ok(dst_meta)) = (fs::metadata(src), fs::metadata(dst))
        && src_meta.len() == dst_meta.len()
        && let (Ok(src_bytes), Ok(dst_bytes)) = (fs::read(src), fs::read(dst))
        && src_bytes == dst_bytes
    {
        return Ok(());
    }
    fs::copy(src, dst).map(|_| ())
}

/// GenmubotSetup carries the NSIS installer named by `GENMUBOT_SETUP_PAYLOAD`; others carry none.
fn payload(out: &std::path::Path) {
    println!("cargo:rerun-if-env-changed=GENMUBOT_SETUP_PAYLOAD");
    let file = out.join("setup-payload.exe");
    match env::var_os("GENMUBOT_SETUP_PAYLOAD") {
        Some(path) => {
            let src = PathBuf::from(&path);
            println!("cargo:rerun-if-changed={}", src.display());
            copy_if_changed(&src, &file).expect("copy the setup payload");
        }
        None => packed::write_if_changed(&file, b""),
    };
}

/// The pictures of view/panels/connections/brands.rs: every PNG in assets/brands, by name.
fn brands(out: &std::path::Path) {
    println!("cargo:rerun-if-changed=assets/brands");
    let mut names: Vec<String> = fs::read_dir("assets/brands")
        .expect("read assets/brands")
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter_map(|file| Some(file.strip_suffix(".png")?.to_owned()))
        .collect();
    names.sort();
    let rows: String = names
        .iter()
        .map(|name| format!("({name:?}, include_bytes!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/assets/brands/{name}.png\")) as &[u8]),\n"))
        .collect();
    let content = format!("&[\n{rows}]");
    packed::write_if_changed(&out.join("brands.rs"), content);
}

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    payload(&out);
    brands(&out);
    for file in [
        "release-notes.json",
        "assets/art/bot-art.json",
        "assets/progress-lines.json",
        "assets/documents/pdf.js",
        "assets/documents/pdf.cmaps.json",
        "assets/documents/viewer.js",
        "assets/documents/viewer_enhanced.js",
        "assets/documents/code_preview.js",
        "assets/documents/viewer.css",
        "assets/documents/code_preview.css",
        "../shared/emoji/catalog.json",
    ] {
        packed::pack(file);
    }
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../shared/packed.rs");
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    // The standalone installer also uses the packed Allo font on macOS.
    packed::pack_cached("assets/fonts/Allo.ttf");
    if target_os != "macos" {
        for font in [
            "assets/fonts/GenmuSerifSC.ttf",
            "assets/fonts/GenmuSerifJP.ttf",
            "assets/fonts/NotoSansSC.ttf",
            "assets/fonts/NotoSansJP.ttf",
        ] {
            packed::pack_cached(font);
        }
    }
    if target_os == "android" {
        packed::pack_cached("assets/fonts/NotoColorEmoji.ttf");
    }
    // Desktop builds with a signed update channel: the Windows installer and the Mac bundle.
    println!("cargo::rustc-check-cfg=cfg(updates)");
    if matches!(target_os.as_str(), "windows" | "macos") {
        println!("cargo:rustc-cfg=updates");
    }
    println!("cargo:rerun-if-changed=../shared/windows_resources.rs");
    windows_resources::embed(
        "assets/genmubot.ico",
        &["GenmubotRune", "GenmubotSetup"],
        "Copyright (C) 2026 GenmuTechnology Co., Ltd.",
    );
}
