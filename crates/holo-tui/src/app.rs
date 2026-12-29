//! Core TUI application state: views, focus, filters, overlays, and selection.

use std::time::Instant;

use holo_docker::overview::{Overview, ServiceRow, StackOverview};
use ratatui::layout::{Position, Rect};
use ratatui::widgets::{ListState, TableState};

use crate::action::{Action, BackupTarget};
use crate::backups::{Backups, RunRow};
use crate::form::Form;
use crate::menu::Menu;
use crate::output::Output;
use crate::palette::Catalog;
use crate::refresh::Snapshot;

pub(crate) const SELECT_RUN: &str = "Select a backup run first.";
pub(crate) const REPO_CHANGED: &str = "Backup repository changed; action cancelled.";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Pane {
    #[default]
    Stacks,
    Services,
    Backups,
    Output,
}

impl Pane {
    fn cycle_stacks(self, backwards: bool) -> Self {
        match (self, backwards) {
            (Self::Stacks, false) | (Self::Output, true) => Self::Services,
            (Self::Services, false) | (Self::Stacks, true) => Self::Output,
            (Self::Output, false) | (Self::Services, true) | (Self::Backups, _) => Self::Stacks,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Effect {
    None,
    Quit,
    Refresh,
    BackupsToggled,
    Run(Action),
    Handoff(Action),
    Interrupt,
}

#[derive(Default)]
pub(crate) struct Palette {
    pub(crate) query: String,
    pub(crate) selection: ListState,
}

pub(crate) enum Overlay {
    Help,
    Menu(Menu),
    Palette(Palette),
    Form {
        form: Form,
        palette: Palette,
    },
    Confirm {
        action: Action,
        scroll: u16,
        return_to: Option<Box<(Form, Palette)>>,
    },
}

#[derive(Default)]
pub(crate) struct PaneArea {
    pub(crate) bounds: Rect,
    pub(crate) content: Rect,
    pub(crate) offset: usize,
    pub(crate) row_count: usize,
}

impl PaneArea {
    pub(crate) fn row_at(&self, position: Position) -> Option<usize> {
        if !self.content.contains(position) {
            return None;
        }
        let index = self.offset + usize::from(position.y - self.content.y);
        (index < self.row_count).then_some(index)
    }

    pub(crate) fn beside_row(&self, index: usize) -> Option<Position> {
        let row = index.checked_sub(self.offset)?;
        (row < usize::from(self.content.height)).then(|| {
            Position::new(
                self.bounds.right(),
                self.content.y + u16::try_from(row).unwrap_or_default(),
            )
        })
    }
}

#[derive(Default)]
pub(crate) struct PaneAreas {
    pub(crate) stacks: PaneArea,
    pub(crate) services: PaneArea,
    pub(crate) backups: PaneArea,
    pub(crate) output: PaneArea,
}

impl PaneAreas {
    pub(crate) fn at(&self, position: Position) -> Option<(Pane, &PaneArea)> {
        [
            (Pane::Stacks, &self.stacks),
            (Pane::Services, &self.services),
            (Pane::Backups, &self.backups),
            (Pane::Output, &self.output),
        ]
        .into_iter()
        .find(|(_, pane)| pane.bounds.contains(position))
    }

    pub(crate) fn row_at(&self, position: Position) -> Option<(Pane, usize)> {
        let (pane, area) = self.at(position)?;
        Some((pane, area.row_at(position)?))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PaneFilter {
    pub(crate) pane: Pane,
    pub(crate) query: String,
    pub(crate) editing: bool,
}

#[derive(Default)]
pub(crate) struct App {
    pub(crate) catalog: Catalog,
    pub(crate) overlay: Option<Overlay>,
    pub(crate) filter: Option<PaneFilter>,
    pub(crate) view: Option<Overview>,
    pub(crate) backups: Backups,
    pub(crate) show_backups: bool,
    pub(crate) config_error: Option<String>,
    pub(crate) focus: Pane,
    pub(crate) pane_areas: PaneAreas,
    pub(crate) stacks: ListState,
    pub(crate) services: TableState,
    pub(crate) output: Output,
    pub(crate) too_small: bool,
    pub(crate) hint: Option<String>,
}

impl App {
    pub(crate) fn apply_refresh(&mut self, view: Result<Snapshot, String>) {
        match view {
            Ok(snapshot) => {
                self.refresh(Ok(snapshot.stacks));
                if let Some(facts) = snapshot.backups {
                    let filter = self.filter_query(Pane::Backups).map(str::to_owned);
                    self.backups
                        .refresh(facts, filter.as_deref(), self.show_backups);
                    self.invalidate_stale_backup_overlay(false);
                }
            }
            Err(err) => self.refresh(Err(err)),
        }
    }

    pub(crate) fn poll_remote(&mut self) -> bool {
        let filter = self.filter_query(Pane::Backups).map(str::to_owned);
        let mismatched = self
            .backups
            .poll_remote_with(filter.as_deref(), self.show_backups);
        self.invalidate_stale_backup_overlay(mismatched);
        mismatched
    }

    fn invalidate_stale_backup_overlay(&mut self, remote_mismatched: bool) {
        let target_stale = |target: &BackupTarget| {
            (remote_mismatched && matches!(target, BackupTarget::Remote(_)))
                || !self.backups.target_matches(target)
        };
        let stale = match &self.overlay {
            Some(Overlay::Confirm { action, .. }) => {
                action.backup_target.as_ref().is_some_and(target_stale)
            }
            Some(Overlay::Menu(menu)) => !menu.backup_targets_match(|target| !target_stale(target)),
            _ => false,
        };
        if stale {
            self.overlay = None;
            self.hint = Some(REPO_CHANGED.into());
        }
    }

    pub(crate) fn refresh(&mut self, view: Result<Overview, String>) {
        match view {
            Ok(view) => self.replace_view(view),
            Err(err) => self.config_error = Some(err),
        }
    }

    pub(crate) fn filter_query(&self, pane: Pane) -> Option<&str> {
        self.active_filter(pane)
            .map(|filter| filter.query.as_str())
            .filter(|query| !query.is_empty())
    }

    pub(crate) fn active_filter(&self, pane: Pane) -> Option<&PaneFilter> {
        self.filter.as_ref().filter(|filter| filter.pane == pane)
    }

    pub(crate) fn is_editing_filter(&self) -> bool {
        self.filter.as_ref().is_some_and(|filter| filter.editing)
    }

    pub(crate) fn visible_stacks(&self) -> Vec<&StackOverview> {
        let Some(view) = &self.view else {
            return Vec::new();
        };
        let Some(query) = self.filter_query(Pane::Stacks) else {
            return view.stacks.iter().collect();
        };
        let needle = query.to_lowercase();
        view.stacks
            .iter()
            .filter(|stack| stack.name.to_lowercase().contains(&needle))
            .collect()
    }

    pub(crate) fn visible_services(&self) -> Vec<&ServiceRow> {
        let Some(stack) = self.selected_stack() else {
            return Vec::new();
        };
        let Some(query) = self.filter_query(Pane::Services) else {
            return stack.rows.iter().collect();
        };
        let needle = query.to_lowercase();
        stack
            .rows
            .iter()
            .filter(|row| service_matches(row, &needle))
            .collect()
    }

    pub(crate) fn visible_backups(&self) -> Vec<&RunRow> {
        self.backups.visible_rows(self.filter_query(Pane::Backups))
    }

    pub(crate) fn toggle_backups(&mut self) -> Effect {
        self.clear_filter();
        self.show_backups = !self.show_backups;
        self.focus = if self.show_backups {
            self.backups.open(Instant::now());
            Pane::Backups
        } else {
            Pane::Stacks
        };
        self.hint = None;
        Effect::BackupsToggled
    }

    pub(crate) fn refresh_now(&mut self) -> Effect {
        if self.show_backups {
            self.backups.request_remote();
            self.hint = None;
        }
        Effect::Refresh
    }

    pub(crate) fn cycle_focus(&mut self, backwards: bool) {
        self.focus = match (self.show_backups, self.focus) {
            (true, Pane::Output) => Pane::Backups,
            (true, _) => Pane::Output,
            (false, pane) => pane.cycle_stacks(backwards),
        };
    }

    fn replace_view(&mut self, view: Overview) {
        let previous_stack = self.selected_stack().map(|stack| stack.name.clone());
        let previous_service = self.selected_row().map(|row| row.name.clone());
        let old_stack_index = self.stacks.selected();
        let old_service_index = self.services.selected();
        self.view = Some(view);
        self.config_error = None;
        let visible_stacks = self.visible_stacks();
        let found_stack = previous_stack
            .as_deref()
            .and_then(|name| visible_stacks.iter().position(|stack| stack.name == name));
        let stack_index = found_stack.or_else(|| clamp(old_stack_index, visible_stacks.len()));
        let next_stack = stack_index
            .and_then(|index| visible_stacks.get(index))
            .map(|stack| stack.name.as_str());
        let stack_changed = next_stack != previous_stack.as_deref();
        self.stacks.select(stack_index);
        if stack_changed && self.active_filter(Pane::Services).is_some() {
            self.filter = None;
        }
        let visible_services = self.visible_services();
        let service_index = if found_stack.is_some() {
            previous_service
                .as_deref()
                .and_then(|name| visible_services.iter().position(|row| row.name == name))
                .or_else(|| clamp(old_service_index, visible_services.len()))
        } else {
            clamp(None, visible_services.len())
        };
        self.services.select(service_index);
    }

    pub(crate) fn selected_stack(&self) -> Option<&StackOverview> {
        self.visible_stacks().get(self.stacks.selected()?).copied()
    }

    pub(crate) fn selected_service(&self) -> Option<&ServiceRow> {
        if self.focus != Pane::Services {
            return None;
        }
        self.selected_row().filter(|row| row.directory.is_some())
    }

    pub(crate) fn selected_row(&self) -> Option<&ServiceRow> {
        self.visible_services()
            .get(self.services.selected()?)
            .copied()
    }

    pub(crate) fn selected_backup(&self) -> Option<&RunRow> {
        self.backups.selected_with(self.filter_query(Pane::Backups))
    }

    fn selected_name_in(&self, pane: Pane) -> Option<String> {
        match pane {
            Pane::Stacks => self.selected_stack().map(|stack| stack.name.clone()),
            Pane::Services => self.selected_row().map(|row| row.name.clone()),
            Pane::Backups => self.selected_backup().map(|row| row.name.clone()),
            Pane::Output => None,
        }
    }

    fn reset_services(&mut self) {
        let len = self.visible_services().len();
        self.services = TableState::new().with_selected(clamp(None, len));
    }

    fn reselect_services(&mut self, previous_name: Option<&str>) {
        let visible = self.visible_services();
        let next = previous_name
            .and_then(|name| visible.iter().position(|row| row.name == name))
            .or_else(|| clamp(self.services.selected(), visible.len()));
        self.services.select(next);
    }

    fn reselect_in(
        &mut self,
        pane: Pane,
        previous_name: Option<&str>,
        previous_service: Option<&str>,
    ) {
        match pane {
            Pane::Stacks => {
                let visible = self.visible_stacks();
                let next = previous_name
                    .and_then(|name| visible.iter().position(|stack| stack.name == name))
                    .or_else(|| clamp(self.stacks.selected(), visible.len()));
                let next_name = next
                    .and_then(|index| visible.get(index))
                    .map(|stack| stack.name.as_str());
                let changed = next_name != previous_name;
                self.stacks.select(next);
                if changed {
                    self.reset_services();
                } else {
                    self.reselect_services(previous_service);
                }
            }
            Pane::Services => self.reselect_services(previous_name),
            Pane::Backups => {
                let filter = self.filter_query(Pane::Backups).map(str::to_owned);
                self.backups
                    .reselect_for_filter(previous_name, filter.as_deref());
            }
            Pane::Output => {}
        }
    }

    pub(crate) fn update_filter(
        &mut self,
        pane: Pane,
        update: impl FnOnce(&mut Option<PaneFilter>),
    ) {
        let previous = self.selected_name_in(pane);
        let previous_service = (pane == Pane::Stacks)
            .then(|| self.selected_row().map(|row| row.name.clone()))
            .flatten();
        update(&mut self.filter);
        self.reselect_in(pane, previous.as_deref(), previous_service.as_deref());
    }

    pub(crate) fn start_filter(&mut self) {
        if self.focus == Pane::Output {
            return;
        }
        if let Some(filter) = &mut self.filter
            && filter.pane == self.focus
        {
            filter.editing = true;
            self.hint = None;
            return;
        }
        self.clear_filter();
        self.filter = Some(PaneFilter {
            pane: self.focus,
            query: String::new(),
            editing: true,
        });
        self.hint = None;
    }

    pub(crate) fn finish_filter_edit(&mut self) {
        if let Some(filter) = &mut self.filter
            && filter.editing
        {
            if filter.query.is_empty() {
                self.clear_filter();
            } else {
                filter.editing = false;
            }
        }
    }

    pub(crate) fn clear_filter(&mut self) {
        let Some(pane) = self.filter.as_ref().map(|filter| filter.pane) else {
            return;
        };
        self.update_filter(pane, |filter| *filter = None);
    }

    pub(crate) fn make_form(&self, index: usize) -> Option<Form> {
        let entry = self.catalog.entries.get(index)?;
        let stack = self.selected_stack().map(|stack| stack.name.as_str());
        let service = stack
            .zip(self.selected_service())
            .map(|(stack, row)| format!("{stack}/{}", row.name));
        Some(Form::new(index, entry, stack, service.as_deref()))
    }

    pub(crate) fn form_for_path(&self, path: &str) -> Option<Form> {
        let index = self
            .catalog
            .entries
            .iter()
            .position(|entry| entry.path == path)?;
        self.make_form(index)
    }

    pub(crate) fn select_row(&mut self, pane: Pane, index: usize) {
        match pane {
            Pane::Stacks => self.select_stack(Some(index)),
            Pane::Services => self.services.select(Some(index)),
            Pane::Backups => self.backups.selection.select(Some(index)),
            Pane::Output => {}
        }
    }

    pub(crate) const fn dialog_open(&self) -> bool {
        self.overlay.is_some()
    }

    #[cfg(test)]
    pub(crate) const fn is_help(&self) -> bool {
        matches!(self.overlay, Some(Overlay::Help))
    }

    #[cfg(test)]
    pub(crate) const fn menu(&self) -> Option<&Menu> {
        match &self.overlay {
            Some(Overlay::Menu(menu)) => Some(menu),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) const fn palette(&self) -> Option<&Palette> {
        match &self.overlay {
            Some(Overlay::Palette(palette)) => Some(palette),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) const fn form(&self) -> Option<&Form> {
        match &self.overlay {
            Some(Overlay::Form { form, .. }) => Some(form),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) const fn form_mut(&mut self) -> Option<&mut Form> {
        match &mut self.overlay {
            Some(Overlay::Form { form, .. }) => Some(form),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) const fn pending(&self) -> Option<&Action> {
        match &self.overlay {
            Some(Overlay::Confirm { action, .. }) => Some(action),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) const fn confirmation_scroll(&self) -> Option<u16> {
        match &self.overlay {
            Some(Overlay::Confirm { scroll, .. }) => Some(*scroll),
            _ => None,
        }
    }

    pub(crate) fn select_stack(&mut self, next: Option<usize>) {
        if next != self.stacks.selected() {
            if self.active_filter(Pane::Services).is_some() {
                self.filter = None;
            }
            self.stacks.select(next);
            self.reset_services();
        }
    }

    pub(crate) fn move_selection(&mut self, pane: Pane, movement: Move) {
        match pane {
            Pane::Stacks => {
                let len = self.visible_stacks().len();
                let next = movement.index(self.stacks.selected(), len);
                self.select_stack(next);
            }
            Pane::Services => {
                let len = self.visible_services().len();
                self.services
                    .select(movement.index(self.services.selected(), len));
            }
            Pane::Backups => {
                let len = self.visible_backups().len();
                self.backups
                    .selection
                    .select(movement.index(self.backups.selection.selected(), len));
            }
            Pane::Output => match movement {
                Move::Up => self.output.scroll(-1),
                Move::Down => self.output.scroll(1),
                Move::First => self.output.first(),
                Move::Last => self.output.follow(),
            },
        }
    }
}

fn service_matches(row: &ServiceRow, needle: &str) -> bool {
    if row.name.to_lowercase().contains(needle) {
        return true;
    }
    if let Some(route) = row
        .containers
        .as_ref()
        .and_then(|containers| containers.route.as_ref())
        && (route.hostname.to_lowercase().contains(needle)
            || route.kind.to_lowercase().contains(needle))
    {
        return true;
    }
    row.directory
        .as_ref()
        .and_then(|dir| dir.template.as_ref())
        .is_some_and(|template| template.name.to_lowercase().contains(needle))
}

pub(crate) fn clamp(index: Option<usize>, len: usize) -> Option<usize> {
    len.checked_sub(1).map(|last| index.unwrap_or(0).min(last))
}

#[derive(Clone, Copy)]
pub(crate) enum Move {
    Up,
    Down,
    First,
    Last,
}

impl Move {
    pub(crate) fn index(self, selected: Option<usize>, len: usize) -> Option<usize> {
        let index = selected.unwrap_or(0);
        let next = match self {
            Self::Up => index.saturating_sub(1),
            Self::Down => index.saturating_add(1),
            Self::First => 0,
            Self::Last => usize::MAX,
        };
        clamp(Some(next), len)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use holo_docker::overview::{ContainerState, Containers, Directory, Route};

    use super::*;
    use crate::action::Action;
    use crate::refresh::BackupFacts;

    #[test]
    fn pane_area_rejects_exact_row_count_and_height_boundaries() {
        let area = PaneArea {
            bounds: Rect::new(0, 0, 20, 6),
            content: Rect::new(1, 2, 18, 3),
            offset: 1,
            row_count: 3,
        };
        assert_eq!(area.row_at(Position::new(2, 3)), Some(2));
        assert_eq!(area.row_at(Position::new(2, 4)), None);
        assert_eq!(area.beside_row(3), Some(Position::new(20, 4)));
        assert_eq!(area.beside_row(4), None);
    }

    #[test]
    fn remote_mismatch_keeps_matching_local_confirm_overlay() {
        let mut app = App {
            backups: Backups::new(|| Ok(None)),
            ..App::default()
        };
        let folder = Some(PathBuf::from("/srv/backups/repo"));
        let host = Some("host-a".to_owned());
        app.backups.facts = Some(BackupFacts {
            local_enabled: true,
            folder: folder.clone(),
            host: host.clone(),
            remote_location: Some("r2:bucket/host-a".into()),
            local: Ok(Vec::new()),
            schedule: Ok(holo_backup::overview::ScheduleStatus::Off),
        });
        let action = Action::builtin("backup rm", vec![], vec!["r1".into()])
            .with_backup_target(BackupTarget::Local { folder, host });
        app.overlay = Some(Overlay::Confirm {
            action,
            scroll: 0,
            return_to: None,
        });

        app.invalidate_stale_backup_overlay(true);
        assert!(app.pending().is_some());
    }

    #[test]
    fn filters_preserve_service_selection_reset_on_pane_switch_and_match_route_kind() {
        let row = |name: &str, kind: &str| ServiceRow {
            name: name.into(),
            directory: Some(Directory {
                enabled: true,
                local: false,
                template: None,
            }),
            containers: Some(Containers {
                state: ContainerState::Running,
                running: 1,
                total: 1,
                route: Some(Route {
                    kind: kind.into(),
                    hostname: "app.example.com".into(),
                }),
            }),
        };
        let mut app = App {
            backups: Backups::new(|| Ok(None)),
            ..App::default()
        };
        app.refresh(Ok(Overview {
            stacks: vec![StackOverview {
                name: "apps".into(),
                path: PathBuf::from("/srv/apps"),
                enabled: true,
                issue: None,
                rows: vec![row("alpha", "tunnel"), row("beta", "direct")],
            }],
            docker_available: true,
        }));
        app.services.select(Some(1));
        assert_eq!(app.selected_row().unwrap().name, "beta");

        // Updating a Stacks filter while replacing a Services filter keeps `beta` selected
        // even though `beta` shifts from filtered index 0 to unfiltered index 1.
        app.filter = Some(PaneFilter {
            pane: Pane::Services,
            query: "beta".into(),
            editing: false,
        });
        app.services.select(Some(0));
        assert_eq!(app.selected_row().unwrap().name, "beta");
        app.update_filter(Pane::Stacks, |f| {
            *f = Some(PaneFilter {
                pane: Pane::Stacks,
                query: "app".into(),
                editing: false,
            });
        });
        assert_eq!(app.selected_row().unwrap().name, "beta");

        // Starting a filter on a different pane replaces the existing filter cleanly.
        app.focus = Pane::Services;
        app.start_filter();
        assert_eq!(
            app.filter,
            Some(PaneFilter {
                pane: Pane::Services,
                query: String::new(),
                editing: true,
            })
        );

        // Service filter matches route kind (`direct`) even when name and hostname do not.
        app.update_filter(Pane::Services, |f| {
            f.as_mut().unwrap().query = "direct".into();
        });
        let visible = app.visible_services();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].name, "beta");
    }

    #[test]
    fn move_selection_up_in_output_pane_scrolls_backward() {
        let mut app = App {
            backups: Backups::new(|| Ok(None)),
            ..App::default()
        };
        for index in 0..6 {
            app.output.push(&format!("line {index}"));
        }
        assert_eq!(
            app.output.visible(2).collect::<Vec<_>>(),
            ["line 4", "line 5"]
        );
        app.move_selection(Pane::Output, Move::Up);
        assert_eq!(
            app.output.visible(2).collect::<Vec<_>>(),
            ["line 3", "line 4"]
        );
    }
}
