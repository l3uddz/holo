//! `up`, `down` and `config`: the steps that run `docker` against a stack.

mod checks;
mod prepare;
mod stage;

use std::cell::{Cell, OnceCell};
use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use holo_config::Config;
use holo_log::{done, step};
use serde_json::Value;
use tracing::warn;

use crate::compose::{self, Overrides};
use crate::controllers::Targets;
use crate::dns_plan::Phase;
use crate::dotenv;
use crate::exec::{self, Cmd, Runner};
use crate::files::Snapshot;
use crate::images;
use crate::ingress::{self, Net, Plan};
use crate::interrupt::{Interrupt, Interrupted};
use crate::lock::{NetworksLock, StackLock};
use crate::networks;
use crate::registry;
use crate::stack::Stack;

/// A stack together with the preferences `docker` runs with.
pub(crate) struct Deployment<'a> {
    /// The stack's registered name, for hints.
    name: &'a str,
    stack: &'a Stack,
    config: &'a Config,
    /// Whether `up` and `down` manage the DNS records of direct routes.
    /// Only the `up` and `down` commands turn it on.
    dns: bool,
    env: OnceCell<Vec<(String, String)>>,
    docker_env: OnceCell<Vec<(String, String)>>,
    /// Service names that another registered stack also uses, each with
    /// the name of that stack. Computed lazily so `down` avoids scanning
    /// every other registered stack.
    elsewhere: OnceCell<BTreeMap<String, String>>,
    interrupt: Interrupt,
}

/// What the link and ingress override files wire, as far as `up` needs to know.
#[derive(Debug, Default)]
pub(super) struct Wired {
    overrides: Overrides,
    /// Cross-stack link names from `.compose.auto.networks.yml`.
    links: BTreeSet<String>,
    /// This stack's own ingress kinds that non-controller services join, so
    /// `up` must create `<prefix>_<stack>` and attach controllers to it.
    own_ingress: Vec<Net>,
    /// The ingress kinds with at least one wired route, whose running
    /// controller `up` checks for after `up -d`.
    routes: Vec<Net>,
    /// The controller kinds that services of this stack declare, which `up`
    /// attaches to every registered stack's ingress network of that kind,
    /// and detaches from the managed ones of stacks that are not registered.
    controllers: Vec<Net>,
}

/// What `prepare_host` found: the wiring, and the configuration with its
/// plan when it could read them. `None` means that holo knows nothing of
/// the stack's routes, which is not the same as a stack without routes.
pub(super) struct Prepared {
    wired: Wired,
    inspected: Option<(Value, Plan)>,
}

impl<'a> Deployment<'a> {
    /// The deployment of `stack`, registered as `name`.
    pub(crate) fn new(name: &'a str, stack: &'a Stack, config: &'a Config) -> Self {
        Self::with_interrupt(name, stack, config, &Interrupt::noop())
    }

    /// The deployment of `stack`, registered as `name`, bound to `interrupt`.
    pub(crate) fn with_interrupt(
        name: &'a str,
        stack: &'a Stack,
        config: &'a Config,
        interrupt: &Interrupt,
    ) -> Self {
        Self {
            name,
            stack,
            config,
            dns: false,
            env: OnceCell::new(),
            docker_env: OnceCell::new(),
            elsewhere: OnceCell::new(),
            interrupt: interrupt.clone(),
        }
    }

    /// Service names that another registered stack also uses, scanned on
    /// first use.
    pub(super) fn elsewhere(&self) -> &BTreeMap<String, String> {
        self.elsewhere
            .get_or_init(|| registry::services_elsewhere(self.config, Some(self.stack.root())))
    }

    /// Variables for plain `docker` and non-interpolating commands: only
    /// `HOLO_*` host preferences, never `env.toml` secrets.
    pub(super) fn docker_env(&self) -> &[(String, String)] {
        self.docker_env
            .get_or_init(|| self.config.preference_exports())
    }

    /// Variables for interpolating `docker compose` commands: `HOLO_*`
    /// preferences (plus detected `HOLO_DOCKER_GID`) and stored `env.toml`
    /// variables.
    pub(super) fn env(&self) -> &[(String, String)] {
        self.env.get_or_init(|| {
            compose::resolve_exports(
                self.config,
                self.docker_env(),
                self.stack.root(),
                &self.interrupt,
            )
        })
    }

    /// Makes `up` and `down` manage the DNS records of direct routes.
    pub(crate) const fn with_dns(mut self) -> Self {
        self.dns = true;
        self
    }

