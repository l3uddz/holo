//! The Cloudflare API calls that holo makes: the DNS records of direct
//! routes.
//!
//! The token goes only to the API origin, never through a redirect, and
//! never into a log line or an error. Errors carry the request, the status
//! and Cloudflare's numeric codes, not its messages, which may name people.

mod client;
mod dns;
mod token;
mod zones;

#[cfg(test)]
mod fake;

pub use crate::client::{ApiError, Client};
pub use crate::dns::{NewRecord, Record};
pub use crate::token::{PERMISSIONS, TOKEN_VAR, has_token, permissions};
pub use crate::zones::Zone;
