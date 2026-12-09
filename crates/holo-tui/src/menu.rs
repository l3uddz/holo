use holo_docker::overview::{ServiceRow, StackOverview};
use ratatui::layout::{Position, Rect};
use ratatui::widgets::ListState;

use crate::action::Action;
use crate::backups::RunRow;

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
    Download,
    Remove,
}

impl RunAction {
    pub(crate) fn action(self, row: &RunRow) -> Result<Action, &'static str> {
        match self {
            Self::Download => row.download?,
            Self::Remove => row.remove_local?,
            Self::Show | Self::Verify | Self::RestoreDryRun | Self::Restore => row.read_local?,
        }
        let (path, options) = match self {
            Self::Show => ("backup show", vec![]),
            Self::Verify => ("backup verify", vec![]),
            Self::RestoreDryRun => ("restore", vec!["--dry-run".into()]),
            Self::Restore => ("restore", vec![]),
            Self::Download => ("backup download", vec![]),
            Self::Remove => ("backup rm", vec![]),
        };
        Ok(Action::builtin(path, options, vec![row.name.clone()]))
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

    pub(crate) fn for_run(row: &RunRow, anchor: Position) -> Self {
        let items = [
            ("Details", Some("i"), RunAction::Show),
            ("Verify", Some("v"), RunAction::Verify),
            ("Restore dry run", None, RunAction::RestoreDryRun),
            ("Restore", None, RunAction::Restore),
            ("Download", Some("d"), RunAction::Download),
            ("Remove local", Some("x"), RunAction::Remove),
        ]
        .into_iter()
        .filter_map(|(name, key, command)| {
            Some(Item {
                name,
                key,
                command: Command::Run(command.action(row).ok()?),
            })
        })
        .collect();
        Self::with_items(row.name.clone(), anchor, items)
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
