use holo_docker::overview::{ServiceRow, StackOverview};
use ratatui::layout::{Position, Rect};
use ratatui::widgets::ListState;

use crate::action::{Action, BackupTarget};
use crate::backups::{RunPlace, RunRow};

pub(crate) struct Menu {
    pub(crate) title: String,
    pub(crate) anchor: Position,
    pub(crate) items: Vec<Item>,
    pub(crate) selection: ListState,
    pub(crate) bounds: Rect,
    pub(crate) item_areas: Vec<(usize, Rect)>,
}

pub(crate) struct Item {
    pub(crate) name: &'static str,
    pub(crate) key: Option<&'static str>,
    pub(crate) command: Command,
}

pub(crate) enum Command {
    Run(Action),
    OpenPalette,
}

#[derive(Clone, Copy)]
pub(crate) enum RunAction {
    Show,
    Verify,
    RestoreDryRun,
    Restore,
    Remove,
}

impl RunAction {
    pub(crate) fn action(
        self,
        row: &RunRow,
        target: impl FnOnce(bool) -> BackupTarget,
    ) -> Result<Action, &'static str> {
        if !matches!(self, Self::Remove) {
            row.read?;
        }
        let remote = if matches!(self, Self::Remove) {
            row.place == RunPlace::Remote
        } else {
            row.read_remote
        };
        let mut options = Vec::new();
        if remote {
            options.push("--remote".into());
        }
        let (path, positionals) = match self {
            Self::Show => ("backup show", vec![row.name.clone()]),
            Self::Verify => ("backup verify", vec![]),
            Self::RestoreDryRun => {
                options.push("--dry-run".into());
                ("restore", vec![row.name.clone()])
            }
            Self::Restore => ("restore", vec![row.name.clone()]),
            Self::Remove => ("backup rm", vec![row.name.clone()]),
        };
        Ok(Action::builtin(path, options, positionals).with_backup_target(target(remote)))
    }
}

impl Menu {
    pub(crate) fn new(
        stack: &StackOverview,
        service: Option<&ServiceRow>,
        anchor: Position,
        action: impl Fn(&str) -> Option<Action>,
    ) -> Self {
        let title = service.map_or_else(
            || stack.name.clone(),
            |row| format!("{}/{}", stack.name, row.name),
        );
        let mut items = Vec::new();
        let mut add = |name, key, path| {
            if let Some(action) = action(path) {
                items.push(Item {
                    name,
                    key,
                    command: Command::Run(action),
                });
            }
        };
        if let Some(dir) = service.and_then(|row| row.directory.as_ref()) {
            let (name, path) = if dir.enabled {
                ("Turn off", "docker disable")
            } else {
                ("Turn on", "docker enable")
            };
            add(name, Some("Space"), path);
            add("Edit override", None, "docker override");
        }
        let [check, start, stop] = if service.is_some() {
            ["Check stack", "Start stack", "Stop stack"]
        } else {
            ["Check", "Start", "Stop"]
        };
        add(check, Some("c"), "docker config");
        add(start, Some("u"), "docker up");
        add(stop, Some("d"), "docker down");
        if service.is_none() {
            let (name, path) = if stack.enabled {
                ("Disable stack", "stack disable")
            } else {
                ("Enable stack", "stack enable")
            };
            add(name, None, path);
        }
        Self::with_items(title, anchor, items)
    }

    pub(crate) fn for_run(
        row: &RunRow,
        anchor: Position,
        target: impl Fn(bool) -> BackupTarget,
    ) -> Self {
        let remove_label = if row.place == RunPlace::Remote {
            "Remove remote"
        } else {
            "Remove local"
        };
        let items = [
            ("Details", Some("i"), RunAction::Show),
            ("Verify", Some("v"), RunAction::Verify),
            ("Restore dry run", None, RunAction::RestoreDryRun),
            ("Restore", None, RunAction::Restore),
            (remove_label, Some("x"), RunAction::Remove),
        ]
        .into_iter()
        .filter_map(|(name, key, command)| {
            Some(Item {
                name,
                key,
                command: Command::Run(command.action(row, &target).ok()?),
            })
        })
        .collect();
        Self::with_items(row.name.clone(), anchor, items)
    }

    pub(crate) fn backup_targets_match(&self, matches: impl Fn(&BackupTarget) -> bool) -> bool {
        self.items.iter().all(|item| match &item.command {
            Command::Run(action) => action.backup_target.as_ref().is_none_or(&matches),
            Command::OpenPalette => true,
        })
    }

    fn with_items(title: String, anchor: Position, mut items: Vec<Item>) -> Self {
        items.push(Item {
            name: "More commands…",
            key: Some(":"),
            command: Command::OpenPalette,
        });
        Self {
            title,
            anchor,
            items,
            selection: ListState::default().with_selected(Some(0)),
            bounds: Rect::default(),
            item_areas: Vec::new(),
        }
    }

    pub(crate) fn item_at(&self, position: Position) -> Option<usize> {
        self.item_areas
            .iter()
            .find_map(|&(index, area)| area.contains(position).then_some(index))
    }
}
