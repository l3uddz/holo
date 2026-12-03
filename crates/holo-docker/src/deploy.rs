//! `up`, `down` and `config`: the steps that run `docker` against a stack.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

use anyhow::{Result, anyhow};
use holo_config::{Config, Key};
use holo_log::{done, note, step};
use serde_json::Value;
use tracing::{debug, warn};

use crate::compose::{self, IngressFile};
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
use crate::interrupt::{self, Interrupted};
use crate::labels;
use crate::mounts;
use crate::project;
use crate::socket;
use crate::stack::{LOCAL_FILE, Stack};
use crate::stacks;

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
    data_dir: PathBuf,
    network: String,
    ingress: IngressPrefs,
    /// Service names that another registered stack also uses, each with
    /// the name of that stack.
    elsewhere: BTreeMap<String, String>,
    /// Names of the variables stored with `holo env`.
    variables: Vec<String>,
}

/// What the ingress file wires, as far as `up` needs to know.
#[derive(Debug, Default)]
struct Wired {
    file: IngressFile,
    /// The networks services join under their own key, so `up` must create
    /// them.
    networks: Vec<Net>,
    /// The networks with at least one wired route, whose controller `up`
    /// checks for.
    routes: Vec<Net>,
}

/// What `prepare_host` found: the wiring, and the configuration with its
/// plan when it could read them. `None` means that holo knows nothing of
/// the stack's routes, which is not the same as a stack without routes.
struct Prepared {
    wired: Wired,
    inspected: Option<(Value, Plan)>,
}

/// The preferences routes depend on.
struct IngressPrefs {
    domain: Option<String>,
    lan_ip: Option<String>,
    tunnel_network: String,
    direct_network: String,
    public_group: String,
    private_group: String,
}

impl IngressPrefs {
    /// The name of `net`, from its preference.
    fn network(&self, net: Net) -> &str {
        match net {
            Net::Tunnel => &self.tunnel_network,
            Net::Direct => &self.direct_network,
        }
    }

    fn new(config: &Config) -> Self {
        let get = |key| config.get(key).map(str::to_owned);
        Self {
            domain: get(Key::PublicDomain),
            lan_ip: get(Key::LanIp),
            tunnel_network: get(Key::TunnelNetwork).unwrap_or_default(),
            direct_network: get(Key::DirectNetwork).unwrap_or_default(),
            public_group: get(Key::DockflarePublicGroup).unwrap_or_default(),
            private_group: get(Key::DockflarePrivateGroup).unwrap_or_default(),
        }
    }
}

