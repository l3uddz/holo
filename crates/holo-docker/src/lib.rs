//! `holo docker` and `holo stack`: manage Docker Compose stacks laid out as
//! `core/*` and `app/*` service directories.
//!
//! holo generates `compose.auto.yml` with the configured Docker network and an
//! include per enabled service, layered over an optional hand-written
//! `compose.yml`, and labels every service and the network it creates with
//! `holo.*` labels. `docker` runs with the host preferences from `holo config`
//! exported as `HOLO_*` variables. Stacks can be registered by name, so one
//! command can target a stack from anywhere, or every stack at once.

mod access;
mod access_plan;
mod address;
mod compose;
mod deploy;
mod dns;
mod dns_plan;
mod dockflare_state;
mod dotenv;
mod exec;
mod files;
mod ghcr;
mod images;
mod ingress;
mod labels;
mod local_yaml;
mod managed;
mod mounts;
mod overrides;
mod scaffold;
mod socket;
mod stack;
mod stacks;
mod target;
mod upgrade;

use std::io::{self, Write as _};

use anyhow::{Context as _, Result, bail};
use clap::{Args, Subcommand};
use holo_config::{Config, Key};
use holo_log::{detail, done, note, step};
use tracing::debug;

pub use crate::stacks::{StackArgs, run_stack};
pub use crate::upgrade::{TemplateReport, TemplateService, TemplateStatus, update_templates};

use crate::address::Address;
use crate::deploy::Deployment;
use crate::ingress::Kind;
use crate::scaffold::{Ingress, Source, Template};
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
    /// log in to GHCR, pull, start, and remove the images the stack replaced
    Up,
    /// Generate the Compose files and stop and remove the stack's containers
    Down,
    /// Generate the Compose files and validate the combined configuration
    Config,
    /// List services and whether they are enabled
    Ls,
    /// Enable a service (takes effect on the next `up`)
    Enable {
        /// Service: `name`, `group/name`, `stack/name` or `stack/group/name`
        service: String,
    },
    /// Disable a service (takes effect on the next `up`)
    Disable {
        /// Service: `name`, `group/name`, `stack/name` or `stack/group/name`
        service: String,
    },
    /// Change a service's compose.local.yml: set or remove labels and
    /// variables with the flags, or edit it in $VISUAL or $EDITOR; then
    /// validate the stack
    Override {
        /// Service: `name`, `group/name`, `stack/name` or `stack/group/name`
        service: String,
        /// Set a label in compose.local.yml (repeatable)
        #[arg(long = "label", value_name = "KEY=VALUE", allow_hyphen_values = true)]
        labels: Vec<String>,
        /// Set an environment variable in compose.local.yml (repeatable)
        #[arg(long = "env", value_name = "KEY=VALUE", allow_hyphen_values = true)]
        envs: Vec<String>,
        /// Remove a label from compose.local.yml; one that compose.yml sets stays (repeatable)
        #[arg(long = "unset-label", value_name = "KEY", allow_hyphen_values = true)]
        unset_labels: Vec<String>,
        /// Remove a variable from compose.local.yml; one that compose.yml sets stays (repeatable)
        #[arg(long = "unset-env", value_name = "KEY", allow_hyphen_values = true)]
        unset_envs: Vec<String>,
        /// Write the flags under this Compose service of the directory,
        /// such as a template's helper service (default: the service's name)
        #[arg(long = "compose-service", value_name = "NAME")]
        compose_service: Option<String>,
        /// Taken here so that a stray argument, which may be a value, is
        /// never shown in clap's error
        #[arg(hide = true, trailing_var_arg = true, allow_hyphen_values = true)]
        extra: Vec<String>,
    },
    /// Put the Dockflare UI route behind Cloudflare Access through the
    /// Cloudflare API: check first, ask before each change, then verify
    Access {
        /// Service from the Dockflare template: `name`, `group/name`,
        /// `stack/name` or `stack/group/name`
        service: String,
        /// Email address that may log in (repeatable, required)
        #[arg(long = "email", value_name = "ADDRESS", required = true)]
        emails: Vec<String>,
        /// Login method to offer, by name or type, such as google (repeatable;
        /// default: every login method of the account)
        #[arg(long = "login", value_name = "NAME")]
        logins: Vec<String>,
        /// Take the route's policy from this Dockflare access group, made
        /// in Dockflare's UI, instead of a custom rule; the group sets the
        /// login methods
        #[arg(long, value_name = "ID", conflicts_with = "logins")]
        group: Option<String>,
        /// Only run the read-only checks, and verify the route when it is on
        #[arg(long)]
        check: bool,
        /// Make every change without asking
        #[arg(long, conflicts_with = "check")]
        yes: bool,
    },
    /// Create a service from holo's template or a built-in one
    #[command(group = clap::ArgGroup::new("source").required(true).args(["image", "template"]))]
    New {
        /// Group to create it in
        group: Group,
        /// Service name: a lowercase DNS label (letters, digits and '-')
        name: String,
        /// Container image, such as nginx:1.27
        #[arg(long)]
        image: Option<String>,
        /// Create it from a built-in template instead of an image
        #[arg(long, value_enum, conflicts_with_all = ["public", "private", "direct", "port"])]
        template: Option<Template>,
        /// Route it publicly through the Cloudflare tunnel (needs --port)
        #[arg(long, conflicts_with_all = ["private", "direct"], requires = "port")]
        public: bool,
        /// Route it through the tunnel behind the private Access group (needs --port)
        #[arg(long, conflicts_with = "direct", requires = "port")]
        private: bool,
        /// Route it directly through Caddy, outside Cloudflare (needs --port)
        #[arg(long, requires = "port")]
        direct: bool,
        /// Container port of the route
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
    match &args.command {
        DockerCommand::Enable { service } => set_enabled(config, service, true),
        DockerCommand::Disable { service } => set_enabled(config, service, false),
        DockerCommand::Access {
            service,
            emails,
            logins,
            group,
            check,
            yes,
        } => access::run(
            config,
            &access::Options {
                service,
                emails,
                logins,
                group: group.as_deref(),
                check: *check,
                yes: *yes,
            },
        ),
        DockerCommand::Override { .. } => {
            let request = override_request(args).context("not an override")?;
            overrides::check(&request)?;
            let found = address::find(config, &Address::parse(request.service)?)?;
            overrides::run(&found, config, &request)
        }
        _ => run_on_stacks(args, config),
    }
}

