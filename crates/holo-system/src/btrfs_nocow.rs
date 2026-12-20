//! CLI wrapper for `holo system btrfs nocow`.

use std::process::ExitCode;

use anyhow::Result;
use clap::Args;
use holo_backup::{NocowRequest, run_nocow};
use holo_config::Config;

/// Arguments for `holo system btrfs nocow`.
#[derive(Debug, Args)]
pub(crate) struct NocowArgs {
    /// Registered service to check or migrate (`name` or `stack/name`)
    #[arg(value_name = "SERVICE")]
    service: String,
    /// Inspect targets, sizes, free space, and affected containers without
    /// stopping containers or changing files
    #[arg(long)]
    dry_run: bool,
    /// Keep the old Copy-on-Write copies after containers restart cleanly
    #[arg(long)]
    keep_old: bool,
}

pub(crate) fn run(args: &NocowArgs, config: &Config) -> Result<ExitCode> {
    run_nocow(
        config,
        &NocowRequest {
            service: args.service.clone(),
            dry_run: args.dry_run,
            keep_old: args.keep_old,
        },
    )
}
