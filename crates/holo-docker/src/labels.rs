//! Labels holo puts on what it creates, so later commands can find it.
//!
//! Every service gets [`MANAGED`] and [`STACK`] through a generated override
//! file, `compose.auto.labels.yml`, which Compose merges with the service's
//! own labels. While the `autoheal_label` preference is set, each service
//! that does not set that label itself also gets it, set to `true`. The
//! network holo creates gets [`MANAGED`] only, because several stacks may
//! share it.

use std::fmt::Write as _;
use std::fs;
use std::io::ErrorKind;

use anyhow::{Context as _, Result};
use serde_json::Value;

use crate::compose::{HEADER, yaml_string as quote};
use crate::files;
use crate::stack::Stack;

/// Generated override file; keep it out of version control.
pub(crate) const FILE: &str = "compose.auto.labels.yml";

/// Marks a container or network as created by holo.
pub(crate) const MANAGED: &str = "holo.managed";

/// Name of the stack a container belongs to.
pub(crate) const STACK: &str = "holo.stack";

/// A service to label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) name: String,
    /// The autoheal label to add, if any.
    pub(crate) autoheal: Option<String>,
}

impl Target {
    /// A service that gets holo's own labels only.
    pub(crate) const fn plain(name: String) -> Self {
        Self {
            name,
            autoheal: None,
        }
    }
}

/// The services of `docker compose config --format json`, each with
/// `autoheal_label` unless the service sets that label itself. Compose
/// gives labels as a map, but a list of `KEY=VALUE` is read too.
pub(crate) fn autoheal_targets(config: &Value, autoheal_label: &str) -> Vec<Target> {
    let Some(services) = config.get("services").and_then(Value::as_object) else {
        return Vec::new();
    };
    services
        .iter()
        .map(|(name, service)| Target {
            name: name.clone(),
            autoheal: (!sets_label(service, autoheal_label)).then(|| autoheal_label.to_owned()),
        })
        .collect()
}

fn sets_label(service: &Value, label: &str) -> bool {
    match service.get("labels") {
        Some(Value::Object(labels)) => labels.contains_key(label),
        Some(Value::Array(labels)) => labels
            .iter()
            .filter_map(Value::as_str)
            .any(|entry| entry.split_once('=').map_or(entry, |(key, _)| key) == label),
        _ => false,
    }
}

/// Writes the override file labelling `services`. With no services there is
/// nothing to label, so no file is written.
pub(crate) fn write(stack: &Stack, services: &[Target]) -> Result<()> {
    if services.is_empty() {
        return Ok(());
    }
    files::write_atomic(&stack.root().join(FILE), &render(&stack.name()?, services))
}

/// Removes the override file, so a stale one never names removed services.
pub(crate) fn remove(stack: &Stack) -> Result<()> {
    let path = stack.root().join(FILE);
    match fs::remove_file(&path) {
        Err(err) if err.kind() != ErrorKind::NotFound => {
            Err(err).with_context(|| format!("failed to remove {}", path.display()))
        }
        _ => Ok(()),
    }
}

fn render(stack_name: &str, services: &[Target]) -> String {
    let stack_name = quote(stack_name);
    let mut out = format!("{HEADER}services:\n");
    for service in services {
        let name = quote(&service.name);
        // Writing to a `String` cannot fail.
        let _ = write!(
            out,
            "  {name}:\n    labels:\n      {MANAGED}: \"true\"\n      {STACK}: {stack_name}\n"
        );
        if let Some(label) = &service.autoheal {
            let _ = writeln!(out, "      {}: \"true\"", quote(label));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::TempDir;

    fn plain(names: &[&str]) -> Vec<Target> {
        names
            .iter()
            .map(|name| Target::plain((*name).to_owned()))
            .collect()
    }

    #[test]
    fn renders_managed_and_stack_labels_for_each_service() {
        assert_eq!(
            render("my \"stack\"", &plain(&["redis", "web"])),
            format!(
                "{HEADER}services:\n  \
                 \"redis\":\n    labels:\n      holo.managed: \"true\"\n      holo.stack: \"my \\\"stack\\\"\"\n  \
                 \"web\":\n    labels:\n      holo.managed: \"true\"\n      holo.stack: \"my \\\"stack\\\"\"\n"
            )
        );
    }

    #[test]
    fn writes_nothing_without_services_and_removes_stale_files() {
        let tmp = TempDir::new().unwrap();
        let stack = Stack::locate(Some(tmp.path()), tmp.path()).unwrap();

        write(&stack, &[]).unwrap();
        assert!(!tmp.path().join(FILE).exists());

        write(&stack, &plain(&["redis"])).unwrap();
        assert!(tmp.path().join(FILE).is_file());

        remove(&stack).unwrap();
        remove(&stack).unwrap();
        assert!(!tmp.path().join(FILE).exists());
    }

    #[test]
    fn renders_the_autoheal_label_where_asked() {
        let services = [
            Target {
                name: "redis".to_owned(),
                autoheal: Some("autoheal".to_owned()),
            },
            Target::plain("web".to_owned()),
        ];
        assert_eq!(
            render("home", &services),
            format!(
                "{HEADER}services:\n  \
                 \"redis\":\n    labels:\n      holo.managed: \"true\"\n      holo.stack: \"home\"\n      \
                 \"autoheal\": \"true\"\n  \
                 \"web\":\n    labels:\n      holo.managed: \"true\"\n      holo.stack: \"home\"\n"
            )
        );
    }

    #[test]
    fn autoheal_skips_services_that_set_the_label() {
        let config = json!({"services": {
            "app": {"labels": {"autoheal": "false", "other": "x"}},
            "bare": {"image": "nginx"},
            "listed": {"labels": ["autoheal=false"]},
            "listed-key": {"labels": ["autoheal"]},
            "other": {"labels": {"autoheal.x": "true"}},
        }});
        let targets = autoheal_targets(&config, "autoheal");
        let labelled: Vec<(&str, bool)> = targets
            .iter()
            .map(|target| (target.name.as_str(), target.autoheal.is_some()))
            .collect();
        assert_eq!(
            labelled,
            [
                ("app", false),
                ("bare", true),
                ("listed", false),
                ("listed-key", false),
                ("other", true),
            ]
        );
        assert_eq!(targets[1].autoheal.as_deref(), Some("autoheal"));
        assert_eq!(autoheal_targets(&json!({}), "autoheal"), []);
    }
}
