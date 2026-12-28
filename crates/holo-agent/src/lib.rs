//! `holo agent`: instructions for coding agents that work with holo.
//!
//! The texts in `topics/` are built into the binary, so they always match
//! the installed holo. `holo agent` adds facts about this host, but never a
//! secret: only the names of `holo env` variables.

pub mod guidance;

use std::io::Write;
use std::process::ExitCode;

use anyhow::Result;
use clap::{Args, Subcommand, ValueEnum};
use holo_config::Config;

const OVERVIEW: &str = include_str!("../topics/overview.md");

/// Arguments for `holo agent`.
#[derive(Debug, Args)]
#[command(args_conflicts_with_subcommands = true, disable_help_subcommand = true)]
pub struct AgentArgs {
    #[command(subcommand)]
    command: Option<AgentCommand>,
    /// Topics to print; without one, print the overview, the rules and the
    /// facts of this host
    #[arg(value_enum)]
    topics: Vec<Topic>,
}

/// What `holo agent` does instead of printing.
#[derive(Debug, Subcommand)]
enum AgentCommand {
    /// Write holo's guidance for coding agents into AGENTS.md, CLAUDE.md
    /// and GEMINI.md of each stacks repository
    Init,
}

/// A part of the instructions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Topic {
    /// Register, create, enable and disable stacks
    Stacks,
    /// Add, check, deploy and remove services
    Services,
    /// Per-stack network isolation and cross-stack links
    Networks,
    /// Change a service on this host with compose.local.yml
    Overrides,
    /// Make a service reachable through the tunnel or Caddy
    Routes,
    /// Preferences and key settings such as tokens
    Env,
    /// Back up and restore app data and stack files
    Backup,
    /// Update holo, its plugins and its template files
    Update,
}

impl Topic {
    fn text(self) -> &'static str {
        match self {
            Self::Stacks => include_str!("../topics/stacks.md"),
            Self::Services => include_str!("../topics/services.md"),
            Self::Networks => include_str!("../topics/networks.md"),
            Self::Overrides => include_str!("../topics/overrides.md"),
            Self::Routes => include_str!("../topics/routes.md"),
            Self::Env => include_str!("../topics/env.md"),
            Self::Backup => include_str!("../topics/backup.md"),
            Self::Update => include_str!("../topics/update.md"),
        }
    }
}

/// Every text that `holo agent` can print, for the test that parses their
/// commands with the CLI of the binary.
#[doc(hidden)]
pub fn texts() -> impl Iterator<Item = &'static str> {
    [OVERVIEW, guidance::text()]
        .into_iter()
        .chain(Topic::value_variants().iter().map(|topic| topic.text()))
}

/// Runs `holo agent`: prints the overview and the facts of this host, or
/// the topics given, on stdout. `holo agent init` writes the guidance for
/// coding agents, and returns 1 when a folder failed.
///
/// # Errors
///
/// Fails when stdout cannot be written.
pub fn run(args: &AgentArgs, config: &Config, version: &str) -> Result<ExitCode> {
    if let Some(AgentCommand::Init) = args.command {
        return Ok(if guidance::init(config) {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    }
    write(args, config, version, &mut holo_log::stdout())?;
    Ok(ExitCode::SUCCESS)
}

fn write(args: &AgentArgs, config: &Config, version: &str, out: &mut impl Write) -> Result<()> {
    if args.topics.is_empty() {
        out.write_all(OVERVIEW.as_bytes())?;
        return write_host(config, version, out);
    }
    for (index, topic) in args.topics.iter().enumerate() {
        if index > 0 {
            writeln!(out)?;
        }
        out.write_all(topic.text().as_bytes())?;
    }
    Ok(())
}

/// Writes the facts of this host. It lists the names of the stored
/// variables, never their values.
fn write_host(config: &Config, version: &str, out: &mut impl Write) -> Result<()> {
    writeln!(out, "\n## This host\n")?;
    writeln!(out, "- holo {version}")?;
    writeln!(out, "- Configuration file: {}", config.path().display())?;
    writeln!(out, "\nPreferences (`holo config list`):\n\n```text")?;
    holo_config::write_preferences(config, out)?;
    writeln!(out, "```\n\nRegistered stacks (`holo stack ls`):\n")?;
    if config.stacks().is_empty() {
        writeln!(out, "None yet.")?;
    } else {
        writeln!(out, "```text")?;
        holo_config::write_stacks(config, out)?;
        writeln!(out, "```")?;
    }
    let names = config.variable_names().collect::<Vec<_>>();
    let names = if names.is_empty() {
        "none".to_owned()
    } else {
        names
            .iter()
            .map(|name| format!("`{name}`"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    writeln!(
        out,
        "\nKey settings stored with `holo env` (names only): {names}"
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_overview_names_the_branch_rule() {
        for phrase in [
            "on a branch in the checkout that `holo stack ls` shows",
            "not\n  in a git worktree",
            "ask the user before you run it",
        ] {
            assert!(OVERVIEW.contains(phrase), "{phrase}");
        }
    }

    #[test]
    fn networks_topic_includes_decision_guidance_and_docs_link() {
        let text = Topic::Networks.text();
        for phrase in [
            "same stack",
            "ask the user",
            "holo.networks",
            "holo.ingress",
            "caddy_ingress_network",
            "https://l3uddz.github.io/holo/networks.html",
        ] {
            assert!(text.contains(phrase), "{phrase}");
        }
    }

    #[test]
    fn write_separates_multiple_topics_with_a_blank_line() {
        let tmp = tempfile::tempdir().unwrap();
        let config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        let args = AgentArgs {
            command: None,
            topics: vec![Topic::Stacks, Topic::Services],
        };
        let mut out = Vec::new();
        write(&args, &config, "0.1.0", &mut out).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            format!("{}\n{}", Topic::Stacks.text(), Topic::Services.text())
        );
    }
}
