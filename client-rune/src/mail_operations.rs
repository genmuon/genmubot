//! Owner-operated mail, following main's MailPanel.tsx and mail HTTP API.
//! Authentication attempts are owned, non-Clone jobs; mail secrets never enter preferences.
#[path = "mail_operations/executor.rs"]
mod executor;
#[path = "mail_operations/runtime.rs"]
mod runtime;
pub(crate) mod snapshot;
#[path = "mail_operations/types.rs"]
mod types;
pub use executor::MailTransport;
pub(crate) use executor::download_attachment;
#[cfg(test)]
use executor::execute;
pub use runtime::{connected, invalidate, poll};
pub use types::*;

#[cfg(test)]
#[path = "mail_operations/tests.rs"]
mod tests;
