//! Owner-operated mail, following main's MailPanel.tsx and mail HTTP API.
//! Authentication attempts are owned, non-Clone jobs; mail secrets never enter preferences.
mod actions;
mod compose;
mod executor;
mod mailbox;
mod providers;
mod runtime;
pub(crate) mod snapshot;
mod types;
pub use executor::MailTransport;
pub(crate) use executor::download_attachment;
#[cfg(test)]
use executor::execute;
pub use runtime::{connected, invalidate, poll};
#[cfg(test)]
pub(crate) use types::InFlight;
pub use types::*;

#[cfg(test)]
mod tests;
