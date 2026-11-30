//! Which registered stacks a `holo docker` command acts on. holo never
//! looks at the current folder: a command names registered stacks, or acts
//! on every one.

use std::path::PathBuf;

use anyhow::{Context as _, Result, anyhow, ensure};
use holo_config::Config;

use crate::stack::Stack;

/// A selected registered stack. It is opened only when its turn comes, so
/// a moved stack stops a run where it appears in the order.
pub(crate) struct Selected {
    /// The registered name.
    pub(crate) name: String,
    path: PathBuf,
}

impl Selected {
    /// Opens the stack.
    pub(crate) fn open(&self) -> Result<Stack> {
        Stack::open(&self.path).with_context(|| format!("registered stack `{}`", self.name))
    }
}

/// The stacks that `names` names, in the order given and each once, or
/// every registered stack in name order when `names` is empty. Fails for
/// an unknown name before any stack runs.
pub(crate) fn select(config: &Config, names: &[String]) -> Result<Vec<Selected>> {
    ensure_registered(config)?;
    let stacks = config.stacks();
    if names.is_empty() {
        return Ok(stacks
            .iter()
            .map(|(name, path)| Selected {
                name: name.clone(),
                path: path.clone(),
            })
            .collect());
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

/// Fails when no stack is registered, with how to add one.
pub(crate) fn ensure_registered(config: &Config) -> Result<()> {
    ensure!(
        !config.stacks().is_empty(),
        "no stacks are registered; create one with `holo stack new <name>` or register one with \
         `holo stack add <name>`"
    );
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
