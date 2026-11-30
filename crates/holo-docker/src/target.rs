//! Which stacks a `holo docker` command acts on.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, ensure};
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
    /// Opens the stack, with the name to show for it: the registered name,
    /// or the directory name of a stack found by path.
    pub(crate) fn open(self) -> Result<(String, Stack)> {
        match self {
            Self::Found(stack) => Ok((stack.name()?, stack)),
            Self::Registered { name, path } => {
                let stack = Stack::locate(Some(&path), &path)
                    .with_context(|| format!("registered stack `{name}`"))?;
                Ok((name, stack))
            }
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

        let stack = match &self.dir {
            Some(dir) => Stack::locate(Some(&clean(&cwd.join(dir))), cwd)?,
            // Only a failed search gets the hint about registered stacks.
            None => Stack::locate(None, cwd)
                .map_err(|err| anyhow!("{err:#}, or {}", registered_hint(config)))?,
        };
        Ok(vec![Selected::Found(stack)])
    }

    /// Whether every registered stack was selected.
    pub(crate) fn is_all(&self) -> bool {
        self.all
    }
}

fn all_registered(config: &Config) -> Result<Vec<Selected>> {
    ensure_registered(config)?;
    config
        .stacks()
        .keys()
        .map(|name| registered(config, name))
        .collect()
}

fn registered(config: &Config, name: &str) -> Result<Selected> {
    let Some(path) = config.stacks().get(name) else {
        return Err(unknown(config, name));
    };
    Ok(Selected::Registered {
        name: name.to_owned(),
        path: path.clone(),
    })
}

/// Fails when no stack is registered, with how to add one.
pub(crate) fn ensure_registered(config: &Config) -> Result<()> {
    ensure!(
        !config.stacks().is_empty(),
        "no stacks are registered; create one with `holo stack new <name>` or register one with \
         `holo stack add <dir>`"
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

fn registered_hint(config: &Config) -> String {
    let names: Vec<&str> = config.stacks().keys().map(String::as_str).collect();
    if names.is_empty() {
        "create a stack with `holo stack new <name>` or register one with `holo stack add <dir>`"
            .to_owned()
    } else {
        format!(
            "use --stack <name> or --all (registered: {})",
            names.join(", ")
        )
    }
}
