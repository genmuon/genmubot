use std::{env, fs, path::PathBuf, process::Command};

#[allow(dead_code)]
#[path = "../shared/packed.rs"]
mod packed;

fn write_if_changed(path: &std::path::Path, content: &[u8]) -> std::io::Result<()> {
    if fs::read(path).ok().as_deref() == Some(content) {
        return Ok(());
    }
    fs::write(path, content)
}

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

/// GenmubotSetup carries the NSIS installer scripts/build-windows.py builds; others carry none.
fn payload(out: &std::path::Path) {
    println!("cargo:rerun-if-env-changed=GENMUBOT_SETUP_PAYLOAD");
    let file = out.join("setup-payload.exe");
    match env::var_os("GENMUBOT_SETUP_PAYLOAD") {
        Some(path) => {
            let src = PathBuf::from(&path);
            println!("cargo:rerun-if-changed={}", src.display());
            copy_if_changed(&src, &file).expect("copy the setup payload");
        }
        None => write_if_changed(&file, b"").expect("write an empty setup payload"),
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
    write_if_changed(&out.join("brands.rs"), content.as_bytes()).expect("write the brand list");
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
    if target_os != "windows" {
        return;
    }
    println!("cargo:rerun-if-changed=assets/genmubot.ico");

    // The official artwork on a rounded tile with transparent corners, 16–256 px, as Windows
    // shows app icons; a square icon reads as a white block on the desktop.
    copy_if_changed(
        std::path::Path::new("assets/genmubot.ico"),
        &out.join("genmubot.ico"),
    )
    .expect("copy Windows icon");
    // The updater and scripts/stage-windows-update.cjs read the installer's ProductVersion.
    println!("cargo:rerun-if-env-changed=GENMUBOT_DESKTOP_VERSION");
    let version = env::var("GENMUBOT_DESKTOP_VERSION")
        .unwrap_or_else(|_| env::var("CARGO_PKG_VERSION").expect("Cargo package version"));
    let numbers = version.replace('.', ",");
    // Bind Windows executables to Common Controls v6 (`comctl32.dll` 6.0) and `asInvoker`
    // so native dialogs and subclass APIs never fall back to comctl32 v5.82.
    write_if_changed(
        &out.join("genmubot.manifest"),
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity
        type="win32"
        name="Microsoft.Windows.Common-Controls"
        version="6.0.0.0"
        processorArchitecture="*"
        publicKeyToken="6595b64144ccf1df"
        language="*"
      />
    </dependentAssembly>
  </dependency>
</assembly>
"#,
    )
    .expect("write Windows manifest");
    write_if_changed(
        &out.join("genmubot.rc"),
        format!(
            r#"1 ICON "genmubot.ico"
1 24 "genmubot.manifest"
1 VERSIONINFO
FILEVERSION {numbers},0
PRODUCTVERSION {numbers},0
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "ProductName", "Genmubot"
      VALUE "FileDescription", "Genmubot"
      VALUE "FileVersion", "{version}"
      VALUE "ProductVersion", "{version}"
      VALUE "LegalCopyright", "Copyright (C) 2026 GenmuTechnology Co., Ltd."
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
        )
        .as_bytes(),
    )
    .expect("write Windows resource");

    let (mut compiler, resource) = if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let mut compiler = Command::new("rc.exe");
        compiler.args(["/nologo", "/fogenmubot-icon.res", "genmubot.rc"]);
        (compiler, "genmubot-icon.res")
    } else {
        let target = env::var("TARGET").expect("Cargo TARGET");
        let prefix = target.replace("-pc-windows-gnu", "-w64-mingw32");
        let mut compiler = Command::new(format!("{prefix}-windres"));
        compiler.args(["--output-format=coff", "genmubot.rc", "genmubot-icon.o"]);
        (compiler, "genmubot-icon.o")
    };
    let status = compiler
        .current_dir(&out)
        .status()
        .expect("run Windows resource compiler");
    assert!(
        status.success(),
        "Windows resource compiler failed: {status}"
    );
    for bin in ["GenmubotRune", "GenmubotSetup"] {
        println!(
            "cargo:rustc-link-arg-bin={bin}={}",
            out.join(resource).display()
        );
    }
}
