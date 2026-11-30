//! Host backup and the container entry point that archives app data.

mod apps;
mod archive;
mod config_archive;
mod helper;
mod manifest;
mod proc;
mod rules;
mod run;
mod signals;
mod snapshot;
mod stops;
mod verify;
mod walk;

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use clap::{Args, Subcommand};
use holo_config::Config;

/// Arguments for `holo backup`.
#[derive(Debug, Args)]
pub struct BackupArgs {
    #[command(subcommand)]
    command: BackupCommand,
}

#[derive(Debug, Subcommand)]
enum BackupCommand {
    /// Back up the config, stacks and app folders.
    Create {
        /// Services to back up, as name or stack/name. Defaults to every service.
        #[arg(value_name = "ADDRESS")]
        addresses: Vec<String>,
        /// Read live data without stopping containers or taking a snapshot.
        #[arg(long)]
        live: bool,
        /// Plan a backup without making a run or stopping containers.
        #[arg(long)]
        dry_run: bool,
        /// Exclude a path using a gitignore pattern. Repeat for more patterns.
        #[arg(long, value_name = "PATTERN")]
        exclude: Vec<String>,
    },
    /// List backup runs, newest first.
    Ls,
    /// Check the hashes and compressed archives of a run.
    Verify {
        /// Run name, run folder, or latest.
        #[arg(default_value = "latest")]
        run: String,
    },
}

/// Arguments for holo's internal container entry point.
#[derive(Debug, Args)]
pub struct HelperArgs {
    #[command(subcommand)]
    command: HelperCommand,
}

#[derive(Debug, Subcommand)]
enum HelperCommand {
    Archive {
        source: PathBuf,
        workers: u32,
        #[arg(long)]
        exclude: Vec<String>,
    },
}

/// Runs a backup command.
///
/// # Errors
///
/// Returns an error when the requested operation cannot finish.
pub fn run_backup(args: &BackupArgs, config: &Config, version: &str) -> Result<ExitCode> {
    match &args.command {
        BackupCommand::Create {
            addresses,
            exclude,
            live,
            dry_run,
        } => run::create(config, version, addresses, exclude, *live, *dry_run),
        BackupCommand::Ls => verify::ls(config),
        BackupCommand::Verify { run } => verify::verify(config, run),
    }
}

/// Runs an operation in the backup helper without loading host preferences.
///
/// # Errors
///
/// Returns an error when the helper cannot finish its operation.
pub fn run_helper(args: HelperArgs) -> Result<ExitCode> {
    match args.command {
        HelperCommand::Archive {
            source,
            workers,
            exclude,
        } => {
            let stats = archive::write(
                &source,
                workers,
                &rules::matcher(exclude.iter().map(String::as_str))?,
                std::io::stdout().lock(),
            )?;
            eprintln!(
                "{}{}",
                helper::RESULT_PREFIX,
                serde_json::to_string(&stats)?
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}
