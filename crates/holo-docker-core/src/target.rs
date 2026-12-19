//! Which registered stacks a `holo docker` command acts on. holo never
//! looks at the current folder: a command names registered stacks, or acts
//! on every one.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use holo_config::Config;

use crate::address::Address;
use crate::stack::{INFRA_STACK, Stack};

/// Where the infra stack goes when a command acts on every stack: first
/// for `up`, `config` and `ls`, so the controllers run before the apps
/// that need them, and last for `down`.
#[derive(Clone, Copy)]
pub enum Order {
    /// Place `infra` before all other registered stacks.
    InfraFirst,
    /// Place `infra` after all other registered stacks.
    InfraLast,
}

/// A selected registered stack. It is opened only when its turn comes, so
/// a moved stack stops a run where it appears in the order.
pub struct Selected {
    /// The registered name.
    pub name: String,
    path: PathBuf,
}

impl Selected {
    /// The registered directory.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether the stack is enabled; see [`is_enabled`].
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        is_enabled(&self.path)
    }

    /// Opens the stack.
    ///
    /// # Errors
    ///
    /// Fails if the stack directory cannot be opened.
    pub fn open(&self) -> Result<Stack> {
        Stack::open(&self.path).with_context(|| format!("registered stack `{}`", self.name))
    }
}

/// The stacks that `names` names, in the order given and each once, or
/// every registered stack when `names` is empty: in name order, with
/// `infra` placed by `order`. Fails for an unknown name before any stack
/// runs.
///
/// # Errors
///
/// Fails if no stacks are registered or any requested stack name is unknown.
pub fn select(config: &Config, names: &[String], order: Order) -> Result<Vec<Selected>> {
    ensure_registered(config)?;
    let stacks = config.stacks();
    if names.is_empty() {
        let (infra, others): (Vec<Selected>, Vec<Selected>) = stacks
            .iter()
            .map(|(name, path)| Selected {
                name: name.clone(),
                path: path.clone(),
            })
            .partition(|stack| stack.name == INFRA_STACK);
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
#[must_use]
pub fn is_enabled(path: &Path) -> bool {
    holo_config::is_stack_enabled(path)
}

/// The error for deploying the disabled stack `name`.
#[must_use]
pub fn disabled(name: &str) -> anyhow::Error {
    anyhow!("stack `{name}` is disabled; run `holo stack enable {name}` first")
}

/// Error message when no stacks are registered.
pub const NO_STACKS: &str = "no stacks are registered; create one with `holo stack new <name>` or register one with \
     `holo stack add <name>`";

/// Fails when no stack is registered, with how to add one.
///
/// # Errors
///
/// Fails if the stack registry is empty.
pub fn ensure_registered(config: &Config) -> Result<()> {
    ensure!(!config.stacks().is_empty(), "{NO_STACKS}");
    Ok(())
}

/// The error for the stack name `name`, which is not registered.
#[must_use]
pub fn unknown(config: &Config, name: &str) -> anyhow::Error {
    if let Err(err) = ensure_registered(config) {
        return err;
    }
    let names: Vec<&str> = config.stacks().keys().map(String::as_str).collect();
    anyhow!(
        "no stack named `{name}` is registered (registered: {})",
        names.join(", ")
    )
}

/// The stack in `address`, or the only registered stack other than
/// `infra`. `infra_hint` ends the error when `infra` is the only one.
///
/// # Errors
///
/// Fails if the named stack is unknown, no stacks are registered, only `infra`
/// is registered, or more than one non-infra stack is registered.
pub fn registered_stack(
    config: &Config,
    address: &Address<'_>,
    infra_hint: &str,
) -> Result<String> {
    match address.stack {
        Some(stack) if config.stacks().contains_key(stack) => Ok(stack.to_owned()),
        Some(stack) => Err(unknown(config, stack)),
        None => only_stack(config, address.name, infra_hint),
    }
}

/// The one registered stack other than `infra`, for a `new` target without
/// a stack.
fn only_stack(config: &Config, name: &str, infra_hint: &str) -> Result<String> {
    ensure_registered(config)?;
    let names: Vec<&str> = config
        .stacks()
        .keys()
        .map(String::as_str)
        .filter(|stack| *stack != INFRA_STACK)
        .collect();
    match names[..] {
        [only] => Ok(only.to_owned()),
        [] => bail!(
            "the infra stack holds the host-wide services; create a stack for apps with \
             `holo stack new <name>`{infra_hint}"
        ),
        _ => bail!(
            "choose a stack: `holo docker new <stack>/{name}` (registered: {})",
            names.join(", ")
        ),
    }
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