impl<'a> Deployment<'a> {
    /// The deployment of `stack`, registered as `name`.
    pub(crate) fn new(name: &'a str, stack: &'a Stack, config: &'a Config) -> Self {
        let mut env = config.exports();
        // The preference, or its environment override, wins over detection.
        if config.get(Key::DockerGid).is_none() {
            env.extend(
                socket::docker_gid(&env, stack.root())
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
            data_dir: config.data_dir(),
            network: config.docker_network().to_owned(),
            ingress: IngressPrefs::new(config),
            elsewhere: stacks::services_elsewhere(config, Some(stack.root())),
            variables: config.variable_names().map(str::to_owned).collect(),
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
            .variables
            .iter()
            .filter(|name| dotenv.contains_key(*name))
        {
            let source = if in_environment(name) {
                "holo's environment"
            } else {
                "holo env"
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
        if self.variables.is_empty() {
            return;
        }
        match dotenv::read(&self.env_file()) {
            Ok(values) => self.warn_about_env_conflicts(&values),
            Err(err) => warn!("not checking .env for variables that holo env also sets: {err:#}"),
        }
    }

    /// Warns about service names that another registered stack also uses:
    /// stacks share their networks, so such names resolve to both.
    fn warn_about_duplicates(&self) -> Result<()> {
        for service in self.stack.services()? {
            if let Some(other) = self.elsewhere.get(service.name()) {
                warn!(
                    "service {} also exists in the registered stack {other}; stacks share \
                     docker_network, tunnel_network and direct_network, so give each service a \
                     unique name",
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
        interrupt::check()?;
        // A service folder holo can't check would drop out of the Compose
        // file, and `--remove-orphans` would remove its containers.
        self.stack.services_checked()?;
        self.warn_about_duplicates()?;
        let dotenv = dotenv::read(&self.env_file())?;
        self.warn_about_env_conflicts(&dotenv);
        let before = self.generated_files()?;
        let changing = Cell::new(false);
        Self::keep_files_on_interrupt(&before, &changing, || {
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
        self.ensure_networks(&prepared.wired.networks)?;
        let mut records = self.start_dns(prepared.inspected.as_ref(), prepared.wired.file)?;
        self.login(
            dotenv,
            prepared.inspected.as_ref().map(|(config, _)| config),
        )?;

        step!("pulling images");
        self.run(
            compose::command(self.stack, ["pull"], prepared.wired.file)
                .hide_lines(exec::is_layer_progress),
        )?;
        if let Some(records) = records.as_mut() {
            records.run(Phase::BeforeStart)?;
        }

        let images = self.note_images(prepared.inspected.as_ref())?;

        step!("starting containers");
        changing.set(true);
        self.compose(["up", "-d", "--remove-orphans"], prepared.wired.file)?;
        for net in prepared.wired.routes {
            self.check_controller(net)?;
        }
        if let Some(records) = records.as_mut() {
            records.run(Phase::AfterStart)?;
        }

        if let Some((project, before, config)) = images {
            let docker = images::Docker::new(&self.env, self.stack.root());
            images::remove_replaced(&docker, &project, &before, config)?;
        }

        interrupt::check()?;
        done!("stack is up");
        Ok(())
    }

    /// Generates the Compose file and removes the stack's containers. The
    /// network is kept, since other stacks may use it. The files only let
    /// Compose find the stack's containers, so the generate line is a debug
    /// line here.
    pub(crate) fn down(&self) -> Result<()> {
        let before = self.generated_files()?;
        let changing = Cell::new(false);
        Self::keep_files_on_interrupt(&before, &changing, || self.stop(&before, &changing))
    }

    fn stop(&self, before: &Snapshot, changing: &Cell<bool>) -> Result<()> {
        let generated = self.generate(false)?;
        self.check_project_on_down(before)?;
        self.note_removed(&generated);
        let records = self.dns_for_down()?;

        step!("stopping containers");
        changing.set(true);
        // Keep the old file through Compose in case this run is interrupted.
        let down = self.compose(["down", "--remove-orphans"], IngressFile::Omit);
        if down.as_ref().is_err_and(anyhow::Error::is::<Interrupted>) {
            return down;
        }
        // Preserve the existing removal on ordinary Compose failures.
        interrupt::check()?;
        down.and(ingress::remove(self.stack))?;
        if let Some(mut records) = records {
            records.run(Phase::AfterStart)?;
        }

        interrupt::check()?;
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
        let current = [compose::AUTO_FILE, labels::FILE, ingress::FILE].map(|file| root.join(file));
        let legacy = self.legacy_files()?.into_iter().map(|(path, _, _)| path);
        Ok(current.into_iter().chain(legacy))
    }

    /// A stack interrupted after publication gets its old files back, as
    /// long as Compose has not started to change its containers: once
    /// `changing` is set, the new files describe what Docker runs, so they
    /// stay.
    fn keep_files_on_interrupt(
        before: &Snapshot,
        changing: &Cell<bool>,
        action: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        interrupt::check().map_err(|err| put_back(before, err))?;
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
        interrupt::check().map_err(put_back_unchanged).and(result)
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
            let err = interrupt::before_recovery(err)?;
            Err(put_back(before, err))
        })
    }

    /// The project folder check of `down`. A missing `env_file` fails
    /// `config` but not `down`, so a failed read is tried again without
    /// env files. Without the project name it only warns: `docker compose
    /// down` then shows Compose's own error.
    fn check_project_on_down(&self, before: &Snapshot) -> Result<()> {
        let first = match self
            .inspect(IngressFile::Omit)
            .and_then(|config| compose::project_name(&config))
        {
            Ok(project) => return self.check_project_keeping(&project, before),
            Err(err) => interrupt::before_recovery(err)?,
        };
        match self.project_without_env_files() {
            Ok(project) => self.check_project_keeping(&project, before),
            Err(err) => {
                let err = interrupt::before_recovery(err)?;
                debug!("reading the project name without env files failed: {err:#}");
                warn!("not checking the folders of the stack's Compose project: {first:#}");
                Ok(())
            }
        }
    }

    /// The project name as Compose reads it without the services'
    /// `env_file`s. The output may hold secrets, so it is never shown.
    fn project_without_env_files(&self) -> Result<String> {
        let json = compose::command(
            self.stack,
            ["config", "--no-env-resolution", "--format", "json"],
            IngressFile::Omit,
        )
        .own_group(self.quiet)
        .envs(&self.env)
        .output(self.stack.root())?;
        compose::project_name(&compose::parse_config(&json)?)
    }

    /// The configuration of the stack's services as Compose resolves them,
    /// including every profile when possible. It resolves from a temporary
    /// auto file, without the labels and ingress files. It may hold secrets,
    /// so it is never shown.
    pub(crate) fn resolved_for_backup(&self) -> Result<Value> {
        let (staged, _) = compose::stage_as(self.stack, &self.network, compose::VIEW_AUTO_FILE)?;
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
        interrupt::check()?;
        self.stack.services_checked()?;
        self.warn_about_duplicates()?;
        self.check_env_file();
        if !interrupt::active() {
            return self.validate();
        }
        // A directory at a generated path cannot be replaced. Let the
        // publication step report that error, as it does without a snapshot.
        let before = self.snapshot(self.generated_paths()?.filter(|path| !path.is_dir()))?;
        Self::keep_files_on_interrupt(&before, &Cell::new(false), || self.validate())
    }

    fn validate(&self) -> Result<()> {
        self.generate(true)?;

        step!("validating configuration");
        let resolved = self.clear_ingress_on_error(
            self.compose(["config", "--quiet"], IngressFile::Omit)
                .and_then(|()| self.inspect(IngressFile::Omit))
                .and_then(|resolved| {
                    compose::check_default_network(&resolved)?;
                    Ok(resolved)
                }),
        )?;
        self.check_conventions(&resolved)?;
        if !self.wire_ingress(&resolved)?.is_empty() {
            step!("validating configuration with routes");
            self.compose(["config", "--quiet"], IngressFile::Include)?;
        }

        interrupt::check()?;
        done!("configuration is valid");
        Ok(())
    }

    /// Writes the generated files, removes the former ones, and returns the
    /// generate line and what it removed. With `announce`, it logs both at
    /// once; otherwise the line as a debug line, and the caller may
    /// [`Self::announce`] them later.
    fn generate(&self, announce: bool) -> Result<Generated> {
        interrupt::check()?;
        let (auto, included) = compose::stage(self.stack, &self.network)?;
        let targets = self.services_to_label()?;
        let before_labels = Snapshot::take([self.stack.root().join(labels::FILE)])?;
        self.publish_generated_files(auto, &targets, &before_labels)?;
        debug!("labelled {} service(s)", targets.len());
        let summary = format!(
            "generated {} for network {} with {} service(s)",
            compose::AUTO_FILE,
            self.network,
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
        interrupt::check()?;
        // Publish labels first so labels for removed services are gone before
        // the auto file drops those services. Check for signals only after
        // both updates so the first signal cannot split the pair.
        labels::write(self.stack, targets)?;
        auto.publish().map_err(|err| put_back(before_labels, err))?;
        interrupt::check()
    }

    /// An ordinary listing failure is treated as empty so holo removes stale labels.
    fn services_to_label(&self) -> Result<Vec<labels::Target>> {
        self.label_targets().or_else(|err| {
            let err = interrupt::before_recovery(err)?;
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
            compose::command_for_listing(self.stack, args.iter().copied())
                .own_group(self.quiet)
                .envs(&self.env)
                .output(self.stack.root())
        };
        run_with_profile_fallback(args, run, |err| {
            let err = interrupt::before_recovery(err)?;
            debug!("listing services of every profile failed ({err:#}); listing active ones");
            Ok(())
        })
    }

    /// Creates `docker_network`, then each network of `nets`, unless a
    /// network with exactly that name exists, and each name only once.
    /// Listing names (rather than inspecting) tells "missing" apart from
    /// Docker being unreachable, which is an error, and never matches by ID
    /// prefix.
    fn ensure_networks(&self, nets: &[Net]) -> Result<()> {
        let names = Cmd::new("docker", ["network", "ls", "--format", "{{.Name}}"])
            .envs(&self.env)
            .output(self.stack.root())?;
        let existing: BTreeSet<&str> = names.lines().collect();

        let mut wanted = vec![self.network.as_str()];
        for net in nets {
            let name = self.ingress.network(*net);
            if !wanted.contains(&name) {
                wanted.push(name);
            }
        }
        for network in wanted {
            if existing.contains(network) {
                debug!("docker network {network} exists");
                continue;
            }
            step!("creating docker network {network}");
            let label = format!("{}=true", labels::MANAGED);
            self.run(Cmd::new(
                "docker",
                ["network", "create", "--label", &label, network],
            ))?;
        }
        Ok(())
    }

    /// Checks the project's folders and the resolved configuration, writes
    /// the tunnel routes, and creates missing bind-mount sources inside the
    /// data directory. Returns what the ingress file wires. If the
    /// configuration cannot be inspected, or names no project, this only
    /// warns, so a stack without bind mounts still deploys, without routes;
    /// another folder in the project, a conflicting network or a path that
    /// cannot be created is an error.
    ///
    /// It logs the generate line of `generated` only once the project check
    /// passes or is skipped, since a refusal puts the files back.
    fn prepare_host(&self, before: &Snapshot, generated: &Generated) -> Result<Prepared> {
        let read = self.inspect(IngressFile::Omit).and_then(|config| {
            let project = compose::project_name(&config)?;
            Ok((config, project))
        });
        let (config, project) = match read {
            Ok(read) => read,
            Err(err) => {
                let err = interrupt::before_recovery(err)?;
                self.announce(generated);
                warn!(
                    "skipping host checks: {err:#}; run `holo docker config {}` for details",
                    self.name
                );
                ingress::remove(self.stack)?;
                return Ok(Prepared {
                    wired: Wired::default(),
                    inspected: None,
                });
            }
        };
        self.check_project_keeping(&project, before)?;
        self.announce(generated);
        self.clear_ingress_on_error(compose::check_default_network(&config))?;
        let plan = self.wire_ingress(&config)?;
        let wired = Wired {
            file: if plan.is_empty() {
                IngressFile::Omit
            } else {
                IngressFile::Include
            },
            networks: Net::ALL.into_iter().filter(|net| plan.uses(*net)).collect(),
            routes: Net::ALL
                .into_iter()
                .filter(|net| plan.routes_on(*net))
                .collect(),
        };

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
        let data_dir = self.data_dir.display();
        let sources = mounts::bind_sources(config, &self.data_dir);
        if sources.is_empty() {
            note!("no bind-mount paths under {data_dir}");
            return Ok(());
        }
        step!("ensuring bind-mount paths under {data_dir} exist");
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
                let err = interrupt::before_recovery(err)?;
                warn!("not removing replaced images: {err:#}");
                return Ok(None);
            }
        };
        let docker = images::Docker::new(&self.env, self.stack.root());
        let before = images::before(&docker, &project)?;
        Ok(before.map(|before| (project, before, config)))
    }

    /// Phase 1 of the DNS records on `up`, from the configuration and plan
    /// that `prepare_host` read. Without them holo skips DNS completely.
    fn start_dns(
        &self,
        inspected: Option<&(Value, Plan)>,
        ingress_file: IngressFile,
    ) -> Result<Option<Session>> {
        let Some((config, plan)) = inspected.filter(|_| self.dns) else {
            return Ok(None);
        };
        let services = match ingress::services(config) {
            Ok(services) => services,
            Err(err) => {
                let err = interrupt::before_recovery(err)?;
                debug!("not managing DNS records: {err:#}");
                return Ok(None);
            }
        };
        let ready = interrupt::step(|| {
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
            kept: self.inspect_every_profile(ingress_file),
            active: Some(Active {
                plan,
                services: &services,
            }),
        })
    }

    /// Phase 1 of the DNS records on `down`, which only deletes.
    fn dns_for_down(&self) -> Result<Option<Session>> {
        if !self.dns {
            return Ok(None);
        }
        let ready = interrupt::step(|| dns::gate(self.config, self.stack, self.name, false))?;
        let Some(ready) = ready else {
            return Ok(None);
        };
        Session::start(Start {
            config: self.config,
            stack: self.stack,
            ready,
            kept: self.inspect_every_profile(IngressFile::Omit),
            active: None,
        })
    }

    /// The resolved configuration with every profile, for which services
    /// are direct. Never logged or printed.
    fn inspect_every_profile(&self, ingress_file: IngressFile) -> Result<Value> {
        let json = compose::command(
            self.stack,
            ["--profile", "*", "config", "--format", "json"],
            ingress_file,
        )
        .envs(&self.env)
        .output(self.stack.root())?;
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
        match cmd.envs(&self.env).output(self.stack.root()) {
            Ok(ids) if ids.trim().is_empty() => warn!(
                "found no running container with the label {}={kind}, which serves {kind} \
                 routes; see {kind} controllers in docs/routes.md",
                ingress::CONTROLLER,
            ),
            Ok(_) => debug!("a {kind} controller is running"),
            Err(err) => {
                let err = interrupt::before_recovery(err)?;
                warn!(
                    "could not check for a {kind} controller, a running container with the label \
                 {}={kind}: {err:#}",
                    ingress::CONTROLLER
                );
            }
        }
        Ok(())
    }

    /// Plans the tunnel routes from the resolved configuration, reports
    /// them, and writes the ingress file when there is anything to add.
    fn wire_ingress(&self, config: &Value) -> Result<Plan> {
        let prefs = &self.ingress;
        let taken: BTreeSet<String> = self.elsewhere.keys().cloned().collect();
        let settings = Settings {
            domain: prefs.domain.as_deref(),
            lan_ip: prefs.lan_ip.as_deref(),
            docker_network: &self.network,
            tunnel_network: &prefs.tunnel_network,
            direct_network: &prefs.direct_network,
            public_group: &prefs.public_group,
            private_group: &prefs.private_group,
            taken: &taken,
        };
        let plan = ingress::plan(config, &settings);
        if !self.quiet {
            report(&plan);
        }
        interrupt::check()?;
        if ingress::write(self.stack, &plan, &settings)? {
            let removed = format!("removed {}: no service has a route", ingress::FILE);
            if self.quiet {
                debug!("{removed}");
            } else {
                note!("{removed}");
            }
        }
        Ok(plan)
    }

    /// Clears stale ingress on an ordinary failure and keeps the resolution error.
    fn clear_ingress_on_error<T>(&self, resolution: Result<T>) -> Result<T> {
        resolution.or_else(|err| {
            let err = interrupt::before_recovery(err)?;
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
        let raw = compose::command(
            self.stack,
            ["config", "--no-interpolate", "--format", "json"],
            IngressFile::Omit,
        )
        .envs(&self.env)
        .output(self.stack.root())
        .and_then(|json| compose::parse_config(&json));
        let raw = match raw {
            Ok(raw) => Some(raw),
            Err(err) => {
                debug!(
                    "not checking literal values: {:#}",
                    interrupt::before_recovery(err)?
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
            data_dir: self.data_dir.clone(),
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
    fn inspect(&self, ingress_file: IngressFile) -> Result<Value> {
        let json = compose::command(self.stack, ["config", "--format", "json"], ingress_file)
            .own_group(self.quiet)
            .envs(&self.env)
            .output(self.stack.root())?;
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
            let user = Cmd::new("id", ["-un"]).output(self.stack.root()).ok()?;
            Some(user.trim().to_owned())
        };

        let credentials = interrupt::step(|| Credentials::resolve(dotenv, vars, current_user))??;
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
        ingress_file: IngressFile,
    ) -> Result<()> {
        self.run(compose::command(self.stack, args, ingress_file))
    }

    fn run(&self, cmd: Cmd) -> Result<()> {
        cmd.envs(&self.env).run(self.stack.root())
    }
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

/// Whether holo's own environment sets `name` to a non-empty value.
fn in_environment(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| !value.is_empty())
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
