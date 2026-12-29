//! Removes the networks holo made that nothing uses any more: link networks,
//! and the default and ingress networks of stacks that are no longer
//! registered. Compose never removes them, because holo declares them
//! `external`.

use std::collections::BTreeSet;
use std::path::Path;

use anyhow::Result;
use holo_config::Config;
use holo_log::step;
use tracing::{debug, warn};

use crate::exec::Runner;
use crate::ingress::Net;
use crate::interrupt::Interrupt;
use crate::labels;
use crate::lock::NetworksLock;
use crate::networks;

/// Removes each unused network holo made, running `docker` from `dir`.
/// A failed command warns and never fails the caller; only an interruption
/// returns an error.
pub(crate) fn remove_unused(config: &Config, dir: &Path, interrupt: &Interrupt) -> Result<()> {
    let env = config.preference_exports();
    let runner = Runner::new(dir, &env, interrupt);
    let managed = format!("label={}=true", labels::MANAGED);
    let format = format!(
        "{{{{.Name}}}}\t{{{{.Label \"{}\"}}}}\t{{{{.Label \"{}\"}}}}\t{{{{.Label \"{}\"}}}}",
        labels::STACK,
        networks::INGRESS_LABEL,
        networks::LINK_LABEL
    );
    let Some(rows) = recoverable(
        interrupt,
        runner.docker_output(&["network", "ls", "--filter", &managed, "--format", &format]),
        "could not list the docker networks holo made",
    )?
    else {
        return Ok(());
    };
    let candidates = candidates(config, &rows);
    if candidates.is_empty() {
        debug!("no unused docker network to remove");
        return Ok(());
    }
    let Some(_networks_lock) = NetworksLock::try_exclusive(config)? else {
        debug!("skipping unused docker network cleanup: another deploy is in flight");
        return Ok(());
    };
    let Some(used) = recoverable(
        interrupt,
        runner.docker_output(&["ps", "-a", "--format", "{{.Networks}}"]),
        "could not list the networks of containers",
    )?
    else {
        return Ok(());
    };
    for network in unused(candidates, &used) {
        step!("removing unused docker network {network}");
        recoverable(
            interrupt,
            runner.docker_output(&["network", "rm", &network]),
            &format!("could not remove docker network {network}"),
        )?;
    }
    Ok(())
}

/// The value of `result`, or `None` after a warning that names `what`.
/// An interruption stays an error.
fn recoverable<T>(interrupt: &Interrupt, result: Result<T>, what: &str) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(err) => {
            let err = interrupt.before_recovery(err)?;
            warn!("{what}: {err:#}");
            Ok(None)
        }
    }
}

/// The networks in `rows` (name, `holo.stack`, `holo.ingress.network` and
/// `holo.link`, separated by tabs) that are link networks, or networks of a
/// stack that is not registered, and whose name is exactly the one holo
/// gives them from those labels. A name that a registered stack uses for
/// its own networks is never one: that stack's `up` reuses such a network,
/// whatever its labels.
fn candidates(config: &Config, rows: &str) -> Vec<String> {
    let stacks = config.stacks();
    let registered: BTreeSet<String> = stacks
        .keys()
        .flat_map(|stack| {
            [
                networks::stack_default(config, stack),
                networks::stack_ingress(config, stack, Net::Tunnel),
                networks::stack_ingress(config, stack, Net::Direct),
            ]
        })
        .collect();
    rows.lines()
        .filter_map(|line| {
            let mut fields = line.split('\t').map(str::trim);
            let [name, stack, ingress, link] = std::array::from_fn(|_| fields.next().unwrap_or(""));
            let expected = if link.is_empty() {
                (!stack.is_empty() && !stacks.contains_key(stack))
                    .then(|| stack_network(config, stack, ingress))
                    .flatten()
            } else {
                Some(networks::link_docker_name(config.docker_network(), link))
            };
            (expected.as_deref() == Some(name) && !registered.contains(name))
                .then(|| name.to_owned())
        })
        .collect()
}

