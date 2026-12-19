//! Pre-deploy checks and warnings: `.env` conflicts, duplicate services,
//! project ownership, conventions, and outdated Caddy templates.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

use anyhow::Result;
use holo_config::{Key, Source};
use holo_templates::infra;
use holo_templates::managed;
use holo_templates::scaffold::Template;
use serde_json::Value;
use tracing::{debug, warn};

use super::{Deployment, put_back};
use crate::compose::{self, Overrides};
use crate::conventions;
use crate::dotenv;
use crate::files::Snapshot;
use crate::project;
use crate::stack::Service;

/// Minimum Caddy template version that includes `<name>_egress` so Caddy keeps
/// outbound Let's Encrypt access now that direct networks are `--internal`.
const MIN_CADDY_TEMPLATE_VERSION: u32 = 7;

impl Deployment<'_> {
    pub(super) fn env_file(&self) -> PathBuf {
        self.stack.root().join(".env")
    }

    /// Warns about each stored variable that the stack's `.env` also sets,
    /// naming the source `docker compose` uses. Never logs a value.
    pub(super) fn warn_about_env_conflicts(&self, dotenv: &HashMap<String, String>) {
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
    pub(super) fn check_env_file(&self) {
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
    pub(super) fn warn_about_duplicates(&self) -> Result<()> {
        let elsewhere = self.elsewhere();
        for service in self.stack.services()? {
            if let Some(other) = elsewhere.get(service.name()) {
                warn!(
                    "service {} also exists in the registered stack {other}; service names must \
                     be unique across registered stacks",
                    service.name()
                );
            }
        }
        Ok(())
    }

    /// Fails when containers of another folder use the Compose project
    /// `project`, so that Compose never removes or stops them.
    pub(crate) fn check_project(&self, project: &str) -> Result<()> {
        project::check(
            self.docker_env(),
            self.stack.root(),
            self.name,
            project,
            self.config.stacks(),
            &self.interrupt,
        )
    }

    /// Like `check_project`, but puts back the generated files `before`
    /// when it refuses, so a refused command leaves the stack as it was.
    pub(super) fn check_project_keeping(&self, project: &str, before: &Snapshot) -> Result<()> {
        self.check_project(project).or_else(|err| {
            let err = self.interrupt.before_recovery(err)?;
            Err(put_back(before, err))
        })
    }

    /// The project folder check of `down`. A missing `env_file` fails
    /// `config` but not `down`, so a failed read is tried again without
    /// env files. Without the project name it only warns: `docker compose
    /// down` then shows Compose's own error.
    pub(super) fn check_project_on_down(&self, before: &Snapshot) -> Result<()> {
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
        let json = self.output(compose::command(
            self.stack,
            ["config", "--no-env-resolution", "--format", "json"],
            Overrides::NONE,
        ))?;
        compose::project_name(&compose::parse_config(&json)?)
    }

    /// Warns when the stack contains an enabled managed Caddy template file
    /// below version 7, which lacks the egress network needed for Let's Encrypt
    /// once direct networks are `--internal`.
    pub(super) fn warn_outdated_caddy(&self) {
        let Ok(services) = self.stack.services() else {
            return;
        };
        for service in services.into_iter().filter(Service::is_enabled) {
            let Ok(Some(found)) = managed::inspect(service.dir()) else {
                continue;
            };
            if let Some((Template::Caddy, version)) = found.header.built_in()
                && version < MIN_CADDY_TEMPLATE_VERSION
            {
                warn!(
                    "{}/{}: Caddy template version {} is outdated; version {} adds the egress \
                     network Caddy needs now that direct networks are --internal; move local \
                     edits to compose.local.yml and run `holo update --force`",
                    self.name,
                    service.name(),
                    version,
                    MIN_CADDY_TEMPLATE_VERSION
                );
            }
        }
    }

    /// Without interpolation Compose also keeps network keys used only
    /// by inactive profiles. Never log this configuration.
    pub(super) fn raw_config(&self) -> Result<Option<Value>> {
        let raw = self
            .output_docker(compose::command(
                self.stack,
                ["config", "--no-interpolate", "--format", "json"],
                Overrides::NONE,
            ))
            .and_then(|json| compose::parse_config(&json));
        match raw {
            Ok(raw) => Ok(Some(raw)),
            Err(err) => {
                debug!(
                    "cannot read the configuration without interpolation: {:#}",
                    self.interrupt.before_recovery(err)?
                );
                Ok(None)
            }
        }
    }

    /// Use the raw configuration, when available, to tell a literal from a `${NAME}`.
    pub(super) fn check_conventions(&self, resolved: &Value, raw: Option<&Value>) {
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
        for warning in conventions::check(resolved, raw, &skip, &host) {
            warn!("{warning}");
        }
    }
}
