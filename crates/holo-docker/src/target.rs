//! Which registered stacks a `holo docker` command acts on. holo never
//! looks at the current folder: a command names registered stacks, or acts
//! on every one.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, ensure};
use holo_config::Config;

use crate::infra;
use crate::stack::{DISABLED_MARKER, Stack};

/// Where the infra stack goes when a command acts on every stack: first
/// for `up`, `config` and `ls`, so the controllers run before the apps
/// that need them, and last for `down`.
#[derive(Clone, Copy)]
pub(crate) enum Order {
    InfraFirst,
    InfraLast,
}

/// A selected registered stack. It is opened only when its turn comes, so
/// a moved stack stops a run where it appears in the order.
pub(crate) struct Selected {
    /// The registered name.
    pub(crate) name: String,
    path: PathBuf,
}

impl Selected {
    /// The registered directory.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Whether the stack is enabled; see [`is_enabled`].
    pub(crate) fn is_enabled(&self) -> bool {
        is_enabled(&self.path)
    }

    /// Opens the stack.
    pub(crate) fn open(&self) -> Result<Stack> {
        Stack::open(&self.path).with_context(|| format!("registered stack `{}`", self.name))
    }
}

/// The stacks that `names` names, in the order given and each once, or
/// every registered stack when `names` is empty: in name order, with
/// `infra` placed by `order`. Fails for an unknown name before any stack
/// runs.
pub(crate) fn select(config: &Config, names: &[String], order: Order) -> Result<Vec<Selected>> {
    ensure_registered(config)?;
    let stacks = config.stacks();
    if names.is_empty() {
        let (infra, others): (Vec<Selected>, Vec<Selected>) = stacks
            .iter()
            .map(|(name, path)| Selected {
                name: name.clone(),
                path: path.clone(),
            })
            .partition(|stack| stack.name == infra::NAME);
        return Ok(match order {
            Order::InfraFirst => infra.into_iter().chain(others).collect(),
            Order::InfraLast => others.into_iter().chain(infra).collect(),
        });
    }
    let mut selected: Vec<Selected> = Vec::new();
    for name in names {
        let path = stacks.get(name).ok_or_else(|| unknown(config, name))?;
        if selected.iter().all(|stack| &stack.name != name) {
            selected.push(Selected {
                name: name.clone(),
                path: path.clone(),
            });
        }
    }
    Ok(selected)
}

/// Whether the stack at `path` is enabled: its root holds no regular
/// `.disabled` file. A folder that is missing counts as enabled.
pub(crate) fn is_enabled(path: &Path) -> bool {
    !path.join(DISABLED_MARKER).is_file()
}

/// The error for deploying the disabled stack `name`.
pub(crate) fn disabled(name: &str) -> anyhow::Error {
    anyhow!("stack `{name}` is disabled; run `holo stack enable {name}` first")
}

pub(crate) const NO_STACKS: &str = "no stacks are registered; create one with `holo stack new <name>` or register one with \
     `holo stack add <name>`";

/// Fails when no stack is registered, with how to add one.
pub(crate) fn ensure_registered(config: &Config) -> Result<()> {
    ensure!(!config.stacks().is_empty(), "{NO_STACKS}");
    Ok(())
}

/// The error for the stack name `name`, which is not registered.
pub(crate) fn unknown(config: &Config, name: &str) -> anyhow::Error {
    if let Err(err) = ensure_registered(config) {
        return err;
    }
    let names: Vec<&str> = config.stacks().keys().map(String::as_str).collect();
    anyhow!(
        "no stack named `{name}` is registered (registered: {})",
        names.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    fn names(config: &Config, given: &[&str], order: Order) -> Vec<String> {
        let given: Vec<String> = given.iter().map(|name| (*name).to_owned()).collect();
        select(config, &given, order)
            .unwrap()
            .into_iter()
            .map(|stack| stack.name)
            .collect()
    }

    #[test]
    fn places_infra_first_or_last_only_for_every_stack() {
        let tmp = TempDir::new().unwrap();
        let mut config = Config::load_from(tmp.path().join("c.toml"), |_| None).unwrap();
        for name in ["media", "infra", "apps"] {
            config.add_stack(name, &tmp.path().join(name)).unwrap();
        }
        assert_eq!(
            names(&config, &[], Order::InfraFirst),
            ["infra", "apps", "media"]
        );
        assert_eq!(
            names(&config, &[], Order::InfraLast),
            ["apps", "media", "infra"]
        );
        assert_eq!(
            names(&config, &["infra", "media"], Order::InfraLast),
            ["infra", "media"]
        );
        assert_eq!(
            names(&config, &["media", "infra"], Order::InfraFirst),
            ["media", "infra"]
        );
    }
}
