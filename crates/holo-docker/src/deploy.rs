//! `up`, `down` and `config`: the steps that run `docker` against a stack.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

use anyhow::{Result, anyhow};
use holo_config::{Config, Key, Source};
use holo_log::{done, note, step};
use serde_json::Value;
use tracing::{debug, warn};

use crate::compose::{self, Overrides};
use crate::conventions;
use crate::dns::{self, Active, Session, Start};
use crate::dns_plan::Phase;
use crate::dotenv;
use crate::exec::{self, Cmd};
use crate::files::{self, Snapshot};
use crate::ghcr::{self, Credentials};
use crate::images;
use crate::infra;
use crate::ingress::{self, Net, Plan, Settings};
use crate::interrupt::{Interrupt, Interrupted};
use crate::labels;
use crate::managed;
use crate::mounts;
use crate::networks;
use crate::project;
use crate::scaffold::Template;
use crate::socket;
use crate::stack::{LOCAL_FILE, Service, Stack};
use crate::stacks;

/// Minimum Caddy template version that includes `<name>_egress` so Caddy keeps
/// outbound Let's Encrypt access now that direct networks are `--internal`.
const MIN_CADDY_TEMPLATE_VERSION: u32 = 7;

/// The former names of the generated files, each with its current name.
const LEGACY_FILES: [(&str, &str); 3] = [
    ("compose.auto.yml", compose::AUTO_FILE),
    ("compose.auto.labels.yml", labels::FILE),
    ("compose.auto.ingress.yml", ingress::FILE),
];

/// What generating a stack's files did: the generate line, and the former
/// files it removed, each with its current name.
struct Generated {
    summary: String,
    removed: Vec<(&'static str, &'static str)>,
}

/// A stack together with the preferences `docker` runs with.
pub(crate) struct Deployment<'a> {
    /// The stack's registered name, for hints.
    name: &'a str,
    stack: &'a Stack,
    config: &'a Config,
    /// Whether `up` and `down` manage the DNS records of direct routes.
    /// Only the `up` and `down` commands turn it on.
    dns: bool,
    quiet: bool,
    env: Vec<(String, String)>,
    /// Service names that another registered stack also uses, each with
    /// the name of that stack.
    elsewhere: BTreeMap<String, String>,
    interrupt: Interrupt,
}

/// What the link and ingress override files wire, as far as `up` needs to know.
#[derive(Debug, Default)]
struct Wired {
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

/// The networks of one controller kind that `up` wires controllers to.
#[derive(Debug)]
struct Targets {
    net: Net,
    /// Networks to attach the controllers to.
    attach: Vec<String>,
    /// Managed networks of this kind that belong to no registered stack,
    /// to detach the controllers from.
    detach: Vec<String>,
}

impl Targets {
    /// Adds the discovered networks of registered stacks to `attach`, and the
    /// stale ones to `detach`, never detaching a network it attaches.
    fn add(&mut self, registered: Vec<String>, stale: Vec<String>) {
        for name in registered {
            if !self.attach.contains(&name) {
                self.attach.push(name);
            }
        }
        self.detach = stale
            .into_iter()
            .filter(|name| !self.attach.contains(name))
            .collect();
    }
}

/// What `prepare_host` found: the wiring, and the configuration with its
/// plan when it could read them. `None` means that holo knows nothing of
/// the stack's routes, which is not the same as a stack without routes.
struct Prepared {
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
        let mut env = config.exports();
        // The preference, or its environment override, wins over detection.
        if config.get(Key::DockerGid).is_none() {
            env.extend(
                socket::docker_gid(&env, stack.root(), interrupt)
                    .map(|gid| (Key::DockerGid.env_var(), gid.to_string())),
            );
        }
        Self {
            name,
            stack,
            config,
            dns: false,
            quiet: false,
            env,
            elsewhere: stacks::services_elsewhere(config, Some(stack.root())),
            interrupt: interrupt.clone(),
        }
    }

    /// Makes `up` and `down` manage the DNS records of direct routes.
    pub(crate) const fn with_dns(mut self) -> Self {
        self.dns = true;
        self
    }

    pub(crate) const fn quiet(mut self) -> Self {
        self.quiet = true;
        self
    }

    fn env_file(&self) -> PathBuf {
        self.stack.root().join(".env")
    }

    /// Warns about each stored variable that the stack's `.env` also sets,
    /// naming the source `docker compose` uses. Never logs a value.
    fn warn_about_env_conflicts(&self, dotenv: &HashMap<String, String>) {
        for name in self
            .config
            .variable_names()
            .filter(|name| dotenv.contains_key(*name))
        {
            let source = match self.config.variable(name) {
                Some((_, Source::Env)) => "holo's environment",
                _ => "holo env",
            };
            warn!(
                "{name} is set by holo env and in {}; docker compose uses the value from {source}",
                self.env_file().display()
            );
        }
    }

    /// `config` reads `.env` only to compare it with stored variables, so
    /// it skips the file without any, and only warns when it cannot read it.
    fn check_env_file(&self) {
        if self.config.variable_names().next().is_none() {
            return;
        }
        match dotenv::read(&self.env_file()) {
            Ok(values) => self.warn_about_env_conflicts(&values),
            Err(err) => warn!("not checking .env for variables that holo env also sets: {err:#}"),
        }
    }

