//! Native desktop setup. The server owns the account, host selection and Bot permissions.

mod protocol;
mod providers;
mod state;
mod view;

use view::picture;

pub(crate) use protocol::{Call, Kind, Request, Response, session};
pub use state::{Onboarding, PRIVACY_URL, TERMS_URL, first_run, retry_at, valid_code, valid_email};
pub(crate) use view::{completion, view};
pub use view::{consent_checkbox, policy_disclosures};

#[cfg(test)]
use crate::model::State;
#[cfg(test)]
use crate::theme::tr;
#[cfg(test)]
use crate::view::quota::PHONE;
#[cfg(test)]
use rune::{TextEdit, col};
#[cfg(test)]
use serde_json::{Value, json};
#[cfg(test)]
use state::*;
#[cfg(test)]
use std::time::Instant;
#[cfg(test)]
use view::*;

#[cfg(test)]
mod tests;
