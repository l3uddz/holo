//! `holo docker` and `holo stack`: manage Docker Compose stacks laid out as
//! `core/*` and `app/*` service directories.
//!
//! holo generates `compose.auto.yml` with the configured Docker network and an
//! include per enabled service, layered over an optional hand-written
//! `compose.yml`, and labels every service and the network it creates with
//! `holo.*` labels. `docker` runs with the host preferences from `holo config`
//! exported as `HOLO_*` variables. Stacks can be registered by name, so one
//! command can target a stack from anywhere, or every stack at once.

mod compose;
mod deploy;
mod dotenv;
mod exec;
mod files;
mod ghcr;
mod ingress;
mod labels;
mod mounts;
mod scaffold;
mod stack;
mod stacks;
mod target;

use std::io::{self, Write as _};

use anyhow::{Context as _, Result, bail};
use clap::{Args, Subcommand};
use holo_config::Config;
use tracing::{debug, info};

pub use crate::stacks::{StackArgs, run_stack};

use crate::deploy::Deployment;
use crate::ingress::Kind;
use crate::scaffold::Ingress;
use crate::stack::{Group, Stack};
use crate::target::{Selected, Target};

/// Arguments for `holo docker`.
#[derive(Debug, Args)]
pub struct DockerArgs {
    #[command(flatten)]
    target: Target,

    #[command(subcommand)]
    command: DockerCommand,
}

#[derive(Debug, Subcommand)]
enum DockerCommand {
    /// Generate the Compose files, create the network and bind-mount paths,
    /// log in to GHCR, pull, start and prune
    Up,
    /// Generate the Compose files and stop and remove the stack's containers
    Down,
    /// Generate the Compose files and validate the combined configuration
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
    /// Create a service from holo's template
    New {
        /// Group to create it in
        group: Group,
        /// Service name: a lowercase DNS label (letters, digits and '-')
        name: String,
        /// Container image, such as nginx:1.27
        #[arg(long)]
        image: String,
        /// Route it publicly through the Cloudflare tunnel (needs --port)
        #[arg(long, conflicts_with = "private", requires = "port")]
        public: bool,
        /// Route it through the tunnel behind the private Access group (needs --port)
        #[arg(long, requires = "port")]
        private: bool,
        /// Container port of the tunnel route
        #[arg(long, value_parser = clap::value_parser!(u16).range(1..))]
        port: Option<u16>,
    },
}

/// Runs a `holo docker` subcommand.
///
/// # Errors
///
/// Returns an error when no stack can be selected or read, or when a
/// `docker` command fails.
pub fn run(args: &DockerArgs, config: &Config) -> Result<()> {
    if args.command.changes_one_stack() && args.target.is_all() {
        bail!("this command changes one stack; choose it with --stack <name> or --dir");
    }
    let cwd = stack::logical_cwd()?;
    let selected = args.target.resolve(config, &cwd)?;

    match &args.command {
        DockerCommand::Up => each(selected, |stack| Deployment::new(stack, config).up()),
        DockerCommand::Down => each(selected, |stack| Deployment::new(stack, config).down()),
        DockerCommand::Config => each(selected, |stack| Deployment::new(stack, config).config()),
        DockerCommand::Ls => list(selected),
        DockerCommand::Enable { service } => set_enabled(&single(selected)?, service, true),
        DockerCommand::Disable { service } => set_enabled(&single(selected)?, service, false),
        DockerCommand::New {
            group,
            name,
            image,
            public,
            private,
            port,
        } => {
            let ingress = ingress_option(*public, *private, *port)?;
            let stack = single(selected)?;
            if let Some(other) = stacks::services_elsewhere(config, &stack).get(name.as_str()) {
                bail!(
                    "service {name} already exists in the registered stack {other}; stacks \
                     share their networks, so service names must be unique"
                );
            }
            new_service(&stack, *group, name, image, ingress)
        }
    }
}

/// The tunnel route `holo docker new` asks for. `--port` alone means
/// nothing, so it is an error.
fn ingress_option(public: bool, private: bool, port: Option<u16>) -> Result<Option<Ingress>> {
    let kind = match (public, private) {
        (true, _) => Kind::Public,
        (_, true) => Kind::Private,
        _ if port.is_some() => bail!("--port needs --public or --private"),
        _ => return Ok(None),
    };
    // clap makes --public and --private require --port.
    Ok(port.map(|port| Ingress { kind, port }))
}

fn new_service(
    stack: &Stack,
    group: Group,
    name: &str,
    image: &str,
    ingress: Option<Ingress>,
) -> Result<()> {
    let path = scaffold::create(stack, group, name, image, ingress)?;
    info!(
        "created {}; review it, then run `holo docker up`",
        path.display()
    );
    Ok(())
}

impl DockerCommand {
    /// Commands that change one stack's files and so reject `--all`.
    fn changes_one_stack(&self) -> bool {
        matches!(
            self,
            Self::Enable { .. } | Self::Disable { .. } | Self::New { .. }
        )
    }
}

/// The one stack a command that changes files works on.
fn single(selected: Vec<Selected>) -> Result<Stack> {
    let mut selected = selected.into_iter();
    match (selected.next(), selected.next()) {
        (Some(stack), None) => Ok(stack.open()?.1),
        _ => bail!("this command changes one stack; choose it with --stack <name> or --dir"),
    }
}

/// Runs `step` for each stack in turn, opening each when its turn comes and
/// stopping at the first failure.
fn each(selected: Vec<Selected>, step: impl Fn(&Stack) -> Result<()>) -> Result<()> {
    let several = selected.len() > 1;
    for stack in selected {
        let (name, stack) = stack.open()?;
        debug!("stack {name} root: {}", stack.root().display());
        if several {
            info!("stack {name}");
        }
        step(&stack).with_context(|| format!("stack {name}"))?;
    }
    Ok(())
}

/// Lists services; with several stacks each id is prefixed by its stack.
fn list(selected: Vec<Selected>) -> Result<()> {
    let several = selected.len() > 1;
    let mut out = io::stdout().lock();
    for stack in selected {
        let (name, stack) = stack.open()?;
        let prefix = if several {
            format!("{name}:")
        } else {
            String::new()
        };
        for service in stack.services()? {
            let state = state(service.is_enabled());
            writeln!(out, "{state:<9} {prefix}{}", service.id())?;
        }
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