    /// Generates the Compose file, prepares the host, then pulls, starts and
    /// removes the images the stack replaced.
    pub(crate) fn up(&self, _lock: &StackLock) -> Result<()> {
        self.remove_leftover_staging()?;
        self.interrupt.check()?;
        self.warn_about_duplicates()?;
        let dotenv = dotenv::read(&self.env_file())?;
        self.warn_about_env_conflicts(&dotenv);
        let before = self.generated_files()?;
        let changing = Cell::new(false);
        self.keep_files_on_interrupt(&before, &changing, || {
            self.start(&dotenv, &before, &changing)
        })
    }

    fn start(
        &self,
        dotenv: &std::collections::HashMap<String, String>,
        before: &Snapshot,
        changing: &Cell<bool>,
    ) -> Result<()> {
        let generated = self.generate(false)?;
        let prepared = self.prepare_host(before, &generated)?;
        let project = prepared
            .inspected
            .as_ref()
            .and_then(|(config, _)| compose::project_name(config).ok());
        let networks_lock = NetworksLock::shared(self.config, &self.interrupt)?;
        self.ensure_networks(&prepared.wired, project.as_deref())?;
        let controllers = self.controllers();
        let attach =
            controllers.targets(&prepared.wired.own_ingress, &prepared.wired.controllers)?;
        controllers.attach(&attach)?;
        let mut records = self.start_dns(prepared.inspected.as_ref(), prepared.wired.overrides)?;
        self.login(
            dotenv,
            prepared.inspected.as_ref().map(|(config, _)| config),
        )?;

        step!("pulling images");
        self.run(
            compose::command(self.stack, ["pull"], prepared.wired.overrides)
                .hide_lines(exec::is_layer_progress),
        )?;
        if let Some(records) = records.as_mut() {
            records.run(Phase::BeforeStart)?;
        }

        let images = self.note_images(prepared.inspected.as_ref())?;

        step!("starting containers");
        changing.set(true);
        let own_controllers = Targets::for_recreated(attach, &prepared.wired.controllers);
        self.start_containers(prepared.wired.overrides, &own_controllers)?;
        drop(networks_lock);
        for net in prepared.wired.routes {
            controllers.check(net)?;
        }
        if let Some(records) = records.as_mut() {
            records.run(Phase::AfterStart)?;
        }

        if let Some((project, before, config)) = images {
            let docker = images::Docker::new(self.docker_env(), self.stack.root(), &self.interrupt);
            images::remove_replaced(&docker, &project, &before, config)?;
        }

        self.interrupt.check()?;
        done!("stack is up");
        Ok(())
    }

    /// Generates the Compose file and removes the stack's containers. The
    /// stack's networks are kept: a controller may still be attached to its
    /// ingress networks, and another stack may share a link network, which
    /// the command removes at the end once nothing uses it. The files only
    /// let Compose find the stack's containers, so the generate line is a
    /// debug line here.
    pub(crate) fn down(&self) -> Result<()> {
        let _lock = StackLock::take(self.config, self.name)?;
        let before = self.generated_files()?;
        let changing = Cell::new(false);
        self.keep_files_on_interrupt(&before, &changing, || self.stop(&before, &changing))
    }

    fn stop(&self, before: &Snapshot, changing: &Cell<bool>) -> Result<()> {
        let generated = self.generate(false)?;
        self.check_project_on_down(before)?;
        let records = self.dns_for_down()?;

        step!("stopping containers");
        changing.set(true);
        generated.note_removed();
        // Keep the old files through Compose in case this run is interrupted.
        let down = self.compose(["down", "--remove-orphans"], Overrides::NONE);
        if down.as_ref().is_err_and(anyhow::Error::is::<Interrupted>) {
            return down;
        }
        // Preserve the existing removal on ordinary Compose failures.
        self.interrupt.check()?;
        let removed = combine_removals(networks::remove(self.stack), ingress::remove(self.stack));
        match (down, removed) {
            (Ok(()), Ok(())) => {}
            (Ok(()), Err(err)) | (Err(err), Ok(())) => return Err(err),
            (Err(err), Err(remove_err)) => {
                warn!("could not remove generated override files: {remove_err:#}");
                return Err(err);
            }
        }
        if let Some(mut records) = records {
            records.run(Phase::AfterStart)?;
        }

        self.interrupt.check()?;
        done!("stack is down");
        Ok(())
    }

    /// Generates the Compose file and validates the combined configuration.
    pub(crate) fn config(&self) -> Result<()> {
        let lock = StackLock::take(self.config, self.name)?;
        self.config_with_lock(&lock)
    }

