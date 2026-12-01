use std::fmt;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Toggle { address: String, enabled: bool },
    Stack { name: String, command: StackCommand },
    Updates,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StackCommand {
    Config,
    Up,
    Down,
}

impl Action {
    pub(crate) fn args(&self) -> Vec<&str> {
        match self {
            Self::Toggle { address, enabled } => {
                let verb = if *enabled { "enable" } else { "disable" };
                vec!["docker", verb, address]
            }
            Self::Stack { command, name } => vec!["docker", command.verb(), name],
            Self::Updates => vec!["update", "--check"],
        }
    }

    pub(crate) const fn needs_confirmation(&self) -> bool {
        matches!(
            self,
            Self::Stack {
                command: StackCommand::Up | StackCommand::Down,
                ..
            }
        )
    }

    pub(crate) const fn validates(&self) -> bool {
        matches!(
            self,
            Self::Stack {
                command: StackCommand::Config,
                ..
            }
        )
    }
}

impl StackCommand {
    const fn verb(self) -> &'static str {
        match self {
            Self::Config => "config",
            Self::Up => "up",
            Self::Down => "down",
        }
    }
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "holo {}", self.args().join(" "))
    }
}
