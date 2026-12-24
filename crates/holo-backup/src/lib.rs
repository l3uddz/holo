//! Host backup and the container entry point that backs up and restores app data.

mod apps;
mod bridge;
mod config_snapshot;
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
mod restore_seed;
mod retention;
mod rules;
mod run;
mod schedule;
mod signals;
mod snapshot;
mod stops;
mod table;
mod xattr;

use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use clap::{Args, Subcommand};
use holo_config::Config;

pub use crate::nocow::{NocowRequest, run_nocow};
pub use crate::restic::{
    CONFLICTING_VARS as CONFLICTING_RESTIC_VARS, MIN_VERSION as MIN_RESTIC_VERSION,
    parse_version as parse_restic_version,
};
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
        /// List the remote runs of this host (implies `--remote`).
        #[arg(long, conflicts_with = "all")]
        host: Option<String>,
        /// List local runs and the runs on the backup remote in one list.
        #[arg(long)]
        all: bool,
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Copy missing local runs to the remote and apply retention.
    Upload,
    /// Set, remove or show the backup schedule.
    Schedule {
        #[command(subcommand)]
        command: schedule::ScheduleCommand,
    },
    /// Verify repository structure and optionally read pack data.
    Verify {
        /// Verify the remote repository.
        #[arg(long)]
        remote: bool,
        /// Verify this host's remote repository (implies `--remote`).
        #[arg(long)]
        host: Option<String>,
        /// Read and verify all pack data in the repository.
        #[arg(long, conflicts_with = "read_data_subset")]
        read_data: bool,
        /// Read and verify a subset of pack data (e.g. `5%` or `1/10`).
        #[arg(long, value_name = "SPEC")]
        read_data_subset: Option<String>,
    },
    /// Reclaim unreferenced data in the active backup repository.
    Prune {
        /// Prune the remote repository.
        #[arg(long)]
        remote: bool,
        /// Maximum unused data allowed before repacking (default `5%`).
        #[arg(long, default_value = "5%", value_name = "SPEC")]
        max_unused: String,
        /// Show what pruning would do without modifying the repository.
        #[arg(long)]
        dry_run: bool,
    },
    /// Show details of a backup run from its manifest.
    Show {
        /// Run timestamp (`YYYYMMDDTHHMMSSZ`) or `latest`.
        #[arg(default_value = "latest")]
        run: String,
        /// Inspect a run in the remote repository.
        #[arg(long)]
        remote: bool,
        /// Inspect a run of this host on the remote (implies `--remote`).
        #[arg(long)]
        host: Option<String>,
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Remove a backup run from the active repository and prune unreferenced data.
    Rm {
        /// Run timestamp (`YYYYMMDDTHHMMSSZ`).
        run: String,
        /// Remove the run from the remote repository.
        #[arg(long)]
        remote: bool,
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
    let _mask_guard = register_log_secrets(config);
    let res = match &args.command {
        BackupCommand::Create(args) => run::create(config, version, args),
        BackupCommand::Ls {
            remote,
            host,
            all,
            json,
        } => remote::ls_cmd(config, *remote, host.as_deref(), *all, *json),
        BackupCommand::Upload => remote::upload(config),
        BackupCommand::Schedule { command } => schedule::run(config, command),
        BackupCommand::Verify {
            remote,
            host,
            read_data,
            read_data_subset,
        } => remote::verify_cmd(
            config,
            *remote,
            host.as_deref(),
            *read_data,
            read_data_subset.as_deref(),
        ),
        BackupCommand::Prune {
            remote,
            max_unused,
            dry_run,
        } => remote::prune_cmd(config, *remote, max_unused, *dry_run),
        BackupCommand::Show {
            run,
            remote,
            host,
            json,
        } => inspect::show(config, run, *remote, host.as_deref(), *json),
        BackupCommand::Rm { run, remote } => inspect::rm(config, run, *remote),
    };
    mask_command_error(res)
}

/// Restores host settings, stacks or app data from a backup run.
///
/// # Errors
///
/// Returns an error when the run, its snapshots, or a restore operation fails.
pub fn run_restore(args: &RestoreArgs, config: &Config) -> Result<ExitCode> {
    let _mask_guard = register_log_secrets(config);
    mask_command_error(restore::run(args, config))
}

fn register_log_secrets(config: &Config) -> holo_log::SecretMaskGuard {
    let mut secrets: Vec<String> = config
        .secret_values()
        .into_iter()
        .map(str::to_owned)
        .collect();
    if let Ok(pw) = std::env::var("RESTIC_PASSWORD")
        && !pw.is_empty()
    {
        secrets.push(pw);
    }
    holo_log::mask_secrets(secrets)
}

pub(crate) fn mask_command_error<T>(res: Result<T>) -> Result<T> {
    res.map_err(|err| {
        if err.is::<Skipped>() {
            return err;
        }
        match err.downcast::<Interrupted>() {
            Ok(mut interrupted) => {
                interrupted.mask_failure(holo_log::mask_text);
                interrupted.into()
            }
            Err(other) => anyhow::anyhow!("{}", holo_log::mask_text(&format!("{other:#}"))),
        }
    })
}

/// Runs an operation in the backup helper without loading host preferences.
///
/// # Errors
///
/// Returns an error when the helper cannot finish its operation.
pub fn run_helper(args: HelperArgs) -> Result<ExitCode> {
    match args.command {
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
