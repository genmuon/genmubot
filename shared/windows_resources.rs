//! Application icon, native controls manifest and installer version metadata.
use super::packed::write_if_changed;
use std::{env, fs, path::PathBuf, process::Command};

pub fn embed(icon: &str, bins: &[&str], copyright: &str) {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    println!("cargo:rerun-if-changed={icon}");
    write_if_changed(
        &out.join("genmubot.ico"),
        fs::read(icon).expect("read Windows icon"),
    );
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
    );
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
      VALUE "LegalCopyright", "{copyright}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
        ),
    );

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
    for bin in bins {
        println!(
            "cargo:rustc-link-arg-bin={bin}={}",
            out.join(resource).display()
        );
    }
}
