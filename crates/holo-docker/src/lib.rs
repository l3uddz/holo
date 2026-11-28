//! `holo docker`: manage a Docker Compose stack laid out as `core/*` and
//! `app/*` service directories.
//!
//! holo generates `compose.auto.yml` with the configured Docker network and an
//! include per enabled service, layered over an optional hand-written
//! `compose.yml`, and labels every service and the network it creates with
//! `holo.*` labels. `docker` runs with the host preferences from `holo config`
//! exported as `HOLO_*` variables.

mod compose;
mod deploy;
mod exec;
mod files;
mod labels;
mod mounts;
mod registry;
mod stack;

use std::io::{self, Write as _};
use std::path::PathBuf;

use anyhow::{Context as _, Result};
use clap::{Args, Subcommand};
use holo_config::Config;
use tracing::{debug, info};

use crate::deploy::Deployment;
use crate::stack::Stack;

/// Arguments for `holo docker`.
#[derive(Debug, Args)]
pub struct DockerArgs {
    /// Stack root [default: search upwards from the current directory]
    #[arg(long, global = true, value_name = "DIR")]
    dir: Option<PathBuf>,

    #[command(subcommand)]
    command: DockerCommand,
}

#[derive(Debug, Subcommand)]
enum DockerCommand {
    /// Generate the Compose file, create the network and bind-mount paths,
    /// log in to GHCR, pull, start and prune
    Up,
    /// Generate the Compose file and stop and remove the stack's containers
    Down,
    /// Generate the Compose file and validate the combined configuration
    Config,
    /// List services and whether they are enabled
    Ls,
    /// Enable a service (takes effect on the next `up`)
    Enable {
        /// Service name or `group/name`
        service: String,
    },
    /// Disable a service (takes effect on the next `up`)
    Disable {
        /// Service name or `group/name`
        service: String,
    },
}

/// Runs a `holo docker` subcommand.
///
/// # Errors
///
/// Returns an error when the stack cannot be found or read, or when a
/// `docker` command fails.
pub fn run(args: &DockerArgs, config: &Config) -> Result<()> {
    let cwd = std::env::current_dir().context("failed to read the current directory")?;
    let stack = Stack::locate(args.dir.as_deref(), &cwd)?;
    debug!("stack root: {}", stack.root().display());

    match &args.command {
        DockerCommand::Up => Deployment::new(&stack, config).up(),
        DockerCommand::Down => Deployment::new(&stack, config).down(),
        DockerCommand::Config => Deployment::new(&stack, config).config(),
        DockerCommand::Ls => list(&stack),
        DockerCommand::Enable { service } => set_enabled(&stack, service, true),
        DockerCommand::Disable { service } => set_enabled(&stack, service, false),
    }
}

fn list(stack: &Stack) -> Result<()> {
    let mut out = io::stdout().lock();
    for service in stack.services()? {
        writeln!(out, "{:<9} {}", state(service.is_enabled()), service.id())?;
    }
    Ok(())
}

fn set_enabled(stack: &Stack, query: &str, enabled: bool) -> Result<()> {
    let service = stack.find(query)?;
    let state = state(enabled);

    if service.set_enabled(enabled)? {
        info!("{} {state}; run `holo docker up` to apply", service.id());
    } else {
        info!("{} is already {state}", service.id());
    }
    Ok(())
}

fn state(enabled: bool) -> &'static str {
    if enabled { "enabled" } else { "disabled" }
}
