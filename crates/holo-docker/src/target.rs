//! Which stacks a `holo docker` command acts on.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, bail, ensure};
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

    /// The option that chose the stack, with a trailing space, to repeat in
    /// a hint: `--stack <name> `, `--dir <path> `, or nothing.
    pub(crate) fn hint(&self) -> String {
        match (&self.stack, &self.dir) {
            (Some(name), _) => option("--stack", name),
            (_, Some(dir)) => option("--dir", &dir.to_string_lossy()),
            _ => String::new(),
        }
    }

    /// Whether every registered stack was selected.
    pub(crate) fn is_all(&self) -> bool {
        self.all
    }
}

fn all_registered(config: &Config) -> Result<Vec<Selected>> {
    if config.stacks().is_empty() {
        bail!(
            "no stacks are registered; create one with `holo stack new <name>` or register one \
             with `holo stack add <dir>`"
        );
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
        "create a stack with `holo stack new <name>` or register one with `holo stack add <dir>`"
            .to_owned()
    } else {
        format!(
            "use --stack <name> or --all (registered: {})",
            names.join(", ")
        )
    }
}

/// `flag` with `value`, for a hint: joined with `=` when the value starts
/// with `-`, so clap doesn't read it as a flag.
fn option(flag: &str, value: &str) -> String {
    let word = shell_word(value);
    if value.starts_with('-') {
        format!("{flag}={word} ")
    } else {
        format!("{flag} {word} ")
    }
}

/// `word` as one shell word: as it is when it holds only safe characters,
/// else in single quotes.
fn shell_word(word: &str) -> String {
    let safe = !word.is_empty()
        && word.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'/' | b'-' | b'_' | b':' | b'@')
        });
    if safe {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_a_word_for_the_shell_only_when_it_needs_it() {
        assert_eq!(shell_word("../stacks/home"), "../stacks/home");
        assert_eq!(shell_word("my stack"), "'my stack'");
        assert_eq!(shell_word("it's"), "'it'\\''s'");
        assert_eq!(shell_word(""), "''");
        assert_eq!(option("--dir", "-stack"), "--dir=-stack ");
        assert_eq!(option("--dir", "my stack"), "--dir 'my stack' ");
    }
}
