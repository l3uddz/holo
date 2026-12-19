//! `holo system`: checks of the host that holo runs on.

mod btrfs;
mod btrfs_nocow;
mod doctor;
mod doctor_nocow;

use std::process::ExitCode;

use anyhow::Result;
use clap::{Args, Subcommand};
use holo_config::Config;

/// Arguments for `holo system`.
#[derive(Debug, Args)]
pub struct SystemArgs {
    #[command(subcommand)]
    command: SystemCommand,
}

#[derive(Debug, Subcommand)]
enum SystemCommand {
    /// Check the btrfs filesystem that holds `data_dir`
    Btrfs(BtrfsArgs),
    /// Run read-only diagnostic checks of the host environment
    Doctor {
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Args)]
struct BtrfsArgs {
    #[command(subcommand)]
    command: BtrfsCommand,
}

#[derive(Debug, Subcommand)]
enum BtrfsCommand {
    /// Show how the filesystem uses its space, and whether a balance would help
    Status {
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Convert existing files in a service's `holo.btrfs.nocow` directories to nodatacow (+C)
    Nocow(btrfs_nocow::NocowArgs),
}

/// Runs `holo system`.
///
/// # Errors
///
/// Fails when the command fails, such as when `data_dir` is not on btrfs.
pub fn run(args: &SystemArgs, config: &Config) -> Result<ExitCode> {
    match &args.command {
        SystemCommand::Btrfs(btrfs) => match &btrfs.command {
            BtrfsCommand::Status { json } => {
                btrfs::status(&config.data_dir(), &mut std::io::stdout().lock(), *json)?;
                Ok(ExitCode::SUCCESS)
            }
            BtrfsCommand::Nocow(nocow) => btrfs_nocow::run(nocow, config),
        },
        SystemCommand::Doctor { json } => doctor::run(config, &mut std::io::stdout().lock(), *json),
    }
}
