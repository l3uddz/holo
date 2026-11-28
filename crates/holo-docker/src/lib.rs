//! `holo docker`: manage a Docker Compose stack laid out as `core/*` and
//! `app/*` service directories.
//!
//! Each enabled service's `compose.yml` is listed in a generated
//! `compose.auto.yml`, which is combined with the stack's base `compose.yml`.
//! `docker` runs with the host preferences from `holo config` exported as
//! `HOLO_*` variables.

mod compose;
mod exec;
mod mounts;
mod registry;
mod stack;

use std::io::{self, Write as _};
use std::path::PathBuf;

use anyhow::{Context as _, Result};
use clap::{Args, Subcommand};
use holo_config::Config;
use tracing::{debug, info, warn};

use crate::exec::Cmd;
use crate::registry::Credentials;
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
    /// Generate includes, create bind-mount paths, log in to GHCR, pull, start and prune
    Up,
    /// Generate includes and stop and remove the stack's containers
    Down,
    /// Generate includes and validate the combined configuration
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
    let docker = Docker {
        stack: &stack,
        env: config.exports(),
    };
    match &args.command {
        DockerCommand::Up => docker.up(config),
        DockerCommand::Down => docker.down(),
        DockerCommand::Config => docker.config(),
        DockerCommand::Ls => ls(&stack),
        DockerCommand::Enable { service } => set_enabled(&stack, service, true),
        DockerCommand::Disable { service } => set_enabled(&stack, service, false),
    }
}

/// Runs `docker` in the stack root with the exported preferences.
struct Docker<'a> {
    stack: &'a Stack,
    env: Vec<(String, String)>,
}

impl Docker<'_> {
    fn run(&self, cmd: Cmd) -> Result<()> {
        cmd.envs(&self.env).run(self.stack.root())
    }

    fn compose<'a>(&self, args: impl IntoIterator<Item = &'a str>) -> Result<()> {
        self.run(compose::command(args))
    }

    fn up(&self, config: &Config) -> Result<()> {
        self.generate()?;
        self.ensure_bind_mounts(config)?;
        self.login()?;
        info!("pulling images");
        self.compose(["pull"])?;
        info!("starting containers");
        self.compose(["up", "-d", "--remove-orphans"])?;
        info!("pruning unused images");
        self.run(Cmd::new("docker", ["image", "prune", "-a", "-f"]))?;
        info!("stack is up");
        Ok(())
    }

    fn down(&self) -> Result<()> {
        self.generate()?;
        info!("stopping containers");
        self.compose(["down", "--remove-orphans"])?;
        info!("stack is down");
        Ok(())
    }

    fn config(&self) -> Result<()> {
        self.generate()?;
        info!("validating configuration");
        self.compose(["config", "--quiet"])?;
        info!("configuration is valid");
        Ok(())
    }

    fn generate(&self) -> Result<()> {
        let ids = compose::generate(self.stack)?;
        info!(
            "generated {} with {} service(s)",
            compose::AUTO_FILE,
            ids.len()
        );
        for id in ids {
            debug!("  include {id}");
        }
        Ok(())
    }

    /// Inspection failures only warn, so a stack without bind mounts still deploys.
    fn ensure_bind_mounts(&self, config: &Config) -> Result<()> {
        let data_dir = config.data_dir();
        info!(
            "ensuring bind-mount paths under {} exist",
            data_dir.display()
        );
        let sources = compose::command(["config", "--format", "json"])
            .envs(&self.env)
            .output(self.stack.root())
            .and_then(|json| mounts::bind_sources(&json, &data_dir));
        match sources {
            Ok(paths) => mounts::ensure(&paths),
            Err(err) => {
                warn!("skipping bind-mount check: {err:#}; run `holo docker config` for details");
                Ok(())
            }
        }
    }

    fn login(&self) -> Result<()> {
        let env_file = self.stack.root().join(".env");
        let env = |key: &str| std::env::var(key).ok();
        let current_user = || {
            let user = Cmd::new("id", ["-un"]).output(self.stack.root()).ok()?;
            Some(user.trim().to_owned())
        };
        let Some(credentials) = Credentials::resolve(&env_file, env, current_user)? else {
            info!("GHCR_TOKEN not set; skipping GHCR login");
            return Ok(());
        };
        info!("logging in to ghcr.io as {}", credentials.user());
        self.run(credentials.login_command())
    }
}

fn ls(stack: &Stack) -> Result<()> {
    let mut out = io::stdout().lock();
    for service in stack.services()? {
        let state = if service.is_enabled() {
            "enabled"
        } else {
            "disabled"
        };
        writeln!(out, "{state:<9} {}", service.id())?;
    }
    Ok(())
}

fn set_enabled(stack: &Stack, query: &str, enabled: bool) -> Result<()> {
    let service = stack.find(query)?;
    let state = if enabled { "enabled" } else { "disabled" };
    if service.set_enabled(enabled)? {
        info!("{} {state}; run `holo docker up` to apply", service.id());
    } else {
        info!("{} is already {state}", service.id());
    }
    Ok(())
}
