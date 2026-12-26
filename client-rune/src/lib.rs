//! The Genmubot OSS client library. Desktop binaries invoke [`run_with_hooks`] with either
//! [`hooks::NoopClientHooks`] (Personal Open-Source Edition) or an external extension hook bundle.
// Linux has no tray, embedded browser or update channel yet: what only those use is
// dead there. The macOS and Windows builds, where it all runs, still check for dead code.
#![cfg_attr(target_os = "linux", allow(dead_code))]
pub mod app_spec;
pub mod art;
pub mod attachments;
pub mod bot_operations;
pub mod capabilities;
pub mod composition;
pub mod content_host;
pub mod controller;
// Phones don't note or send crashes yet; the views they share with the desktop name the switch.
#[cfg_attr(
    any(target_os = "ios", target_os = "android"),
    allow(dead_code, unused_imports)
)]
pub mod crashes;
pub mod desktop;
pub mod documents;
#[cfg(any(test, feature = "fixtures"))]
pub mod fixtures;
pub mod hooks;
pub mod liquid;
#[doc(hidden)]
pub mod mail_operations;
pub mod model;
pub mod onboarding;
#[cfg(test)]
mod phone_language_tests;
pub mod presentation;
mod video;
// A phone has the one profile, and of this only its name.
#[cfg_attr(any(target_os = "ios", target_os = "android"), allow(dead_code))]
pub mod profiles;
#[cfg_attr(any(target_os = "ios", target_os = "android"), allow(dead_code))]
pub mod snapshot;
pub mod theme;
// Phones don't count yet either; the shared views and dispatch call into it.
#[path = "../../shared/turn_failure.rs"]
mod turn_failure;
#[cfg_attr(any(target_os = "ios", target_os = "android"), allow(dead_code))]
pub mod usage;
#[path = "../../shared/vault_templates.rs"]
pub mod vault_templates;
pub mod view;

#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod app;

/// Deterministic 64-bit FNV-1a hash, stable across process restarts and platforms.
pub(crate) const fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut i = 0;
    while i < bytes.len() {
        hash ^= bytes[i] as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
        i += 1;
    }
    hash
}

#[doc(hidden)]
pub mod fixture_support {
    use crate::model::State;
    use serde_json::Value;

    pub fn show_island(s: &mut State, id: &str) {
        crate::view::island_dock::show(s, id);
    }

    pub fn open_mail_card(s: &mut State) {
        crate::view::mail::open_card(s);
    }

    pub fn open_pull(s: &mut State, id: &str, pull: &Value) -> bool {
        crate::view::connector_widget::pull::open(s, id, pull)
    }

    /// The selected Bot's chat background, as if its server had sent this picture.
    pub fn chat_background(s: &mut State, width: u32, height: u32, rgba: Vec<u8>) {
        use crate::view::bot_details::background;
        let selected = s.selected.clone();
        let Some(bot) = s
            .bots
            .iter_mut()
            .find(|bot| bot["id"].as_str() == selected.as_deref())
        else {
            return;
        };
        bot["background"] = "0123456789abcdef".into();
        s.backend_session = Some(1);
        if let Some(read) = background::next_read(s) {
            let picture = rune::Pixels::new();
            picture.set(width, height, rgba);
            background::receive(s, read, Ok(picture));
        }
    }

    pub fn answer_connector(s: &mut State, path: String, reply: Result<Value, String>) {
        crate::view::connector_widget::answer(s, path, reply);
    }
}

#[cfg(target_os = "macos")]
mod loader;

/// Runs the desktop application with the supplied [`hooks::ClientHooks`] bundle.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn run_with_hooks(hooks: std::sync::Arc<dyn hooks::ClientHooks>) -> std::process::ExitCode {
    app::main_with_hooks(hooks).into()
}

/// What the launcher calls once it has loaded the library it shipped with: the app, its exit
/// code back. It runs a newer hot-updated library instead when one is staged (`app::launch`).
/// The name carries the version of this handshake; when it changes, so does the name.
#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
pub extern "C" fn genmubot_desktop_main_v1() -> i32 {
    // A panic must not unwind into the launcher's frames, which another std compiled.
    std::panic::catch_unwind(app::launch).unwrap_or(101)
}

/// What the shipped library calls in a hot-updated one: this library's app, as it is.
#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
pub extern "C" fn genmubot_desktop_run_v1() -> i32 {
    std::panic::catch_unwind(app::main).map_or(101, i32::from)
}
