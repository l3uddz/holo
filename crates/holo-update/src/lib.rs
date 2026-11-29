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
mod table;
mod update;

use std::process::ExitCode;

use anyhow::Result;
use clap::Args;
use holo_config::Config;

pub use crate::plugins::{is_plugin_name, plugin_path};
pub use crate::release::Version;

/// Arguments of `holo update`.
#[derive(Debug, Args)]
pub struct UpdateArgs {
    /// Only show which updates exist, and install nothing
    #[arg(long)]
    check: bool,
}

/// Runs `holo update` for holo at `version`.
///
/// # Errors
///
/// Returns an error when checking or updating holo itself fails, or GitHub's
/// rate limit is reached. A failed plugin is logged, and gives exit code 1.
pub fn run_update(args: &UpdateArgs, config: &Config, version: &str) -> Result<ExitCode> {
    update::run(config, version, args.check)
}
