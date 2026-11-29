//! `holo update` and `holo plugin`: install and update holo and its plugins
//! from GitHub releases.
//!
//! Every release publishes `<binary>-x86_64-unknown-linux-musl.tar.gz`, which
//! holds `<binary>`, and `SHA256SUMS`. holo checks the archive against its
//! checksum, takes only the binary out of it, and renames the new file over
//! the old one, so a binary is never partly written.

mod github;
mod install;
mod plugins;
mod release;

pub use crate::plugins::{is_plugin_name, plugin_path};
pub use crate::release::Version;
