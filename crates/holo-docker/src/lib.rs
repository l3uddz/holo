//! `holo docker` and `holo stack`: manage Docker Compose stacks, one
//! directory per service in the stack root.
//!
//! holo generates `.compose.auto.yml` with the configured Docker network and an
//! include per enabled service, layered over an optional hand-written
//! `compose.yml`, and labels every service and the network it creates with
//! `holo.*` labels. `docker` runs with the host preferences from `holo config`
//! exported as `HOLO_*` variables. Commands act on registered stacks, named
//! on the command line, or on every one; they never read the current folder.

mod address;
mod checkout;
mod cleanup;
mod community;
mod compose;
mod controllers;
mod conventions;
mod deploy;
mod dns;
mod dns_plan;
mod dotenv;
mod exec;
mod files;
mod ghcr;
mod git;
mod images;
mod infra;
mod ingress;
mod interrupt;
mod labels;
mod local_yaml;
mod lock;
mod managed;
mod mounts;
mod networks;
mod ops;
mod overrides;
pub mod overview;
mod project;
mod questions;
mod render;
mod repos;
mod scaffold;
mod socket;
mod stack;
mod stacks;
mod target;
mod template_check;
mod template_folder;
mod upgrade;
mod upgrade_repo;
pub mod view;

use std::io::{self, Write as _};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context as _, Result, bail, ensure};
use clap::{Args, Subcommand};
use holo_config::{Config, Key};
use holo_log::{detail, done, note, step};
use tracing::{debug, warn};

pub use crate::compose::{is_generated_compose_file, is_legacy_generated_compose_file};
pub use crate::interrupt::Interrupted;
pub use crate::lock::stack_locks_dir;
pub use crate::stack::is_dns_label;
pub use crate::stacks::{StackArgs, run_stack};
pub use crate::upgrade::{TemplateReport, TemplateService, TemplateStatus, update_templates};

use crate::address::Address;
use crate::deploy::Deployment;
use crate::infra::Names;
use crate::ingress::Kind;
use crate::repos::Selector;
use crate::scaffold::{Ingress, Source, Template};
use crate::stack::Stack;
use crate::target::{Order, Selected};

/// Arguments for `holo docker`.
#[derive(Debug, Args)]
pub struct DockerArgs {
    #[command(subcommand)]
    command: DockerCommand,
}