    /// Warns about service names that another registered stack also uses:
    /// addresses, routes, and link networks expect unique service names.
    fn warn_about_duplicates(&self) -> Result<()> {
        for service in self.stack.services()? {
            if let Some(other) = self.elsewhere.get(service.name()) {
                warn!(
                    "service {} also exists in the registered stack {other}; service names must \
                     be unique across registered stacks",
                    service.name()
                );
            }
        }
        Ok(())
    }

    /// Generates the Compose file, prepares the host, then pulls, starts and
    /// removes the images the stack replaced.
    pub(crate) fn up(&self) -> Result<()> {
        self.remove_leftover_staging()?;
        self.interrupt.check()?;
        // A service folder holo can't check would drop out of the Compose
        // file, and `--remove-orphans` would remove its containers.
        self.stack.services_checked()?;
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
        dotenv: &HashMap<String, String>,
        before: &Snapshot,
        changing: &Cell<bool>,
    ) -> Result<()> {
        let generated = self.generate(false)?;
        let prepared = self.prepare_host(before, &generated)?;
        let project = prepared
            .inspected
            .as_ref()
            .and_then(|(config, _)| compose::project_name(config).ok());
        self.ensure_networks(&prepared.wired, project.as_deref())?;
        let attach = self.controller_targets(&prepared.wired)?;
        self.attach_controllers(&attach)?;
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
        let own_controllers: Vec<_> = attach
            .into_iter()
            .filter(|target| {
                !target.attach.is_empty() && prepared.wired.controllers.contains(&target.net)
            })
            // A created or recreated controller only lacks networks.
            .map(|target| Targets {
                detach: Vec::new(),
                ..target
            })
            .collect();
        self.start_containers(prepared.wired.overrides, &own_controllers)?;
        for net in prepared.wired.routes {
            self.check_controller(net)?;
        }
        if let Some(records) = records.as_mut() {
            records.run(Phase::AfterStart)?;
        }

        if let Some((project, before, config)) = images {
            let docker = images::Docker::new(&self.env, self.stack.root(), &self.interrupt);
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
        let before = self.generated_files()?;
        let changing = Cell::new(false);
        self.keep_files_on_interrupt(&before, &changing, || self.stop(&before, &changing))
    }

    fn stop(&self, before: &Snapshot, changing: &Cell<bool>) -> Result<()> {
        let generated = self.generate(false)?;
        self.check_project_on_down(before)?;
        self.note_removed(&generated);
        let records = self.dns_for_down()?;

        step!("stopping containers");
        changing.set(true);
        // Keep the old files through Compose in case this run is interrupted.
        let down = self.compose(["down", "--remove-orphans"], Overrides::NONE);
        if down.as_ref().is_err_and(anyhow::Error::is::<Interrupted>) {
            return down;
        }
        // Preserve the existing removal on ordinary Compose failures.
        self.interrupt.check()?;
        let removed = networks::remove(self.stack).and(ingress::remove(self.stack));
        down.and(removed)?;
        if let Some(mut records) = records {
            records.run(Phase::AfterStart)?;
        }

        self.interrupt.check()?;
        done!("stack is down");
        Ok(())
    }

    /// Fails when containers of another folder use the Compose project
    /// `project`, so that Compose never removes or stops them.
    pub(crate) fn check_project(&self, project: &str) -> Result<()> {
        project::check(
            &self.env,
            self.stack.root(),
            self.name,
            project,
            self.config.stacks(),
            &self.interrupt,
        )
    }

    /// The generated files as they are now, to put back when a check
    /// before any change to Docker refuses the stack.
    pub(crate) fn generated_files(&self) -> Result<Snapshot> {
        self.snapshot(self.generated_paths()?)
    }

    /// Removes a staged auto file that a killed run left, so even a run
    /// that a signal stops before it starts leaves none.
    fn remove_leftover_staging(&self) -> Result<()> {
        files::remove_if_present(&self.stack.root().join(compose::STAGED_AUTO_FILE))
    }

    /// The files of `paths` as they are now. The staged auto file is only
    /// ever a leftover of a killed run, so holo never puts it back.
    fn snapshot(&self, paths: impl IntoIterator<Item = PathBuf>) -> Result<Snapshot> {
        let staged = self.stack.root().join(compose::STAGED_AUTO_FILE);
        Ok(Snapshot::take(paths)?.and_missing(staged))
    }

    fn generated_paths(&self) -> Result<impl Iterator<Item = PathBuf>> {
        let root = self.stack.root();
        let current = [
            compose::AUTO_FILE,
            labels::FILE,
            networks::FILE,
            ingress::FILE,
        ]
        .map(|file| root.join(file));
        let legacy = self.legacy_files()?.into_iter().map(|(path, _, _)| path);
        Ok(current.into_iter().chain(legacy))
    }

    /// A stack interrupted after publication gets its old files back, as
    /// long as Compose has not started to change its containers: once
    /// `changing` is set, the new files describe what Docker runs, so they
    /// stay.
    fn keep_files_on_interrupt(
        &self,
        before: &Snapshot,
        changing: &Cell<bool>,
        action: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        self.interrupt
            .check()
            .map_err(|err| put_back(before, err))?;
        let result = action();
        let put_back_unchanged = |err| {
            if changing.get() {
                err
            } else {
                put_back(before, err)
            }
        };
        if let Err(err) = &result
            && err.is::<Interrupted>()
        {
            return result.map_err(put_back_unchanged);
        }
        self.interrupt
            .check()
            .map_err(put_back_unchanged)
            .and(result)
    }

    /// The former generated files in the stack root, with their former and
    /// current names. Only regular files can be migrated.
    fn legacy_files(&self) -> Result<Vec<(PathBuf, &'static str, &'static str)>> {
        let mut files = Vec::new();
        for (old, new) in LEGACY_FILES {
            let path = self.stack.root().join(old);
            if files::is_regular(&path)? {
                files.push((path, old, new));
            }
        }
        Ok(files)
    }

    /// Like `check_project`, but puts back the generated files `before`
    /// when it refuses, so a refused command leaves the stack as it was.
    fn check_project_keeping(&self, project: &str, before: &Snapshot) -> Result<()> {
        self.check_project(project).or_else(|err| {
            let err = self.interrupt.before_recovery(err)?;
            Err(put_back(before, err))
        })
    }

    /// The project folder check of `down`. A missing `env_file` fails
    /// `config` but not `down`, so a failed read is tried again without
    /// env files. Without the project name it only warns: `docker compose
    /// down` then shows Compose's own error.
    fn check_project_on_down(&self, before: &Snapshot) -> Result<()> {
        let first = match self
            .inspect(Overrides::NONE)
            .and_then(|config| compose::project_name(&config))
        {
            Ok(project) => return self.check_project_keeping(&project, before),
            Err(err) => self.interrupt.before_recovery(err)?,
        };
        match self.project_without_env_files() {
            Ok(project) => self.check_project_keeping(&project, before),
            Err(err) => {
                let err = self.interrupt.before_recovery(err)?;
                debug!("reading the project name without env files failed: {err:#}");
                warn!("not checking the folders of the stack's Compose project: {first:#}");
                Ok(())
            }
        }
    }

    /// The project name as Compose reads it without the services'
    /// `env_file`s. The output may hold secrets, so it is never shown.
    fn project_without_env_files(&self) -> Result<String> {
        let json = self.output(
            compose::command(
                self.stack,
                ["config", "--no-env-resolution", "--format", "json"],
                Overrides::NONE,
            )
            .own_group(self.quiet),
        )?;
        compose::project_name(&compose::parse_config(&json)?)
    }

    /// The configuration of the stack's services as Compose resolves them,
    /// including every profile when possible. It resolves from a temporary
    /// auto file, without the labels, networks, and ingress files. It may hold
    /// secrets, so it is never shown.
    pub(crate) fn resolved_for_backup(&self) -> Result<Value> {
        let network = networks::stack_default(self.config, self.name);
        let (staged, _) = compose::stage_as(self.stack, &network, compose::VIEW_AUTO_FILE)?;
        let run = |args: &[&str]| {
            compose::command_for_view(self.stack, args.iter().copied())
                .own_group(self.quiet)
                .envs(&self.env)
                .output(self.stack.root())
        };
        let json = run_with_profile_fallback(&["config", "--format", "json"], run, |err| {
            debug!("resolving all profiles failed ({err:#}), retrying active profiles");
            Ok(())
        });
        drop(staged);
        compose::parse_config(&json?)
    }

    /// Generates the Compose file and validates the combined configuration.
    pub(crate) fn config(&self) -> Result<()> {
        self.remove_leftover_staging()?;
        self.interrupt.check()?;
        self.stack.services_checked()?;
        self.warn_about_duplicates()?;
        self.check_env_file();
        if !self.interrupt.active() {
            return self.validate();
        }
        // A directory at a generated path cannot be replaced. Let the
        // publication step report that error, as it does without a snapshot.
        let before = self.snapshot(self.generated_paths()?.filter(|path| !path.is_dir()))?;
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
                    Ok(resolved)
                }),
        )?;
        self.check_conventions(&resolved)?;
        let (wired, _) = self.clear_overrides_on_error(self.wire_overrides(&resolved))?;
        self.warn_outdated_caddy();
        if let Some(what) = revalidation_label(wired.overrides) {
            step!("validating configuration with {what}");
            self.compose(["config", "--quiet"], wired.overrides)?;
        }

        self.interrupt.check()?;
        done!("configuration is valid");
        Ok(())
    }

    /// Writes the generated files, removes the former ones, and returns the
    /// generate line and what it removed. With `announce`, it logs both at
    /// once; otherwise the line as a debug line, and the caller may
    /// [`Self::announce`] them later.
    fn generate(&self, announce: bool) -> Result<Generated> {
        self.interrupt.check()?;
        let network = networks::stack_default(self.config, self.name);
        let (auto, included) = compose::stage(self.stack, &network)?;
        let targets = self.services_to_label()?;
        let before_labels = Snapshot::take([self.stack.root().join(labels::FILE)])?;
        self.publish_generated_files(auto, &targets, &before_labels)?;
        debug!("labelled {} service(s)", targets.len());
        let summary = format!(
            "generated {} for network {network} with {} service(s)",
            compose::AUTO_FILE,
            included.len()
        );
        for service in included {
            let local = if service.local_path().is_some() {
                format!(" (+ {LOCAL_FILE})")
            } else {
                String::new()
            };
            debug!("  include {}{local}", service.id());
        }
        let mut removed = Vec::new();
        for (path, old, new) in self.legacy_files()? {
            files::remove_if_present(&path)?;
            removed.push((old, new));
        }
        let generated = Generated { summary, removed };
        if announce {
            self.announce(&generated);
        } else {
            debug!("{}", generated.summary);
        }
        Ok(generated)
    }

    /// Logs the generate line as a finished step, then the former files it
    /// removed, unless quiet.
    fn announce(&self, generated: &Generated) {
        if self.quiet {
            debug!("{}", generated.summary);
        } else {
            done!("{}", generated.summary);
        }
        self.note_removed(generated);
    }

    /// Logs each former generated file that generating removed, unless
    /// quiet. Callers log it once a refusal can no longer put it back.
    fn note_removed(&self, generated: &Generated) {
        for (old, new) in &generated.removed {
            if self.quiet {
                debug!("removed {old}: holo now writes {new}");
            } else {
                note!("removed {old}: holo now writes {new}");
            }
        }
    }

    fn publish_generated_files(
        &self,
        auto: compose::StagedAuto,
        targets: &[labels::Target],
        before_labels: &Snapshot,
    ) -> Result<()> {
        self.interrupt.check()?;
        // Publish labels first so labels for removed services are gone before
        // the auto file drops those services. Check for signals only after
        // both updates so the first signal cannot split the pair.
        labels::write(self.stack, targets)?;
        auto.publish().map_err(|err| put_back(before_labels, err))?;
        self.interrupt.check()
    }

    /// An ordinary listing failure is treated as empty so holo removes stale labels.
    fn services_to_label(&self) -> Result<Vec<labels::Target>> {
        self.label_targets().or_else(|err| {
            let err = self.interrupt.before_recovery(err)?;
            if self.quiet {
                debug!("not labelling containers: {err:#}");
            } else {
                warn!("not labelling containers: {err:#}");
            }
            Ok(Vec::new())
        })
    }

    /// Lists the services to label from the staged configuration.
    /// While `autoheal_label` is set, holo also reads each service's own labels.
    fn label_targets(&self) -> Result<Vec<labels::Target>> {
        let Some(label) = self.config.get(Key::AutohealLabel) else {
            let names = self.list(&["config", "--services"])?;
            return Ok(names
                .lines()
                .filter(|line| !line.is_empty())
                .map(|name| labels::Target::plain(name.to_owned()))
                .collect());
        };
        let json = self.list(&["config", "--format", "json"])?;
        let config: Value = serde_json::from_str(&json)
            .map_err(|err| anyhow!("`docker compose config` gave no JSON: {err}"))?;
        Ok(labels::autoheal_targets(&config, label))
    }

    /// Runs `docker compose <args>` for services of every profile, quietly.
    /// `--profile *` includes services behind every profile, so they are
    /// labelled when a later command enables them; it fails when a profile
    /// holds an incomplete template service, so fall back to the services
    /// active by default.
    fn list(&self, args: &[&str]) -> Result<String> {
        let run = |args: &[&str]| {
            self.output(
                compose::command_for_listing(self.stack, args.iter().copied())
                    .own_group(self.quiet),
            )
        };
        run_with_profile_fallback(args, run, |err| {
            let err = self.interrupt.before_recovery(err)?;
            debug!("listing services of every profile failed ({err:#}); listing active ones");
            Ok(())
        })
    }

    /// Creates this stack's default network, each link network from
    /// `.compose.auto.networks.yml`, and each of this stack's own per-stack
    /// ingress networks, unless a network with that exact name exists.
    /// Never creates another stack's discovered network.
    fn ensure_networks(&self, wired: &Wired, project: Option<&str>) -> Result<()> {
        let names = self.output(Cmd::new(
            "docker",
            ["network", "ls", "--format", "{{.Name}}"],
        ))?;
        let existing: BTreeSet<&str> = names.lines().collect();

        let default_net = networks::stack_default(self.config, self.name);
        let managed = format!("{}=true", labels::MANAGED);
        let stack_label = format!("{}={}", labels::STACK, self.name);
        let project_label = project.map(|project| format!("{}={project}", compose::PROJECT_LABEL));
        let mut stack_labels = vec![managed.as_str(), stack_label.as_str()];
        stack_labels.extend(project_label.as_deref());
        self.create_network_if_missing(&existing, &default_net, false, &stack_labels)?;

        for link in &wired.links {
            let net = networks::link_docker_name(self.config.docker_network(), link);
            let link_label = format!("{}={link}", networks::LINK_LABEL);
            self.create_network_if_missing(
                &existing,
                &net,
                true,
                &[managed.as_str(), link_label.as_str()],
            )?;
        }

        for kind in &wired.own_ingress {
            let net = networks::stack_ingress(self.config, self.name, *kind);
            let ingress_label = format!("{}={}", networks::INGRESS_LABEL, kind.as_str());
            let mut ingress_labels = vec![
                managed.as_str(),
                ingress_label.as_str(),
                stack_label.as_str(),
            ];
            ingress_labels.extend(project_label.as_deref());
            self.create_network_if_missing(&existing, &net, true, &ingress_labels)?;
        }
        Ok(())
    }

    fn create_network_if_missing(
        &self,
        existing: &BTreeSet<&str>,
        network: &str,
        internal: bool,
        labels: &[&str],
    ) -> Result<()> {
        if existing.contains(network) {
            debug!("docker network {network} exists");
            return Ok(());
        }
        step!("creating docker network {network}");
        let mut args: Vec<&str> = vec!["network", "create"];
        if internal {
            args.push("--internal");
        }
        for label in labels {
            args.push("--label");
            args.push(label);
        }
        args.push(network);
        self.run(Cmd::new("docker", args))
    }

    /// The networks `up` wires controllers to, by kind. It attaches them to
    /// this stack's own ingress networks, and for each controller kind this
    /// stack declares, to every registered stack's existing managed network
    /// of that kind. It detaches them from the managed networks of that kind
    /// that belong to no registered stack, as a regenerated Compose file
    /// would. A failed `docker network ls` fails `up`.
    fn controller_targets(&self, wired: &Wired) -> Result<Vec<Targets>> {
        let mut targets = Vec::new();
        for net in Net::ALL {
            let mut target = Targets {
                net,
                attach: Vec::new(),
                detach: Vec::new(),
            };
            if wired.own_ingress.contains(&net) {
                target
                    .attach
                    .push(networks::stack_ingress(self.config, self.name, net));
            }
            if wired.controllers.contains(&net) {
                let (registered, stale) = self.discover_kind(net)?;
                target.add(registered, stale);
            }
            if !target.attach.is_empty() || !target.detach.is_empty() {
                targets.push(target);
            }
        }
        Ok(targets)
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
        self.attach_controllers(controllers)?;
        started
    }

    /// Attaches existing controller containers (running or stopped, excluding
    /// host, none and shared network modes) to each `attach` network they
    /// are not on yet, and detaches them from each `detach` network they are
    /// on. Errors warn and do not fail `up`.
    fn attach_controllers(&self, targets: &[Targets]) -> Result<()> {
        for target in targets {
            self.attach_controllers_for(target)?;
        }
        Ok(())
    }

    fn attach_controllers_for(&self, target: &Targets) -> Result<()> {
        let kind = target.net.as_str();
        let filter = format!("label={}={kind}", ingress::CONTROLLER);
        let output = match self.output(Cmd::new(
            "docker",
            [
                "ps",
                "-a",
                "--filter",
                &filter,
                "--format",
                "{{.Names}}\t{{.Networks}}",
            ],
        )) {
            Ok(output) => output,
            Err(err) => {
                let err = self.interrupt.before_recovery(err)?;
                warn!("could not list {kind} controllers to attach: {err:#}");
                return Ok(());
            }
        };
        for network in &target.attach {
            for name in controllers_to_attach(&output, network) {
                self.connect_controller(kind, network, name)?;
            }
        }
        for network in &target.detach {
            for name in controllers_on(&output, network) {
                self.disconnect_controller(kind, network, name)?;
            }
        }
        Ok(())
    }

    fn connect_controller(&self, kind: &str, network: &str, name: &str) -> Result<()> {
        let cmd = Cmd::new("docker", ["network", "connect", network, name]);
        match self.output(cmd) {
            Ok(_) => note!("attached {kind} controller {name} to {network}"),
            Err(err) => {
                let err = self.interrupt.before_recovery(err)?;
                warn!("could not attach {kind} controller {name} to {network}: {err:#}");
            }
        }
        Ok(())
    }

    fn disconnect_controller(&self, kind: &str, network: &str, name: &str) -> Result<()> {
        let cmd = Cmd::new("docker", ["network", "disconnect", network, name]);
        match self.output(cmd) {
            Ok(_) => note!("detached {kind} controller {name} from {network}"),
            Err(err) => {
                let err = self.interrupt.before_recovery(err)?;
                warn!("could not detach {kind} controller {name} from {network}: {err:#}");
            }
        }
        Ok(())
    }

    /// Checks the project's folders and the resolved configuration, writes
    /// the link networks and routes, and creates missing bind-mount sources
    /// inside the data directory. Returns what the override files wire.
    ///
    /// It logs the generate line of `generated` only once the project check
    /// passes or is skipped, since a refusal puts the files back.
    fn prepare_host(&self, before: &Snapshot, generated: &Generated) -> Result<Prepared> {
        let read = self.inspect(Overrides::NONE).and_then(|config| {
            let project = compose::project_name(&config)?;
            Ok((config, project))
        });
        let (config, project) = match read {
            Ok(read) => read,
            Err(err) => {
                let err = self.interrupt.before_recovery(err)?;
                self.announce(generated);
                warn!(
                    "skipping host checks: {err:#}; run `holo docker config {}` for details",
                    self.name
                );
                networks::remove(self.stack)?;
                ingress::remove(self.stack)?;
                return Ok(Prepared {
                    wired: Wired::default(),
                    inspected: None,
                });
            }
        };
        self.check_project_keeping(&project, before)?;
        self.announce(generated);
        self.clear_overrides_on_error(compose::check_default_network(&config))?;
        let (wired, plan) = self.clear_overrides_on_error(self.wire_overrides(&config))?;
        self.warn_outdated_caddy();
        self.check_conventions(&config)?;
        self.bind_mounts(&config)?;
        Ok(Prepared {
            wired,
            inspected: Some((config, plan)),
        })
    }

    /// Creates the missing bind-mount paths inside the data directory,
    /// under a step that lists each path and closes with the counts.
    fn bind_mounts(&self, config: &Value) -> Result<()> {
        let data_dir = self.config.data_dir();
        let sources = mounts::bind_sources(config, &data_dir);
        if sources.is_empty() {
            note!("no bind-mount paths under {}", data_dir.display());
            return Ok(());
        }
        step!(
            "ensuring bind-mount paths under {} exist",
            data_dir.display()
        );
        let report = mounts::ensure(&sources)?;
        done!(
            "bind-mount paths ready: {} created, {} existed",
            report.created,
            report.existed
        );
        Ok(())
    }

    /// Notes the images of the stack's service containers right before
    /// `up -d`, with the project name and the configuration `up` read.
    /// Without the configuration holo skips the image step; the host checks
    /// already warned.
    fn note_images<'c>(
        &self,
        inspected: Option<&'c (Value, Plan)>,
    ) -> Result<Option<(String, images::Before, &'c Value)>> {
        let Some((config, _)) = inspected else {
            return Ok(None);
        };
        let project = match compose::project_name(config) {
            Ok(project) => project,
            Err(err) => {
                let err = self.interrupt.before_recovery(err)?;
                warn!("not removing replaced images: {err:#}");
                return Ok(None);
            }
        };
        let docker = images::Docker::new(&self.env, self.stack.root(), &self.interrupt);
        let before = images::before(&docker, &project)?;
        Ok(before.map(|before| (project, before, config)))
    }

    /// Phase 1 of the DNS records on `up`, from the configuration and plan
    /// that `prepare_host` read. Without them holo skips DNS completely.
    fn start_dns(
        &self,
        inspected: Option<&(Value, Plan)>,
        overrides: Overrides,
    ) -> Result<Option<Session>> {
        let Some((config, plan)) = inspected.filter(|_| self.dns) else {
            return Ok(None);
        };
        let services = match ingress::services(config) {
            Ok(services) => services,
            Err(err) => {
                let err = self.interrupt.before_recovery(err)?;
                debug!("not managing DNS records: {err:#}");
                return Ok(None);
            }
        };
        let ready = self.interrupt.step(|| {
            dns::gate(
                self.config,
                self.stack,
                self.name,
                plan.routes_on(Net::Direct),
            )
        })?;
        let Some(ready) = ready else {
            return Ok(None);
        };
        Session::start(Start {
            config: self.config,
            stack: self.stack,
            ready,
            kept: self.inspect_every_profile(overrides),
            active: Some(Active {
                plan,
                services: &services,
            }),
            interrupt: self.interrupt.clone(),
        })
    }

    /// Phase 1 of the DNS records on `down`, which only deletes.
    fn dns_for_down(&self) -> Result<Option<Session>> {
        if !self.dns {
            return Ok(None);
        }
        let ready = self
            .interrupt
            .step(|| dns::gate(self.config, self.stack, self.name, false))?;
        let Some(ready) = ready else {
            return Ok(None);
        };
        Session::start(Start {
            config: self.config,
            stack: self.stack,
            ready,
            kept: self.inspect_every_profile(Overrides::NONE),
            active: None,
            interrupt: self.interrupt.clone(),
        })
    }

    /// The resolved configuration with every profile, for which services
    /// are direct. Never logged or printed.
    fn inspect_every_profile(&self, overrides: Overrides) -> Result<Value> {
        let json = self.output(compose::command(
            self.stack,
            ["--profile", "*", "config", "--format", "json"],
            overrides,
        ))?;
        compose::parse_config(&json)
    }

    /// Warns when no running container, on any stack, is labelled as the
    /// controller of `net`. The routes stay wired if the check fails.
    fn check_controller(&self, net: Net) -> Result<()> {
        let kind = net.as_str();
        let filter = format!("label={}={kind}", ingress::CONTROLLER);
        let cmd = Cmd::new(
            "docker",
            [
                "ps",
                "--filter",
                &filter,
                "--filter",
                "status=running",
                "--format",
                "{{.ID}}",
            ],
        );
        match self.output(cmd) {
            Ok(ids) if ids.trim().is_empty() => warn!(
                "found no running container with the label {}={kind}, which serves {kind} \
                 routes; see {kind} controllers in docs/routes.md",
                ingress::CONTROLLER,
            ),
            Ok(_) => debug!("a {kind} controller is running"),
            Err(err) => {
                let err = self.interrupt.before_recovery(err)?;
                warn!(
                    "could not check for a {kind} controller, a running container with the label \
                 {}={kind}: {err:#}",
                    ingress::CONTROLLER
                );
            }
        }
        Ok(())
    }

    /// Validates link networks and network collisions, writes
    /// `.compose.auto.networks.yml`, and writes `.compose.auto.ingress.yml`.
    fn wire_overrides(&self, config: &Value) -> Result<(Wired, Plan)> {
        let net_plan = networks::plan(config)?;
        networks::check_collisions(self.config, self.name, &net_plan.links)?;
        if !self.quiet {
            for warning in &net_plan.warnings {
                warn!("{warning}");
            }
        }
        self.interrupt.check()?;
        if networks::write(self.stack, &net_plan, self.config.docker_network())? {
            let removed = format!("removed {}: no service uses link networks", networks::FILE);
            if self.quiet {
                debug!("{removed}");
            } else {
                note!("{removed}");
            }
        }
        let plan = self.wire_ingress(config)?;
        let wired = Wired {
            overrides: Overrides {
                networks: !net_plan.is_empty(),
                ingress: !plan.is_empty(),
            },
            links: net_plan.links,
            own_ingress: Net::ALL
                .into_iter()
                .filter(|net| plan.uses_own(*net))
                .collect(),
            routes: Net::ALL
                .into_iter()
                .filter(|net| plan.routes_on(*net))
                .collect(),
            controllers: ingress::controller_kinds(config),
        };
        Ok((wired, plan))
    }

    /// The existing managed ingress networks of kind `net`: the per-stack
    /// networks of registered stacks, and the networks whose `holo.stack`
    /// label names a stack that is no longer registered. A network without
    /// that label is in neither list.
    fn discover_kind(&self, net: Net) -> Result<(Vec<String>, Vec<String>)> {
        let kind = net.as_str();
        let managed = format!("label={}=true", labels::MANAGED);
        let ingress_filter = format!("label={}={kind}", networks::INGRESS_LABEL);
        let format = format!("{{{{.Name}}}}\t{{{{.Label \"{}\"}}}}", labels::STACK);
        let output = self.output(Cmd::new(
            "docker",
            [
                "network",
                "ls",
                "--filter",
                &managed,
                "--filter",
                &ingress_filter,
                "--format",
                &format,
            ],
        ));
        let names = match output {
            Ok(names) => names,
            Err(err) => {
                let err = self.interrupt.before_recovery(err)?;
                return Err(err.context(format!(
                    "could not list managed {kind} networks for controller"
                )));
            }
        };
        let stacks = self.config.stacks();
        let rows: Vec<(&str, &str)> = names
            .lines()
            .map(|line| line.split_once('\t').unwrap_or((line, "")))
            .map(|(name, stack)| (name.trim(), stack.trim()))
            .collect();
        let registered = stacks
            .keys()
            .map(|stack| networks::stack_ingress(self.config, stack, net))
            .filter(|expected| rows.iter().any(|(name, _)| name == expected))
            .collect();
        let stale = rows
            .iter()
            .filter(|(_, stack)| !stack.is_empty() && !stacks.contains_key(*stack))
            .map(|(name, _)| (*name).to_owned())
            .collect();
        Ok((registered, stale))
    }

    /// Plans the routes from the resolved configuration, reports them, and
    /// writes the ingress file when there is anything to add.
    fn wire_ingress(&self, config: &Value) -> Result<Plan> {
        let taken: BTreeSet<String> = self.elsewhere.keys().cloned().collect();
        let tunnel_network = networks::stack_ingress(self.config, self.name, Net::Tunnel);
        let direct_network = networks::stack_ingress(self.config, self.name, Net::Direct);
        let settings = Settings {
            domain: self.config.get(Key::PublicDomain),
            lan_ip: self.config.get(Key::LanIp),
            tunnel_network: &tunnel_network,
            direct_network: &direct_network,
            public_group: self
                .config
                .get(Key::DockflarePublicGroup)
                .unwrap_or_default(),
            private_group: self
                .config
                .get(Key::DockflarePrivateGroup)
                .unwrap_or_default(),
            taken: &taken,
        };
        let plan = ingress::plan(config, &settings);
        if !self.quiet {
            report(&plan);
        }
        self.interrupt.check()?;
        if ingress::write(self.stack, &plan)? {
            let removed = format!("removed {}: no service has a route", ingress::FILE);
            if self.quiet {
                debug!("{removed}");
            } else {
                note!("{removed}");
            }
        }
        Ok(plan)
    }

    /// Warns when the stack contains an enabled managed Caddy template file
    /// below version 7, which lacks the egress network needed for Let's Encrypt
    /// once direct networks are `--internal`.
    fn warn_outdated_caddy(&self) {
        if self.quiet {
            return;
        }
        let Ok(services) = self.stack.services() else {
            return;
        };
        for service in services.into_iter().filter(Service::is_enabled) {
            let Ok(Some(found)) = managed::inspect(service.dir()) else {
                continue;
            };
            if found.header.template == Template::Caddy.name()
                && found.header.version < MIN_CADDY_TEMPLATE_VERSION
            {
                warn!(
                    "{}/{}: Caddy template version {} is outdated; version {} adds the egress \
                     network Caddy needs now that direct networks are --internal; move local \
                     edits to compose.local.yml and run `holo update --force`",
                    self.name,
                    service.name(),
                    found.header.version,
                    MIN_CADDY_TEMPLATE_VERSION
                );
            }
        }
    }

    /// Clears stale link-network and ingress overrides on an ordinary failure
    /// and keeps the original error.
    fn clear_overrides_on_error<T>(&self, resolution: Result<T>) -> Result<T> {
        resolution.or_else(|err| {
            let err = self.interrupt.before_recovery(err)?;
            if let Err(remove) = networks::remove(self.stack) {
                warn!("could not remove the old link networks file: {remove:#}");
            }
            if let Err(remove) = ingress::remove(self.stack) {
                warn!("could not remove the old ingress file: {remove:#}");
            }
            Err(err)
        })
    }

    /// Warns about each service that breaks one of holo's conventions. It
    /// reads the configuration once more without interpolation, to tell a
    /// literal from a `${NAME}`; without it, holo skips those checks.
    fn check_conventions(&self, resolved: &Value) -> Result<()> {
        if self.quiet {
            return Ok(());
        }
        let raw = self
            .output(compose::command(
                self.stack,
                ["config", "--no-interpolate", "--format", "json"],
                Overrides::NONE,
            ))
            .and_then(|json| compose::parse_config(&json));
        let raw = match raw {
            Ok(raw) => Some(raw),
            Err(err) => {
                debug!(
                    "not checking literal values: {:#}",
                    self.interrupt.before_recovery(err)?
                );
                None
            }
        };
        let skip = infra::managed_names(self.stack).unwrap_or_else(|err| {
            debug!("not reading the managed template files: {err:#}");
            BTreeSet::new()
        });
        let ids = self.config.get(Key::Uid).zip(self.config.get(Key::Gid));
        let host = conventions::Host {
            data_dir: self.config.data_dir(),
            root: self.stack.root().to_owned(),
            timezone: self.config.get(Key::Timezone).map(str::to_owned),
            ids: ids.map(|(uid, gid)| format!("{uid}:{gid}")),
            folders: self
                .stack
                .services()
                .map_or_default(|services| services.iter().map(|s| s.name().to_owned()).collect()),
        };
        for warning in conventions::check(resolved, raw.as_ref(), &skip, &host) {
            warn!("{warning}");
        }
        Ok(())
    }

    /// The resolved configuration. It may contain secrets, so it is never
    /// logged or printed.
    fn inspect(&self, overrides: Overrides) -> Result<Value> {
        let json = self.output(
            compose::command(self.stack, ["config", "--format", "json"], overrides)
                .own_group(self.quiet),
        )?;
        compose::parse_config(&json)
    }

    /// Logs in to GHCR with credentials from the environment, `holo env`, or
    /// the stack's parsed `.env`, in that order, when the resolved `config`
    /// needs it. Without `config` holo cannot tell, so it logs in whenever
    /// a token is set.
    fn login(&self, dotenv: &HashMap<String, String>, config: Option<&Value>) -> Result<()> {
        if !config.is_none_or(ghcr::needed) {
            note!("no image from ghcr.io; skipping GHCR login");
            return Ok(());
        }
        let vars = |key: &str| {
            std::env::var(key)
                .ok()
                .filter(|value| !value.is_empty())
                .or_else(|| self.exported(key))
        };
        let current_user = || {
            let user = self.output(Cmd::new("id", ["-un"])).ok()?;
            Some(user.trim().to_owned())
        };

        let credentials = self
            .interrupt
            .step(|| Credentials::resolve(dotenv, vars, current_user))??;
        let Some(credentials) = credentials else {
            note!("GHCR_TOKEN not set; skipping GHCR login");
            return Ok(());
        };

        step!(
            "logging in to ghcr.io as {}",
            holo_config::mask(credentials.user())
        );
        self.run(credentials.login_command())
    }

    /// The value holo passes to child processes as `name`, if any.
    fn exported(&self, name: &str) -> Option<String> {
        self.env
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
    }

    fn compose<'s>(
        &self,
        args: impl IntoIterator<Item = &'s str>,
        overrides: Overrides,
    ) -> Result<()> {
        self.run(compose::command(self.stack, args, overrides))
    }

    fn run(&self, cmd: Cmd) -> Result<()> {
        cmd.interrupt(&self.interrupt)
            .envs(&self.env)
            .run(self.stack.root())
    }

    fn output(&self, cmd: Cmd) -> Result<String> {
        cmd.interrupt(&self.interrupt)
            .envs(&self.env)
            .output(self.stack.root())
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

/// Parses `docker ps -a --format '{{.Names}}\t{{.Networks}}'` output into the
/// name and network list of each container.
fn controller_rows(ps_output: &str) -> impl Iterator<Item = (&str, &str)> {
    ps_output.lines().filter_map(|line| {
        let (name, nets) = line.split_once('\t').unwrap_or((line, ""));
        let name = name.trim();
        (!name.is_empty()).then(|| (name, nets.trim()))
    })
}

/// The names of containers that can and should be attached to `network`.
fn controllers_to_attach<'a>(ps_output: &'a str, network: &str) -> Vec<&'a str> {
    controller_rows(ps_output)
        .filter(|(_, nets)| !is_unattachable_mode(nets) && !nets.split(',').any(|n| n == network))
        .map(|(name, _)| name)
        .collect()
}

