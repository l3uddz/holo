use std::fmt;

const PANE_COMMANDS: &[&str] = &[
    "agent",
    "agent init",
    "config list",
    "config get",
    "config set",
    "config unset",
    "config path",
    "env list",
    "env unset",
    "env path",
    "stack ls",
    "stack add",
    "stack new",
    "stack rm",
    "stack enable",
    "stack disable",
    "docker up",
    "docker down",
    "docker config",
    "docker ls",
    "docker ps",
    "docker restart",
    "docker enable",
    "docker disable",
    "docker new",
    "backup ls",
    "backup schedule show",
    "backup verify",
    "plugin ls",
    "plugin add",
    "plugin rm",
    "system btrfs status",
];

const TERMINAL_COMMANDS: &[&str] = &[
    "env get",
    "env set",
    "docker logs",
    "docker exec",
    "docker override",
    "backup create",
    "backup upload",
    "backup download",
    "backup schedule daily",
    "backup schedule weekly",
    "backup schedule off",
    "restore",
];

const CONFIRM_COMMANDS: &[&str] = &[
    "docker up",
    "docker down",
    "docker restart",
    "stack rm",
    "plugin rm",
    "env unset",
    "backup upload",
    "backup schedule off",
];

const UPDATE: &str = "update";
pub(crate) const CHECK_ID: &str = "check";
const CHECK: &str = "--check";
const DRY_RUN: &str = "--dry-run";
const DRY_RUN_COMMANDS: &[&str] = &["backup create", "restore"];

pub(crate) fn routed_paths() -> impl Iterator<Item = &'static str> {
    PANE_COMMANDS
        .iter()
        .chain(TERMINAL_COMMANDS)
        .chain(std::iter::once(&UPDATE))
        .copied()
}

pub(crate) fn command_paths() -> impl Iterator<Item = &'static str> {
    routed_paths().chain(CONFIRM_COMMANDS.iter().copied())
}

pub(crate) fn policy_flags() -> impl Iterator<Item = (&'static str, &'static str, &'static str)> {
    DRY_RUN_COMMANDS
        .iter()
        .map(|&path| (path, "dry_run", DRY_RUN))
        .chain([(UPDATE, CHECK_ID, CHECK)])
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Destination {
    Pane,
    Terminal,
    Restart,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Action {
    pub(crate) args: Vec<String>,
    pub(crate) destination: Destination,
    pub(crate) confirm: bool,
}

impl Action {
    pub(crate) fn builtin(path: &str, options: Vec<String>, positionals: Vec<String>) -> Self {
        let checks_update = path == UPDATE && has_flag(&options, CHECK);
        let destination = match path {
            UPDATE if !checks_update => Destination::Restart,
            _ if checks_update || PANE_COMMANDS.contains(&path) => Destination::Pane,
            _ => Destination::Terminal,
        };
        let confirm = destination == Destination::Restart
            || CONFIRM_COMMANDS.contains(&path)
            || (DRY_RUN_COMMANDS.contains(&path) && !has_flag(&options, DRY_RUN));

        let mut args: Vec<_> = path.split_whitespace().map(str::to_owned).collect();
        args.extend(options);
        if positionals.iter().any(|word| word.starts_with('-')) {
            args.push("--".into());
        }
        args.extend(positionals);
        Self {
            args,
            destination,
            confirm,
        }
    }

    pub(crate) fn plugin(args: Vec<String>) -> Self {
        Self {
            args,
            destination: Destination::Terminal,
            confirm: false,
        }
    }
}

fn has_flag(options: &[String], flag: &str) -> bool {
    options.iter().any(|word| word == flag)
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("holo")?;
        for word in &self.args {
            if word.chars().any(|ch| ch.is_whitespace() || ch.is_control()) {
                write!(f, " {word:?}")?;
            } else {
                write!(f, " {word}")?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_commands_and_confirms_only_when_required() {
        use Destination::{Pane, Restart, Terminal};
        for (path, options, destination, confirm) in [
            ("agent", &[][..], Pane, false),
            ("agent init", &[], Pane, false),
            ("docker up", &[], Pane, true),
            ("docker down", &[], Pane, true),
            ("docker config", &[], Pane, false),
            ("docker ps", &[], Pane, false),
            ("docker restart", &[], Pane, true),
            ("docker logs", &[], Terminal, false),
            ("docker exec", &[], Terminal, false),
            ("stack rm", &[], Pane, true),
            ("plugin rm", &[], Pane, true),
            ("env unset", &[], Pane, true),
            ("env get", &[], Terminal, false),
            ("env set", &[], Terminal, false),
            ("docker override", &[], Terminal, false),
            ("backup create", &[], Terminal, true),
            ("backup create", &["--dry-run"], Terminal, false),
            ("backup upload", &[], Terminal, true),
            ("backup download", &[], Terminal, false),
            ("backup ls", &["--remote"], Pane, false),
            ("backup ls", &["--all"], Pane, false),
            ("backup schedule daily", &["--at=02:30"], Terminal, false),
            ("backup schedule weekly", &["--day=sat"], Terminal, false),
            ("backup schedule off", &[], Terminal, true),
            ("backup schedule show", &[], Pane, false),
            ("system btrfs status", &[], Pane, false),
            ("restore", &[], Terminal, true),
            ("restore", &["--dry-run"], Terminal, false),
            ("update", &[], Restart, true),
            ("update", &["--check"], Pane, false),
            ("future command", &[], Terminal, false),
        ] {
            // Even a positional named like a policy flag must not skip confirmation.
            let action = Action::builtin(
                path,
                options.iter().map(|word| (*word).into()).collect(),
                vec!["--dry-run".into()],
            );
            assert_eq!(
                (action.destination, action.confirm),
                (destination, confirm),
                "{path} {options:?}"
            );
        }
    }
}