/// Runs a command that acts on the selected stacks.
fn run_on_stacks(args: &DockerArgs, config: &Config) -> Result<()> {
    if matches!(args.command, DockerCommand::New { .. }) && args.target.is_all() {
        bail!("this command changes one stack; choose it with --stack <name> or --dir");
    }
    let cwd = stack::logical_cwd()?;
    let selected = args.target.resolve(config, &cwd)?;

    match &args.command {
        DockerCommand::Up => each(selected, |stack| up(stack, config)),
        DockerCommand::Down => each(selected, |stack| {
            Deployment::new(stack, config).with_dns().down()
        }),
        DockerCommand::Config => each(selected, |stack| Deployment::new(stack, config).config()),
        DockerCommand::Ls => list(selected),
        DockerCommand::New {
            group,
            name,
            image,
            template,
            public,
            private,
            direct,
            port,
        } => {
            let source = match (image, template) {
                (Some(image), _) => Source::Image {
                    image,
                    ingress: ingress_option(*public, *private, *direct, *port)?,
                },
                (None, Some(template)) => Source::Template(*template),
                // clap requires one of them.
                (None, None) => bail!("holo docker new needs --image or --template"),
            };
            let stack = single(selected)?;
            if let Some(other) = stacks::services_elsewhere(config, &stack).get(name.as_str()) {
                bail!(
                    "service {name} already exists in the registered stack {other}; stacks \
                     share their networks, so service names must be unique"
                );
            }
            new_service(&stack, config, *group, name, source)
        }
        // Handled by `run`.
        DockerCommand::Enable { .. }
        | DockerCommand::Disable { .. }
        | DockerCommand::Access { .. }
        | DockerCommand::Override { .. } => Ok(()),
    }
}

/// The request of `holo docker override`, or `None` for another command.
fn override_request(args: &DockerArgs) -> Option<overrides::Request<'_>> {
    let DockerCommand::Override {
        service,
        labels,
        envs,
        unset_labels,
        unset_envs,
        compose_service,
        extra,
    } = &args.command
    else {
        return None;
    };
    Some(overrides::Request {
        service,
        labels,
        envs,
        unset_labels,
        unset_envs,
        compose_service: compose_service.as_deref(),
        extra: extra.len(),
    })
}

/// The route `holo docker new` asks for. `--port` alone means nothing, so
/// it is an error.
fn ingress_option(
    public: bool,
    private: bool,
    direct: bool,
    port: Option<u16>,
) -> Result<Option<Ingress>> {
    let kind = match (public, private, direct) {
        (true, _, _) => Kind::Public,
        (_, true, _) => Kind::Private,
        (_, _, true) => Kind::Direct,
        _ if port.is_some() => bail!("--port needs --public, --private or --direct"),
        _ => return Ok(None),
    };
    // clap makes each of them require --port.
    Ok(port.map(|port| Ingress { kind, port }))
}

