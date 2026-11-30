//! The Cloudflare API calls that holo makes: Access applications, DNS
//! records, and a check that a route asks for the Cloudflare Access login.
//!
//! The token goes only to the API origin, never through a redirect, and
//! never into a log line or an error. Errors carry the request, the status
//! and Cloudflare's numeric codes, not its messages, which may name people.

mod access;
mod client;
mod dns;
mod probe;
mod token;
mod zones;

#[cfg(test)]
mod fake;

pub use crate::access::{App, Backstop, Destination, Organization, Policy, Provider, Rule, Scope};
pub use crate::client::{ApiError, Client};
pub use crate::dns::{NewRecord, Record};
pub use crate::probe::{Probe, Prober};
pub use crate::token::{PERMISSIONS, TOKEN_VAR, has_token};
pub use crate::zones::Zone;
