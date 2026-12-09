//! `holo config`: show and change preferences.

use std::io::{self, Write as _};

use anyhow::{Context as _, Result};
use clap::{Args, Subcommand};
use holo_log::{done, note};
use tracing::warn;

use crate::{Config, Key, Source};

/// Arguments for `holo config`.
#[derive(Debug, Args)]
pub struct ConfigArgs {
    #[command(subcommand)]
    command: Option<ConfigCommand>,
}

#[derive(Debug, Subcommand)]
enum ConfigCommand {
    /// Show every key, its variable and its value (default)
    List,
    /// Print a key's value
    Get {
        /// Key to read
        key: Key,
    },
    /// Set a key
    Set {
        /// Key to set
        key: Key,
        /// New value
        value: String,
    },
    /// Remove a key, restoring its default
    Unset {
        /// Key to remove
        key: Key,
    },
    /// Print the config file path
    Path,
}

fn set(config: &mut Config, key: Key, value: &str) -> Result<()> {
    config.set(key, value)?;
    done!(
        "set {} = {value} in {}",
        key.name(),
        config.path().display()
    );
    warn_if_overridden(config, key);
    Ok(())
}

fn unset(config: &mut Config, key: Key) -> Result<()> {
    if config.unset(key)? {
        done!("unset {} in {}", key.name(), config.path().display());
    } else {
        note!("{} was not set in {}", key.name(), config.path().display());
    }
    warn_if_overridden(config, key);
    Ok(())
}

/// Runs a `holo config` subcommand against `config`.
///
/// # Errors
///
/// Returns an error when a value is invalid or unset, or the file cannot be saved.
pub fn run(args: &ConfigArgs, mut config: Config) -> Result<()> {
    let mut out = io::stdout().lock();
    match args.command.as_ref().unwrap_or(&ConfigCommand::List) {
        ConfigCommand::List => write_preferences(&config, &mut out)?,
        ConfigCommand::Get { key } => {
            let value = config
                .get(*key)
                .with_context(|| format!("`{}` is not set", key.name()))?;
            writeln!(out, "{value}")?;
        }
        ConfigCommand::Set { key, value } => set(&mut config, *key, value)?,
        ConfigCommand::Unset { key } => unset(&mut config, *key)?,
        ConfigCommand::Path => writeln!(out, "{}", config.path().display())?,
    }
    Ok(())
}

/// Prints a table of every key, its variable and its effective value. Column
/// widths follow the longest key and variable names.
/// Writes every preference with its variable and value, as `holo config list`
/// prints them.
///
/// # Errors
///
/// Fails when `out` cannot be written.
pub fn write_preferences(config: &Config, out: &mut impl io::Write) -> Result<()> {
    const GUTTER: usize = 2;
    let key_width = Key::ALL
        .iter()
        .map(|key| key.name().len())
        .max()
        .unwrap_or(0)
        + GUTTER;
    let var_width = Key::ALL
        .iter()
        .map(|key| key.env_var().len())
        .max()
        .unwrap_or(0)
        + GUTTER;

    for key in Key::ALL {
        let value = match config.lookup(key) {
            Some((value, Source::File)) => value.to_owned(),
            Some((value, Source::Default)) => format!("{value} (default)"),
            Some((value, Source::Env)) => format!("{value} (from {})", key.env_var()),
            None => "(unset)".to_owned(),
        };
        writeln!(
            out,
            "{:<key_width$}{:<var_width$}{value}",
            key.name(),
            key.env_var()
        )?;
    }
    Ok(())
}

/// Marker file that disables a stack when placed in its root directory.
pub const STACK_DISABLED_MARKER: &str = ".disabled";

/// Whether the stack at `path` is enabled: its root holds no regular
/// `.disabled` file. A folder that is missing counts as enabled.
#[must_use]
pub fn is_stack_enabled(path: &std::path::Path) -> bool {
    !path.join(STACK_DISABLED_MARKER).is_file()
}

/// Writes every registered stack with its state and folder, as
/// `holo stack ls` prints them.
///
/// # Errors
///
/// Fails when `out` cannot be written.
pub fn write_stacks(config: &Config, out: &mut impl io::Write) -> Result<()> {
    let width = config.stacks().keys().map(String::len).max().unwrap_or(0) + 2;
    for (name, path) in config.stacks() {
        let missing = if path.is_dir() { "" } else { " (missing)" };
        let state = if is_stack_enabled(path) {
            "enabled"
        } else {
            "disabled"
        };
        writeln!(out, "{state:<9} {name:<width$}{}{missing}", path.display())?;
    }
    Ok(())
}

fn warn_if_overridden(config: &Config, key: Key) {
    if config.source(key) == Some(Source::Env) {
        warn!(
            "{} is set in the environment and overrides the file",
            key.env_var()
        );
    }
}