fn new_service(
    stack: &Stack,
    config: &Config,
    group: Group,
    name: &str,
    source: Source<'_>,
) -> Result<()> {
    let dockflare = matches!(source, Source::Template(Template::Dockflare));
    let domain = config.get(Key::PublicDomain);
    if dockflare && domain.is_none() {
        bail!(
            "the dockflare template publishes its UI at <name>.<public_domain>; set the domain \
             first: `holo config set public_domain <domain>`"
        );
    }
    let path = scaffold::create(stack, group, name, source)?;
    done!(
        "created {}; review it, then run `holo docker up`",
        path.display()
    );
    if let (true, Some(domain)) = (dockflare, domain) {
        dockflare_next_steps(name, domain);
    }
    match source {
        Source::Template(Template::Caddy) => caddy_next_steps(name),
        Source::Template(Template::Autoheal) => autoheal_next_steps(name),
        _ => {}
    }
    Ok(())
}

/// What the user does after creating an autoheal service.
fn autoheal_next_steps(name: &str) {
    note!("next steps for {name}:");
    detail!("1. run `holo config set autoheal_label autoheal`");
    detail!(
        "2. run `holo docker up` for each stack: it recreates the stack's containers with the \
         label"
    );
    detail!(
        "3. to keep a service out, run `holo docker override <service> --label autoheal=false`, \
         with `--compose-service <name>` for a template's helper service"
    );
    detail!("4. autoheal restarts only containers that have a healthcheck");
}

/// What the user does after creating a Caddy service.
fn caddy_next_steps(name: &str) {
    note!("next steps for {name}:");
    detail!(
        "1. allow TCP 80, TCP 443 and UDP 443 to this host, in its firewall and port forwarding"
    );
    detail!(
        "2. create the data folder owned by your uid and gid before the first deploy: \
         `install -d -o <uid> -g <gid> <data_dir>/{name}`"
    );
    detail!(
        "3. set `holo config set public_ip <address>` and give CLOUDFLARE_API_TOKEN \
         Zone: DNS: Edit, so that `holo docker up` creates the DNS-only (not proxied) record \
         of each direct service; otherwise create these records by hand"
    );
    detail!("4. run `holo docker up`");
    detail!(
        "5. give a service the labels holo.ingress: direct and holo.port, or create one with \
         `holo docker new app <name> --image <image> --direct --port <port>`"
    );
}

/// What the user does after creating a Dockflare service. Names commands,
/// variables and the UI's address only, never a secret.
fn dockflare_next_steps(name: &str, domain: &str) {
    note!("next steps for {name}:");
    detail!("1. create a tunnel in the Cloudflare dashboard and keep its token and ID");
    detail!("2. run `holo env set TUNNEL_TOKEN` and `holo env set TUNNEL_ID`");
    detail!("3. make ${{HOLO_DATA_DIR}}/{name} writable by your uid and gid");
    detail!("4. run `holo docker up`");
    detail!(
        "5. finish the setup wizard at http://127.0.0.1:5000 on this host, for example \
         through `ssh -L 5000:127.0.0.1:5000 <host>`"
    );
    detail!("6. then use the UI at https://{name}.{domain}: public, behind Dockflare's own login");
    detail!(
        "7. optional: to put the UI behind Cloudflare Access, run \
         `holo docker access {name} --email <you>`, with `--group <id>` to use a Dockflare \
         access group"
    );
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
/// Deploys `stack`. A stack with no services yet, such as a new one, has
/// nothing to start: Compose would refuse it, and `--all` would stop there.
/// An empty directory, such as a mount point that is down, is no such
/// stack, so `up` still fails there.
fn up(stack: &Stack, config: &Config) -> Result<()> {
    if stack.has_group_dir() && !stack.has_base_file() && stack.services()?.is_empty() {
        note!(
            "the stack has no services, so nothing starts; `holo docker down` stops the \
             containers of removed services"
        );
        return Ok(());
    }
    Deployment::new(stack, config).with_dns().up()
}

fn each(selected: Vec<Selected>, step: impl Fn(&Stack) -> Result<()>) -> Result<()> {
    let several = selected.len() > 1;
    for stack in selected {
        let (name, stack) = stack.open()?;
        debug!("stack {name} root: {}", stack.root().display());
        if several {
            step!("stack {name}");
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

fn set_enabled(config: &Config, address: &str, enabled: bool) -> Result<()> {
    let found = address::find(config, &Address::parse(address)?)?;
    let state = state(enabled);

    if found.service.set_enabled(enabled)? {
        done!(
            "{} {state}; run `holo docker up {}` to apply",
            found.id(),
            found.stack_name
        );
    } else {
        note!("{} is already {state}", found.id());
    }
    Ok(())
}

fn state(enabled: bool) -> &'static str {
    if enabled { "enabled" } else { "disabled" }
}
