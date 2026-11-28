//! Which stacks a `holo docker` command acts on.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use clap::Args;
use holo_config::Config;

use crate::stack::{Stack, normalize};

/// Stack selection, shared by every `holo docker` subcommand.
#[derive(Debug, Args)]
pub(crate) struct Target {
    /// Stack root [default: search upwards from the current directory]
    #[arg(long, global = true, value_name = "DIR", conflicts_with_all = ["stack", "all"])]
    dir: Option<PathBuf>,

    /// Registered stack to use (see `holo stack ls`)
    #[arg(
        long,
        short,
        global = true,
        value_name = "NAME",
        conflicts_with = "all"
    )]
    stack: Option<String>,

    /// Every registered stack, one after another (up, down, config and ls)
    #[arg(long, global = true)]
    all: bool,
}

impl Target {
    /// Resolves the selection to stacks. `cwd` anchors `--dir` and the search
    /// for a stack.
    pub(crate) fn resolve(&self, config: &Config, cwd: &Path) -> Result<Vec<Stack>> {
        if self.all {
            return all_registered(config);
        }
        if let Some(name) = &self.stack {
            return Ok(vec![registered(config, name)?]);
        }

        let dir = self.dir.as_ref().map(|dir| normalize(&cwd.join(dir)));
        Stack::locate(dir.as_deref(), cwd)
            .map(|stack| vec![stack])
            .with_context(|| registered_hint(config))
    }

    /// Whether more than one stack may be selected.
    pub(crate) fn is_all(&self) -> bool {
        self.all
    }
}

fn all_registered(config: &Config) -> Result<Vec<Stack>> {
    if config.stacks().is_empty() {
        bail!("no stacks are registered; add one with `holo stack add <dir>`");
    }
    config
        .stacks()
        .keys()
        .map(|name| registered(config, name))
        .collect()
}

fn registered(config: &Config, name: &str) -> Result<Stack> {
    let Some(path) = config.stacks().get(name) else {
        bail!(
            "no stack named `{name}` is registered; {}",
            registered_hint(config)
        );
    };
    Stack::locate(Some(path), path).with_context(|| format!("registered stack `{name}`"))
}

fn registered_hint(config: &Config) -> String {
    let names: Vec<&str> = config.stacks().keys().map(String::as_str).collect();
    if names.is_empty() {
        "register stacks with `holo stack add <dir>`".to_owned()
    } else {
        format!(
            "use --stack <name> or --all (registered: {})",
            names.join(", ")
        )
    }
}