#[derive(Debug, Subcommand)]
enum DockerCommand {
    /// Generate the Compose files, create the network and bind-mount paths,
    /// log in to GHCR when needed, pull, start, and remove the images the
    /// stack replaced
    Up {
        /// Registered stacks, in this order [default: every registered stack]
        #[arg(value_name = "STACK")]
        stacks: Vec<String>,
    },
    /// Generate the Compose files and stop and remove the stack's containers
    Down {
        /// Registered stacks, in this order [default: every registered stack]
        #[arg(value_name = "STACK")]
        stacks: Vec<String>,
    },
    /// Generate the Compose files and validate the combined configuration
    Config {
        /// Registered stacks, in this order [default: every registered stack]
        #[arg(value_name = "STACK")]
        stacks: Vec<String>,
    },
    /// List services and whether they are enabled
    Ls {
        /// Registered stacks, in this order [default: every registered stack]
        #[arg(value_name = "STACK")]
        stacks: Vec<String>,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// List built-in and repository templates
    #[command(args_conflicts_with_subcommands = true)]
    Templates {
        #[command(subcommand)]
        command: Option<TemplatesCommand>,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Show managed containers and their status
    Ps {
        /// Registered stacks, in this order [default: every registered stack]
        #[arg(value_name = "STACK")]
        stacks: Vec<String>,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Show logs of a service's container
    Logs(ops::LogsArgs),
    /// Restart a service's container
    Restart(ops::RestartArgs),
    /// Run a command inside a service's running container
    Exec(ops::ExecArgs),
    /// Enable a service (takes effect on the next `up`)
    Enable {
        /// Service: `name` or `stack/name`
        service: String,
    },
    /// Disable a service (takes effect on the next `up`)
    Disable {
        /// Service: `name` or `stack/name`
        service: String,
    },
    /// Change a service's compose.local.yml: set or remove labels and
    /// variables with the flags, or edit it in $VISUAL or $EDITOR; then
    /// validate the stack
    Override {
        /// Service: `name` or `stack/name`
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
    /// Change the answers to the questions of a service's template, and
    /// render its file again from the latest release
    Configure {
        /// Service: `name` or `stack/name`
        service: String,
        /// Answer a question of the template (repeatable)
        #[arg(long, value_name = "QUESTION=ANSWER", allow_hyphen_values = true)]
        set: Vec<String>,
        /// Replace a file that was edited by hand
        #[arg(long)]
        force: bool,
    },
    /// Create a service from an image or a template
    #[command(group = clap::ArgGroup::new("source").required(true).args(["image", "template"]))]
    New {
        /// `[<stack>/]<name>`: the stack, needed when more than one is
        /// registered, and the service name, a lowercase DNS label
        /// (letters, digits and '-')
        #[arg(value_name = "[STACK/]NAME")]
        target: String,
        /// Container image, such as nginx:1.27
        #[arg(long)]
        image: Option<String>,
        /// Create it from a template: `<template>`, or
        /// `<owner>/<repo>/<template>` to name the repository; see `holo
        /// docker templates`
        #[arg(long, conflicts_with_all = ["public", "private", "direct"])]
        template: Option<String>,
        /// Answer a question of a repository template (repeatable)
        #[arg(
            long,
            value_name = "QUESTION=ANSWER",
            conflicts_with = "image",
            allow_hyphen_values = true
        )]
        set: Vec<String>,
        /// Route this container port publicly through the Cloudflare tunnel
        #[arg(long, value_name = "PORT", conflicts_with_all = ["private", "direct"], value_parser = port())]
        public: Option<u16>,
        /// Route this container port through the tunnel behind the private
        /// Access group
        #[arg(long, value_name = "PORT", conflicts_with = "direct", value_parser = port())]
        private: Option<u16>,
        /// Route this container port directly through Caddy, outside
        /// Cloudflare
        #[arg(long, value_name = "PORT", value_parser = port())]
        direct: Option<u16>,
    },
}

#[derive(Debug, Subcommand)]
enum TemplatesCommand {
    /// Check a parent folder of template folders before a release, with every
    /// combination of answers
    Check {
        /// The parent folder that holds one folder for each template
        folder: PathBuf,
    },
    /// Render one local template folder non-interactively to stdout or a file
    Render {
        /// The folder of one template (holding compose.yml and template.toml)
        #[arg(value_name = "TEMPLATE_FOLDER")]
        folder: PathBuf,
        /// Service name for `[[ name ]]` and the header [default: the template folder name]
        #[arg(long, value_name = "NAME")]
        service: Option<String>,
        /// Flat TOML file of non-interactive `question = answer` entries
        #[arg(long, value_name = "FILE")]
        answers: Option<PathBuf>,
        /// Answer a question of the template (repeatable; overrides --answers)
        #[arg(long, value_name = "QUESTION=ANSWER", allow_hyphen_values = true)]
        set: Vec<String>,
        /// Write the rendered compose.yml to this file instead of stdout
        #[arg(long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
}

/// A container port: 1 to 65535.
fn port() -> clap::builder::RangedI64ValueParser<u16> {
    clap::value_parser!(u16).range(1..)
}

/// Runs a `holo docker` subcommand.
///
/// # Errors
///
/// Returns an error when no stack can be selected or read, or when a
/// `docker` command fails.
pub fn run(args: &DockerArgs, config: Config) -> Result<ExitCode> {
    let mut config = config;
    if acts_on_stack_files(&args.command) {
        checkout::warn_if_other_checkout(config.stacks());
    }
    let ok = |()| ExitCode::SUCCESS;
    match &args.command {
        DockerCommand::Enable { service } => set_enabled(&config, service, true).map(ok),
        DockerCommand::Disable { service } => set_enabled(&config, service, false).map(ok),
        DockerCommand::Override { .. } => {
            let request = override_request(args).context("not an override")?;
            let edits = overrides::check(&request)?;
            let found = address::find(&config, &Address::parse(request.service)?)?;
            overrides::run(&found, &config, &request, &edits).map(ok)
        }
        DockerCommand::Configure {
            service,
            set,
            force,
        } => community::configure(&mut config, service, set, *force).map(ok),
        DockerCommand::New {
            target,
            image,
            template,
            set,
            public,
            private,
            direct,
        } => {
            let ingress = ingress_option(*public, *private, *direct);
            match (image, template) {
                (Some(image), _) => {
                    new_service(&mut config, target, Source::Image { image, ingress })
                }
                (None, Some(template)) => new_from_template(&mut config, target, template, set),
                // clap requires one of them.
                (None, None) => bail!("holo docker new needs --image or --template"),
            }
            .map(ok)
        }
        DockerCommand::Up { stacks } => deploy_and_offer(&config, stacks, git::Action::Up).map(ok),
        DockerCommand::Down { stacks } => {
            deploy_and_offer(&config, stacks, git::Action::Down).map(ok)
        }
        DockerCommand::Config { stacks } => interrupt::run(|interrupt| {
            let rule = Disabled::for_names(stacks, Disabled::Skip, Disabled::Note);
            each(
                &config,
                stacks,
                Order::InfraFirst,
                rule,
                interrupt,
                |name, stack| {
                    // `config` still validates, so the user can see the stack
                    // before moving the service.
                    if let Some(message) = infra::misplaced_message(name, stack)? {
                        warn!("{message}");
                    }
                    Deployment::with_interrupt(name, stack, &config, interrupt).config()
                },
            )
        })
        .map(ok),
        DockerCommand::Ls { stacks, json } => {
            let selected = target::select(&config, stacks, Order::InfraFirst)?;
            if *json {
                list_json(&selected).map(ok)
            } else {
                list(&selected).map(ok)
            }
        }
        DockerCommand::Templates { command, json } => {
            run_templates(command.as_ref(), *json, &config)
        }
        DockerCommand::Ps { stacks, json } => ops::ps(
            &config,
            &target::select(&config, stacks, Order::InfraFirst)?,
            *json,
        )
        .map(ok),
        DockerCommand::Logs(opts) => ops::logs(&config, opts),
        DockerCommand::Restart(opts) => ops::restart(&config, opts).map(ok),
        DockerCommand::Exec(opts) => ops::exec(&config, opts),
    }
}

fn run_templates(
    command: Option<&TemplatesCommand>,
    json: bool,
    config: &Config,
) -> Result<ExitCode> {
    match command {
        Some(TemplatesCommand::Check { folder }) => template_folder::check(folder, config),
        Some(TemplatesCommand::Render {
            folder,
            service,
            answers,
            set,
            output,
        }) => template_folder::render(&template_folder::RenderRequest {
            folder,
            service: service.as_deref(),
            answers: answers.as_deref(),
            set,
            output: output.as_deref(),
        })
        .map(|()| ExitCode::SUCCESS),
        None => repos::list(config, json),
    }
}

/// Whether a command reads or writes stack files, so a run from another
/// checkout of their repository gets a warning.
const fn acts_on_stack_files(command: &DockerCommand) -> bool {
    matches!(
        command,
        DockerCommand::New { .. }
            | DockerCommand::Configure { .. }
            | DockerCommand::Override { .. }
            | DockerCommand::Config { .. }
            | DockerCommand::Up { .. }
            | DockerCommand::Down { .. }
    )
}

fn deploy_and_offer(config: &Config, stacks: &[String], action: git::Action) -> Result<()> {
    let (order, disabled) = match action {
        git::Action::Up => (
            Order::InfraFirst,
            Disabled::for_names(stacks, Disabled::Skip, Disabled::Refuse),
        ),
        git::Action::Down => (Order::InfraLast, Disabled::Run),
    };
    let mut acted_on = Vec::new();
    // The folder of the first stack that ran Docker, for the cleanup.
    let mut changed: Option<PathBuf> = None;
    interrupt::run(|interrupt| {
        each(config, stacks, order, disabled, interrupt, |name, stack| {
            let ran_docker = match action {
                git::Action::Up => up(name, stack, config, interrupt)?,
                git::Action::Down => {
                    Deployment::with_interrupt(name, stack, config, interrupt)
                        .with_dns()
                        .down()?;
                    true
                }
            };
            if ran_docker && changed.is_none() {
                changed = Some(stack.root().to_owned());
            }
            acted_on.push((name.to_owned(), stack.root().to_owned()));
            Ok(())
        })?;
        // Once per command, after `up` of infra detached the controllers
        // from the networks of removed stacks.
        changed.as_deref().map_or(Ok(()), |root| {
            cleanup::remove_unused(config, root, interrupt)
        })
    })?;
    holo_agent::guidance::offer(config, &acted_on);
    git::offer(&acted_on, action);
    Ok(())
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

/// The route `holo docker new` asks for; clap allows at most one.
fn ingress_option(
    public: Option<u16>,
    private: Option<u16>,
    direct: Option<u16>,
) -> Option<Ingress> {
    [
        (Kind::Public, public),
        (Kind::Private, private),
        (Kind::Direct, direct),
    ]
    .into_iter()
    .find_map(|(kind, port)| port.map(|port| Ingress { kind, port }))
}

/// The registered name of the stack that `holo docker new` creates the
/// service in. An infra template always goes to `infra`, which may not be
/// registered yet, and only when no registered stack has a service from
/// it. Anything else goes to the stack in the address, or to the only
/// registered stack other than `infra`.
fn new_stack_name(config: &Config, address: &Address<'_>, source: Source<'_>) -> Result<String> {
    if let Source::Template(template) = source
        && template.is_infra()
    {
        let stack = infra::target(address, template)?;
        infra::check_unique(config, template)?;
        return Ok(stack.to_owned());
    }
    let infra_hint = format!(
        ", or name it: `holo docker new {}/{}`",
        infra::NAME,
        address.name
    );
    registered_stack(config, address, &infra_hint)
}

/// The stack in `address`, or the only registered stack other than
/// `infra`. `infra_hint` ends the error when `infra` is the only one.
fn registered_stack(config: &Config, address: &Address<'_>, infra_hint: &str) -> Result<String> {
    match address.stack {
        Some(stack) if config.stacks().contains_key(stack) => Ok(stack.to_owned()),
        Some(stack) => Err(target::unknown(config, stack)),
        None => only_stack(config, address.name, infra_hint),
    }
}

/// The one registered stack other than `infra`, for a `new` target without
/// a stack.
fn only_stack(config: &Config, name: &str, infra_hint: &str) -> Result<String> {
    target::ensure_registered(config)?;
    let names: Vec<&str> = config
        .stacks()
        .keys()
        .map(String::as_str)
        .filter(|stack| *stack != infra::NAME)
        .collect();
    match names[..] {
        [only] => Ok(only.to_owned()),
        [] => bail!(
            "the infra stack holds the host-wide services; create a stack for apps with \
             `holo stack new <name>`{infra_hint}"
        ),
        _ => bail!(
            "choose a stack: `holo docker new <stack>/{name}` (registered: {})",
            names.join(", ")
        ),
    }
}

fn new_from_template(
    config: &mut Config,
    text: &str,
    template: &str,
    set: &[String],
) -> Result<()> {
    match Selector::parse(template)? {
        Selector::BuiltIn(template) => {
            ensure!(
                set.is_empty(),
                "the built-in template {} has no questions, so it takes no --set",
                template.name()
            );
            new_service(config, text, Source::Template(template))
        }
        Selector::Repository { repo, name } => community::create(config, text, repo, name, set),
    }
}

fn new_service(config: &mut Config, text: &str, source: Source<'_>) -> Result<()> {
    let address = Address::parse(text)?;
    let name = address.name;
    let stack_name = new_stack_name(config, &address, source)?;
    let domain = check_new(config, &stack_name, name, source)?;
    let stack = match config.stacks().get(&stack_name) {
        Some(path) => Stack::open_registered(&stack_name, path)?,
        None => infra::ensure(config)?,
    };
    let names = Names::read(&stack, config, None)?;
    names.check_service(&stack_name, name)?;
    if let Some(template) = source.template() {
        for suffix in template.helpers() {
            names.check_helper(&stack_name, template.name(), &format!("{name}{suffix}"))?;
        }
    }
    let path = scaffold::create(&stack, name, source)?;
    done!(
        "created {}; review it, then run `holo docker up {stack_name}`",
        path.display()
    );
    match (source, domain) {
        (Source::Template(Template::Dockflare), Some(domain)) => {
            dockflare_next_steps(name, &stack_name, &domain);
        }
        (Source::Template(Template::Caddy), _) => caddy_next_steps(name, &stack_name),
        (Source::Template(Template::Autoheal), _) => autoheal_next_steps(name),
        _ => {}
    }
    Ok(())
}

/// The checks of `holo docker new` that come before anything is created.
/// Returns `public_domain`, which the next steps of Dockflare name.
fn check_new(
    config: &Config,
    stack_name: &str,
    name: &str,
    source: Source<'_>,
) -> Result<Option<String>> {
    let domain = config.get(Key::PublicDomain).map(str::to_owned);
    if matches!(source, Source::Template(Template::Dockflare)) && domain.is_none() {
        bail!(
            "the dockflare template publishes its UI at <name>.<public_domain>; set the domain \
             first: `holo config set public_domain <domain>`"
        );
    }
    check_new_name(config, stack_name, name, source.template())?;
    Ok(domain)
}

/// Refuses a service name that is invalid for `template`, if any, or that
/// another registered stack uses.
fn check_new_name(
    config: &Config,
    stack_name: &str,
    name: &str,
    template: Option<Template>,
) -> Result<()> {
    scaffold::check_name(name, template)?;
    let here = config.stacks().get(stack_name).map(PathBuf::as_path);
    if let Some(other) = stacks::services_elsewhere(config, here).get(name) {
        bail!(
            "service {name} already exists in the registered stack {other}; service names must be \
             unique across registered stacks"
        );
    }
    Ok(())
}

/// What the user does after creating an autoheal service.
fn autoheal_next_steps(name: &str) {
    note!("next steps for {name}:");
    detail!("1. run `holo config set autoheal_label autoheal`");
    detail!("2. run `holo docker up`: it recreates the containers of every stack with the label");
    detail!(
        "3. to keep a service out, run `holo docker override <service> --label autoheal=false`, \
         with `--compose-service <name>` for a template's helper service"
    );
    detail!("4. autoheal restarts only containers that have a healthcheck");
}

/// What the user does after creating a Caddy service.
fn caddy_next_steps(name: &str, stack: &str) {
    note!("next steps for {name}:");
    detail!(
        "1. allow TCP 80, TCP 443 and UDP 443 to this host, in its firewall and port forwarding"
    );
    detail!(
        "2. create the data folder owned by your uid and gid before the first deploy: \
         `install -d -o <uid> -g <gid> <data_dir>/{name}`"
    );
    detail!(
        "3. set `holo config set public_ip <address>` and give {} the permissions \
         {}, so that `holo docker up` creates the DNS-only (not proxied) record \
         of each direct service; otherwise create these records by hand",
        holo_cloudflare::TOKEN_VAR,
        holo_cloudflare::permissions(),
    );
    detail!("4. run `holo docker up {stack}`");
    detail!(
        "5. give a service the labels holo.ingress: direct and holo.port, or create one with \
         `holo docker new <stack>/<name> --image <image> --direct <port>` in a stack for apps"
    );
}

/// What the user does after creating a Dockflare service. Names commands,
/// variables and the UI's address only, never a secret.
fn dockflare_next_steps(name: &str, stack: &str, domain: &str) {
    note!("next steps for {name}:");
    detail!("1. create a tunnel in the Cloudflare dashboard and keep its token and ID");
    detail!("2. run `holo env set TUNNEL_TOKEN` and `holo env set TUNNEL_ID`");
    detail!("3. make ${{HOLO_DATA_DIR}}/{name} writable by your uid and gid");
    detail!("4. run `holo docker up {stack}`");
    detail!(
        "5. finish the setup wizard at http://127.0.0.1:5000 on this host, for example \
         through `ssh -L 5000:127.0.0.1:5000 <host>`"
    );
    detail!("6. then use the UI at https://{name}.{domain}: public, behind Dockflare's own login");
    detail!(
        "7. optional: to turn the UI route off, run \
         `holo docker override {name} --label dockflare.enable=false`, then `holo docker up {stack}`"
    );
}

/// Deploys `stack`, registered as `name`. A stack with no services yet,
/// such as a new one, has nothing to start: Compose would refuse it, and a
/// run over every stack would stop there. An empty directory, such as a
/// mount point that is down, has no marker, so `up` still fails there.
/// A stack with a service or a base file gets the marker, so it stays a
/// stack once its last service is gone. Returns whether it deployed.
fn up(
    name: &str,
    stack: &Stack,
    config: &Config,
    interrupt: &interrupt::Interrupt,
) -> Result<bool> {
    let stack_lock = lock::StackLock::take(config, name)?;
    infra::check(name, stack)?;
    // A service we cannot check must not drop out of the Compose file:
    // `--remove-orphans` would remove its containers.
    if !stack.deployment_services()?.is_empty() || stack.has_base_file() {
        if stack.mark()? {
            debug!("wrote the stack marker of {name}");
        }
    } else if stack.has_marker() {
        note!(
            "the stack has no services, so nothing starts; `holo docker down {name}` stops the \
             containers of removed services"
        );
        return Ok(false);
    }
    Deployment::with_interrupt(name, stack, config, interrupt)
        .with_dns()
        .up(&stack_lock)?;
    Ok(true)
}

/// What a command does with a disabled stack.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Disabled {
    /// Leave it out, with a note.
    Skip,
    /// Fail before any stack runs.
    Refuse,
    /// Run it, after a note.
    Note,
    /// Run it like any other.
    Run,
}

impl Disabled {
    /// `every` when the command acts on every stack, else `given`.
    fn for_names(names: &[String], every: Self, given: Self) -> Self {
        if names.is_empty() { every } else { given }
    }

    /// Whether `stack` is left out, which this logs at the stack's turn.
    fn skips(self, stack: &Selected, several: bool) -> bool {
        if self != Self::Skip || stack.is_enabled() {
            return false;
        }
        let name = &stack.name;
        if several {
            step!("stack {name}");
        }
        note!(
            "skipping stack `{name}`: it is disabled; run `holo stack enable {name}` to include it"
        );
        true
    }

    /// Whether a note says that `stack` is disabled before it runs.
    fn notes(self, stack: &Selected) -> bool {
        self == Self::Note && !stack.is_enabled()
    }
}

fn note_disabled(name: &str) {
    note!("stack `{name}` is disabled; `holo docker up` skips it");
}

/// Runs `step` for each stack that `names` selects, in turn, opening each
/// when its turn comes and stopping at the first failure. A disabled stack
/// is handled by `disabled`; a refusal happens before any stack runs.
fn each(
    config: &Config,
    names: &[String],
    order: Order,
    disabled: Disabled,
    interrupt: &interrupt::Interrupt,
    mut step: impl FnMut(&str, &Stack) -> Result<()>,
) -> Result<()> {
    let selected = target::select(config, names, order)?;
    if disabled == Disabled::Refuse
        && let Some(stack) = selected.iter().find(|stack| !stack.is_enabled())
    {
        return Err(target::disabled(&stack.name));
    }
    let several = selected.len() > 1;
    for stack in selected {
        interrupt.check()?;
        let name = &stack.name;
        if disabled.skips(&stack, several) {
            continue;
        }
        let opened = stack.open()?;
        debug!("stack {name} root: {}", opened.root().display());
        if several {
            step!("stack {name}");
        }
        if disabled.notes(&stack) {
            note_disabled(name);
        }
        step(name, &opened).with_context(|| format!("stack {name}"))?;
    }
    Ok(())
}

#[derive(serde::Serialize)]
struct ServiceListEntry {
    stack: String,
    service: String,
    address: String,
    enabled: bool,
    stack_enabled: bool,
    service_enabled: bool,
}

fn list_json(selected: &[Selected]) -> Result<()> {
    let mut entries = Vec::new();
    for stack in selected {
        let stack_enabled = stack.is_enabled();
        for service in stack.open()?.services()? {
            let service_enabled = service.is_enabled();
            let id = service.id().clone();
            entries.push(ServiceListEntry {
                stack: stack.name.clone(),
                service: id.clone(),
                address: format!("{}/{id}", stack.name),
                enabled: stack_enabled && service_enabled,
                stack_enabled,
                service_enabled,
            });
        }
    }
    let mut out = io::stdout().lock();
    serde_json::to_writer_pretty(&mut out, &entries).context("failed to write JSON to stdout")?;
    writeln!(out)?;
    Ok(())
}

/// Lists services; with several stacks each id starts with its stack, so
/// that a line is an address. Every service of a disabled stack shows as
/// disabled, since `up` starts none of them.
fn list(selected: &[Selected]) -> Result<()> {
    let several = selected.len() > 1;
    let mut out = io::stdout().lock();
    for stack in selected {
        let stack_enabled = stack.is_enabled();
        if !stack_enabled {
            note_disabled(&stack.name);
        }
        let prefix = if several {
            format!("{}/", stack.name)
        } else {
            String::new()
        };
        for service in stack.open()?.services()? {
            let state = state(stack_enabled && service.is_enabled());
            writeln!(out, "{state:<9} {prefix}{}", service.id())?;
        }
    }
    Ok(())
}

/// `holo docker enable` and `disable`. For a service of a disabled stack,
/// the hint names `holo stack enable` first, since `up` refuses the stack.
fn set_enabled(config: &Config, address: &str, enabled: bool) -> Result<()> {
    let found = address::find(config, &Address::parse(address)?)?;
    let state = state(enabled);
    let (id, stack) = (found.id(), &found.stack_name);
    let stack_enabled = target::is_enabled(found.stack.root());

    if !found.service.set_enabled(enabled)? {
        note!("{id} is already {state}");
        if !stack_enabled {
            note_disabled(stack);
        }
    } else if stack_enabled {
        done!("{id} {state}; run `holo docker up {stack}` to apply");
    } else {
        done!(
            "{id} {state}; stack `{stack}` is disabled, so run `holo stack enable {stack}`, then \
             `holo docker up {stack}`, to apply"
        );
    }
    Ok(())
}

fn state(enabled: bool) -> &'static str {
    if enabled { "enabled" } else { "disabled" }
}