    /// Generates the Compose file and validates the combined configuration
    /// while the caller already holds the stack lock.
    pub(crate) fn config_with_lock(&self, _lock: &StackLock) -> Result<()> {
        self.remove_leftover_staging()?;
        self.interrupt.check()?;
        self.stack.deployment_services()?;
        self.warn_about_duplicates()?;
        self.check_env_file();
        if !self.interrupt.active() {
            return self.validate();
        }
        let before = self.generated_files()?;
        self.keep_files_on_interrupt(&before, &Cell::new(false), || self.validate())
    }

    fn validate(&self) -> Result<()> {
        self.generate(true)?;

        step!("validating configuration");
        let resolved = self.clear_overrides_on_error(
            self.compose(["config", "--quiet"], Overrides::NONE)
                .and_then(|()| self.inspect(Overrides::NONE))
                .and_then(|resolved| {
                    compose::check_default_network(&resolved)?;
                    crate::nocow::validate(self.config, &resolved)?;
                    Ok(resolved)
                }),
        )?;
        let raw = self.raw_config()?;
        self.check_conventions(&resolved, raw.as_ref());
        let (wired, _) =
            self.clear_overrides_on_error(self.wire_overrides(&resolved, raw.as_ref()))?;
        self.warn_outdated_caddy();
        if let Some(what) = revalidation_label(wired.overrides) {
            step!("validating configuration with {what}");
            self.compose(["config", "--quiet"], wired.overrides)?;
        }

        self.interrupt.check()?;
        done!("configuration is valid");
        Ok(())
    }

    /// Runs `up -d`, then attaches this stack's controllers again: Compose
    /// may have created or recreated one, which then lacks the networks
    /// connected before. This also runs when `up -d` fails after it
    /// recreated a controller, unless holo was interrupted.
    fn start_containers(&self, overrides: Overrides, controllers: &[Targets]) -> Result<()> {
        let started = match self.compose(["up", "-d", "--remove-orphans"], overrides) {
            Ok(()) => Ok(()),
            Err(err) => Err(self.interrupt.before_recovery(err)?),
        };
        self.controllers().attach(controllers)?;
        started
    }

    /// The resolved configuration. It may contain secrets, so it is never
    /// logged or printed.
    pub(super) fn inspect(&self, overrides: Overrides) -> Result<Value> {
        let json = self.output(compose::command(
            self.stack,
            ["config", "--format", "json"],
            overrides,
        ))?;
        compose::parse_config(&json)
    }

    /// The resolved configuration with every profile, for which services
    /// are direct. Never logged or printed.
    pub(super) fn inspect_every_profile(&self, overrides: Overrides) -> Result<Value> {
        let json = self.output(compose::command(
            self.stack,
            ["--profile", "*", "config", "--format", "json"],
            overrides,
        ))?;
        compose::parse_config(&json)
    }

    fn compose<'s>(
        &self,
        args: impl IntoIterator<Item = &'s str>,
        overrides: Overrides,
    ) -> Result<()> {
        self.run(compose::command(self.stack, args, overrides))
    }

    fn runner(&self) -> Runner<'_> {
        Runner::new(self.stack.root(), self.env(), &self.interrupt)
    }

    fn docker_runner(&self) -> Runner<'_> {
        Runner::new(self.stack.root(), self.docker_env(), &self.interrupt)
    }

    pub(super) fn run(&self, cmd: Cmd) -> Result<()> {
        self.runner().run(cmd)
    }

    pub(super) fn run_docker(&self, cmd: Cmd) -> Result<()> {
        self.docker_runner().run(cmd)
    }

    pub(super) fn output(&self, cmd: Cmd) -> Result<String> {
        self.runner().output(cmd)
    }

    pub(super) fn output_docker(&self, cmd: Cmd) -> Result<String> {
        self.docker_runner().output(cmd)
    }
}

fn combine_removals(networks: Result<bool>, ingress: Result<bool>) -> Result<()> {
    match (networks, ingress) {
        (Ok(_), Ok(_)) => Ok(()),
        (Err(err), Ok(_)) | (Ok(_), Err(err)) => Err(err),
        (Err(first), Err(second)) => {
            warn!("could not remove {}: {second:#}", ingress::FILE);
            Err(first)
        }
    }
}

fn revalidation_label(overrides: Overrides) -> Option<&'static str> {
    match (overrides.networks, overrides.ingress) {
        (true, true) => Some("networks and routes"),
        (true, false) => Some("networks"),
        (false, true) => Some("routes"),
        (false, false) => None,
    }
}

/// Puts back the generated files `before` after the refusal `err`. A
/// failure to put them back is a warning, so the refusal stays the error.
pub(crate) fn put_back(before: &Snapshot, err: anyhow::Error) -> anyhow::Error {
    if let Err(restore) = before.restore() {
        warn!("could not put back the generated files: {restore:#}");
    }
    err
}
