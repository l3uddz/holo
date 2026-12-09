//! `holo update` and `holo plugin`: install and update holo and its plugins
//! from GitHub releases.
//!
//! Every release publishes `<binary>-x86_64-unknown-linux-musl.tar.gz`, which
//! holds `<binary>`, and `SHA256SUMS`. holo checks the archive against its
//! checksum, takes only the binary out of it, and renames the new file over
//! the old one, so a binary is never partly written. `holo update` then
//! rewrites the managed template files of the registered stacks.

mod github;
mod install;
mod plugin_cli;
mod plugins;
mod release;
mod update;

use std::io;
use std::process::ExitCode;

use anyhow::{Context as _, Result};
use clap::{Args, Subcommand};
use holo_config::Config;

pub use crate::plugins::{is_plugin_name, plugin_path};

/// Prints aligned columns to stdout.
pub(crate) fn print_table(rows: &[Vec<String>]) -> Result<()> {
    let mut out = io::stdout().lock();
    holo_log::write_rows(&mut out, rows).context("failed to write to stdout")
}

/// Arguments of `holo update`.
#[derive(Debug, Args)]
pub struct UpdateArgs {
    /// Only show which updates exist, and install nothing
    #[arg(long)]
    check: bool,

    /// Also rewrite managed template files that were edited by hand
    #[arg(long, conflicts_with = "check")]
    force: bool,
}

/// Runs `holo update` for holo at `version`.
///
/// # Errors
///
/// Returns an error when checking or updating holo itself fails, or GitHub's
/// rate limit is reached. A failed plugin or template file is logged, and
/// gives exit code 1.
pub fn run_update(args: &UpdateArgs, config: &Config, version: &str) -> Result<ExitCode> {
    update::run(config, version, args.check, args.force)
}

/// Arguments of `holo plugin`.
#[derive(Debug, Args)]
pub struct PluginArgs {
    #[command(subcommand)]
    command: PluginCommand,
}

#[derive(Debug, Subcommand)]
enum PluginCommand {
    /// Install the latest release of a plugin from a GitHub repository
    Add {
        /// Plugin name: `holo <name>` then runs it
        name: String,
        /// GitHub repository, as owner/name
        repo: String,
    },
    /// List the installed plugins
    Ls {
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Remove an installed plugin
    Rm {
        /// Plugin name
        name: String,
    },
}

/// Runs `holo plugin` for holo at `version`. `builtins` are the names of the
/// built-in commands, which a plugin may not take.
///
/// # Errors
///
/// Returns an error when the plugins directory is unknown, or the command
/// fails, for example because the download or a check fails.
pub fn run_plugin(
    args: &PluginArgs,
    config: &Config,
    version: &str,
    builtins: &[String],
) -> Result<()> {
    match &args.command {
        PluginCommand::Add { name, repo } => plugin_cli::add(config, version, builtins, name, repo),
        PluginCommand::Ls { json } => plugin_cli::ls(*json),
        PluginCommand::Rm { name } => plugin_cli::rm(config, name),
    }
}
