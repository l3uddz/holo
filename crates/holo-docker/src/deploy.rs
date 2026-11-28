//! `up`, `down` and `config`: the steps that run `docker` against a stack.

use std::path::PathBuf;

use anyhow::Result;
use holo_config::Config;
use serde_json::Value;
use tracing::{debug, info, warn};

use crate::compose;
use crate::exec::Cmd;
use crate::ghcr::Credentials;
use crate::labels;
use crate::mounts;
use crate::stack::{LOCAL_FILE, Stack};

/// A stack together with the preferences `docker` runs with.
pub(crate) struct Deployment<'a> {
    stack: &'a Stack,
    env: Vec<(String, String)>,
    data_dir: PathBuf,
    network: String,
}

impl<'a> Deployment<'a> {
    pub(crate) fn new(stack: &'a Stack, config: &Config) -> Self {
        Self {
            stack,
            env: config.exports(),
            data_dir: config.data_dir(),
            network: config.docker_network().to_owned(),
        }
    }

    /// Generates the Compose file, prepares the host, then pulls, starts and
    /// prunes.
    pub(crate) fn up(&self) -> Result<()> {
        self.generate()?;
        self.prepare_host()?;
        self.ensure_network()?;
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

    /// Generates the Compose file and removes the stack's containers. The
    /// network is kept, since other stacks may use it.
    pub(crate) fn down(&self) -> Result<()> {
        self.generate()?;

        info!("stopping containers");
        self.compose(["down", "--remove-orphans"])?;

        info!("stack is down");
        Ok(())
    }

    /// Generates the Compose file and validates the combined configuration.
    pub(crate) fn config(&self) -> Result<()> {
        self.generate()?;

        info!("validating configuration");
        self.compose(["config", "--quiet"])?;
        compose::check_default_network(&self.inspect()?)?;

        info!("configuration is valid");
        Ok(())
    }

    fn generate(&self) -> Result<()> {
        let included = compose::generate(self.stack, &self.network)?;
        info!(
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
        self.label_services()
    }

    /// Regenerates the labels file from the service names Compose resolves.
    /// If they cannot be listed this only warns: commands still run, and
    /// `config` then shows Compose's own error.
    fn label_services(&self) -> Result<()> {
        labels::remove(self.stack)?;

        let names = match self.service_names() {
            Ok(names) => names,
            Err(err) => {
                warn!("not labelling containers: {err:#}");
                return Ok(());
            }
        };

        labels::write(self.stack, &names)?;
        debug!("labelled {} service(s)", names.len());
        Ok(())
    }

    /// Services Compose resolves. `--profile *` includes services behind every
    /// profile, so they are labelled when a later command enables them; it
    /// fails when a profile holds an incomplete template service, so fall
    /// back to the services active by default.
    fn service_names(&self) -> Result<Vec<String>> {
        let list = |args: &[&str]| {
            compose::command(self.stack, args.iter().copied())
                .envs(&self.env)
                .output(self.stack.root())
        };
        let out = list(&["--profile", "*", "config", "--services"]).or_else(|err| {
            debug!("listing services of every profile failed ({err:#}); listing active ones");
            list(&["config", "--services"])
        })?;
        Ok(out
            .lines()
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect())
    }

    /// Creates the network unless one with exactly this name exists. Listing
    /// names (rather than inspecting) tells "missing" apart from Docker being
    /// unreachable, which is an error, and never matches by ID prefix.
    fn ensure_network(&self) -> Result<()> {
        let network = self.network.as_str();
        let names = Cmd::new("docker", ["network", "ls", "--format", "{{.Name}}"])
            .envs(&self.env)
            .output(self.stack.root())?;

        if names.lines().any(|name| name == network) {
            debug!("docker network {network} exists");
            return Ok(());
        }

        info!("creating docker network {network}");
        let label = format!("{}=true", labels::MANAGED);
        self.run(Cmd::new(
            "docker",
            ["network", "create", "--label", &label, network],
        ))
    }

    /// Checks the resolved configuration and creates missing bind-mount
    /// sources inside the data directory. If the configuration cannot be
    /// inspected this only warns, so a stack without bind mounts still
    /// deploys; a conflicting network or a path that cannot be created is an
    /// error.
    fn prepare_host(&self) -> Result<()> {
        let config = match self.inspect() {
            Ok(config) => config,
            Err(err) => {
                warn!("skipping host checks: {err:#}; run `holo docker config` for details");
                return Ok(());
            }
        };
        compose::check_default_network(&config)?;

        info!(
            "ensuring bind-mount paths under {} exist",
            self.data_dir.display()
        );
        mounts::ensure(&mounts::bind_sources(&config, &self.data_dir))
    }

    /// The resolved configuration. It may contain secrets, so it is never
    /// logged or printed.
    fn inspect(&self) -> Result<Value> {
        let json = compose::command(self.stack, ["config", "--format", "json"])
            .envs(&self.env)
            .output(self.stack.root())?;
        compose::parse_config(&json)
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

    fn compose<'s>(&self, args: impl IntoIterator<Item = &'s str>) -> Result<()> {
        self.run(compose::command(self.stack, args))
    }

    fn run(&self, cmd: Cmd) -> Result<()> {
        cmd.envs(&self.env).run(self.stack.root())
    }
}
