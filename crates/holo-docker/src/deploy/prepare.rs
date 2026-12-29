//! Host preparation: networks, controllers, bind mounts, routes, DNS, images,
//! and GHCR login.

use std::collections::{BTreeSet, HashMap};

use anyhow::Result;
use holo_config::Key;
use holo_log::{done, note, step};
use serde_json::Value;
use tracing::{debug, warn};

use super::stage::Generated;
use super::{Deployment, Prepared, Wired};
use crate::compose::{self, Overrides};
use crate::controllers::Controllers;
use crate::dns::{self, Active, Session, Start};
use crate::exec::Cmd;
use crate::files::Snapshot;
use crate::ghcr::{self, Credentials};
use crate::images;
use crate::ingress::{self, Net, Plan, Settings};
use crate::labels;
use crate::mounts;
use crate::networks;
use crate::nocow;

impl Deployment<'_> {
    /// Creates this stack's default network, each link network from
    /// `.compose.auto.networks.yml`, and each of this stack's own per-stack
    /// ingress networks, unless a network with that exact name exists.
    /// Never creates another stack's discovered network.
    pub(super) fn ensure_networks(&self, wired: &Wired, project: Option<&str>) -> Result<()> {
        let names = self.output_docker(Cmd::new(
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
        match self.run_docker(Cmd::new("docker", args)) {
            Ok(()) => Ok(()),
            Err(err) => self.recover_concurrent_network_create(network, err),
        }
    }

    pub(super) fn recover_concurrent_network_create(
        &self,
        network: &str,
        err: anyhow::Error,
    ) -> Result<()> {
        let err = self.interrupt.before_recovery(err)?;
        match self.network_exists(network) {
            Ok(true) => {
                debug!("docker network {network} already created by another deploy");
                Ok(())
            }
            Ok(false) => Err(err),
            Err(ls_err) => {
                let _ = self.interrupt.before_recovery(ls_err)?;
                Err(err)
            }
        }
    }

    fn network_exists(&self, network: &str) -> Result<bool> {
        let names = self.output_docker(Cmd::new(
            "docker",
            ["network", "ls", "--format", "{{.Name}}"],
        ))?;
        Ok(names.lines().any(|name| name == network))
    }

    pub(super) fn controllers(&self) -> Controllers<'_> {
        Controllers::new(
            self.config,
            self.name,
            self.docker_env(),
            self.stack.root(),
            &self.interrupt,
        )
    }

    /// Checks the project's folders and the resolved configuration, writes
    /// the link networks and routes, and creates missing bind-mount sources
    /// inside the data directory. Returns what the override files wire.
    ///
    /// It logs the generate line of `generated` only once the project check
    /// passes or is skipped, since a refusal puts the files back.
    pub(super) fn prepare_host(
        &self,
        before: &Snapshot,
        generated: &Generated,
    ) -> Result<Prepared> {
        let read = self.inspect(Overrides::NONE).and_then(|config| {
            let project = compose::project_name(&config)?;
            Ok((config, project))
        });
        let (config, project) = match read {
            Ok(read) => read,
            Err(err) => {
                let err = self.interrupt.before_recovery(err)?;
                generated.announce();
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
        generated.announce();
        self.clear_overrides_on_error(compose::check_default_network(&config))?;
        let nocow_plan = self.clear_overrides_on_error(nocow::validate(self.config, &config))?;
        let raw = self.raw_config()?;
        let (wired, plan) =
            self.clear_overrides_on_error(self.wire_overrides(&config, raw.as_ref()))?;
        self.warn_outdated_caddy();
        self.check_conventions(&config, raw.as_ref());
        self.bind_mounts(&config)?;
        nocow::prepare(
            self.config,
            self.name,
            self.stack,
            &nocow_plan.targets,
            &self.interrupt,
        )?;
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
    pub(super) fn note_images<'c>(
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
        let docker = images::Docker::new(self.docker_env(), self.stack.root(), &self.interrupt);
        let before = images::before(&docker, &project)?;
        Ok(before.map(|before| (project, before, config)))
    }

    /// Phase 1 of the DNS records on `up`, from the configuration and plan
    /// that `prepare_host` read. Without them holo skips DNS completely.
    pub(super) fn start_dns(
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
    pub(super) fn dns_for_down(&self) -> Result<Option<Session>> {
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

    /// Validates link networks and network collisions, writes
    /// `.compose.auto.networks.yml`, and writes `.compose.auto.ingress.yml`.
    pub(super) fn wire_overrides(
        &self,
        config: &Value,
        raw: Option<&Value>,
    ) -> Result<(Wired, Plan)> {
        let net_plan = networks::plan(config, raw)?;
        networks::check_collisions(self.config, self.name, &net_plan.links)?;
        for warning in &net_plan.warnings {
            warn!("{warning}");
        }
        self.interrupt.check()?;
        if networks::write(self.stack, &net_plan, self.config.docker_network())? {
            note!("removed {}: no service uses link networks", networks::FILE);
        }
        let plan = self.wire_ingress(config, raw)?;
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

    /// Plans the routes from the resolved configuration, reports them, and
    /// writes the ingress file when there is anything to add.
    fn wire_ingress(&self, config: &Value, raw: Option<&Value>) -> Result<Plan> {
        let taken: BTreeSet<String> = self.elsewhere().keys().cloned().collect();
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
        let plan = ingress::plan(config, raw, &settings)?;
        report(&plan);
        self.interrupt.check()?;
        if ingress::write(self.stack, &plan)? {
            note!("removed {}: no service has a route", ingress::FILE);
        }
        Ok(plan)
    }

    /// Clears stale link-network and ingress overrides on an ordinary failure
    /// and keeps the original error.
    pub(super) fn clear_overrides_on_error<T>(&self, resolution: Result<T>) -> Result<T> {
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

    /// Logs in to GHCR with credentials from the environment, `holo env`, or
    /// the stack's parsed `.env`, in that order, when the resolved `config`
    /// needs it. Without `config` holo cannot tell, so it logs in whenever
    /// a token is set.
    pub(super) fn login(
        &self,
        dotenv: &HashMap<String, String>,
        config: Option<&Value>,
    ) -> Result<()> {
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
            let user = Cmd::new("id", ["-un"])
                .interrupt(&self.interrupt)
                .output(self.stack.root())
                .map_err(|err| debug!("could not determine current user with `id -un`: {err:#}"))
                .ok()?;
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
        self.run_docker(credentials.login_command())
    }

    /// The value holo exports for Compose as `name`, if any.
    fn exported(&self, name: &str) -> Option<String> {
        self.env()
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
    }
}

/// Logs each route, each problem, and a missing domain once.
fn report(plan: &Plan) {
    for route in plan.routes() {
        note!(
            "{} route for {}: {} ({})",
            Net::for_kind(route.kind).as_str(),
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