/// The name holo gives the network of `stack` with the ingress label
/// `ingress`: its default network without one, else its ingress network.
fn stack_network(config: &Config, stack: &str, ingress: &str) -> Option<String> {
    if ingress.is_empty() {
        return Some(networks::stack_default(config, stack));
    }
    Net::ALL
        .into_iter()
        .find(|net| net.as_str() == ingress)
        .map(|net| networks::stack_ingress(config, stack, net))
}

/// The `candidates` that no container names in `ps_output`, one line of
/// comma-separated network names for each container.
fn unused(candidates: Vec<String>, ps_output: &str) -> Vec<String> {
    let used: BTreeSet<&str> = ps_output
        .lines()
        .flat_map(|line| line.split(','))
        .map(str::trim)
        .collect();
    candidates
        .into_iter()
        .filter(|name| !used.contains(name.as_str()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn config(tmp: &TempDir) -> Config {
        let mut config = Config::load_from(tmp.path().join("c.toml"), |_| None).unwrap();
        let apps = tmp.path().join("apps");
        std::fs::create_dir_all(&apps).unwrap();
        config.add_stack("apps", &apps).unwrap();
        config
    }

    #[test]
    fn picks_link_networks_and_networks_of_removed_stacks() {
        let tmp = TempDir::new().unwrap();
        let rows = "holo_link_postgres\t\t\tpostgres\n\
                    holo_media\tmedia\t\t\n\
                    holo_tunnel_media\tmedia\ttunnel\t\n\
                    holo_direct_media\tmedia\tdirect\t\n";
        assert_eq!(
            candidates(&config(&tmp), rows),
            [
                "holo_link_postgres",
                "holo_media",
                "holo_tunnel_media",
                "holo_direct_media"
            ]
        );
    }

    #[test]
    fn keeps_registered_stacks_and_names_holo_would_not_give() {
        let tmp = TempDir::new().unwrap();
        let rows = "holo_apps\tapps\t\t\n\
                    holo_tunnel_apps\tapps\ttunnel\t\n\
                    old_link_postgres\t\t\tpostgres\n\
                    old_media\tmedia\t\t\n\
                    holo_tunnel_media\tmedia\tdirect\t\n\
                    holo_other_media\tmedia\tother\t\n\
                    holo_plain\t\t\t\n\
                    holo_\t\t\t\n";
        assert_eq!(candidates(&config(&tmp), rows), Vec::<String>::new());
    }

    #[test]
    fn keeps_a_network_whose_name_a_registered_stack_uses() {
        let tmp = TempDir::new().unwrap();
        // The removed stack `tunnel_apps` left `holo_tunnel_apps`, which is
        // also the tunnel network of the registered stack `apps`.
        let rows = "holo_tunnel_apps\ttunnel_apps\t\t\n";
        assert_eq!(candidates(&config(&tmp), rows), Vec::<String>::new());
    }

    #[test]
    fn a_disabled_stack_is_still_registered() {
        let tmp = TempDir::new().unwrap();
        let config = config(&tmp);
        std::fs::write(tmp.path().join("apps/.disabled"), "").unwrap();
        assert_eq!(
            candidates(&config, "holo_apps\tapps\t\t\n"),
            Vec::<String>::new()
        );
    }

    proptest::proptest! {
        #[test]
        fn proptest_cleanup_spares_every_attached_network_but_not_similar_names(
            active in proptest::collection::btree_set("holo_link_[a-z]{1,10}", 1..8),
        ) {
            use std::fmt::Write as _;

            let idle: Vec<_> = active.iter().map(|name| format!("{name}-old")).collect();
            let candidates = active.iter().chain(&idle).cloned().collect();
            let mut rows = String::new();
            for name in active {
                writeln!(rows, "bridge, {name},other").unwrap();
            }
            assert_eq!(unused(candidates, &rows), idle);
        }
    }

    #[test]
    fn keeps_networks_that_a_container_names_in_any_state() {
        let names = vec!["a".to_owned(), "b".to_owned(), "c".to_owned()];
        // `docker ps -a` lists stopped containers with their networks too.
        assert_eq!(unused(names, "bridge\nx,b\n\nc\n"), ["a"]);
    }

    #[test]
    fn an_empty_listing_has_no_candidates() {
        let tmp = TempDir::new().unwrap();
        assert_eq!(candidates(&config(&tmp), ""), Vec::<String>::new());
    }
}
