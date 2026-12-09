//! Ingress controller discovery, network attachment, and running-controller
//! checks for `holo docker up`.

use std::path::Path;

use anyhow::Result;
use holo_config::Config;
use holo_log::note;
use tracing::{debug, warn};

use crate::exec::Cmd;
use crate::ingress::{self, Net};
use crate::interrupt::Interrupt;
use crate::labels;
use crate::networks;

/// The networks of one controller kind that `up` wires controllers to.
#[derive(Debug)]
pub(crate) struct Targets {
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

    /// Keeps only the targets for controller kinds declared by this stack,
    /// with detachments cleared: a created or recreated controller only lacks
    /// networks.
    pub(crate) fn for_recreated(targets: Vec<Self>, own_controllers: &[Net]) -> Vec<Self> {
        targets
            .into_iter()
            .filter(|target| !target.attach.is_empty() && own_controllers.contains(&target.net))
            .map(|target| Self {
                detach: Vec::new(),
                ..target
            })
            .collect()
    }
}

/// Controller network operations for one stack deployment.
pub(crate) struct Controllers<'a> {
    config: &'a Config,
    name: &'a str,
    env: &'a [(String, String)],
    root: &'a Path,
    interrupt: &'a Interrupt,
}

impl<'a> Controllers<'a> {
    pub(crate) const fn new(
        config: &'a Config,
        name: &'a str,
        env: &'a [(String, String)],
        root: &'a Path,
        interrupt: &'a Interrupt,
    ) -> Self {
        Self {
            config,
            name,
            env,
            root,
            interrupt,
        }
    }

    /// The networks `up` wires controllers to, by kind. It attaches them to
    /// this stack's own ingress networks, and for each controller kind this
    /// stack declares, to every registered stack's existing managed network
    /// of that kind. It detaches them from the managed networks of that kind
    /// that belong to no registered stack, as a regenerated Compose file
    /// would. A failed `docker network ls` fails `up`.
    pub(crate) fn targets(&self, own_ingress: &[Net], controllers: &[Net]) -> Result<Vec<Targets>> {
        let mut targets = Vec::new();
        for net in Net::ALL {
            let mut target = Targets {
                net,
                attach: Vec::new(),
                detach: Vec::new(),
            };
            if own_ingress.contains(&net) {
                target
                    .attach
                    .push(networks::stack_ingress(self.config, self.name, net));
            }
            if controllers.contains(&net) {
                let (registered, stale) = self.discover_kind(net)?;
                target.add(registered, stale);
            }
            if !target.attach.is_empty() || !target.detach.is_empty() {
                targets.push(target);
            }
        }
        Ok(targets)
    }

    /// Attaches existing controller containers (running or stopped, excluding
    /// host, none and shared network modes) to each `attach` network they
    /// are not on yet, and detaches them from each `detach` network they are
    /// on. Errors warn and do not fail `up`.
    pub(crate) fn attach(&self, targets: &[Targets]) -> Result<()> {
        for target in targets {
            self.attach_for(target)?;
        }
        Ok(())
    }

    /// Warns when no running container, on any stack, is labelled as the
    /// controller of `net`. The routes stay wired if the check fails.
    pub(crate) fn check(&self, net: Net) -> Result<()> {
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

    fn attach_for(&self, target: &Targets) -> Result<()> {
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
                self.connect(kind, network, name)?;
            }
        }
        for network in &target.detach {
            for name in controllers_on(&output, network) {
                self.disconnect(kind, network, name)?;
            }
        }
        Ok(())
    }

    fn connect(&self, kind: &str, network: &str, name: &str) -> Result<()> {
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

    fn disconnect(&self, kind: &str, network: &str, name: &str) -> Result<()> {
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

    fn output(&self, cmd: Cmd) -> Result<String> {
        cmd.interrupt(self.interrupt)
            .envs(self.env)
            .output(self.root)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_unattachable_and_already_attached_controllers() {
        let ps = "\
caddy-1\tbridge,holo_direct_apps
caddy-2\tbridge
caddy-host\thost
caddy-none\tnone
caddy-shared\t
caddy-container\tcontainer:abc
";
        assert_eq!(controllers_to_attach(ps, "holo_direct_apps"), ["caddy-2"]);
        assert_eq!(controllers_on(ps, "holo_direct_apps"), ["caddy-1"]);
    }

    #[test]
    fn targets_add_deduplicates_and_never_detaches_attached_networks() {
        let mut target = Targets {
            net: Net::Direct,
            attach: vec!["holo_direct_apps".to_owned()],
            detach: Vec::new(),
        };
        target.add(
            vec![
                "holo_direct_apps".to_owned(),
                "holo_direct_media".to_owned(),
            ],
            vec!["holo_direct_media".to_owned(), "holo_direct_old".to_owned()],
        );
        assert_eq!(target.attach, ["holo_direct_apps", "holo_direct_media"]);
        assert_eq!(target.detach, ["holo_direct_old"]);
    }
}
