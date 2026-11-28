//! Which stacks a `holo docker` command acts on.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail, ensure};
use clap::Args;
use holo_config::Config;

use crate::stack::{Stack, clean};

/// Stack selection, shared by every `holo docker` subcommand. The options
/// are global, so they may appear before or after the subcommand; at most
/// one of them may be given.
#[derive(Debug, Args)]
pub(crate) struct Target {
    /// Stack root [default: search upwards from the current directory]
    #[arg(long, global = true, value_name = "DIR")]
    dir: Option<PathBuf>,

    /// Registered stack to use (see `holo stack ls`)
    #[arg(long, short, global = true, value_name = "NAME")]
    stack: Option<String>,

    /// Every registered stack, one after another (up, down, config and ls)
    #[arg(long, global = true)]
    all: bool,
}

/// A selected stack. Registered stacks are opened only when their turn
/// comes, so a moved stack stops `--all` where it appears in the order.
pub(crate) enum Selected {
    Found(Stack),
    Registered { name: String, path: PathBuf },
}

impl Selected {
    /// Opens the stack.
    pub(crate) fn open(self) -> Result<Stack> {
        match self {
            Self::Found(stack) => Ok(stack),
            Self::Registered { name, path } => Stack::locate(Some(&path), &path)
                .with_context(|| format!("registered stack `{name}`")),
        }
    }
}

impl Target {
    /// Resolves the selection. `cwd` anchors `--dir` and the search for a
    /// stack.
    pub(crate) fn resolve(&self, config: &Config, cwd: &Path) -> Result<Vec<Selected>> {
        // clap does not check conflicts between global options given at
        // different levels (`holo docker --all config --dir x`), so check here.
        let chosen = [self.dir.is_some(), self.stack.is_some(), self.all];
        ensure!(
            chosen.iter().filter(|chosen| **chosen).count() <= 1,
            "use only one of --dir, --stack and --all"
        );

        if self.all {
            return all_registered(config);
        }
        if let Some(name) = &self.stack {
            return Ok(vec![registered(config, name)?]);
        }

        let dir = self.dir.as_ref().map(|dir| clean(&cwd.join(dir)));
        let stack = Stack::locate(dir.as_deref(), cwd).with_context(|| registered_hint(config))?;
        Ok(vec![Selected::Found(stack)])
    }

    /// Whether every registered stack was selected.
    pub(crate) fn is_all(&self) -> bool {
        self.all
    }
}

fn all_registered(config: &Config) -> Result<Vec<Selected>> {
    if config.stacks().is_empty() {
        bail!("no stacks are registered; add one with `holo stack add <dir>`");
    }
    config
        .stacks()
        .keys()
        .map(|name| registered(config, name))
        .collect()
}

fn registered(config: &Config, name: &str) -> Result<Selected> {
    let Some(path) = config.stacks().get(name) else {
        bail!(
            "no stack named `{name}` is registered; {}",
            registered_hint(config)
        );
    };
    Ok(Selected::Registered {
        name: name.to_owned(),
        path: path.clone(),
    })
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
