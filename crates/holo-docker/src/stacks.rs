//! `holo stack`: register Docker stacks so commands can target them by name.

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use anyhow::{Result, bail, ensure};
use clap::{Args, Subcommand};
use holo_config::Config;
use tracing::info;

use crate::stack::{Group, Stack, clean, logical_cwd};

/// Arguments for `holo stack`.
#[derive(Debug, Args)]
pub struct StackArgs {
    #[command(subcommand)]
    command: StackCommand,
}

#[derive(Debug, Subcommand)]
enum StackCommand {
    /// Register a stack directory
    Add {
        /// Stack directory
        #[arg(default_value = ".")]
        dir: PathBuf,
        /// Name to register it as [default: the directory name]
        #[arg(long)]
        name: Option<String>,
    },
    /// List registered stacks
    Ls,
    /// Unregister a stack; its files are left alone
    Rm {
        /// Registered name
        name: String,
    },
}

/// Runs a `holo stack` subcommand against `config`.
///
/// # Errors
///
/// Returns an error when a directory is not a stack, a name is invalid,
/// taken or unknown, or the config file cannot be saved.
pub fn run_stack(args: &StackArgs, mut config: Config) -> Result<()> {
    match &args.command {
        StackCommand::Add { dir, name } => add(&mut config, dir, name.as_deref()),
        StackCommand::Ls => list(&config),
        StackCommand::Rm { name } => remove(&mut config, name),
    }
}

fn add(config: &mut Config, dir: &Path, name: Option<&str>) -> Result<()> {
    let stack = Stack::locate(Some(&clean(&logical_cwd()?.join(dir))), dir)?;
    ensure!(
        stack.has_base_file() || !stack.services()?.is_empty(),
        "{} is not a stack: it has no core/<service>/compose.yml, app/<service>/compose.yml \
         or compose.yml",
        stack.root().display()
    );

    let path = stack.root().to_path_buf();
    if let Some(enclosing) = enclosing_stack(&path) {
        bail!(
            "{} is a service of the stack at {}; register that stack instead",
            path.display(),
            enclosing.display()
        );
    }
    let name = match name {
        Some(name) => name.to_owned(),
        None => stack.name()?,
    };
    config.add_stack(&name, &path)?;
    config.save()?;
    info!("registered stack `{name}` at {}", path.display());
    Ok(())
}

/// The stack `path` is a service directory of, if any: its parent is a
/// group directory of a stack.
fn enclosing_stack(path: &Path) -> Option<&Path> {
    let group = path.parent()?;
    let is_group = Group::ALL
        .iter()
        .any(|g| group.file_name() == Some(g.as_str().as_ref()));
    let root = group.parent()?;
    let stack = Stack::locate(Some(root), root).ok()?;
    (is_group && !stack.services().ok()?.is_empty()).then_some(root)
}

fn list(config: &Config) -> Result<()> {
    let width = config.stacks().keys().map(String::len).max().unwrap_or(0) + 2;
    let mut out = io::stdout().lock();
    for (name, path) in config.stacks() {
        let missing = if path.is_dir() { "" } else { " (missing)" };
        writeln!(out, "{name:<width$}{}{missing}", path.display())?;
    }
    Ok(())
}

fn remove(config: &mut Config, name: &str) -> Result<()> {
    ensure!(
        config.remove_stack(name),
        "no stack named `{name}` is registered"
    );
    config.save()?;
    info!("unregistered stack `{name}`; its files were left alone");
    Ok(())
}
