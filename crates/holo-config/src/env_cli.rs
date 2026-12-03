//! `holo env`: store key settings for stacks, such as a tunnel token.
//!
//! Values are secrets: only `holo env get` prints one in full. Every other
//! output shows them masked, and log lines name the variable only.

use std::fmt;
use std::io::{self, IsTerminal as _, Read as _, Write as _};

use anyhow::{Context as _, Result};
use clap::{Args, Subcommand};
use holo_log::{done, note};
use tracing::warn;

use crate::env::{check_name, mask};
use crate::{Config, Source};

/// Arguments for `holo env`.
#[derive(Debug, Args)]
pub struct EnvArgs {
    #[command(subcommand)]
    command: Option<EnvCommand>,
}

#[derive(Subcommand)]
enum EnvCommand {
    /// Show every stored variable with its value masked (default)
    List,
    /// Print a variable's value
    Get {
        /// Variable to read
        name: String,
    },
    /// Store a variable; without a value, ask for it or read it from stdin
    Set {
        /// Variable to store, in uppercase
        #[arg(allow_hyphen_values = true)]
        name: String,
        /// Value; leave it out to keep it out of the shell history
        #[arg(allow_hyphen_values = true)]
        value: Option<String>,
        /// Arguments after the value, taken here so that clap's error never
        /// repeats them; `set` refuses them.
        #[arg(hide = true, trailing_var_arg = true, allow_hyphen_values = true)]
        extra: Vec<String>,
    },
    /// Remove a stored variable
    Unset {
        /// Variable to remove
        name: String,
    },
    /// Print the env file path
    Path,
}

/// Never shows a value given on the command line.
impl fmt::Debug for EnvCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::List => f.write_str("List"),
            Self::Get { name } => f.debug_struct("Get").field("name", name).finish(),
            Self::Set { name, value, extra } => f
                .debug_struct("Set")
                .field("name", name)
                .field("value", &value.as_deref().map(mask))
                .field("extra", &extra.len())
                .finish(),
            Self::Unset { name } => f.debug_struct("Unset").field("name", name).finish(),
            Self::Path => f.write_str("Path"),
        }
    }
}

/// Runs a `holo env` subcommand against `config`.
///
/// # Errors
///
/// Returns an error when a name or value is invalid, a variable is not
/// stored, the value cannot be read, or the file cannot be saved. Errors
/// never contain a value.
pub fn run_env(args: &EnvArgs, mut config: Config) -> Result<()> {
    let mut out = io::stdout().lock();
    match args.command.as_ref().unwrap_or(&EnvCommand::List) {
        EnvCommand::List => list(&config, &mut out)?,
        EnvCommand::Get { name } => {
            check_name(name)?;
            let (value, _) = config
                .variable(name)
                .with_context(|| format!("`{name}` is not stored"))?;
            writeln!(out, "{value}")?;
        }
        EnvCommand::Set { name, value, extra } => {
            anyhow::ensure!(
                extra.is_empty(),
                "holo env set takes one value; quote a value that holds spaces"
            );
            set(&mut config, name, value.as_deref())?;
        }
        EnvCommand::Unset { name } => unset(&mut config, name)?,
        EnvCommand::Path => writeln!(out, "{}", config.env_path().display())?,
    }
    Ok(())
}

fn set(config: &mut Config, name: &str, value: Option<&str>) -> Result<()> {
    // Check the name before asking for a value.
    check_name(name)?;
    let value = match value {
        Some(value) => value.to_owned(),
        None => read_value(name)?,
    };
    config.set_variable(name, &value)?;
    done!("stored {name} in {}", config.env_path().display());
    warn_if_overridden(name);
    Ok(())
}

fn unset(config: &mut Config, name: &str) -> Result<()> {
    check_name(name)?;
    if config.unset_variable(name)? {
        done!("removed {name} from {}", config.env_path().display());
    } else {
        note!("{name} was not stored in {}", config.env_path().display());
    }
    warn_if_overridden(name);
    Ok(())
}

/// Asks for the value without echoing it when stdin is a terminal, else
/// reads all of stdin without its trailing line break.
fn read_value(name: &str) -> Result<String> {
    if io::stdin().is_terminal() {
        return rpassword::prompt_password(format!("value for {name}: ")).with_context(|| {
            format!(
                "cannot read the value from the terminal; pass it on stdin instead, as in \
                 `printf '%s' \"$VALUE\" | holo env set {name}`"
            )
        });
    }
    let mut value = String::new();
    io::stdin()
        .read_to_string(&mut value)
        .context("failed to read the value from stdin")?;
    Ok(strip_line_break(value))
}

/// Drops one trailing `\n` or `\r\n`.
fn strip_line_break(mut value: String) -> String {
    if value.ends_with('\n') {
        value.pop();
        if value.ends_with('\r') {
            value.pop();
        }
    }
    value
}

/// Prints each stored variable and its masked value, sorted by name.
fn list(config: &Config, out: &mut impl io::Write) -> Result<()> {
    const GUTTER: usize = 2;
    let width = config.variable_names().map(str::len).max().unwrap_or(0) + GUTTER;
    for name in config.variable_names() {
        let Some((value, source)) = config.variable(name) else {
            continue;
        };
        let mark = if source == Source::Env {
            " (from the environment)"
        } else {
            ""
        };
        writeln!(out, "{name:<width$}{}{mark}", mask(value))?;
    }
    Ok(())
}

fn warn_if_overridden(name: &str) {
    if std::env::var_os(name).is_some_and(|value| !value.is_empty()) {
        warn!("{name} is set in the environment and overrides the stored value");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_one_line_break() {
        let cases = [
            ("abc\n", "abc"),
            ("abc\r\n", "abc"),
            ("abc\n\n", "abc\n"),
            ("abc", "abc"),
            ("a\nb", "a\nb"),
        ];
        for (input, expected) in cases {
            assert_eq!(strip_line_break(input.to_owned()), expected, "{input:?}");
        }
    }

    #[test]
    fn debug_masks_a_value_on_the_command_line() {
        let command = EnvCommand::Set {
            name: "TUNNEL_TOKEN".to_owned(),
            value: Some("abc123xyz".to_owned()),
            extra: vec!["extra-word".to_owned()],
        };
        let debug = format!("{command:?}");
        assert!(debug.contains("a********z"), "{debug}");
        assert!(!debug.contains("abc123xyz"), "{debug}");
        assert!(!debug.contains("extra-word"), "{debug}");
    }
}