/// The names of containers that are on `network`.
fn controllers_on<'a>(ps_output: &'a str, network: &str) -> Vec<&'a str> {
    controller_rows(ps_output)
        .filter(|(_, nets)| nets.split(',').any(|n| n == network))
        .map(|(name, _)| name)
        .collect()
}

/// Host and none mode list only that network. A container that shares
/// another one's namespace (`container:` or `service:` mode) lists no
/// network; the `container:` prefix covers a Docker that prints the mode.
fn is_unattachable_mode(nets: &str) -> bool {
    nets.is_empty() || nets == "host" || nets == "none" || nets.starts_with("container:")
}

fn run_with_profile_fallback(
    args: &[&str],
    run: impl Fn(&[&str]) -> Result<String>,
    before_fallback: impl FnOnce(anyhow::Error) -> Result<()>,
) -> Result<String> {
    let every: Vec<&str> = ["--profile", "*"].iter().chain(args).copied().collect();
    run(&every).or_else(|err| {
        before_fallback(err)?;
        run(args)
    })
}

/// Logs each route, each problem, and a missing domain once.
fn report(plan: &Plan) {
    for route in plan.routes() {
        note!(
            "{} route for {}: {} ({})",
            route.kind.net().as_str(),
            route.service,
            route.hostname,
            route.kind.as_str()
        );
    }
    for warning in &plan.warnings {
        warn!("{warning}");
    }
    if plan.needs_domain {
        note!("public_domain is not set; skipping routes");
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
