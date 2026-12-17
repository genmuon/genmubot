//! UI-independent client transport and owned-backend lifecycle.
//!
//! A session is trusted only after the process this client spawned announces its exclusive
//! listener. This crate never attaches to an existing server at a loopback port. Run the
//! blocking HTTP calls and shutdown off the UI thread.

pub mod api;
pub mod backup;
pub mod desktop_preferences;
pub mod i18n;
pub mod live;
#[path = "../../shared/packed.rs"]
pub mod packed;
pub mod preferences;
pub mod server;
pub mod transport;

pub use api::{Api, Reply, SandboxedPage, StreamResponse};
pub use desktop_preferences::{
    workbench_preference_delta, workbench_preference_equal, workbench_preferences,
};
pub use genmubot_collab as collab;
pub use preferences::{navigation_preferences, PreferenceScope, Preferences};
pub use server::{Server, State};
pub use transport::TransportBackend;
pub use uuid::Uuid;
