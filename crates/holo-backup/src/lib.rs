//! Host backup and the container entry point that archives app data.

mod apps;
mod archive;
mod bridge;
mod combined;
mod config_archive;
mod exclude_walk;
mod extract;
mod helper;
mod inspect;
mod manifest;
mod nocow;
mod notify;
pub mod overview;
mod proc;
mod rclone;
mod remote;
mod repo;
mod restic;
mod restic_helper;
mod restore;
mod restore_post;
mod retention;
mod rules;
mod run;
mod schedule;
mod signals;
mod snapshot;
mod stops;
mod table;
mod verify;
mod walk;
mod xattr;

use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use clap::{Args, Subcommand};
use holo_config::Config;

use crate::extract::{Owner, Remap};
pub use crate::nocow::{NocowRequest, run_nocow};
pub use crate::restore::RestoreArgs;
pub use crate::run::Skipped;
pub use crate::signals::Interrupted;

/// Arguments for `holo backup`.
#[derive(Debug, Args)]
pub struct BackupArgs {
    #[command(subcommand)]
    command: BackupCommand,
}

#[derive(Debug, Subcommand)]
enum BackupCommand {
    /// Back up the config, stacks and app folders.
    Create(CreateArgs),
    /// List backup runs, newest first.
    Ls {
        /// List runs on the backup remote.
        #[arg(long, conflicts_with = "all")]
        remote: bool,
        /// List the remote runs of this host.
        #[arg(long, requires = "remote")]
        host: Option<String>,
        /// List local runs and the runs on the backup remote in one list.
        #[arg(long)]
        all: bool,
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Upload missing runs and apply retention without writing a new run.
    Upload,
    /// Download and verify an uploaded run.
    Download {
        /// Run name or latest.
        run: String,
        /// Read runs from this host's folder on the remote.
        #[arg(long)]
        host: Option<String>,
    },
    /// Set, remove or show the backup schedule.
    Schedule {
        #[command(subcommand)]
        command: schedule::ScheduleCommand,
    },
    /// Check the hashes and compressed archives of a run.
    Verify {
        /// Run name, run folder, or latest.
        #[arg(default_value = "latest")]
        run: String,
    },
    /// Show details of a backup run from its manifest.
    Show {
        /// Run name, run folder, or latest.
        #[arg(default_value = "latest")]
        run: String,
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Remove a local backup run from `backup_dir`.
    Rm {
        /// Run name in `backup_dir` (`YYYYMMDDTHHMMSSZ` or `YYYYMMDDTHHMMSSZ.partial`).
        run: String,
    },
}

#[derive(Debug, Args)]
struct CreateArgs {
    /// Services to back up, as name or stack/name. Defaults to every service.
    #[arg(value_name = "ADDRESS")]
    addresses: Vec<String>,
    /// Read live data without stopping containers or taking a snapshot.
    #[arg(long)]
    live: bool,
    /// Plan a backup without making a run or stopping containers.
    #[arg(long)]
    dry_run: bool,
    #[arg(long, hide = true)]
    scheduled: bool,
    /// Exclude a path using a gitignore pattern. Repeat for more patterns.
    #[arg(long, value_name = "PATTERN")]
    exclude: Vec<String>,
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
        snapshot: bool,
        #[arg(long)]
        exclude: Vec<String>,
    },
    Extract {
        dest: PathBuf,
        from_uid: u32,
        from_gid: u32,
        to_uid: u32,
        to_gid: u32,
        #[arg(long = "nocow-dir")]
        nocow_dirs: Vec<PathBuf>,
    },
    Exchange {
        stage: PathBuf,
        live: PathBuf,
        old: PathBuf,
    },
    Remove {
        path: PathBuf,
    },
    RemoveEmpty {
        path: PathBuf,
    },
    ResticBackup,
    ResticRestore,
    ResticBridge {
        socket: PathBuf,
        sentinel: String,
    },
    NocowScan {
        bind_source: PathBuf,
        target: PathBuf,
    },
    NocowCopy {
        bind_source: PathBuf,
        live: PathBuf,
        stage: PathBuf,
    },
    NocowSwap {
        bind_source: PathBuf,
        live: PathBuf,
        stage: PathBuf,
        old_slot: PathBuf,
        time: String,
        fingerprint: String,
    },
}

/// Runs a backup command.
///
/// # Errors
///
/// Returns an error when the requested operation cannot finish.
pub fn run_backup(args: &BackupArgs, config: &Config, version: &str) -> Result<ExitCode> {
    match &args.command {
        BackupCommand::Create(args) => run::create(config, version, args),
        BackupCommand::Ls {
            all: true, json, ..
        } => remote::ls_all(config, *json),
        BackupCommand::Ls {
            remote: true,
            host,
            json,
            ..
        } => remote::ls(config, host.as_deref(), *json),
        BackupCommand::Ls { json, .. } => verify::ls(config, *json),
        BackupCommand::Upload => remote::upload(config),
        BackupCommand::Download { run, host } => remote::download(config, run, host.as_deref()),
        BackupCommand::Schedule { command } => schedule::run(config, command),
        BackupCommand::Verify { run } => verify::verify(config, run),
        BackupCommand::Show { run, json } => inspect::show(config, run, *json),
        BackupCommand::Rm { run } => inspect::rm(config, run),
    }
}

/// Restores host settings, stacks or app data from a backup run.
///
/// # Errors
///
/// Returns an error when the run, its archives, or a restore operation fails.
pub fn run_restore(args: &RestoreArgs, config: &Config) -> Result<ExitCode> {
    restore::run(args, config)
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
            snapshot,
            exclude,
        } => {
            let stats = archive::write(
                &source,
                workers,
                snapshot,
                &rules::matcher(exclude.iter().map(String::as_str))?,
                std::io::stdout().lock(),
            )?;
            write_helper_result(&stats)?;
        }
        HelperCommand::Extract {
            dest,
            from_uid,
            from_gid,
            to_uid,
            to_gid,
            nocow_dirs,
        } => {
            let remap = Remap {
                from: Owner {
                    uid: from_uid,
                    gid: from_gid,
                },
                to: Owner {
                    uid: to_uid,
                    gid: to_gid,
                },
            };
            extract::unpack_with_nocow(std::io::stdin().lock(), &dest, remap, &nocow_dirs)?;
        }
        HelperCommand::Exchange { stage, live, old } => extract::exchange(&stage, &live, &old)?,
        HelperCommand::Remove { path } => extract::remove(&path)?,
        HelperCommand::RemoveEmpty { path } => restore_post::remove_empty_wrapper(&path)?,
        HelperCommand::ResticBackup => return restic_helper::run_backup(),
        HelperCommand::ResticRestore => return restic_helper::run_restore(),
        HelperCommand::ResticBridge { socket, sentinel } => bridge::run_client(&socket, &sentinel)?,
        HelperCommand::NocowScan {
            bind_source,
            target,
        } => write_helper_result(&nocow::scan_target(&bind_source, &target)?)?,
        HelperCommand::NocowCopy {
            bind_source,
            live,
            stage,
        } => write_helper_result(&nocow::copy_target(
            &bind_source,
            &live,
            &stage,
            &mut std::io::stdout().lock(),
        )?)?,
        HelperCommand::NocowSwap {
            bind_source,
            live,
            stage,
            old_slot,
            time,
            fingerprint,
        } => run_nocow_swap(&bind_source, &live, &stage, &old_slot, &time, &fingerprint)?,
    }
    Ok(ExitCode::SUCCESS)
}

fn write_helper_result(value: &impl serde::Serialize) -> Result<()> {
    writeln!(
        std::io::stderr().lock(),
        "{}{}",
        helper::RESULT_PREFIX,
        serde_json::to_string(value)?
    )?;
    Ok(())
}

fn run_nocow_swap(
    bind_source: &std::path::Path,
    live: &std::path::Path,
    stage: &std::path::Path,
    old_slot: &std::path::Path,
    time: &str,
    fingerprint: &str,
) -> Result<()> {
    match nocow::swap_target(bind_source, live, stage, old_slot, time, fingerprint) {
        Ok(result) => write_helper_result(&result),
        Err(nocow::SwapError::PreExchange(err)) => {
            writeln!(
                std::io::stderr().lock(),
                "{}{err:#}",
                helper::PRE_EXCHANGE_PREFIX
            )?;
            Err(err)
        }
        Err(nocow::SwapError::PostExchange(err)) => Err(err),
    }
}
