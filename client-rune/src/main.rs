#![cfg_attr(all(target_os = "windows", not(test)), windows_subsystem = "windows")]
//! `GenmubotRune`. A regular build links the app in; the macOS bundle (`launcher` feature)
//! is only this file: it loads the app from the library shipped beside it, so the library can be
//! replaced without touching the program the system knows the app by (its signature, its
//! permissions, the Computer Use helper's check of who started the backend).

#[cfg(not(all(target_os = "macos", feature = "launcher")))]
fn main() -> std::process::ExitCode {
    genmubot_rune::run_with_hooks(std::sync::Arc::new(genmubot_rune::hooks::NoopClientHooks))
}

#[cfg(all(target_os = "macos", feature = "launcher"))]
fn main() -> std::process::ExitCode {
    let code = std::env::current_exe()
        .map_err(|error| error.to_string())
        .and_then(|exe| launcher::run(&launcher::bundled(&exe)));
    match code {
        Ok(code) => u8::try_from(code).unwrap_or(1).into(),
        Err(error) => {
            launcher::report(&error);
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(all(target_os = "macos", feature = "launcher"))]
mod loader;

#[cfg(all(target_os = "macos", feature = "launcher"))]
mod launcher {
    use std::path::{Path, PathBuf};

    const ENTRY: &str = "genmubot_desktop_main_v1";

    /// The library the installer put next to this program.
    pub fn bundled(exe: &Path) -> PathBuf {
        let dir = exe.parent().unwrap_or(Path::new("."));
        dir.join("../Frameworks/libgenmubot_rune.dylib")
    }

    /// Runs the app in `library`.
    pub fn run(library: &Path) -> Result<i32, String> {
        crate::loader::entry(library, ENTRY).map(|entry| entry())
    }

    /// Nothing else of the app is loaded yet to show it with.
    pub fn report(error: &str) {
        eprintln!("Genmubot: {error}");
    }
}
